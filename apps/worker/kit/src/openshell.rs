//! NVIDIA OpenShell integration.
//!
//! Every harness ships its own sandbox, and those sandboxes are frequently
//! the reason tool use fails. OpenShell moves the boundary outside the agent:
//! the harness runs unprivileged inside a Landlock/seccomp sandbox with a
//! default-deny network, and can run with its internal sandbox disabled.
//!
//! The CLI is the integration surface. A run is
//! create (detached, no-keep) → upload worktree → exec harness → download → delete.
//! The platform still owns the commit: only the working tree is synced back,
//! and the host's `.git` is never overwritten.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use autopilot_contracts::harness::{DetectedSandbox, HarnessStatus, SandboxId};
use regex::Regex;

use crate::binaries::{is_executable, which_all};
use crate::command::{self, CommandOptions, CommandOutput};
use crate::context::AdapterContext;
use crate::env::{process_env, Env};
use crate::paths::home_dir;
use crate::process::{stream_process, HarnessLimits, StreamHandlers, StreamResult};
use crate::run::{setting, setting_flag};

const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const CREATE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const DELETE_TIMEOUT: Duration = Duration::from_secs(60);
const CACHE_TTL: Duration = Duration::from_secs(30);

static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)\b").unwrap());

const DEFAULT_HOSTS: [&str; 32] = [
    // Model APIs.
    "api.anthropic.com",
    "console.anthropic.com",
    "api.openai.com",
    "auth.openai.com",
    "chatgpt.com",
    "api.deepseek.com",
    "openrouter.ai",
    "generativelanguage.googleapis.com",
    "api.x.ai",
    "api.mistral.ai",
    "api.groq.com",
    "api.together.xyz",
    "huggingface.co",
    "cdn-lfs.huggingface.co",
    // Source hosting.
    "github.com",
    "api.github.com",
    "codeload.github.com",
    "objects.githubusercontent.com",
    "github-releases.githubusercontent.com",
    "raw.githubusercontent.com",
    // Package registries.
    "registry.npmjs.org",
    "registry.yarnpkg.com",
    "pypi.org",
    "files.pythonhosted.org",
    "proxy.golang.org",
    "sum.golang.org",
    "index.crates.io",
    "static.crates.io",
    "rubygems.org",
    "deb.debian.org",
    "archive.ubuntu.com",
    "security.ubuntu.com",
];

/// The uploaded tree and every harness's working directory.
const SANDBOX_WORKDIR: &str = "/sandbox/workspace";
/// A writable home for harness state, outside the uploaded worktree so it is
/// never synced back or committed.
const SANDBOX_HOME: &str = "/tmp/autopilot-home";

struct State {
    cache: Option<(Instant, DetectedSandbox)>,
    verified: Option<String>,
    active: Vec<String>,
}

static STATE: Mutex<State> = Mutex::new(State { cache: None, verified: None, active: Vec::new() });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

async fn probe(binary: &str, args: &[&str]) -> CommandOutput {
    let mut out = command::output(
        binary,
        args,
        CommandOptions {
            env: vec![("NO_COLOR".into(), "1".into()), ("CI".into(), "1".into())],
            timeout: Some(PROBE_TIMEOUT),
            ..Default::default()
        },
    )
    .await;
    if !out.ok() && out.stderr.trim().is_empty() {
        out.stderr = format!("exit {}", out.code);
    }
    out
}

fn first_line(text: &str) -> Option<String> {
    crate::models::clean_lines(text).into_iter().next().map(|line| autopilot_contracts::js::truncate(&line, 300))
}

