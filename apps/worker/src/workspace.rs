//! Leases with the `git` workspace transport.
//!
//! The worker does not share the control plane's disk, so it keeps its own
//! clones and scratch directories. The repository comes from its forge
//! (`lease.git.forge`); only the workstream's own commits move over the
//! control plane's smart-HTTP endpoint.
//!
//! ```text
//! repos/<repoId>.git                    bare cache, one per repository
//! worktrees/<workstreamId>/home         the workstream's worktree (stable, so sessions resume)
//! scratch/<surface>/<chatId>/<turnId>   planning, breakout and design turns
//! ```

use std::collections::HashSet;
use std::sync::Arc;
use std::path::{Path, PathBuf};

use anyhow::bail;
use autopilot_contracts::design_review::DesignHandoffReference;
use autopilot_contracts::domain::PushRefusalKind;
use autopilot_contracts::git_access::{forge_git_access_env, git_config_env, ForgeGitAccess};

use crate::forge_access::{ForgeCredential, Renewed};
use autopilot_contracts::tools::LeaseToolGrant;
use autopilot_contracts::worker::AgentToolAccess;
use autopilot_contracts::worker_protocol::{LeaseGit, LeaseGitForge, LeaseGitForgeWorkspace, LeaseGitMirror, WorkspaceDiffStat, MAX_REPORTED_CHANGED_PATHS};
use autopilot_worker_kit::command::CommandError;
use autopilot_worker_kit::git::{commit_worktree_changes, commit_worktree_changes_with, exclude_from_commits, git, git_with_env, normalize, resolve, AUTOPILOT_SCRATCH_PATTERN};
use autopilot_worker_kit::homes::remove_path;

#[derive(Clone)]
pub struct GitTransport {
    pub data_dir: PathBuf,
    /// The control plane's HTTP base, derived from the control URL.
    pub control_base: String,
}