/// Is there a usable OpenShell CLI *and gateway* on this machine? A CLI with
/// no gateway cannot create a sandbox, so it is reported `broken`.
pub async fn detect_openshell(force: bool) -> DetectedSandbox {
    if !force {
        if let Some((at, sandbox)) = state().cache.clone() {
            if at.elapsed() < CACHE_TTL {
                return sandbox;
            }
        }
    }
    let base = DetectedSandbox {
        id: SandboxId::Openshell,
        name: "NVIDIA OpenShell".into(),
        installed: false,
        status: HarnessStatus::Missing,
        path: None,
        version: None,
        gateway: None,
        detail: "not on PATH".into(),
        homepage: "https://github.com/NVIDIA/OpenShell".into(),
        checked_at: autopilot_contracts::js::now_iso(),
    };
    let candidates = match crate::env::raw_var("AUTOPILOT_OPENSHELL_BIN") {
        Some(binary) if is_executable(Path::new(&binary)) => vec![PathBuf::from(binary)],
        Some(_) => Vec::new(),
        // The installer may use the snap on Linux; /snap/bin is not on every
        // service's PATH.
        None => which_all("openshell", &[PathBuf::from("/snap/bin"), home_dir().join(".cargo/bin")]),
    };
    let remember = |sandbox: DetectedSandbox, verified: Option<String>| {
        let mut state = state();
        state.verified = verified;
        state.cache = Some((Instant::now(), sandbox.clone()));
        sandbox
    };
    let Some(binary) = candidates.first().map(|path| path.display().to_string()) else {
        let mut state = state();
        state.cache = Some((Instant::now(), base.clone()));
        return base;
    };

    let version_probe = probe(&binary, &["--version"]).await;
    if !version_probe.ok() {
        let detail = first_line(if version_probe.stderr.is_empty() { &version_probe.stdout } else { &version_probe.stderr })
            .unwrap_or_else(|| format!("exit {}", version_probe.code));
        let broken = DetectedSandbox {
            installed: true,
            status: HarnessStatus::Broken,
            path: Some(binary),
            detail: format!("installed but could not start: {detail}"),
            ..base
        };
        return remember(broken, None);
    }
    let version = VERSION
        .captures(&format!("{}\n{}", version_probe.stdout, version_probe.stderr))
        .map(|caps| caps[1].to_owned());
    let status_probe = probe(&binary, &["status"]).await;
    let status_text = format!("{}\n{}", status_probe.stdout, status_probe.stderr);
    let gateway = first_line(&status_text);
    static DOWN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)no gateway|no (active|selected|reachable) gateway|not (running|reachable|connected)|unreachable").unwrap()
    });
    if !status_probe.ok() || DOWN.is_match(&status_text) {
        let detail = gateway.clone().unwrap_or_else(|| format!("openshell status exited {}", status_probe.code));
        let broken = DetectedSandbox {
            installed: true,
            status: HarnessStatus::Broken,
            path: Some(binary),
            version,
            gateway,
            detail: format!("gateway unavailable: {detail}"),
            ..base
        };
        return remember(broken, None);
    }
    let detail = version.as_ref().map(|v| format!("v{v}")).unwrap_or_else(|| "ready".into());
    let ready = DetectedSandbox { installed: true, status: HarnessStatus::Ready, path: Some(binary.clone()), version, gateway, detail, ..base };
    remember(ready, Some(binary))
}

/// The executable detection proved works.
pub fn openshell_binary() -> String {
    crate::env::raw_var("AUTOPILOT_OPENSHELL_BIN").or_else(|| state().verified.clone()).unwrap_or_else(|| "openshell".into())
}

/// Cheap change signature so the runtime only re-registers when something moved.
pub fn sandbox_signature(sandbox: Option<&DetectedSandbox>) -> String {
    match sandbox {
        Some(sandbox) => format!(
            "{}:{}:{}",
            serde_json::to_value(sandbox.status).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default(),
            sandbox.version.as_deref().unwrap_or_default(),
            sandbox.path.as_deref().unwrap_or_default()
        ),
        None => "none".into(),
    }
}

fn setting_text(ctx: &AdapterContext, key: &str) -> Option<String> {
    setting(ctx, key).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
}

/// Enabled per harness profile, or fleet-wide through the environment.
pub fn openshell_enabled(ctx: &AdapterContext) -> bool {
    if setting_flag(ctx, "openshell") {
        return true;
    }
    matches!(std::env::var("AUTOPILOT_OPENSHELL").unwrap_or_default().to_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

fn sandbox_image(ctx: &AdapterContext) -> anyhow::Result<String> {
    setting_text(ctx, "openshellImage").or_else(|| crate::env::raw_var("AUTOPILOT_OPENSHELL_IMAGE")).ok_or_else(|| {
        anyhow!(
            "OpenShell is enabled but no sandbox image is configured. Set the profile's \"OpenShell image\" setting (or \
             AUTOPILOT_OPENSHELL_IMAGE) to an OCI image that contains this harness and its tools."
        )
    })
}

fn yaml_host(host: &str) -> Option<String> {
    let clean = host.trim();
    (!clean.is_empty() && clean.chars().all(|ch| ch.is_ascii_alphanumeric() || "*._-".contains(ch))).then(|| clean.to_owned())
}

/// The policy for one run: the default-deny network plus a small explicit set
/// of model, source and registry hosts. Anything else is a deliberate profile
/// setting or a checked-in policy file.
async fn policy_for(ctx: &AdapterContext) -> anyhow::Result<String> {
    if let Some(explicit) = setting_text(ctx, "openshellPolicy").or_else(|| crate::env::raw_var("AUTOPILOT_OPENSHELL_POLICY")) {
        let file = if Path::new(&explicit).is_absolute() { PathBuf::from(&explicit) } else { ctx.worktree.join(&explicit) };
        return tokio::fs::read_to_string(&file).await.with_context(|| format!("could not read the OpenShell policy {}", file.display()));
    }
    let extra = setting_text(ctx, "openshellAllowHosts").or_else(|| crate::env::raw_var("AUTOPILOT_OPENSHELL_ALLOW_HOSTS")).unwrap_or_default();
    let mut hosts: Vec<String> = DEFAULT_HOSTS.iter().map(|h| (*h).to_owned()).chain(extra.split(',').filter_map(yaml_host)).collect();
    hosts.sort();
    hosts.dedup();
    let endpoints = hosts.iter().map(|host| format!("      - host: {host}\n        port: 443")).collect::<Vec<_>>().join("\n");
    Ok([
        "# Generated by Autopilot for a single run. Override with the",
        "# profile's \"OpenShell policy file\" setting (or AUTOPILOT_OPENSHELL_POLICY).",
        "version: 1",
        "",
        "process:",
        "  run_as_user: \"1000\"",
        "  run_as_group: \"1000\"",
        "",
        "filesystem_policy:",
        "  include_workdir: true",
        "  read_only:",
        "    - /usr",
        "    - /lib",
        "    - /lib64",
        "    - /bin",
        "    - /sbin",
        "    - /etc",
        "    - /opt",
        "    - /app",
        "    - /workspace",
        "    - /proc",
        "    - /sys",
        "    - /dev/urandom",
        "    - /dev/random",
        "    - /dev/zero",
        "    - /dev/fd",
        "    - /dev/tty",
        "    - /dev/pts",
        "  read_write:",
        "    - /tmp",
        "    - /var/tmp",
        "    - /home",
        "    - /root",
        "    - /sandbox",
        "    - /dev/null",
        "    - /dev/shm",
        "",
        "landlock:",
        "  compatibility: best_effort",
        "",
        "network_policies:",
        "  autopilot_egress:",
        "    endpoints:",
        &endpoints,
        "    binaries:",
        "      - path: \"/**\"",
        "",
    ]
    .join("\n"))
}

fn sandbox_name(run_id: &str) -> String {
    let mut slug = String::new();
    for ch in run_id.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(40).collect();
    let mut random = [0u8; 2];
    let _ = getrandom_bytes(&mut random);
    format!("autopilot-{}-{:04x}", if slug.is_empty() { "run" } else { &slug }, u16::from_le_bytes(random))
}

fn getrandom_bytes(buf: &mut [u8]) -> Result<(), getrandom::Error> {
    getrandom::getrandom(buf)
}

async fn run_cli(args: &[String], timeout: Duration, ignore_failure: bool, env: &[(String, String)]) -> anyhow::Result<CommandOutput> {
    let mut vars = vec![("NO_COLOR".to_owned(), "1".to_owned()), ("CI".to_owned(), "1".to_owned())];
    vars.extend(env.iter().cloned());
    let out = command::output(&openshell_binary(), args, CommandOptions { env: vars, timeout: Some(timeout), ..Default::default() }).await;
    if !out.ok() && !ignore_failure {
        let source = if out.stderr.is_empty() { &out.stdout } else { &out.stderr };
        let lines: Vec<&str> = source.split('\n').filter(|line| !line.is_empty()).collect();
        let detail = lines[lines.len().saturating_sub(6)..].join("\n");
        bail!(
            "openshell {} failed ({}): {}",
            args.iter().take(3).cloned().collect::<Vec<_>>().join(" "),
            out.code,
            if detail.is_empty() { "no output" } else { &detail }
        );
    }
    Ok(out)
}

/* ------------------------------------------------------------------ */
/* Filesystem sync                                                     */
/* ------------------------------------------------------------------ */

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(unix)]
fn mode_of(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}

fn remove(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            let _ = std::fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(path);
        }
        Err(_) => {}
    }
}