/// `ws://host:3001/api/worker` → `http://host:3001`.
pub fn control_base_from_url(control_url: &str) -> String {
    let (scheme, rest) = control_url.split_once("://").unwrap_or(("http", control_url));
    let scheme = match scheme {
        "wss" => "https",
        "ws" => "http",
        other => other,
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/').map(|(host, path)| (host, format!("/{path}"))).unwrap_or((rest, String::new()));
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix("/api/worker").unwrap_or(path);
    format!("{scheme}://{host}{path}").trim_end_matches('/').to_owned()
}

/// A control-plane path (`/api/...`) resolved against this worker's base.
pub fn control_url(base: &str, value: &str) -> String {
    if value.starts_with('/') {
        format!("{base}{value}")
    } else {
        value.to_owned()
    }
}

/// Point a control-plane URL at the address this worker uses: tool URLs are
/// built from the control plane's own (often loopback) URL, and the path is
/// what identifies the endpoint.
pub fn rebase_control_url(base: &str, value: &str) -> String {
    let Some((_, rest)) = value.split_once("://") else { return value.to_owned() };
    let Some(slash) = rest.find('/') else { return value.to_owned() };
    let path = &rest[slash..];
    if !path.starts_with("/api/") {
        return value.to_owned();
    }
    let path = path.split('#').next().unwrap_or(path);
    format!("{base}{path}")
}

pub fn rebase_tools(base: &str, tools: Option<AgentToolAccess>) -> Option<AgentToolAccess> {
    let mut tools = tools?;
    let rebase = |value: &mut Option<String>| {
        if let Some(url) = value.as_mut().filter(|url| !url.is_empty()) {
            *url = rebase_control_url(base, url);
        }
    };
    rebase(&mut tools.open_change_url);
    rebase(&mut tools.planning_url);
    rebase(&mut tools.memory_url);
    rebase(&mut tools.approval_url);
    if !tools.image_url.is_empty() {
        tools.image_url = rebase_control_url(base, &tools.image_url);
    }
    Some(tools)
}

pub fn rebase_tool_grants(base: &str, grants: Vec<LeaseToolGrant>) -> Vec<LeaseToolGrant> {
    grants.into_iter().map(|grant| LeaseToolGrant { url: rebase_control_url(base, &grant.url), ..grant }).collect()
}

fn segment(value: &str) -> String {
    let mapped: String = value.chars().map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') { ch } else { '-' }).collect();
    let stripped = mapped.trim_start_matches('.');
    let lead = if stripped.len() != mapped.len() { format!("_{stripped}") } else { mapped.clone() };
    let cut: String = lead.chars().take(120).collect();
    if cut.is_empty() {
        "_".into()
    } else {
        cut
    }
}

/// Surfaces whose turns resume one harness session per conversation.
const SESSION_SURFACES: [&str; 2] = ["planning", "breakout"];

/// A scratch turn's working directory. PM and breakout turns share one per
/// conversation, because a harness such as Claude finds the session to resume
/// by its directory; other scratch turns get their own.
pub fn scratch_path(config: &GitTransport, surface: &str, chat_id: &str, turn_id: &str) -> PathBuf {
    let chat = config.data_dir.join("scratch").join(segment(surface)).join(segment(chat_id));
    if SESSION_SURFACES.contains(&surface) {
        chat.join("session")
    } else {
        chat.join(segment(turn_id))
    }
}

fn repo_cache_path(config: &GitTransport, repo_id: &str) -> PathBuf {
    config.data_dir.join("repos").join(format!("{}.git", segment(repo_id)))
}

fn workstream_path(config: &GitTransport, workstream_id: &str) -> PathBuf {
    config.data_dir.join("worktrees").join(segment(workstream_id))
}

fn auth_header(token: &str) -> String {
    format!("Authorization: Bearer {token}")
}

async fn is_repository(dir: &Path) -> bool {
    dir.exists() && git(dir, &["rev-parse", "--git-dir"]).await.is_ok()
}

/// Environment variables and per-command git config entries for one git client.
type GitParts = (Vec<(String, String)>, Vec<(String, String)>);

/// Environment a git command needs for a forge credential, and never an
/// interactive prompt. The credential values live only in the child's
/// environment; the config entries travel through `GIT_CONFIG_*`.
fn git_access_parts(access: Option<&ForgeGitAccess>) -> GitParts {
    let mut env = vec![("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())];
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        env.push(("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into()));
    }
    match access {
        Some(access) => {
            env.extend(access.env.iter().map(|(name, value)| (name.clone(), value.clone())));
            (env, access.config.clone())
        }
        None => (env, Vec::new()),
    }
}

/// The same for the control plane's lease token: URL-scoped, so a harness that
/// fetches another remote does not send it there.
fn control_plane_parts(config: &GitTransport, mirror: &LeaseGitMirror) -> GitParts {
    let mut env = vec![("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())];
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        env.push(("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into()));
    }
    let entries = vec![(
        format!("http.{}.extraHeader", config.control_base.trim_end_matches('/')),
        auth_header(&mirror.token),
    )];
    (env, entries)
}

/// Add the git config entries to an environment as `GIT_CONFIG_*`, after the
/// configuration the process already carries.
pub fn expanded_git_env(env: &[(String, String)], config: &[(String, String)]) -> Vec<(String, String)> {
    if config.is_empty() {
        return env.to_vec();
    }
    let mut base: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    base.extend(env.iter().cloned());
    let mut out = env.to_vec();
    out.extend(git_config_env(config, base.iter().map(|(key, value)| (key.as_str(), value.as_str()))));
    out
}

/// Environment for a fetch from the forge: its credential, and never an interactive prompt.
fn forge_fetch_env(access: Option<&ForgeGitAccess>) -> Vec<(String, String)> {
    let mut env = vec![("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())];
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        env.push(("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into()));
    }
    if let Some(access) = access {
        let own: Vec<(String, String)> = std::env::vars().collect();
        env.extend(forge_git_access_env(access, own.iter().map(|(k, v)| (k.as_str(), v.as_str()))));
    }
    env
}

/// Whether git's output says the forge refused the credential, as opposed to
/// the branch, the hook or the network.
fn is_auth_failure(err: &CommandError) -> bool {
    !refusal_lines(err).is_empty()
}

/// The lines in which the forge refused the credential. They are not always
/// git's last ones: a refusal can be followed by git's own summary.
fn refusal_lines(err: &CommandError) -> Vec<&str> {
    const SAID: [&str; 8] = [
        "authentication failed",
        "invalid username or token",
        "invalid username or password",
        "could not read username",
        "could not read password",
        "http basic: access denied",
        "returned error: 401",
        "returned error: 403",
    ];
    let refused = |line: &&str| {
        let line = line.to_lowercase();
        SAID.iter().any(|said| line.contains(said))
    };
    err.output.stderr.split(['\r', '\n']).map(str::trim).filter(|line| !line.is_empty()).filter(refused).collect()
}

/// A failed forge command in git's words: the refusal when there was one.
fn forge_failure_detail(err: &CommandError) -> String {
    let refusal = refusal_lines(err);
    if refusal.is_empty() {
        git_failure(err)
    } else {
        refusal.join(" ")
    }
}

/// A forge command that failed: git's words, and what became of the credential.
struct ForgeFailure {
    detail: String,
    /// Set when the forge refused the credential: why a fresh one did not help.
    credential: Option<String>,
}

impl std::fmt::Display for ForgeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.credential.as_deref() {
            Some(note) => write!(f, "{}. {note}", self.detail.trim_end_matches('.')),
            None => f.write_str(&self.detail),
        }
    }
}

/// Why the forge refused a push, in git's words.
fn push_refusal(failure: &ForgeFailure) -> PushRefusalKind {
    const RULES: [&str; 4] = ["protected branch", "pre-receive hook declined", "rule violation", "push declined"];
    let said = failure.detail.to_lowercase();
    if said.contains("stale info") {
        PushRefusalKind::BranchMoved
    } else if said.contains("create or update workflow") {
        PushRefusalKind::WorkflowScope
    } else if RULES.iter().any(|rule| said.contains(rule)) {
        PushRefusalKind::Rule
    } else if failure.credential.is_some() {
        PushRefusalKind::Credential
    } else {
        PushRefusalKind::Other
    }
}

/// Whether pushing the same commits again, with nothing else changed, can succeed.
pub fn push_retryable(kind: PushRefusalKind) -> bool {
    matches!(kind, PushRefusalKind::BranchMoved | PushRefusalKind::Other)
}

fn push_advice(kind: PushRefusalKind) -> &'static str {
    match kind {
        PushRefusalKind::BranchMoved => " The branch moved on the forge while this run worked, so its commits were not pushed over it.",
        PushRefusalKind::WorkflowScope => {
            " The forge credential may not change GitHub Actions workflows (`.github/workflows/`): reconnect GitHub with the `workflow` scope, or give the token that permission."
        }
        PushRefusalKind::Rule => " A rule on the forge refused the branch: a protected branch, a hook or a repository rule.",
        PushRefusalKind::Credential | PushRefusalKind::Other => "",
    }
}

/// A push the forge refused, and why.
#[derive(Debug)]
pub struct PushRefused {
    pub kind: PushRefusalKind,
    message: String,
}

impl std::fmt::Display for PushRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PushRefused {}

/// A download to report: what it is called, and where its progress goes.
type Download<'a> = (&'a str, &'a (dyn Fn(&str) + Sync));

/// Run a git command against the forge with a credential that is valid now.
/// When the forge refuses it, the control plane is asked for a fresh one and
/// the command runs once more. `progress` names a download to report.
async fn forge_git(
    cwd: &Path,
    credential: &ForgeCredential,
    progress: Option<Download<'_>>,
    args: &[String],
) -> Result<String, ForgeFailure> {
    let run = |access: Option<ForgeGitAccess>| async move {
        let env = forge_fetch_env(access.as_ref());
        match progress {
            Some((what, on_progress)) => fetch_with_progress(cwd, &env, what, on_progress, args).await,
            None => git_with_env(cwd, &env, args).await,
        }
    };
    let err = match run(credential.current().await).await {
        Ok(output) => return Ok(output),
        Err(err) => err,
    };
    let detail = forge_failure_detail(&err);
    if !is_auth_failure(&err) {
        return Err(ForgeFailure { detail, credential: None });
    }
    match credential.renew().await {
        Renewed::Fresh(fresh) => run(Some(fresh)).await.map_err(|again| ForgeFailure {
            detail: forge_failure_detail(&again),
            credential: is_auth_failure(&again).then(|| "The forge refused a fresh credential from the control plane as well: reconnect the forge with an account that can push to the repository.".to_owned()),
        }),
        Renewed::Unsupported => Err(ForgeFailure { detail, credential: Some("The forge refused the credential this run was given, and this control plane cannot issue a fresh one.".into()) }),
        Renewed::Refused(reason) => {
            Err(ForgeFailure { detail, credential: Some(format!("The forge refused the credential this run was given, and the control plane did not issue a fresh one: {reason}")) })
        }
    }
}

/// One run at a time per repository cache: runs of the same repository that
/// start together would otherwise each download the same base into it; the
/// one that waits finds it fetched. The key is the cache's real path, as git
/// reports a worktree's common directory by it.
async fn repo_lock(repo: &Path) -> tokio::sync::OwnedMutexGuard<()> {
    repo_lock_with(repo, &|| {}).await
}

async fn repo_lock_with(repo: &Path, on_wait: &(dyn Fn() + Sync)) -> tokio::sync::OwnedMutexGuard<()> {
    static LOCKS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> =
        std::sync::LazyLock::new(Default::default);
    let parent = repo.parent().map(Path::to_path_buf).unwrap_or_default();
    let _ = tokio::fs::create_dir_all(&parent).await;
    let real = std::fs::canonicalize(&parent).unwrap_or(parent).join(repo.file_name().unwrap_or_default());
    let lock = LOCKS.lock().unwrap_or_else(|p| p.into_inner()).entry(real).or_default().clone();
    match lock.clone().try_lock_owned() {
        Ok(guard) => guard,
        Err(_) => {
            on_wait();
            lock.lock_owned().await
        }
    }
}

/// Where this runtime keeps a workstream's checkout.
pub fn workstream_home(config: &GitTransport, workstream_id: &str) -> PathBuf {
    workstream_path(config, workstream_id).join("home")
}

/// A fetch that can take minutes: git's progress goes to `on_progress` in
/// words, naming the download `what`.
async fn fetch_with_progress(repo: &Path, env: &[(String, String)], what: &str, on_progress: &(dyn Fn(&str) + Sync), args: &[String]) -> Result<String, CommandError> {
    let mut reporter = crate::git_progress::ProgressReporter::new(what, on_progress);
    let mut feed = |chunk: &str| reporter.feed(chunk);
    autopilot_worker_kit::git::git_streaming(repo, env, &mut feed, args).await
}

/// A workstream checked out for a lease.
pub struct PreparedGitWorktree {
    pub path: PathBuf,
    /// The repository cache the worktree belongs to.
    pub repo: PathBuf,
    /// Forge lease: the branch's head on the forge when it was fetched, which
    /// the push must still find there; `None` when the forge had no such branch.
    pub forge_head: Option<String>,
    /// Where the fetched base branch is in the cache.
    pub base_ref: String,
    /// Commits an earlier run left only on this computer, which this turn builds on.
    pub unpushed: usize,
    /// The ref that records the last head the remote took from this workstream.
    settled_ref: String,
    /// The exact base commit this run started from.
    pub base_sha: String,
    /// How many refs `git ls-remote` listed with the run's credential.
    pub fetched_refs: Option<usize>,
    /// Environment applied to the harness's git commands (no config file).
    pub git_env: Vec<(String, String)>,
    /// `GIT_CONFIG_*` entries that go with `git_env`.
    pub git_config: Vec<(String, String)>,
}

/// A shared checkout checked for this run: the base commit it starts from and
/// the git access its harness will get.
pub struct PreparedSharedCheckout {
    pub base_ref: String,
    pub base_sha: String,
    pub fetched_refs: Option<usize>,
    pub git_env: Vec<(String, String)>,
    pub git_config: Vec<(String, String)>,
}

/// Verify a checkout the worker shares with the control plane: read the base
/// the control plane freshly fetched and prove the delivered credential can
/// list the repository's refs. A refusal fails before the harness runs.
pub async fn prepare_shared_checkout(
    worktree: &Path,
    base_branch: &str,
    forge: Option<&LeaseGitForge>,
    credential: &ForgeCredential,
) -> anyhow::Result<PreparedSharedCheckout> {
    let remote_ref = format!("refs/remotes/origin/{base_branch}");
    let base_ref = match git(worktree, &["rev-parse", "--verify", &format!("{remote_ref}^{{commit}}")]).await {
        Ok(_) => remote_ref,
        Err(_) => format!("refs/heads/{base_branch}"),
    };
    let base_sha = git(worktree, &["rev-parse", &format!("{base_ref}^{{commit}}")])
        .await
        .map_err(|err| anyhow::anyhow!("Could not read {base_ref} in {}: {}", worktree.display(), git_failure(&err)))?;
    let access = credential.current().await;
    let (git_env, git_config) = git_access_parts(access.as_ref());
    // Only prove access when a credential was actually delivered. Without one,
    // the checkout may still be public or carry the machine's own git setup;
    // the control plane's fetch already proved the base is readable.
    let listed = match (forge, access.as_ref()) {
        (Some(forge), Some(_)) => {
            let env = expanded_git_env(&git_env, &git_config);
            git_with_env(worktree, &env, &["ls-remote", "--heads", &forge.url, &format!("refs/heads/{base_branch}")])
                .await
                .map_err(|err| {
                    anyhow::anyhow!(
                        "Could not list refs on {}: {}. The forge refused this run's credential; reconnect it before starting work.",
                        forge.url,
                        git_failure(&err)
                    )
                })?
        }
        _ => String::new(),
    };
    let fetched_refs = (forge.is_some() && access.is_some()).then(|| listed.lines().filter(|line| !line.trim().is_empty()).count());
    Ok(PreparedSharedCheckout { base_ref, base_sha, fetched_refs, git_env, git_config })
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(12)]
}

/// The last lines git wrote before failing; its first lines are progress.
fn git_failure(err: &CommandError) -> String {
    let detail = if err.output.stderr.trim().is_empty() { err.to_string() } else { err.output.stderr.clone() };
    let lines: Vec<&str> = detail.trim().split(['\r', '\n']).filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(2)..].join(" ")
}

async fn ensure_repo_cache(repo: &Path, origin_url: &str, origin_refspec: &str) -> anyhow::Result<()> {
    if !is_repository(repo).await {
        remove_path(repo).await;
        tokio::fs::create_dir_all(repo).await?;
        git(repo, &["init", "--quiet", "--bare"]).await?;
    }
    git(repo, &["config", "--replace-all", "remote.origin.url", origin_url]).await?;
    git(repo, &["config", "--replace-all", "remote.origin.fetch", origin_refspec]).await?;
    // Harness sandboxes may write objects and refs but not the repository root.
    git(repo, &["config", "gc.auto", "0"]).await?;
    git(repo, &["config", "core.repositoryformatversion", "1"]).await?;
    git(repo, &["config", "extensions.worktreeConfig", "true"]).await?;
    // With per-worktree config, `core.bare` must live in config.worktree.
    let worktree_config = repo.join("config.worktree").display().to_string();
    git(repo, &["config", "--file", &worktree_config, "core.bare", "true"]).await?;
    let shared_config = repo.join("config").display().to_string();
    let _ = git(repo, &["config", "--file", &shared_config, "--unset-all", "core.bare"]).await;
    exclude_from_commits(repo, &[AUTOPILOT_SCRATCH_PATTERN.to_owned()]).await
}

/// Copy what a checkout of the same repository on this computer already has
/// into the cache, so the forge fetch that follows only downloads the rest.
///
/// Only a cache that lacks the base is seeded. The checkout is a hint: it is
/// never pushed to, its refs never become the base or the branch, and one
/// that is missing or unusable is reported and skipped. Returns whether refs
/// were fetched, for [`drop_seed_refs`].
async fn seed_from_local_checkout(repo: &Path, seed: Option<&str>, base_branch: &str, on_progress: &(dyn Fn(&str) + Sync)) -> bool {
    let Some(seed) = seed.filter(|seed| !seed.trim().is_empty()) else { return false };
    if git(repo, &["rev-parse", "-q", "--verify", &format!("refs/remotes/origin/{base_branch}^{{commit}}")]).await.is_ok() {
        return false;
    }
    let skipped = |reason: &str| on_progress(&format!("Could not start from the checkout at {seed} ({reason}); downloading the whole repository instead"));
    let path = Path::new(seed);
    if !path.is_absolute() || !path.is_dir() {
        skipped("it is not there any more");
        return false;
    }
    if !is_repository(path).await {
        skipped("it is not a git repository");
        return false;
    }
    on_progress(&format!("Copying what the checkout at {seed} already has, so less is downloaded"));
    match git_with_env(repo, &[("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())], &["fetch", "--quiet", "--no-tags", seed, "+refs/heads/*:refs/seed/*"]).await {
        Ok(_) => true,
        Err(err) => {
            skipped(&git_failure(&err));
            true
        }
    }
}

/// Drop the refs a seed left: its objects stay for the fetch that just used
/// them, but a local-only branch of someone's checkout must not stay a ref here.
async fn drop_seed_refs(repo: &Path) {
    let Ok(refs) = git(repo, &["for-each-ref", "--format=delete %(refname)", "refs/seed"]).await else { return };
    if refs.is_empty() {
        return;
    }
    let stdin = format!("{refs}\n");
    let options = autopilot_worker_kit::command::CommandOptions { cwd: Some(repo), stdin: Some(stdin.as_bytes()), ..Default::default() };
    let _ = autopilot_worker_kit::command::run("git", &["update-ref", "--stdin"], options).await;
}

/// Fetch a mirror lease and return the commit its worktree starts at.
///
/// The base branch (and nearly every object) comes from the forge; the
/// control plane serves only the workstream's own commits. When the forge
/// cannot be reached the base comes from the control plane's mirror, and
/// `on_forge_fallback` is told why. The base lands as
/// `refs/remotes/origin/<base>` and the remote maps only that namespace, so
/// an agent's own `git fetch origin <base>` cannot replace it with an older one.
async fn fetch_from_control_plane(
    config: &GitTransport,
    repo: &Path,
    lease: &LeaseGitMirror,
    base_branch: &str,
    credential: &ForgeCredential,
    on_forge_fallback: &(dyn Fn(&str) + Sync),
    on_progress: &(dyn Fn(&str) + Sync),
) -> anyhow::Result<String> {
    let wants_base = !base_branch.is_empty() && base_branch != lease.branch;
    let mut base_from_forge = false;
    if let (Some(forge), true) = (lease.forge.as_ref(), wants_base) {
        let refspec = format!("+refs/heads/{base_branch}:refs/remotes/origin/{base_branch}");
        let args = ["fetch", "--progress", "--no-tags", &forge.url, &refspec].map(str::to_owned);
        match forge_git(repo, credential, Some((&crate::git_progress::remote_label(&forge.url), on_progress)), &args).await {
            Ok(_) => base_from_forge = true,
            Err(err) => {
                // A refused credential is not a network blip: falling back to
                // the mirror would hide that the run cannot reach its forge.
                if err.credential.is_some() {
                    bail!("Could not fetch the base from {}: {err}. The forge refused this run's credential; reconnect it before retrying.", forge.url);
                }
                on_forge_fallback(&err.to_string());
            }
        }
    }
    let mut refspecs = vec![format!("+refs/heads/{}:refs/remotes/origin/{}", lease.branch, lease.branch)];
    if let (false, Some(base_ref), true) = (base_from_forge, lease.base_ref.as_ref(), wants_base) {
        refspecs.push(format!("+{base_ref}:refs/remotes/origin/{base_branch}"));
    }
    let (parts_env, parts_config) = control_plane_parts(config, lease);
    let env = expanded_git_env(&parts_env, &parts_config);
    let mut fetch: Vec<String> = ["fetch", "--progress", "--no-tags", "origin"].map(str::to_owned).to_vec();
    fetch.extend(refspecs);
    // The lease token is in the environment, never in these arguments or a
    // config file, so an error can name the command without exposing it.
    fetch_with_progress(repo, &env, "the workstream from the control plane", on_progress, &fetch).await?;
    git(repo, &["cat-file", "-e", &format!("{}^{{commit}}", lease.head_sha)]).await?;
    Ok(lease.head_sha.clone())
}

/// What a forge lease fetched: where the worktree starts, what the forge's
/// branch is at, and how many of the two refs the forge listed.
struct ForgeFetch {
    start: String,
    forge_head: Option<String>,
    listed: usize,
}

/// Fetch a forge lease's base and branch from the forge, and return where the
/// worktree starts and what the forge's branch is at.
///
/// One `ls-remote` of the two refs says what the forge has; only a ref the
/// cache does not already hold at that commit is fetched, so the next turn on
/// a workstream whose base and branch did not move asks the forge once and
/// downloads nothing.
///
/// A branch the forge does not have starts from the base. One it has must be
/// the commit the control plane expects or a descendant of it: anything else
/// was rewritten elsewhere, and building on it would silently drop the
/// workstream's history, so the run fails instead. Nothing falls back to the
/// control plane, which has no copy of the repository.
async fn fetch_from_forge(
    repo: &Path,
    lease: &LeaseGitForgeWorkspace,
    credential: &ForgeCredential,
    on_progress: &(dyn Fn(&str) + Sync),
) -> anyhow::Result<ForgeFetch> {
    let url = &lease.forge.url;
    let base = format!("refs/remotes/origin/{}", lease.base_branch);
    let branch = format!("refs/remotes/origin/{}", lease.branch);
    let (base_head, branch_head) = (format!("refs/heads/{}", lease.base_branch), format!("refs/heads/{}", lease.branch));
    let args = ["ls-remote", "--heads", url.as_str(), &base_head, &branch_head].map(str::to_owned);
    let listing = forge_git(repo, credential, None, &args).await.map_err(|err| anyhow::anyhow!("Could not list refs on {url}: {err}"))?;
    let heads = listed_heads(&listing);
    let on_forge = |name: &str| heads.iter().find(|(_, head)| head == name).map(|(sha, _)| sha.clone());
    let remote_base = on_forge(&base_head);
    if remote_base.is_none() {
        ensure_base_branch(repo, lease, credential, on_progress).await?;
    }
    let remote_branch = on_forge(&branch_head);
    if remote_branch.is_none() {
        if let Some(expected) = lease.expected_head.as_deref() {
            bail!(
                "{url} has no branch {}, but this workstream's last run left it at {}. It was deleted on the forge: restore it, or start the ticket again as a new workstream.",
                lease.branch,
                short(expected)
            );
        }
        let _ = git(repo, &["update-ref", "-d", &branch]).await;
    }

    // Fetch only what the cache does not already have where the forge has it.
    let mut wanted: Vec<(&str, &str)> = Vec::new();
    if !holds(repo, &base, remote_base.as_deref()).await {
        wanted.push((&lease.base_branch, &base));
    }
    if remote_branch.is_some() && branch != base && !holds(repo, &branch, remote_branch.as_deref()).await {
        wanted.push((&lease.branch, &branch));
    }
    if !wanted.is_empty() {
        let mut args: Vec<String> = ["fetch", "--progress", "--no-tags", url.as_str()].map(str::to_owned).to_vec();
        args.extend(wanted.iter().map(|(from, to)| format!("+refs/heads/{from}:{to}")));
        let names = wanted.iter().map(|(from, _)| *from).collect::<Vec<_>>().join(" and ");
        let label = crate::git_progress::remote_label(url);
        forge_git(repo, credential, Some((&label, on_progress)), &args).await.map_err(|err| anyhow::anyhow!("Could not fetch {names} from {url}: {err}"))?;
    }
    let listed = heads.len();
    if remote_branch.is_none() {
        return Ok(ForgeFetch { start: git(repo, &["rev-parse", &format!("{base}^{{commit}}")]).await?, forge_head: None, listed });
    }
    let forge_head = git(repo, &["rev-parse", &format!("{branch}^{{commit}}")]).await?;
    if let Some(expected) = lease.expected_head.as_deref().filter(|expected| *expected != forge_head) {
        if !is_ancestor(repo, expected, &forge_head).await {
            bail!(
                "{} on {url} is at {}, which does not contain {}, the commit this workstream's last run left there. The branch was rewritten outside Autopilot, so this run will not build on it: restore it, or start the ticket again as a new workstream.",
                lease.branch,
                short(&forge_head),
                short(expected)
            );
        }
    }
    Ok(ForgeFetch { start: forge_head.clone(), forge_head: Some(forge_head), listed })
}

/// The `(sha, ref)` pairs of an `ls-remote` listing.
fn listed_heads(listing: &str) -> Vec<(String, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            Some((parts.next()?.to_owned(), parts.next()?.to_owned()))
        })
        .collect()
}

/// Whether the cache already holds `remote`, the commit the forge listed, as
/// its `local` ref. A commit the cache has under another name (the last turn
/// pushed it by URL, so no remote-tracking ref moved) only needs the ref moved.
async fn holds(repo: &Path, local: &str, remote: Option<&str>) -> bool {
    let Some(remote) = remote else { return false };
    if git(repo, &["rev-parse", "-q", "--verify", &format!("{local}^{{commit}}")]).await.is_ok_and(|sha| sha == remote) {
        return true;
    }
    git(repo, &["cat-file", "-e", &format!("{remote}^{{commit}}")]).await.is_ok() && git(repo, &["update-ref", local, remote]).await.is_ok()
}

/// Make sure the forge has the base branch a run starts from.
///
/// A repository with no commits has no base to fetch: the base branch is
/// created with an empty-tree `Initial commit`, pushed with this run's own
/// credential, so the run then continues exactly as on any repository and its
/// work is pushed to its branch as usual. A repository that has commits but
/// not the configured base fails here, before the harness starts, naming the
/// next step.
async fn ensure_base_branch(
    repo: &Path,
    lease: &LeaseGitForgeWorkspace,
    credential: &ForgeCredential,
    on_progress: &(dyn Fn(&str) + Sync),
) -> anyhow::Result<()> {
    let url = &lease.forge.url;
    let base = &lease.base_branch;
    let heads = forge_git(repo, credential, None, &["ls-remote", "--heads", url.as_str()].map(str::to_owned))
        .await
        .map_err(|err| anyhow::anyhow!("Could not list the branches of {url}: {err}"))?;
    let names: Vec<&str> = heads.lines().filter_map(|line| line.split_whitespace().nth(1)).collect();
    let name = crate::git_progress::remote_label(url);
    if names.contains(&format!("refs/heads/{base}").as_str()) {
        return Ok(());
    }
    if !names.is_empty() {
        bail!("{name} has no branch {base}, which this project uses as its base, so the run did not start. Create {base} on the forge, or change the project's base branch to one of its branches.");
    }
    on_progress(&format!("{name} has no commits yet; creating {base} with an initial commit"));
    let tree = git(repo, &["hash-object", "-w", "-t", "tree", "/dev/null"]).await?;
    let identity = ["-c", "user.name=Autopilot", "-c", "user.email=autopilot@localhost"];
    let mut args = identity.to_vec();
    args.extend(["commit-tree", &tree, "-m", "Initial commit"]);
    let commit = git(repo, &args).await?;
    let target = format!("{commit}:refs/heads/{base}");
    forge_git(repo, credential, None, &["push", "--quiet", url.as_str(), &target].map(str::to_owned)).await.map_err(|err| {
        let kind = push_refusal(&err);
        anyhow::Error::from(PushRefused { kind, message: format!("Could not create {base} in the empty repository {url}: {}.{}", err.to_string().trim_end_matches('.'), push_advice(kind)) })
    })?;
    Ok(())
}

async fn is_ancestor(cwd: &Path, ancestor: &str, descendant: &str) -> bool {
    git(cwd, &["merge-base", "--is-ancestor", ancestor, descendant]).await.is_ok()
}

/// Whether `head` continues what the remote has: its branch when it has one
/// (`start`), otherwise any commit of the base, which may have moved on since
/// the branch left it.
async fn builds_on(cwd: &Path, head: &str, start: &str, remote_has_branch: bool) -> bool {
    if remote_has_branch {
        is_ancestor(cwd, start, head).await
    } else {
        git(cwd, &["merge-base", head, start]).await.is_ok()
    }
}

fn settled_ref(workstream_id: &str) -> String {
    format!("refs/autopilot/settled/{}", segment(workstream_id))
}

pub fn plural(count: usize) -> String {
    format!("{count} commit{}", if count == 1 { "" } else { "s" })
}

/// What a run says when it starts on commits an earlier run could not push.
fn unpushed_work_line(count: usize) -> String {
    format!("This checkout holds {} from an earlier run that never reached the remote. This run continues from that work and pushes it when it ends.", plural(count))
}

/// What a run says when uncommitted changes in its checkout could not be kept
/// (for example a half-resolved merge) and are dropped.
fn discarded_changes_line(count: usize) -> String {
    format!(
        "This checkout held {count} uncommitted change{} that could not be kept: the branch has moved on from it, or a merge was half done. They were discarded.",
        if count == 1 { "" } else { "s" }
    )
}

/// Where a turn starts when an earlier run left commits only on this
/// computer (its push failed, or the run died before it): on those commits,
/// so this turn's push carries them. Commits that do not continue what the
/// remote has are never dropped either: they stay reachable under a
/// `refs/autopilot/unpushed/` ref. Returns the start and how many commits were kept.
#[allow(clippy::too_many_arguments)]
async fn keep_unpushed_commits(
    repo: &Path,
    worktree: Option<&Path>,
    workstream_id: &str,
    branch: &str,
    start: String,
    base_ref: &str,
    remote_has_branch: bool,
    on_progress: &(dyn Fn(&str) + Sync),
) -> (String, usize) {
    let resolve = |name: String| async move { git(repo, &["rev-parse", "-q", "--verify", &format!("{name}^{{commit}}")]).await.ok().filter(|sha| !sha.is_empty()) };
    let mut candidates: Vec<String> = Vec::new();
    if let Some(worktree) = worktree {
        candidates.extend(git(worktree, &["rev-parse", "-q", "--verify", "HEAD^{commit}"]).await.ok().filter(|sha| !sha.is_empty()));
    }
    candidates.extend(resolve(format!("refs/heads/{branch}")).await);
    candidates.dedup();
    // What the remote already has or was already offered: nothing reachable from these is unpushed.
    let mut known = vec![start.clone()];
    known.extend(resolve(base_ref.to_owned()).await);
    known.extend(resolve(settled_ref(workstream_id)).await);

    let mut kept: Option<(String, usize)> = None;
    let mut aside: Vec<(String, usize)> = Vec::new();
    for candidate in candidates {
        let mut args = vec!["rev-list".to_owned(), "--count".to_owned(), candidate.clone(), "--not".to_owned()];
        args.extend(known.iter().cloned());
        // A count git cannot give is treated as work to keep.
        let count = git(repo, &args).await.ok().and_then(|count| count.parse::<usize>().ok()).unwrap_or(1);
        if count == 0 {
            continue;
        }
        if kept.is_none() && builds_on(repo, &candidate, &start, remote_has_branch).await {
            kept = Some((candidate, count));
        } else {
            aside.push((candidate, count));
        }
    }
    let new_start = kept.as_ref().map(|(head, _)| head.clone()).unwrap_or(start);
    for (head, count) in aside {
        if is_ancestor(repo, &head, &new_start).await {
            continue;
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|at| at.as_secs()).unwrap_or_default();
        let backup = format!("refs/autopilot/unpushed/{}/{stamp}-{}", segment(workstream_id), short(&head));
        if git(repo, &["update-ref", &backup, &head]).await.is_ok() {
            on_progress(&format!(
                "This computer holds {} from an earlier run that never reached the remote and that do not continue {branch} as it is there now. Nothing was discarded: that work is kept on this computer under {backup}.",
                plural(count)
            ));
        }
    }
    match kept {
        Some((_, count)) => {
            on_progress(&unpushed_work_line(count));
            (new_start, count)
        }
        None => (new_start, 0),
    }
}

fn lease_keep(lease: &LeaseGit) -> Option<&str> {
    match lease {
        LeaseGit::Forge(forge) => forge.keep.as_deref(),
        LeaseGit::Mirror(mirror) => mirror.keep.as_deref(),
    }
}

/// The lease's forge remote, whichever mode it is in.
pub fn lease_forge(lease: &LeaseGit) -> Option<&LeaseGitForge> {
    match lease {
        LeaseGit::Forge(forge) => Some(&forge.forge),
        LeaseGit::Mirror(mirror) => mirror.forge.as_ref(),
    }
}

/// Fetch the workstream and put its worktree on the branch, at the commit the
/// lease starts from, clean. `commit_limit_override` is the lease's approval
/// to commit past the file limit, which the kept leftovers may need.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_git_worktree(
    config: &GitTransport,
    workstream_id: &str,
    lease: &LeaseGit,
    base_branch: &str,
    commit_limit_override: Option<&str>,
    credential: &ForgeCredential,
    on_forge_fallback: &(dyn Fn(&str) + Sync),
    on_progress: &(dyn Fn(&str) + Sync),
) -> anyhow::Result<PreparedGitWorktree> {
    let (repo_id, branch) = match lease {
        LeaseGit::Forge(forge) => (&forge.repo_id, &forge.branch),
        LeaseGit::Mirror(mirror) => (&mirror.repo_id, &mirror.branch),
    };
    let repo = repo_cache_path(config, repo_id);
    let worktree = workstream_home(config, workstream_id);
    let waiting = || {
        let what = lease_forge(lease).map(|forge| crate::git_progress::remote_label(&forge.url)).unwrap_or_else(|| "the same repository".into());
        on_progress(&format!("Waiting for another run's download of {what} to finish"));
    };
    let guard = repo_lock_with(&repo, &waiting).await;
    let (fetched, seeded, base_ref) = match lease {
        LeaseGit::Forge(forge) => {
            // Mapped as a normal clone maps it, so an agent's own `git fetch origin <base>` reads the forge.
            ensure_repo_cache(&repo, &forge.forge.url, "+refs/heads/*:refs/remotes/origin/*").await?;
            let seeded = seed_from_local_checkout(&repo, forge.local_seed.as_deref(), &forge.base_branch, on_progress).await;
            let fetched = fetch_from_forge(&repo, forge, credential, on_progress).await.map(|f| (f.start, f.forge_head, Some(f.listed)));
            (fetched, seeded, format!("refs/remotes/origin/{}", forge.base_branch))
        }
        LeaseGit::Mirror(mirror) => {
            ensure_repo_cache(&repo, &control_url(&config.control_base, &mirror.url), "+refs/remotes/origin/*:refs/remotes/origin/*").await?;
            // Only the forge's base fetch gains from a seed; the control plane serves the workstream's own commits.
            let from_forge = mirror.forge.is_some() && !base_branch.is_empty() && base_branch != mirror.branch;
            let seeded = from_forge && seed_from_local_checkout(&repo, mirror.local_seed.as_deref(), base_branch, on_progress).await;
            let fetched = fetch_from_control_plane(config, &repo, mirror, base_branch, credential, on_forge_fallback, on_progress).await;
            (fetched.map(|start| (start, None, None)), seeded, format!("refs/remotes/origin/{base_branch}"))
        }
    };
    if seeded {
        drop_seed_refs(&repo).await;
    }
    let (mut start, forge_head, forge_listed) = fetched?;
    let remote_has_branch = forge_head.is_some() || matches!(lease, LeaseGit::Mirror(_));

    // The run starts from this exact base, fetched before the harness runs.
    let base_sha = git(&repo, &["rev-parse", &format!("{base_ref}^{{commit}}")]).await?;
    let (git_env, git_config) = match lease {
        LeaseGit::Forge(_) => {
            let access = credential.current().await;
            git_access_parts(access.as_ref())
        }
        LeaseGit::Mirror(mirror) => control_plane_parts(config, mirror),
    };
    // A forge lease already listed its base and branch; a mirror lists what the control plane serves.
    let (label, fetched_refs) = match lease {
        LeaseGit::Forge(forge) => (crate::git_progress::remote_label(&forge.forge.url), forge_listed.unwrap_or_default()),
        LeaseGit::Mirror(mirror) => {
            let url = control_url(&config.control_base, &mirror.url);
            let credential_env = expanded_git_env(&git_env, &git_config);
            let listed = git_with_env(&repo, &credential_env, &["ls-remote", "origin"])
                .await
                .map_err(|err| anyhow::anyhow!("Could not list refs on {}: {}", url, git_failure(&err)))?;
            (crate::git_progress::remote_label(&url), listed.lines().filter(|line| !line.trim().is_empty()).count())
        }
    };
    on_progress(&format!(
        "Fetched {base_ref} at {}; git ls-remote listed {fetched_refs} refs on {label}",
        short(&base_sha)
    ));

    let worktree_str = worktree.display().to_string();
    let checked_out = is_repository(&worktree).await;
    if let (true, Some(keep)) = (checked_out, lease_keep(lease)) {
        if let Some(kept) = kept_head(&worktree, branch, &start, remote_has_branch, keep, commit_limit_override, on_progress).await {
            start = kept;
        }
    }
    if checked_out {
        // Whatever is still uncommitted now could not be kept: the reset below
        // drops it, so say so instead of discarding it silently.
        let leftovers = git(&worktree, &["status", "--porcelain"]).await.map(|out| out.lines().filter(|line| !line.trim().is_empty()).count()).unwrap_or(0);
        if leftovers > 0 {
            on_progress(&discarded_changes_line(leftovers));
        }
    }
    let (start, unpushed) =
        keep_unpushed_commits(&repo, checked_out.then_some(worktree.as_path()), workstream_id, branch, start, &base_ref, remote_has_branch, on_progress).await;
    if !checked_out {
        remove_path(&worktree).await;
        git(&repo, &["worktree", "prune"]).await?;
        if let Some(parent) = worktree.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        git(&repo, &["worktree", "add", "--quiet", "--force", "-B", branch, &worktree_str, &start]).await?;
    } else {
        git(&worktree, &["checkout", "--quiet", "--force", "-B", branch, &start]).await?;
    }
    drop(guard);
    git(&worktree, &["reset", "--quiet", "--hard", &start]).await?;
    // Ignored paths (the .autopilot scratch area) survive.
    git(&worktree, &["clean", "-fd", "--quiet"]).await?;
    // A token left in the worktree config by an older run is a secret in the
    // repository. Every credential now travels in the process environment.
    let _ = git(&worktree, &["config", "--worktree", "--unset-all", "http.extraHeader"]).await;
    Ok(PreparedGitWorktree {
        path: worktree,
        repo,
        forge_head,
        base_ref,
        unpushed,
        settled_ref: settled_ref(workstream_id),
        base_sha,
        fetched_refs: Some(fetched_refs),
        git_env,
        git_config,
    })
}

/// Where a released workstream's last checked-out commit is kept in the
/// repository cache, like the control plane's `releasedRef`.
fn released_ref(workstream_id: &str) -> String {
    format!("refs/autopilot/released/{}", segment(workstream_id))
}

/// Remove the worktrees kept for finished (merged or archived) workstreams,
/// skipping `busy` ones. The bare repository cache stays, holding each
/// worktree's HEAD under `released_ref` so it can be restored; uncommitted
/// files are not kept. Returns the workstreams removed.
pub async fn release_git_worktrees(config: &GitTransport, workstream_ids: &[String], busy: &HashSet<String>) -> Vec<String> {
    let mut released = Vec::new();
    for id in workstream_ids {
        if busy.contains(id) {
            continue;
        }
        let root = workstream_path(config, id);
        if !root.exists() {
            continue;
        }
        let home = root.join("home");
        let mut repo: Option<PathBuf> = None;
        if is_repository(&home).await {
            repo = git(&home, &["rev-parse", "--git-common-dir"]).await.ok().filter(|c| !c.is_empty()).map(|common| resolve(&home, &common));
        }
        let home_str = home.display().to_string();
        match repo.as_ref() {
            Some(repo) => {
                let _guard = repo_lock(repo).await;
                if let Ok(head) = git(&home, &["rev-parse", "--verify", "HEAD^{commit}"]).await {
                    let _ = git(repo, &["update-ref", &released_ref(id), &head]).await;
                }
                // `worktree remove` and `prune` drop only this worktree's registration.
                let _ = git(repo, &["worktree", "remove", "--force", &home_str]).await;
                remove_path(&root).await;
                let _ = git(repo, &["worktree", "prune"]).await;
            }
            None => remove_path(&root).await,
        }
        released.push(id.clone());
    }
    released
}

/// Where a retry starts after an interrupted attempt: the worktree's own
/// HEAD, after committing its leftovers under `keep`, when that builds on
/// what the remote has on the lease's branch. `None` (start from `start`) otherwise.
async fn kept_head(
    worktree: &Path,
    branch: &str,
    start: &str,
    remote_has_branch: bool,
    keep: &str,
    commit_limit_override: Option<&str>,
    on_progress: &(dyn Fn(&str) + Sync),
) -> Option<String> {
    if git(worktree, &["rev-parse", "--abbrev-ref", "HEAD"]).await.ok()? != branch {
        return None;
    }
    let head = git(worktree, &["rev-parse", "HEAD"]).await.ok()?;
    if !builds_on(worktree, &head, start, remote_has_branch).await {
        return None;
    }
    if git(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).await.is_ok_and(|m| !m.is_empty()) {
        return None;
    }
    if !git(worktree, &["ls-files", "--unmerged"]).await.ok()?.is_empty() {
        return None;
    }
    match commit_worktree_changes_with(worktree, keep, commit_limit_override).await {
        Ok(committed) => {
            if let Some(note) = committed.and_then(|committed| committed.override_note) {
                on_progress(&note);
            }
        }
        Err(err) => {
            // Said, not swallowed: the reset after this drops the leftovers.
            on_progress(&format!("{err:#}"));
            return None;
        }
    }
    git(worktree, &["rev-parse", "HEAD"]).await.ok()
}

/// What a completion push left on the branch; the `complete` message carries it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct GitPushReport {
    /// The pushed commit. For a forge lease, the branch's head on the forge; absent when the branch is not there.
    pub head_sha: Option<String>,
    pub diff_stat: Option<WorkspaceDiffStat>,
    pub changed_paths: Option<Vec<String>>,
    /// Set for a forge conflict fix; `Some(None)` when git could not tell.
    pub merges_cleanly: Option<Option<bool>>,
    /// The worktree's head when it holds commits the remote did not take.
    pub unpushed_head: Option<String>,
    /// Why the forge refused the push, when it did.
    pub refused: Option<PushRefusalKind>,
}

/// The worktree's head when it holds commits that are neither on the remote's
/// branch as this turn found it nor in the base: what exists only here.
pub async fn local_only_head(prepared: &PreparedGitWorktree, lease: &LeaseGit) -> Option<String> {
    let worktree = &prepared.path;
    let head = git(worktree, &["rev-parse", "HEAD"]).await.ok()?;
    let there = match lease {
        LeaseGit::Forge(_) => prepared.forge_head.clone(),
        LeaseGit::Mirror(mirror) => Some(mirror.head_sha.clone()),
    };
    let mut args = vec!["rev-list".to_owned(), "--count".to_owned(), head.clone(), "--not".to_owned()];
    args.extend(there);
    args.extend(git(worktree, &["rev-parse", "-q", "--verify", &format!("{}^{{commit}}", prepared.base_ref)]).await.ok());
    let count = git(worktree, &args).await.ok()?.parse::<usize>().ok()?;
    (count > 0).then_some(head)
}

/// Push the worktree's HEAD to where the lease's commits go and report it: a
/// mirror lease's own ref on the control plane, or the branch on the forge.
/// With `keep_partial`, uncommitted work is committed first.
pub async fn push_git_worktree(
    prepared: &PreparedGitWorktree,
    lease: &LeaseGit,
    keep_partial: Option<&str>,
    credential: &ForgeCredential,
    conflict_fix: bool,
) -> anyhow::Result<GitPushReport> {
    let worktree = &prepared.path;
    if let Some(subject) = keep_partial {
        let _ = commit_worktree_changes(worktree, &autopilot_contracts::js::truncate(subject, 120)).await;
    }
    let head = git(worktree, &["rev-parse", "HEAD"]).await?;
    let already_there = match lease {
        LeaseGit::Forge(_) => prepared.forge_head.as_deref(),
        LeaseGit::Mirror(mirror) => Some(mirror.head_sha.as_str()),
    };
    crate::project_files::assert_no_project_files_pushed(worktree, already_there, &prepared.base_ref).await?;
    let report = match lease {
        LeaseGit::Forge(forge) => push_to_forge(prepared, forge, &head, credential, conflict_fix).await?,
        LeaseGit::Mirror(mirror) => {
            if head != mirror.head_sha {
                let env = expanded_git_env(&prepared.git_env, &prepared.git_config);
                git_with_env(worktree, &env, &["push", "--quiet", "--force", "origin", &format!("HEAD:{}", mirror.push_ref)]).await?;
            }
            GitPushReport { head_sha: Some(head.clone()), ..Default::default() }
        }
    };
    if report.head_sha.as_deref() == Some(head.as_str()) {
        let _ = git(&prepared.repo, &["update-ref", &prepared.settled_ref, &head]).await;
        return Ok(report);
    }
    Ok(GitPushReport { unpushed_head: local_only_head(prepared, lease).await, ..report })
}

/// Push HEAD to the forge's branch and measure it against the base.
///
/// The push is leased on the head fetched at the start, so a branch that
/// moved on the forge meanwhile is refused rather than overwritten. A branch
/// with nothing on it is not created, and a conflict fix that still
/// conflicts is not pushed: the control plane fails that run on `mergesCleanly`.
async fn push_to_forge(
    prepared: &PreparedGitWorktree,
    lease: &LeaseGitForgeWorkspace,
    head: &str,
    credential: &ForgeCredential,
    conflict_fix: bool,
) -> anyhow::Result<GitPushReport> {
    let worktree = &prepared.path;
    let url = &lease.forge.url;
    let base = format!("refs/remotes/origin/{}", lease.base_branch);

    let mut merges_cleanly: Option<Option<bool>> = None;
    if conflict_fix {
        // The base may have moved while the agent worked; judge against where it is now.
        let refspec = format!("+refs/heads/{}:{base}", lease.base_branch);
        let guard = repo_lock(&prepared.repo).await;
        let _ = forge_git(worktree, credential, None, &["fetch", "--quiet", "--no-tags", url.as_str(), &refspec].map(str::to_owned)).await;
        drop(guard);
        merges_cleanly = Some(merges_into(worktree, &base, head).await);
    }

    let mut forge_head = prepared.forge_head.clone();
    let nothing_new = forge_head.is_none() && git(worktree, &["rev-list", "--count", &format!("{base}..{head}")]).await? == "0";
    let mergeable = !matches!(merges_cleanly, Some(Some(false)) | Some(None));
    if forge_head.as_deref() != Some(head) && !nothing_new && mergeable {
        let lease_flag = format!("--force-with-lease=refs/heads/{}:{}", lease.branch, forge_head.as_deref().unwrap_or_default());
        let target = format!("HEAD:refs/heads/{}", lease.branch);
        if let Err(err) = forge_git(worktree, credential, None, &["push", "--quiet", &lease_flag, url.as_str(), &target].map(str::to_owned)).await {
            let kind = push_refusal(&err);
            let message = format!("Could not push {} to {url}: {}.{}", lease.branch, err.to_string().trim_end_matches('.'), push_advice(kind));
            return Err(PushRefused { kind, message }.into());
        }
        forge_head = Some(head.to_owned());
    }

    let numstat = git(worktree, &["diff", "--numstat", "--no-renames", &format!("{base}...{head}")]).await?;
    let changes: Vec<Vec<&str>> = numstat.split('\n').filter(|l| !l.is_empty()).map(|line| line.split('\t').collect()).collect();
    let total = |column: usize| changes.iter().map(|change| change.get(column).and_then(|n| n.parse::<i64>().ok()).unwrap_or(0)).sum::<i64>();
    Ok(GitPushReport {
        head_sha: forge_head,
        diff_stat: Some(WorkspaceDiffStat { files: changes.len() as i64, additions: total(0), deletions: total(1) }),
        changed_paths: Some(
            changes.iter().map(|change| change.get(2).copied().unwrap_or_default().to_owned()).take(MAX_REPORTED_CHANGED_PATHS as usize).collect(),
        ),
        merges_cleanly,
        unpushed_head: None,
        refused: None,
    })
}

/// Whether `base` merges into `head` without a conflict; `None` when git
/// could not tell (an old git, a missing ref).
async fn merges_into(worktree: &Path, base: &str, head: &str) -> Option<bool> {
    if is_ancestor(worktree, base, head).await {
        return Some(true);
    }
    match git(worktree, &["merge-tree", "--write-tree", "--quiet", base, head]).await {
        Ok(_) => Some(true),
        Err(err) if err.output.code == 1 && !err.output.spawn_failed && !err.output.timed_out => Some(false),
        Err(_) => None,
    }
}

/// Write a pinned design the control plane sent inline (its spec, and its
/// mock when there is one), read-only, and point the reference at the copies.
pub async fn materialise_design(worktree: &Path, design: Option<DesignHandoffReference>) -> anyhow::Result<Option<DesignHandoffReference>> {
    let Some(mut design) = design else { return Ok(None) };
    if let Some(path) = materialise_design_file(worktree, design.relative_path.as_deref(), design.body.as_deref()).await? {
        design.body = None;
        design.path = path;
    }
    if let Some(mut mock) = design.mock.take() {
        if let Some(path) = materialise_design_file(worktree, mock.relative_path.as_deref(), mock.body.as_deref()).await? {
            mock.body = None;
            mock.path = path;
        }
        design.mock = Some(mock);
    }
    Ok(Some(design))
}

/// Write one file of a pinned design; `None` when it was not sent inline.
async fn materialise_design_file(worktree: &Path, relative: Option<&str>, body: Option<&str>) -> anyhow::Result<Option<String>> {
    let (Some(relative), Some(body)) = (relative.filter(|r| !r.is_empty()), body.filter(|b| !b.is_empty())) else { return Ok(None) };
    let root = normalize(worktree);
    let file = normalize(&worktree.join(relative));
    if !file.starts_with(&root) || file == root {
        bail!("the pinned design's path leaves the worktree");
    }
    if let Some(parent) = file.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    remove_path(&file).await;
    tokio::fs::write(&file, body).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).await;
    }
    Ok(Some(file.display().to_string()))
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// A bare repository standing in for a forge: `main` with one commit.
    pub async fn forge(root: &Path) -> (PathBuf, String) {
        let seed = root.join("seed");
        tokio::fs::create_dir_all(&seed).await.unwrap();
        git(&seed, &["init", "-q", "-b", "main"]).await.unwrap();
        tokio::fs::write(seed.join("README.md"), "hello\n").await.unwrap();
        git(&seed, &["add", "."]).await.unwrap();
        git(&seed, &["commit", "-q", "-m", "start"]).await.unwrap();
        let forge = root.join("forge.git");
        git(root, &["clone", "-q", "--bare", &seed.display().to_string(), &forge.display().to_string()]).await.unwrap();
        (forge.clone(), format!("file://{}", forge.display()))
    }

    /// The environment variable the stand-in forge reads its token from.
    pub const TOKEN_VAR: &str = "AUTOPILOT_TEST_FORGE_TOKEN";

    /// Make the forge refuse a push the way GitHub refuses a dead token,
    /// unless the pushing git carries the token `fresh`. A local push runs the
    /// hook as its own child, so the hook sees the credential's environment.
    pub async fn require_token(forge: &Path) {
        let hook = forge.join("hooks").join("pre-receive");
        tokio::fs::create_dir_all(hook.parent().unwrap()).await.unwrap();
        let script = format!(
            "#!/bin/sh\nif [ -f require-token ] && [ \"${TOKEN_VAR}\" != fresh ]; then\n  echo 'Invalid username or token. Password authentication is not supported for Git operations.' >&2\n  echo \"fatal: Authentication failed for 'the forge'\" >&2\n  exit 1\nfi\n"
        );
        tokio::fs::write(&hook, script).await.unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).await.unwrap();
        }
        tokio::fs::write(forge.join("require-token"), "").await.unwrap();
    }

    pub async fn accept_any_token(forge: &Path) {
        tokio::fs::remove_file(forge.join("require-token")).await.unwrap();
    }

    pub async fn commit(worktree: &Path, file: &str, body: &str) {
        tokio::fs::write(worktree.join(file), body).await.unwrap();
        git(worktree, &["add", "-A"]).await.unwrap();
        git(worktree, &["commit", "-q", "-m", &format!("Add {file}")]).await.unwrap();
    }

    pub async fn forge_head(forge: &Path) -> Option<String> {
        git(forge, &["rev-parse", "--verify", "-q", "refs/heads/ws/feature"]).await.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::forge_access::testing::{access, FakeControlPlane};
    use crate::forge_access::ForgeAccessRenewal;

    #[test]
    fn pm_turns_share_one_scratch_directory_per_conversation() {
        let config = GitTransport { data_dir: PathBuf::from("/data"), control_base: "http://127.0.0.1:1".into() };
        let first = scratch_path(&config, "planning", "pconv_1", "pturn_1");
        assert_eq!(first, scratch_path(&config, "planning", "pconv_1", "pturn_2"), "a resumed session needs the same directory");
        assert_eq!(first, PathBuf::from("/data/scratch/planning/pconv_1/session"));
        assert_ne!(scratch_path(&config, "design", "rev_1", "t1"), scratch_path(&config, "design", "rev_1", "t2"), "other scratch turns stay separate");
    }

    #[test]
    fn a_push_refusal_is_read_from_the_forge_s_words() {
        use PushRefusalKind::*;
        let refused = |detail: &str, credential: Option<&str>| push_refusal(&ForgeFailure { detail: detail.into(), credential: credential.map(str::to_owned) });
        assert_eq!(
            refused("! [remote rejected] HEAD -> ws/x (refusing to allow an OAuth App to create or update workflow `.github/workflows/images.yml` without `workflow` scope) error: failed to push some refs", None),
            WorkflowScope
        );
        assert_eq!(refused("! [remote rejected] main -> main (protected branch hook declined) error: failed to push some refs", None), Rule);
        assert_eq!(refused("! [remote rejected] ws/x -> ws/x (push declined due to repository rule violations)", None), Rule);
        assert_eq!(refused("! [rejected] HEAD -> ws/x (stale info) error: failed to push some refs", None), BranchMoved);
        assert_eq!(refused("fatal: Authentication failed for 'the forge'", Some("refused again")), Credential);
        assert_eq!(refused("fatal: unable to access 'the forge': Could not resolve host", None), Other);
        assert!([WorkflowScope, Rule, Credential].into_iter().all(|kind| !push_retryable(kind)));
        assert!([BranchMoved, Other].into_iter().all(push_retryable));
    }

    #[test]
    fn the_control_base_comes_from_the_worker_url() {
        assert_eq!(control_base_from_url("ws://127.0.0.1:3001/api/worker"), "http://127.0.0.1:3001");
        assert_eq!(control_base_from_url("wss://host/prefix/api/worker/?x=1"), "https://host/prefix");
    }

    #[test]
    fn tool_urls_follow_the_address_this_worker_uses() {
        assert_eq!(rebase_control_url("https://ctl", "http://127.0.0.1:3001/api/tools/x?y=1"), "https://ctl/api/tools/x?y=1");
        assert_eq!(rebase_control_url("https://ctl", "https://elsewhere/hook"), "https://elsewhere/hook");
        assert_eq!(control_url("https://ctl", "/api/git/r"), "https://ctl/api/git/r");
    }

    #[test]
    fn path_segments_are_safe() {
        assert_eq!(segment("ws/../x"), "ws-..-x");
        assert_eq!(segment("..hidden"), "_hidden");
        assert_eq!(segment(""), "_");
    }

    fn forge_lease(url: &str, expected: Option<&str>) -> LeaseGit {
        forge_lease_on(url, "ws/feature", expected)
    }

    fn forge_lease_on(url: &str, branch: &str, expected: Option<&str>) -> LeaseGit {
        serde_json::from_value(serde_json::json!({
            "mode": "forge", "repoId": "repo_1", "branch": branch, "baseBranch": "main",
            "expectedHead": expected, "forge": { "url": url, "access": null }
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn an_empty_repository_gets_its_base_branch_and_then_works_like_any_other() {
        let root = tempfile::tempdir().unwrap();
        let empty = root.path().join("empty.git");
        git(root.path(), &["init", "-q", "--bare", "-b", "main", &empty.display().to_string()]).await.unwrap();
        let url = format!("file://{}", empty.display());
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        let lease = forge_lease(&url, None);

        let first = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        assert_eq!(git(&empty, &["log", "--format=%s", "main"]).await.unwrap(), "Initial commit");
        commit(&first.path, "one.txt", "1\n").await;
        let report = push_git_worktree(&first, &lease, None, &ForgeCredential::leased(None), false).await.unwrap();
        assert_eq!(report.head_sha, forge_head(&empty).await);
        assert!(report.head_sha.is_some());

        let second = prepare_git_worktree(&config, "ws_1", &forge_lease(&url, None), "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        assert_eq!(git(&empty, &["rev-list", "--count", "main"]).await.unwrap(), "1", "the second run does not create another initial commit");
        assert!(second.path.exists());
    }

    #[tokio::test]
    async fn releasing_a_finished_workstream_removes_its_worktree_and_keeps_only_its_commit() {
        let root = tempfile::tempdir().unwrap();
        let (_forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        let lease = forge_lease(&url, None);
        let done = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        commit(&done.path, "done.txt", "1\n").await;
        let head = git(&done.path, &["rev-parse", "HEAD"]).await.unwrap();
        tokio::fs::write(done.path.join("scratch.txt"), "uncommitted\n").await.unwrap();
        let other = forge_lease_on(&url, "ws/other", None);
        let running = prepare_git_worktree(&config, "ws_2", &other, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();

        let ids = vec!["ws_1".to_owned(), "ws_2".to_owned(), "ws_never".to_owned()];
        let busy = HashSet::from(["ws_2".to_owned()]);
        assert_eq!(release_git_worktrees(&config, &ids, &busy).await, vec!["ws_1".to_owned()]);

        assert!(!workstream_path(&config, "ws_1").exists(), "the finished worktree is gone");
        assert!(running.path.exists(), "a workstream with a run in flight keeps its worktree");
        let registered = git(&done.repo, &["worktree", "list", "--porcelain"]).await.unwrap();
        assert!(!registered.contains("ws_1"), "{registered}");
        assert_eq!(git(&done.repo, &["rev-parse", &released_ref("ws_1")]).await.unwrap(), head, "its commit stays restorable");

        // Releasing again is harmless, and a later run checks the branch out again.
        assert!(release_git_worktrees(&config, &ids, &busy).await.is_empty());
        let again = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        assert!(again.path.exists());
    }

    #[tokio::test]
    async fn a_missing_base_branch_fails_before_the_run_naming_the_branch_and_the_next_step() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        git(&forge, &["branch", "-m", "main", "trunk"]).await.unwrap();
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        let err = prepare_git_worktree(&config, "ws_1", &forge_lease(&url, None), "main", None, &ForgeCredential::leased(None), quiet, quiet).await.err().unwrap();
        let text = format!("{err:#}");
        assert!(text.contains("forge") && text.contains("no branch main") && text.contains("base branch"), "{text}");
        assert!(!config.data_dir.join("worktrees").exists() || !text.contains("couldn't find remote ref"));
    }

    #[tokio::test]
    async fn a_forge_lease_pushes_straight_to_the_forge_and_reports_the_branch() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);

        let lease = forge_lease(&url, None);
        let idle = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        assert_eq!(idle.base_sha, git(&forge, &["rev-parse", "main"]).await.unwrap());
        assert!(idle.fetched_refs.unwrap_or(0) >= 1, "git ls-remote listed the forge's refs");
        assert!(
            git(&idle.path, &["config", "--worktree", "--get-all", "http.extraHeader"]).await.is_err(),
            "no credential is written into the worktree config"
        );
        let report = push_git_worktree(&idle, &lease, None, &ForgeCredential::leased(None), false).await.unwrap();
        assert_eq!(report.head_sha, None);
        assert_eq!(report.diff_stat, Some(WorkspaceDiffStat { files: 0, additions: 0, deletions: 0 }));
        assert_eq!(forge_head(&forge).await, None, "a branch with nothing on it is not created");

        let prepared = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        commit(&prepared.path, "one.txt", "1\n2\n").await;
        let report = push_git_worktree(&prepared, &lease, None, &ForgeCredential::leased(None), false).await.unwrap();
        assert_eq!(report.head_sha, forge_head(&forge).await);
        assert_eq!(report.diff_stat, Some(WorkspaceDiffStat { files: 1, additions: 2, deletions: 0 }));
        assert_eq!(report.changed_paths, Some(vec!["one.txt".to_owned()]));
        assert_eq!(report.merges_cleanly, None);
        assert_eq!(git(&prepared.path, &["config", "remote.origin.url"]).await.unwrap(), url);

        // The next run continues from the expected head.
        let head = report.head_sha.unwrap();
        let next = forge_lease(&url, Some(&head));
        let again = prepare_git_worktree(&config, "ws_1", &next, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        assert_eq!(git(&again.path, &["rev-parse", "HEAD"]).await.unwrap(), head);
    }

    #[tokio::test]
    async fn a_rewritten_branch_is_refused_and_a_moved_one_is_not_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        let lease = forge_lease(&url, None);
        let prepared = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        commit(&prepared.path, "one.txt", "1\n").await;
        let head = push_git_worktree(&prepared, &lease, None, &ForgeCredential::leased(None), false).await.unwrap().head_sha.unwrap();

        // Someone pushes on top while a run works: its push is refused.
        let next = forge_lease(&url, Some(&head));
        let running = prepare_git_worktree(&config, "ws_1", &next, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        let elsewhere = root.path().join("elsewhere");
        git(root.path(), &["clone", "-q", &url, &elsewhere.display().to_string()]).await.unwrap();
        git(&elsewhere, &["checkout", "-q", "-B", "side", &head]).await.unwrap();
        commit(&elsewhere, "meanwhile.txt", "m\n").await;
        git(&elsewhere, &["push", "-q", "--force", "origin", "HEAD:refs/heads/ws/feature"]).await.unwrap();
        let moved = forge_head(&forge).await.unwrap();
        commit(&running.path, "two.txt", "2\n").await;
        let error = push_git_worktree(&running, &next, None, &ForgeCredential::leased(None), false).await.unwrap_err().to_string();
        assert!(error.contains("The branch moved on the forge while this run worked"), "{error}");
        assert_eq!(forge_head(&forge).await.unwrap(), moved);

        // Someone rewrites the branch: the next run refuses to build on it.
        let main = git(&forge, &["rev-parse", "main"]).await.unwrap();
        git(&elsewhere, &["checkout", "-q", "-B", "rewrite", &main]).await.unwrap();
        commit(&elsewhere, "rewrite.txt", "r\n").await;
        git(&elsewhere, &["push", "-q", "--force", "origin", "HEAD:refs/heads/ws/feature"]).await.unwrap();
        let refused = prepare_git_worktree(&config, "ws_1", &forge_lease(&url, Some(&moved)), "main", None, &ForgeCredential::leased(None), quiet, quiet).await.err().unwrap().to_string();
        assert!(refused.contains("which does not contain"), "{refused}");

        git(&forge, &["update-ref", "-d", "refs/heads/ws/feature"]).await.unwrap();
        let gone = prepare_git_worktree(&config, "ws_1", &forge_lease(&url, Some(&moved)), "main", None, &ForgeCredential::leased(None), quiet, quiet).await.err().unwrap().to_string();
        assert!(gone.contains("has no branch ws/feature"), "{gone}");
    }

    #[tokio::test]
    async fn a_conflict_fix_that_still_conflicts_is_not_pushed() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        let lease = forge_lease(&url, None);
        let prepared = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        commit(&prepared.path, "README.md", "ours\n").await;
        let head = push_git_worktree(&prepared, &lease, None, &ForgeCredential::leased(None), false).await.unwrap().head_sha.unwrap();
        // The base changes the same line.
        let elsewhere = root.path().join("elsewhere");
        git(root.path(), &["clone", "-q", &url, &elsewhere.display().to_string()]).await.unwrap();
        commit(&elsewhere, "README.md", "theirs\n").await;
        git(&elsewhere, &["push", "-q", "origin", "HEAD:refs/heads/main"]).await.unwrap();

        let fix = forge_lease(&url, Some(&head));
        let running = prepare_git_worktree(&config, "ws_1", &fix, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        commit(&running.path, "notes.txt", "tried\n").await;
        let report = push_git_worktree(&running, &fix, None, &ForgeCredential::leased(None), true).await.unwrap();
        assert_eq!(report.merges_cleanly, Some(Some(false)));
        assert_eq!(forge_head(&forge).await.unwrap(), head, "a branch that still conflicts is not pushed");
    }

    #[tokio::test]
    async fn a_run_merges_main_into_its_stale_branch_and_may_rewrite_it_and_the_platform_pushes_both() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        let credential = ForgeCredential::leased(None);
        let lease = forge_lease(&url, None);
        let first = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &credential, quiet, quiet).await.unwrap();
        commit(&first.path, "README.md", "ours\n").await;
        let old = push_git_worktree(&first, &lease, None, &credential, false).await.unwrap().head_sha.unwrap();
        // Main moves on and changes the same line: the branch is stale and conflicts.
        let elsewhere = root.path().join("elsewhere");
        git(root.path(), &["clone", "-q", &url, &elsewhere.display().to_string()]).await.unwrap();
        commit(&elsewhere, "README.md", "theirs\n").await;
        git(&elsewhere, &["push", "-q", "origin", "HEAD:refs/heads/main"]).await.unwrap();
        let main = git(&forge, &["rev-parse", "main"]).await.unwrap();

        // The run brings its branch up to date with standard git and commits the merge itself.
        let next = forge_lease(&url, Some(&old));
        let running = prepare_git_worktree(&config, "ws_1", &next, "main", None, &credential, quiet, quiet).await.unwrap();
        git(&running.path, &["fetch", "-q", "origin", "main"]).await.unwrap();
        assert!(git(&running.path, &["merge", "--no-ff", "origin/main"]).await.is_err(), "the merge conflicts");
        tokio::fs::write(running.path.join("README.md"), "ours and theirs\n").await.unwrap();
        git(&running.path, &["add", "README.md"]).await.unwrap();
        git(&running.path, &["commit", "-q", "--no-edit"]).await.unwrap();
        let merged = git(&running.path, &["rev-parse", "HEAD"]).await.unwrap();
        let report = push_git_worktree(&running, &next, None, &credential, true).await.unwrap();
        assert_eq!(report.merges_cleanly, Some(Some(true)));
        assert_eq!((report.head_sha.as_deref(), forge_head(&forge).await.as_deref()), (Some(merged.as_str()), Some(merged.as_str())));
        let parents = git(&forge, &["rev-list", "--parents", "-n", "1", &merged]).await.unwrap();
        assert_eq!(parents, format!("{merged} {old} {main}"), "a real merge commit with both parents reached the forge");
        assert_eq!(git(&forge, &["rev-parse", "main"]).await.unwrap(), main, "main itself is untouched");

        // The run's branch is its own: rewriting it (here onto main) is pushed too, and the next run builds on it.
        let after_merge = forge_lease(&url, Some(&merged));
        let rewriting = prepare_git_worktree(&config, "ws_1", &after_merge, "main", None, &credential, quiet, quiet).await.unwrap();
        git(&rewriting.path, &["reset", "-q", "--hard", "origin/main"]).await.unwrap();
        commit(&rewriting.path, "README.md", "ours and theirs, linear\n").await;
        let rewritten = git(&rewriting.path, &["rev-parse", "HEAD"]).await.unwrap();
        assert_eq!(push_git_worktree(&rewriting, &after_merge, None, &credential, false).await.unwrap().head_sha, Some(rewritten.clone()));
        let again = prepare_git_worktree(&config, "ws_1", &forge_lease(&url, Some(&rewritten)), "main", None, &credential, quiet, quiet).await.unwrap();
        assert_eq!(git(&again.path, &["rev-parse", "HEAD"]).await.unwrap(), rewritten);
    }

    fn seeded_lease(url: &str, seed: &Path) -> LeaseGit {
        serde_json::from_value(serde_json::json!({
            "mode": "forge", "repoId": "repo_1", "branch": "ws/feature", "baseBranch": "main",
            "expectedHead": null, "forge": { "url": url, "access": null }, "localSeed": seed.display().to_string()
        }))
        .unwrap()
    }

    /// Prepare `lease` in a fresh data directory and return what was reported.
    async fn prepare_recording(root: &Path, data: &str, lease: &LeaseGit) -> (PreparedGitWorktree, Vec<String>) {
        let config = GitTransport { data_dir: root.join(data), control_base: "http://127.0.0.1:1".into() };
        let said = std::sync::Mutex::new(Vec::new());
        let record = |message: &str| said.lock().unwrap().push(message.to_owned());
        let quiet = |_: &str| {};
        let prepared = prepare_git_worktree(&config, "ws_1", lease, "main", None, &ForgeCredential::leased(None), &quiet, &record).await.unwrap();
        (prepared, said.into_inner().unwrap())
    }

    fn downloaded(said: &[String]) -> bool {
        said.iter().any(|line| line.starts_with("Preparing to download") || line.starts_with("Downloading") || line.starts_with("Unpacking"))
    }

    async fn refs(repo: &Path) -> String {
        git(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]).await.unwrap()
    }

    #[tokio::test]
    async fn a_local_checkout_seeds_the_cache_so_the_forge_sends_nothing_and_is_never_written_to() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let main = git(&forge, &["rev-parse", "main"]).await.unwrap();

        // Without a seed the forge sends the repository.
        let (_, said) = prepare_recording(root.path(), "plain", &forge_lease(&url, None)).await;
        assert!(downloaded(&said), "{said:?}");

        // A checkout on this computer, with a branch that exists nowhere else.
        let checkout = root.path().join("checkout");
        git(root.path(), &["clone", "-q", &url, &checkout.display().to_string()]).await.unwrap();
        git(&checkout, &["checkout", "-q", "-b", "local-only"]).await.unwrap();
        commit(&checkout, "private.txt", "mine\n").await;
        git(&checkout, &["checkout", "-q", "main"]).await.unwrap();
        let bare = root.path().join("checkout.git");
        git(root.path(), &["clone", "-q", "--bare", &checkout.display().to_string(), &bare.display().to_string()]).await.unwrap();

        for (data, seed) in [("from-checkout", &checkout), ("from-bare", &bare)] {
            let before = refs(seed).await;
            let (prepared, said) = prepare_recording(root.path(), data, &seeded_lease(&url, seed)).await;
            assert_eq!(said[0], format!("Copying what the checkout at {} already has, so less is downloaded", seed.display()));
            assert!(!downloaded(&said), "the forge fetch had nothing left to send: {said:?}");
            assert_eq!(git(&prepared.path, &["rev-parse", "HEAD"]).await.unwrap(), main, "the worktree starts from the forge's base");
            assert_eq!(git(&prepared.repo, &["for-each-ref", "refs/seed"]).await.unwrap(), "", "the seed's refs do not stay");
            assert!(git(&prepared.repo, &["rev-parse", "-q", "--verify", "refs/heads/local-only"]).await.is_err());

            commit(&prepared.path, "one.txt", "1\n").await;
            let lease = seeded_lease(&url, seed);
            push_git_worktree(&prepared, &lease, None, &ForgeCredential::leased(None), false).await.unwrap();
            assert_eq!(refs(seed).await, before, "nothing is pushed to the seed");

            // The cache has the base now, so a later lease does not read the checkout again.
            let config = GitTransport { data_dir: root.path().join(data), control_base: "http://127.0.0.1:1".into() };
            let said = std::sync::Mutex::new(Vec::new());
            let record = |message: &str| said.lock().unwrap().push(message.to_owned());
            let quiet = |_: &str| {};
            prepare_git_worktree(&config, "ws_1", &lease, "main", None, &ForgeCredential::leased(None), &quiet, &record).await.unwrap();
            assert!(!said.into_inner().unwrap().iter().any(|line| line.starts_with("Copying")));
            git(&forge, &["update-ref", "-d", "refs/heads/ws/feature"]).await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_seed_that_is_gone_or_is_not_a_repository_is_said_and_skipped() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let main = git(&forge, &["rev-parse", "main"]).await.unwrap();
        let folder = root.path().join("just-a-folder");
        tokio::fs::create_dir_all(&folder).await.unwrap();
        for (data, seed, reason) in [
            ("missing", root.path().join("moved-away"), "it is not there any more"),
            ("relative", PathBuf::from("relative/checkout"), "it is not there any more"),
            ("folder", folder.clone(), "it is not a git repository"),
        ] {
            let (prepared, said) = prepare_recording(root.path(), data, &seeded_lease(&url, &seed)).await;
            assert_eq!(said[0], format!("Could not start from the checkout at {} ({reason}); downloading the whole repository instead", seed.display()));
            assert!(downloaded(&said));
            assert_eq!(git(&prepared.path, &["rev-parse", "HEAD"]).await.unwrap(), main);
        }
    }

    #[tokio::test]
    async fn vault_files_reach_the_checkout_and_never_the_forge() {
        use crate::project_files::testing::{lease_file, restore};
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        let key = autopilot_contracts::harness_credentials::create_vault_key().unwrap();
        let body = b"API_KEY=sk-live-1234567890\n";
        let files = [lease_file(&key, ".env", body, 0o600)];

        let lease = forge_lease(&url, None);
        let prepared = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        restore(&prepared.path, &files, &key).await.unwrap();
        assert_eq!(tokio::fs::read(prepared.path.join(".env")).await.unwrap(), body);
        tokio::fs::write(prepared.path.join("feature.txt"), "work\n").await.unwrap();
        commit_worktree_changes(&prepared.path, "Add the feature").await.unwrap().unwrap();
        let head = push_git_worktree(&prepared, &lease, None, &ForgeCredential::leased(None), false).await.unwrap().head_sha.unwrap();
        assert_eq!(git(&forge, &["ls-tree", "-r", "--name-only", &head]).await.unwrap(), "README.md\nfeature.txt");

        // The next run still has the file (the clean leaves ignored files), and an
        // agent's own commit of it fails the push and leaves the forge where it was.
        let next = forge_lease(&url, Some(&head));
        let running = prepare_git_worktree(&config, "ws_1", &next, "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        restore(&running.path, &files, &key).await.unwrap();
        git(&running.path, &["add", "-f", ".env"]).await.unwrap();
        git(&running.path, &["commit", "-q", "-m", "commit the env"]).await.unwrap();
        for _ in 0..2 {
            let error = push_git_worktree(&running, &next, Some("Interrupted: task"), &ForgeCredential::leased(None), false).await.unwrap_err().to_string();
            assert!(error.contains("adds .env, a file restored from the project vault. Nothing was pushed."), "{error}");
        }
        assert_eq!(forge_head(&forge).await.unwrap(), head);
    }

    /// A run's leftovers over the file limit: refused and dropped as before
    /// without approval, committed under the approved override (with the
    /// generated directory left out) when the next lease carries one.
    #[tokio::test]
    async fn leftovers_over_the_file_limit_are_kept_only_under_an_approved_override() {
        use autopilot_contracts::commit_limit::DEFAULT_MAX_COMMIT_FILES;
        let root = tempfile::tempdir().unwrap();
        let (_forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        let leave_work = |path: &Path| {
            for (dir, count) in [("merged", DEFAULT_MAX_COMMIT_FILES + 1), ("target/debug", 2)] {
                std::fs::create_dir_all(path.join(dir)).unwrap();
                for n in 0..count {
                    std::fs::write(path.join(dir).join(format!("f{n}.txt")), "x\n").unwrap();
                }
            }
        };
        let keeping: serde_json::Value = serde_json::json!({
            "mode": "forge", "repoId": "repo_1", "branch": "ws/feature", "baseBranch": "main", "expectedHead": null,
            "forge": { "url": url, "access": null }, "keep": "Bring main in"
        });
        let first = prepare_git_worktree(&config, "ws_1", &forge_lease(&url, None), "main", None, &ForgeCredential::leased(None), quiet, quiet).await.unwrap();
        let start = git(&first.path, &["rev-parse", "HEAD"]).await.unwrap();
        let keep: LeaseGit = serde_json::from_value(keeping).unwrap();
        let prepare = |approval: Option<&'static str>| {
            let (config, keep) = (&config, &keep);
            async move {
                let said = std::sync::Mutex::new(Vec::new());
                let record = |message: &str| said.lock().unwrap().push(message.to_owned());
                let prepared = prepare_git_worktree(config, "ws_1", keep, "main", approval, &ForgeCredential::leased(None), &quiet, &record).await.unwrap();
                (prepared, said.into_inner().unwrap())
            }
        };

        leave_work(&first.path);
        let (refused, said) = prepare(None).await;
        assert_eq!(git(&refused.path, &["rev-parse", "HEAD"]).await.unwrap(), start, "nothing was kept");
        assert!(said.iter().any(|line| line.contains("Not committed: this run changed 1003 files")), "{said:?}");

        leave_work(&refused.path);
        let (kept, said) = prepare(Some("apv_1")).await;
        assert_eq!(git(&kept.path, &["log", "-1", "--format=%s"]).await.unwrap(), "Bring main in");
        let tracked = git(&kept.path, &["ls-files"]).await.unwrap();
        assert_eq!(tracked.lines().filter(|path| path.starts_with("merged/")).count(), DEFAULT_MAX_COMMIT_FILES + 1);
        assert!(!tracked.contains("target/"), "a generated directory never enters the commit");
        assert!(said.iter().any(|line| line.contains("(apv_1). Generated directories left out: target/ (2).")), "{said:?}");
    }

    /// Prepare `lease` in `config` and return what was reported.
    async fn prepare_saying(config: &GitTransport, lease: &LeaseGit) -> (PreparedGitWorktree, Vec<String>) {
        let said = std::sync::Mutex::new(Vec::new());
        let record = |message: &str| said.lock().unwrap().push(message.to_owned());
        let quiet = |_: &str| {};
        let prepared = prepare_git_worktree(config, "ws_1", lease, "main", None, &ForgeCredential::leased(None), &quiet, &record).await.unwrap();
        (prepared, said.into_inner().unwrap())
    }

    #[tokio::test]
    async fn commits_whose_push_failed_stay_and_the_next_run_pushes_them_even_with_nothing_new() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let lease = forge_lease(&url, None);

        let (first, _) = prepare_saying(&config, &lease).await;
        commit(&first.path, "one.txt", "1\n").await;
        commit(&first.path, "two.txt", "2\n").await;
        let committed = git(&first.path, &["rev-parse", "HEAD"]).await.unwrap();
        require_token(&forge).await;
        let error = push_git_worktree(&first, &lease, None, &ForgeCredential::leased(None), false).await.unwrap_err().to_string();
        assert!(error.contains("Authentication failed"), "{error}");
        assert!(error.contains("this control plane cannot issue a fresh one"), "{error}");
        assert_eq!(local_only_head(&first, &lease).await.as_deref(), Some(committed.as_str()));
        assert_eq!(forge_head(&forge).await, None);

        accept_any_token(&forge).await;
        // The base moves on meanwhile, as it does on a busy repository.
        let elsewhere = root.path().join("elsewhere");
        git(root.path(), &["clone", "-q", &url, &elsewhere.display().to_string()]).await.unwrap();
        commit(&elsewhere, "main-moved.txt", "m\n").await;
        git(&elsewhere, &["push", "-q", "origin", "HEAD:refs/heads/main"]).await.unwrap();

        let (second, said) = prepare_saying(&config, &lease).await;
        assert_eq!(git(&second.path, &["rev-parse", "HEAD"]).await.unwrap(), committed, "the unpushed commits are still the branch");
        assert_eq!(second.unpushed, 2);
        assert!(said.contains(&unpushed_work_line(2)), "{said:?}");
        assert!(unpushed_work_line(2).starts_with("This checkout holds 2 commits from an earlier run that never reached the remote."));
        let report = push_git_worktree(&second, &lease, None, &ForgeCredential::leased(None), false).await.unwrap();
        assert_eq!(report.head_sha.as_deref(), Some(committed.as_str()), "a run that changed nothing still pushes them");
        assert_eq!(forge_head(&forge).await.as_deref(), Some(committed.as_str()));
        assert_eq!(report.diff_stat, Some(WorkspaceDiffStat { files: 2, additions: 2, deletions: 0 }));
        assert_eq!(report.unpushed_head, None);

        let (third, said) = prepare_saying(&config, &forge_lease(&url, Some(&committed))).await;
        assert_eq!(third.unpushed, 0);
        assert!(!said.iter().any(|line| line.contains("never reached the remote")), "{said:?}");
    }

    #[tokio::test]
    async fn unpushed_commits_that_do_not_continue_the_forge_branch_are_set_aside_under_a_ref() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let lease = forge_lease(&url, None);
        let (first, _) = prepare_saying(&config, &lease).await;
        commit(&first.path, "one.txt", "1\n").await;
        let pushed = push_git_worktree(&first, &lease, None, &ForgeCredential::leased(None), false).await.unwrap().head_sha.unwrap();

        // A run commits and cannot push; meanwhile the branch moves on the forge.
        let next = forge_lease(&url, Some(&pushed));
        let (second, _) = prepare_saying(&config, &next).await;
        commit(&second.path, "local.txt", "only here\n").await;
        let local = git(&second.path, &["rev-parse", "HEAD"]).await.unwrap();
        let elsewhere = root.path().join("elsewhere");
        git(root.path(), &["clone", "-q", &url, &elsewhere.display().to_string()]).await.unwrap();
        git(&elsewhere, &["checkout", "-q", "-B", "side", &pushed]).await.unwrap();
        commit(&elsewhere, "meanwhile.txt", "m\n").await;
        git(&elsewhere, &["push", "-q", "origin", "HEAD:refs/heads/ws/feature"]).await.unwrap();
        let moved = forge_head(&forge).await.unwrap();

        let (third, said) = prepare_saying(&config, &next).await;
        assert_eq!(git(&third.path, &["rev-parse", "HEAD"]).await.unwrap(), moved, "the run starts from the forge's branch");
        assert_eq!(third.unpushed, 0);
        let line = said.iter().find(|line| line.contains("refs/autopilot/unpushed/ws_1/")).unwrap_or_else(|| panic!("{said:?}"));
        assert!(line.starts_with("This computer holds 1 commit from an earlier run that never reached the remote and that do not continue ws/feature"), "{line}");
        let backup = git(&third.repo, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/autopilot/unpushed"]).await.unwrap();
        assert!(backup.ends_with(&local), "{backup}");
        assert!(line.contains(backup.split(' ').next().unwrap()), "{line}");
    }

    #[tokio::test]
    async fn a_refused_credential_is_renewed_once_and_an_old_one_before_the_push() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let identity = crate::identity::load_or_create_runtime_identity("rt", &autopilot_platform::secret_store::MemoryStore::new()).unwrap();
        let renewal = |control: &FakeControlPlane| Some(ForgeAccessRenewal { url: control.url.clone(), token: "run-token".into(), secret_key: identity.secret_key.clone() });
        let stale = || Some(access(TOKEN_VAR, "stale-token-value"));
        require_token(&forge).await;
        let lease = forge_lease(&url, None);
        let (prepared, _) = prepare_saying(&config, &lease).await;
        commit(&prepared.path, "one.txt", "1\n").await;
        let head = git(&prepared.path, &["rev-parse", "HEAD"]).await.unwrap();

        // The control plane refuses: the failure says so, in the forge's words, and names no token.
        let refusing = FakeControlPlane::answering(401, serde_json::json!({ "ok": false, "error": "This run token is invalid or expired" })).await;
        let credential = ForgeCredential::renewable(stale(), renewal(&refusing), Box::new(|_| {}));
        let error = push_git_worktree(&prepared, &lease, None, &credential, false).await.unwrap_err().to_string();
        assert!(error.contains("Authentication failed"), "{error}");
        assert!(error.contains("the control plane did not issue a fresh one: This run token is invalid or expired"), "{error}");
        assert!(!error.contains("stale-token-value") && !error.contains("run-token"), "{error}");
        assert_eq!(refusing.count(), 1);

        // The forge refuses the leased token: one renewal, then the push lands.
        let control = FakeControlPlane::issuing(&access(TOKEN_VAR, "fresh"), &identity.public_key).await;
        let credential = ForgeCredential::renewable(stale(), renewal(&control), Box::new(|_| {}));
        let report = push_git_worktree(&prepared, &lease, None, &credential, false).await.unwrap();
        assert_eq!(report.head_sha.as_deref(), Some(head.as_str()));
        assert_eq!(forge_head(&forge).await.as_deref(), Some(head.as_str()));
        assert_eq!(control.count(), 1);

        // A credential older than the threshold is renewed before the forge is asked at all.
        let next = forge_lease(&url, Some(&head));
        let (again, _) = prepare_saying(&config, &next).await;
        commit(&again.path, "two.txt", "2\n").await;
        let control = FakeControlPlane::issuing(&access(TOKEN_VAR, "fresh"), &identity.public_key).await;
        let credential = ForgeCredential::renewable(stale(), renewal(&control), Box::new(|_| {})).with_max_age(std::time::Duration::ZERO);
        push_git_worktree(&again, &next, None, &credential, false).await.unwrap();
        assert_eq!(control.count(), 1);
        assert_eq!(forge_head(&forge).await, git(&again.path, &["rev-parse", "HEAD"]).await.ok());
    }

    /// A credential whose git commands log themselves (git's own trace2 events)
    /// to `log`, so a test sees every command that reached the forge.
    fn counting(log: &Path, extra: Option<ForgeGitAccess>) -> ForgeCredential {
        let mut access = extra.unwrap_or_else(|| access("GIT_TRACE2_EVENT", ""));
        access.env.insert("GIT_TRACE2_EVENT".into(), log.display().to_string());
        ForgeCredential::leased(Some(access))
    }

    /// The git commands that reached the forge, oldest first; local ones, from
    /// git itself or a git wrapper on the PATH, don't count. The log starts over.
    async fn forge_commands(log: &Path) -> Vec<String> {
        let text = tokio::fs::read_to_string(log).await.unwrap_or_default();
        let _ = tokio::fs::remove_file(log).await;
        text.lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|event| event["event"] == "start" && !event["sid"].as_str().unwrap_or("/").contains('/'))
            .filter_map(|event| event["argv"].get(1).and_then(|arg| arg.as_str()).map(str::to_owned))
            .filter(|command| ["ls-remote", "fetch", "push", "clone"].contains(&command.as_str()))
            .collect()
    }

    #[tokio::test]
    async fn a_resumed_turn_asks_the_forge_once_and_fetches_only_what_moved() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        let log = root.path().join("trace.json");
        let lease = forge_lease(&url, None);
        let first = prepare_git_worktree(&config, "ws_1", &lease, "main", None, &counting(&log, None), quiet, quiet).await.unwrap();
        assert_eq!(forge_commands(&log).await, ["ls-remote", "fetch"], "a new workstream lists the forge's heads and fetches its base");
        commit(&first.path, "one.txt", "1\n").await;
        let head = push_git_worktree(&first, &lease, None, &ForgeCredential::leased(None), false).await.unwrap().head_sha.unwrap();
        let _ = forge_commands(&log).await;

        // The next turn on the same workstream: nothing moved, so nothing is fetched.
        let next = forge_lease(&url, Some(&head));
        let resumed = prepare_git_worktree(&config, "ws_1", &next, "main", None, &counting(&log, None), quiet, quiet).await.unwrap();
        assert_eq!(forge_commands(&log).await, ["ls-remote"]);
        assert_eq!(git(&resumed.path, &["rev-parse", "HEAD"]).await.unwrap(), head);
        assert_eq!(resumed.forge_head.as_deref(), Some(head.as_str()));
        assert_eq!(resumed.fetched_refs, Some(2), "the base and the branch");

        // The base moved on: only that is fetched.
        let elsewhere = root.path().join("elsewhere");
        git(root.path(), &["clone", "-q", &url, &elsewhere.display().to_string()]).await.unwrap();
        commit(&elsewhere, "main-moved.txt", "m\n").await;
        git(&elsewhere, &["push", "-q", "origin", "HEAD:refs/heads/main"]).await.unwrap();
        let moved = prepare_git_worktree(&config, "ws_1", &next, "main", None, &counting(&log, None), quiet, quiet).await.unwrap();
        assert_eq!(forge_commands(&log).await, ["ls-remote", "fetch"]);
        assert_eq!(moved.base_sha, git(&forge, &["rev-parse", "main"]).await.unwrap());
        assert_eq!(git(&moved.path, &["rev-parse", "HEAD"]).await.unwrap(), head);
    }

    /// The same resumed turn against a real forge. Run it by hand with
    /// `AUTOPILOT_REPRO_FORGE_URL` (an https URL), `AUTOPILOT_REPRO_FORGE_TOKEN`,
    /// `AUTOPILOT_REPRO_BRANCH` (a branch the forge has) and, to skip the
    /// download, `AUTOPILOT_REPRO_SEED` (a local checkout of it):
    /// `cargo test -p autopilot-worker resuming_against_a_real_forge -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs a real forge and a token"]
    async fn resuming_against_a_real_forge() {
        use base64::Engine;
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
        let (url, token, branch) = (var("AUTOPILOT_REPRO_FORGE_URL"), var("AUTOPILOT_REPRO_FORGE_TOKEN"), var("AUTOPILOT_REPRO_BRANCH"));
        let header = format!("Authorization: Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}")));
        let auth = ForgeGitAccess { env: Default::default(), config: vec![("http.extraHeader".into(), header)] };
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("trace.json");
        let config = GitTransport { data_dir: root.path().join("data"), control_base: "http://127.0.0.1:1".into() };
        let lease: LeaseGit = serde_json::from_value(serde_json::json!({
            "mode": "forge", "repoId": "repo_1", "branch": branch, "baseBranch": "main",
            "forge": { "url": url, "access": null }, "localSeed": std::env::var("AUTOPILOT_REPRO_SEED").ok()
        }))
        .unwrap();
        let quiet = |_: &str| {};
        let quiet = &quiet as &(dyn Fn(&str) + Sync);
        prepare_git_worktree(&config, "ws_1", &lease, "main", None, &counting(&log, Some(auth.clone())), quiet, quiet).await.unwrap();
        println!("first turn: {:?}", forge_commands(&log).await);
        let started = std::time::Instant::now();
        prepare_git_worktree(&config, "ws_1", &lease, "main", None, &counting(&log, Some(auth)), quiet, quiet).await.unwrap();
        println!("resumed turn: {:?} in {:.1}s", forge_commands(&log).await, started.elapsed().as_secs_f64());
    }
}


#[cfg(test)]
mod git_access_tests {
    use super::*;

    #[test]
    fn a_control_plane_token_is_scoped_to_its_endpoint_and_never_an_argument() {
        let config = GitTransport { data_dir: PathBuf::from("/tmp/x"), control_base: "http://127.0.0.1:3001".into() };
        let mirror: LeaseGitMirror = serde_json::from_value(serde_json::json!({
            "url": "/api/git/repo_1.git", "repoId": "repo_1", "branch": "ws/one", "headSha": "a".repeat(40),
            "baseRef": "refs/heads/main", "pushRef": "refs/autopilot/runs/run_1", "token": "lease-token"
        }))
        .unwrap();
        let (env, entries) = control_plane_parts(&config, &mirror);
        assert_eq!(env.iter().find(|(k, _)| k == "GIT_TERMINAL_PROMPT").map(|(_, v)| v.as_str()), Some("0"));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "http.http://127.0.0.1:3001.extraHeader");
        assert_eq!(entries[0].1, "Authorization: Bearer lease-token");
        let expanded = expanded_git_env(&env, &entries);
        assert!(expanded.iter().any(|(key, _)| key == "GIT_CONFIG_COUNT"));
    }
}