#[cfg(unix)]
fn copy_file_into(src: &Path, dest: &Path, mode: u32) -> std::io::Result<()> {
    // Remove first: a copy would otherwise follow a symlink at the destination.
    remove(dest);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(src, dest)?;
    set_mode(dest, mode);
    Ok(())
}

/// Copy the worktree into the upload directory. Symlinks stay symlinks unless
/// `dereference_external` (only the adapters' per-run state, whose links
/// carry credentials into the sandbox) and they leave the tree: a checked-in
/// link to ~/.ssh must never become an upload of the host's private key.
#[cfg(unix)]
fn copy_tree(src: &Path, dest: &Path, root: &Path, dereference_external: bool) -> std::io::Result<()> {
    let Ok(info) = std::fs::symlink_metadata(src) else { return Ok(()) };
    if info.file_type().is_symlink() {
        let link = std::fs::read_link(src)?;
        let target = crate::git::normalize(&src.parent().unwrap_or(Path::new("/")).join(&link));
        let inside = target == root || target.starts_with(root);
        if inside || !dereference_external {
            remove(dest);
            let _ = std::os::unix::fs::symlink(&link, dest);
            return Ok(());
        }
        let Ok(target_info) = std::fs::metadata(&target) else { return Ok(()) };
        if target_info.is_dir() {
            return copy_tree(&target, dest, &target, true);
        }
        if target_info.is_file() {
            copy_file_into(&target, dest, mode_of(&target_info))?;
        }
        return Ok(());
    }
    if info.is_dir() {
        if std::fs::symlink_metadata(dest).is_ok_and(|current| !current.is_dir()) {
            remove(dest);
        }
        std::fs::create_dir_all(dest)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dest.join(entry.file_name()), root, dereference_external)?;
        }
        return Ok(());
    }
    if info.is_file() {
        copy_file_into(src, dest, mode_of(&info))?;
    }
    Ok(())
}

/// Make the uploaded tree a self-contained repository: a linked worktree's
/// `.git` is a file pointing outside the tree, so it is replaced with a
/// private repository, and the per-run harness state is carried into
/// `.git/autopilot` where the adapters expect it.
#[cfg(unix)]
async fn prepare_sandbox_repo(upload: &Path, git_dir: &Path) -> anyhow::Result<()> {
    let dot_git = upload.join(".git");
    let is_dir = std::fs::symlink_metadata(&dot_git).is_ok_and(|meta| meta.is_dir());
    if !is_dir {
        remove(&dot_git);
        crate::git::git(upload, &["init", "-q"]).await?;
        let _ = crate::git::git(upload, &["add", "-A"]).await;
        let _ = crate::git::git(
            upload,
            &["-c", "user.email=agent@localhost", "-c", "user.name=Autopilot", "commit", "-q", "-m", "autopilot sandbox baseline"],
        )
        .await;
    }
    let state = git_dir.join("autopilot");
    if state.is_dir() {
        copy_tree(&state, &dot_git.join("autopilot"), &state, true)?;
    }
    Ok(())
}

/// Mirror the sandbox's working tree back onto the host worktree, skipping
/// `.git`: the platform owns the repository and the commit.
#[cfg(unix)]
fn sync_tree(src: &Path, dest: &Path) -> std::io::Result<()> {
    let names: Vec<std::ffi::OsString> = std::fs::read_dir(src)?.filter_map(Result::ok).map(|entry| entry.file_name()).collect();
    for entry in std::fs::read_dir(dest)?.filter_map(Result::ok) {
        if entry.file_name() == ".git" {
            continue;
        }
        if !names.contains(&entry.file_name()) {
            remove(&entry.path());
        }
    }
    for name in names {
        if name == ".git" {
            continue;
        }
        sync_entry(&src.join(&name), &dest.join(&name))?;
    }
    Ok(())
}

#[cfg(unix)]
fn sync_entry(src: &Path, dest: &Path) -> std::io::Result<()> {
    let Ok(source) = std::fs::symlink_metadata(src) else { return Ok(()) };
    let target = std::fs::symlink_metadata(dest).ok();
    if source.is_dir() {
        if !target.is_some_and(|target| target.is_dir()) {
            remove(dest);
            std::fs::create_dir_all(dest)?;
        }
        return sync_tree(src, dest);
    }
    if source.file_type().is_symlink() {
        remove(dest);
        let _ = std::os::unix::fs::symlink(std::fs::read_link(src)?, dest);
        return Ok(());
    }
    if source.is_file() {
        // Replace rather than write through: the destination could be a link
        // that would otherwise mutate a host file outside the worktree.
        remove(dest);
        std::fs::copy(src, dest)?;
        set_mode(dest, mode_of(&source));
    }
    Ok(())
}

/* ------------------------------------------------------------------ */
/* Run                                                                 */
/* ------------------------------------------------------------------ */

fn replace_all(value: &str, from: &str, to: &str) -> String {
    if from.is_empty() || from == "/" {
        return value.to_owned();
    }
    value.replace(from, to)
}

fn translate_path(value: &str, worktree: &Path, git_dir: &Path) -> String {
    let mut next = replace_all(value, &git_dir.display().to_string(), &format!("{SANDBOX_WORKDIR}/.git"));
    next = replace_all(&next, &worktree.display().to_string(), SANDBOX_WORKDIR);
    if let Some(home) = crate::env::raw_var("HOME") {
        if next == home {
            next = SANDBOX_HOME.to_owned();
        } else if let Some(rest) = next.strip_prefix(&format!("{home}/")) {
            next = format!("{SANDBOX_HOME}/{rest}");
        }
    }
    next
}

struct SandboxEnvEntry {
    key: String,
    value: String,
    /// Read by the CLI from its own environment, never put in argv.
    from_env: bool,
}

/// The sandbox's environment, in insertion order, at most 120 entries.
#[derive(Default)]
struct SandboxEnv {
    entries: Vec<SandboxEnvEntry>,
}

impl SandboxEnv {
    fn put(&mut self, key: &str, value: Option<String>) {
        static SECRET: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)(API_KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL)").unwrap());
        let Some(value) = value.filter(|v| !v.is_empty()) else { return };
        let from_env = SECRET.is_match(key) || value.contains('\n');
        let entry = SandboxEnvEntry { key: key.to_owned(), value, from_env };
        match self.entries.iter_mut().find(|existing| existing.key == key) {
            Some(existing) => *existing = entry,
            None => self.entries.push(entry),
        }
    }
}

fn sandbox_env(worktree: &Path, env: &Env, git_dir: &Path) -> Vec<SandboxEnvEntry> {
    static INTERESTING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("(?i)(API_KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL|CONFIG|_HOME$|BASE_URL|MODEL|EFFORT|PROFILE)").unwrap());
    let mut values = SandboxEnv::default();
    values.put("HOME", Some(SANDBOX_HOME.into()));
    values.put("USER", Some("sandbox".into()));
    values.put("LOGNAME", Some("sandbox".into()));
    values.put("TMPDIR", Some("/tmp".into()));
    values.put("CI", Some(env.get("CI").cloned().unwrap_or_else(|| "1".into())));
    values.put("NO_COLOR", Some(env.get("NO_COLOR").cloned().unwrap_or_else(|| "1".into())));
    // The sandbox home is empty, so git needs an identity for in-sandbox commits.
    for (key, value) in [
        ("GIT_AUTHOR_NAME", "Autopilot"),
        ("GIT_AUTHOR_EMAIL", "agent@localhost"),
        ("GIT_COMMITTER_NAME", "Autopilot"),
        ("GIT_COMMITTER_EMAIL", "agent@localhost"),
    ] {
        values.put(key, Some(value.into()));
    }
    for key in ["LANG", "LC_ALL", "LC_CTYPE", "TZ", "TERM", "NO_COLOR", "CI"] {
        values.put(key, env.get(key).cloned());
    }
    let own = process_env();
    for (key, value) in env {
        if value.is_empty() || key.starts_with("OPENSHELL_") || matches!(key.as_str(), "HOME" | "PATH" | "TMPDIR") {
            continue;
        }
        let changed = own.get(key) != Some(value);
        if !(changed || INTERESTING.is_match(key)) {
            continue;
        }
        values.put(key, Some(translate_path(value, worktree, git_dir)));
        if values.entries.len() >= 120 {
            break;
        }
    }
    values.entries
}

fn locate_downloaded_workspace(dir: &Path) -> PathBuf {
    for name in ["workspace", "sandbox"] {
        let candidate = dir.join(name);
        if candidate.is_dir() {
            return candidate;
        }
    }
    let dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| entries.filter_map(Result::ok).filter(|entry| entry.path().is_dir()).map(|entry| entry.path()).collect())
        .unwrap_or_default();
    if dirs.len() == 1 {
        return dirs[0].clone();
    }
    dir.to_path_buf()
}

/// Run one harness command inside a fresh OpenShell sandbox, with the same
/// contract as a local run: newline-delimited stdout, a stderr tail and the
/// exit status.
#[cfg(unix)]
pub async fn run_harness_in_openshell(
    ctx: &AdapterContext,
    binary: &str,
    args: &[String],
    env: &Env,
    limits: HarnessLimits,
    handlers: StreamHandlers<'_, '_>,
) -> anyhow::Result<StreamResult> {
    if ctx.cancelled() {
        bail!("cancelled by user");
    }
    let sandbox = detect_openshell(false).await;
    if sandbox.status != HarnessStatus::Ready {
        bail!("OpenShell is enabled but not usable on this runtime: {}", sandbox.detail);
    }
    let image = sandbox_image(ctx)?;
    let name = sandbox_name(&ctx.run_id);
    let staging = tempdir("autopilot-openshell-")?;
    let upload = staging.join("workspace");
    let download = staging.join("download");
    state().active.push(name.clone());
    let git_dir = crate::git::absolute_git_dir(&ctx.worktree).await.unwrap_or_else(|_| ctx.worktree.join(".git"));

    let mut created = false;
    let outcome = async {
        let policy = policy_for(ctx).await?;
        copy_tree(&ctx.worktree, &upload, &ctx.worktree, false)?;
        prepare_sandbox_repo(&upload, &git_dir).await?;
        std::fs::create_dir_all(&download)?;
        let policy_path = staging.join("policy.yaml");
        std::fs::write(&policy_path, policy)?;
        if ctx.cancelled() {
            bail!("cancelled by user");
        }
        ctx.progress(format!("Creating OpenShell sandbox ({image})"));

        let entries = sandbox_env(&ctx.worktree, env, &git_dir);
        let secret_env: Vec<(String, String)> =
            entries.iter().filter(|entry| entry.from_env).map(|entry| (entry.key.clone(), entry.value.clone())).collect();
        // Environment is set on the sandbox, not on `exec`: putting a token in
        // argv would leak it to every local process.
        let mut create: Vec<String> = [
            "sandbox", "create", "--name", &name, "--from", &image, "--policy", &policy_path.display().to_string(), "--label",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        create.push(format!("autopilot.run={}", ctx.run_id.replace('_', "-")));
        for entry in &entries {
            if entry.from_env {
                create.extend(["--env-from".to_owned(), entry.key.clone()]);
            } else {
                create.extend(["--env".to_owned(), format!("{}={}", entry.key, entry.value)]);
            }
        }
        create.extend(
            ["--detach", "--no-keep", "--", "/bin/sh", "-c", "mkdir -p /sandbox/workspace /tmp/autopilot-home; while :; do sleep 3600; done"]
                .iter()
                .map(|s| (*s).to_owned()),
        );
        // Cleanup is attempted even when create fails halfway: deleting a name
        // that was never created is a no-op.
        created = true;
        run_cli(&create, CREATE_TIMEOUT, false, &secret_env).await?;

        ctx.progress(format!("Uploading worktree to OpenShell ({SANDBOX_WORKDIR})"));
        let upload_args: Vec<String> =
            ["sandbox", "upload", &name, &upload.display().to_string(), SANDBOX_WORKDIR, "--no-git-ignore"].iter().map(|s| (*s).to_owned()).collect();
        run_cli(&upload_args, TRANSFER_TIMEOUT, false, &[]).await?;
        if ctx.cancelled() {
            bail!("cancelled by user");
        }

        let sandbox_binary = Path::new(binary).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| binary.to_owned());
        let mut command: Vec<String> = ["sandbox", "exec", "-n", &name, "--workdir", SANDBOX_WORKDIR, "--no-login-shell", "--timeout"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        // The sandbox enforces only the total; silence is watched here.
        command.push(limits.max.as_secs().max(1).to_string());
        command.push("--".into());
        command.push(sandbox_binary.clone());
        command.extend(args.iter().map(|arg| translate_path(arg, &ctx.worktree, &git_dir)));

        ctx.progress(format!("Running {sandbox_binary} inside OpenShell (Landlock + default-deny egress)"));
        let mut exec_env = process_env();
        exec_env.extend(secret_env.iter().cloned());
        exec_env.insert("NO_COLOR".into(), "1".into());
        exec_env.insert("CI".into(), "1".into());
        let result = stream_process(&openshell_binary(), &command, &ctx.worktree, &exec_env, &ctx.cancel, limits, handlers).await?;

        let sync = async {
            ctx.progress("Downloading changes from OpenShell");
            let download_args: Vec<String> =
                ["sandbox", "download", &name, SANDBOX_WORKDIR, &download.display().to_string()].iter().map(|s| (*s).to_owned()).collect();
            run_cli(&download_args, TRANSFER_TIMEOUT, false, &[]).await?;
            let downloaded = locate_downloaded_workspace(&download);
            // The baseline `.git` proves this is the tree that was uploaded; a
            // partial transfer must not be mirrored over the host worktree.
            if !downloaded.join(".git").is_dir() {
                bail!("OpenShell download did not contain the workspace repository; refusing to mirror it back");
            }
            sync_tree(&downloaded, &ctx.worktree)?;
            ctx.progress("OpenShell changes synced back");
            Ok::<(), anyhow::Error>(())
        }
        .await;
        if let Err(err) = sync {
            let message = crate::error_text(&err);
            ctx.log(&format!("openshell: could not sync changes back: {message}"));
            if result.code == 0 {
                bail!("OpenShell run finished but its changes could not be synced back: {message}");
            }
        }
        Ok(result)
    }
    .await;

    if created {
        let deleted = run_cli(&["sandbox".into(), "delete".into(), name.clone()], DELETE_TIMEOUT, true, &[]).await;
        if deleted.map(|out| out.ok()).unwrap_or(false) {
            state().active.retain(|active| *active != name);
        } else {
            ctx.log(&format!("openshell: sandbox {name} may need manual deletion"));
        }
    } else {
        state().active.retain(|active| *active != name);
    }
    let _ = std::fs::remove_dir_all(&staging);
    outcome
}

#[cfg(not(unix))]
pub async fn run_harness_in_openshell(
    _ctx: &AdapterContext,
    _binary: &str,
    _args: &[String],
    _env: &Env,
    _limits: HarnessLimits,
    _handlers: StreamHandlers<'_, '_>,
) -> anyhow::Result<StreamResult> {
    bail!("OpenShell runs need a Unix host")
}

fn tempdir(prefix: &str) -> std::io::Result<PathBuf> {
    let mut random = [0u8; 6];
    let _ = getrandom_bytes(&mut random);
    let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let dir = std::env::temp_dir().join(format!("{prefix}{suffix}"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Delete every sandbox this process still holds, synchronously: the worker
/// is exiting, and a sandbox left behind keeps a container and its
/// credentials around indefinitely.
pub fn reap_sandboxes() {
    let names = std::mem::take(&mut state().active);
    for name in names {
        let _ = std::process::Command::new(openshell_binary())
            .args(["sandbox", "delete", &name])
            .env("NO_COLOR", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_names_are_slugged() {
        let name = sandbox_name("run_ABC 123");
        assert!(name.starts_with("autopilot-run-abc-123-"), "{name}");
    }

    #[test]
    fn paths_translate_into_the_sandbox() {
        let translated = translate_path("/w/tree/src:/w/tree/.git/x", Path::new("/w/tree"), Path::new("/w/tree/.git"));
        assert_eq!(translated, "/sandbox/workspace/src:/sandbox/workspace/.git/x");
    }

    #[test]
    fn hosts_are_checked_before_they_reach_yaml() {
        assert_eq!(yaml_host(" api.example.com "), Some("api.example.com".into()));
        assert_eq!(yaml_host("bad host: x"), None);
    }
}
