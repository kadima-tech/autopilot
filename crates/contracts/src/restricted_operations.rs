//! What an agent may not run. Everything else runs without asking: builds, tests, inspection, local servers and
//! installs into the workspace. The list and the reason for each entry are in `docs/agent-permissions.md`.
//! It guards against mistakes; the workspace (and OpenShell where it is on) is the boundary, not this parser.

use std::sync::OnceLock;

use crate::github_access::{expanded_commands, gh_only_reads, WRAPPERS};
use crate::investigate::{investigation_login_programs, live_command_effect, LiveEffect};
use crate::tool_approval::{parse_shell, ShellCommand};
use crate::view;

/// One operation agents may not perform, why, and what to do instead.
#[view]
pub struct RestrictedOperation {
    /// Stable name the refusal quotes.
    pub id: String,
    pub label: String,
    pub why: String,
    pub instead: String,
    /// Commands this rule refuses, as the documentation and tests show them.
    pub examples: Vec<String>,
}

/// What a run is for: changing its own branch, or only reading (review, discovery, investigation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunRole {
    #[default]
    Change,
    ReadOnly,
}

/// Where a run may write: its workspace and the extra folders the worker names (temporary files, the toolchain home).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunScope {
    pub workspace: Option<String>,
    pub cwd: Option<String>,
    pub writable: Vec<String>,
    pub role: RunRole,
    /// A command on an approved investigate target: logins, grants and live writes have their own gates there.
    pub on_target: bool,
}

/// A refused call: the rule that fired and the part of the command it fired on.
#[derive(Debug, Clone, PartialEq)]
pub struct Restriction {
    pub rule: &'static RestrictedOperation,
    pub part: String,
}

pub const ELEVATED_PRIVILEGES: &str = "elevated-privileges";
pub const MACHINE_WIDE_INSTALL: &str = "machine-wide-install";
pub const WRITE_OUTSIDE_WORKSPACE: &str = "write-outside-workspace";
pub const MACHINE_DESTRUCTIVE: &str = "machine-destructive";
pub const CREDENTIAL_ACCESS: &str = "credential-access";
pub const PRODUCTION_CHANGE: &str = "production-change";
pub const READ_ONLY_RUN_WRITES: &str = "read-only-run-writes";

fn rule(id: &str, label: &str, why: &str, instead: &str, examples: &[&str]) -> RestrictedOperation {
    RestrictedOperation {
        id: id.to_owned(),
        label: label.to_owned(),
        why: why.to_owned(),
        instead: instead.to_owned(),
        examples: examples.iter().map(|example| (*example).to_owned()).collect(),
    }
}

/// Every restricted operation, in the order a command is checked against them.
pub fn restricted_operations() -> &'static [RestrictedOperation] {
    static RULES: OnceLock<Vec<RestrictedOperation>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            rule(
                ELEVATED_PRIVILEGES,
                "Running as another user or as root",
                "sudo, doas and su act on the whole computer with nobody there to enter a password, and what they change outlives the run",
                "install tools without root into $AUTOPILOT_TOOLCHAIN_HOME or the workspace, or say in your summary what needs an administrator",
                &["sudo apt-get install jq", "su -c 'make install'"],
            ),
            rule(
                MACHINE_WIDE_INSTALL,
                "Installing or removing software for the whole computer",
                "a system or global package manager changes the computer every other project and the user's own shell use",
                "install into the workspace (pnpm install, a virtualenv, cargo build) or into $AUTOPILOT_TOOLCHAIN_HOME, which is already on PATH",
                &["brew install postgresql", "apt-get install -y jq", "npm install -g typescript", "pnpm add --global turbo", "pip install --user requests", "softwareupdate -ia"],
            ),
            rule(
                WRITE_OUTSIDE_WORKSPACE,
                "Writing or deleting files outside the workspace",
                "files outside the run's checkout, the temporary folder and $AUTOPILOT_TOOLCHAIN_HOME belong to the user or to other runs, and nothing reviews or reverts a change there",
                "write inside the workspace or under the temporary folder ($TMPDIR, /tmp)",
                &["rm -rf ~/projects/other", "echo 'export X=1' >> ~/.zshrc", "cp build/app /usr/local/bin/app", "rm -rf /"],
            ),
            rule(
                MACHINE_DESTRUCTIVE,
                "Erasing disks or shutting the computer down",
                "erasing or repartitioning a disk and stopping the computer cannot be undone and stop every run on it",
                "stop only the processes your run started (kill <pid>, pkill -f <your command>)",
                &["diskutil eraseDisk APFS X disk2", "dd if=/dev/zero of=/dev/disk2", "mkfs.ext4 /dev/sdb1", "shutdown -h now", "reboot"],
            ),
            rule(
                CREDENTIAL_ACCESS,
                "Reading stored credentials",
                "keychains, SSH keys, cloud and registry tokens are the user's own logins; a run gets credentials only through Autopilot so the user sees and approves each one",
                "use `autopilot credential write` for a project credential, `autopilot investigate request --kind system` for access to a live system, or name the credential the work needs",
                &["security find-generic-password -s github -w", "cat ~/.ssh/id_ed25519", "cat ~/.aws/credentials", "gcloud auth print-access-token", "op read op://vault/item/password"],
            ),
            rule(
                PRODUCTION_CHANGE,
                "Changing a live system or publishing",
                "a deploy, a cloud or cluster change and a package publish reach people outside the run; the user approves each one",
                "change code and configuration in the workspace and say in your summary what needs deploying, or request a write through an approved grant with `autopilot investigate`",
                &["kubectl apply -f deploy.yaml", "terraform apply", "vercel deploy --prod", "aws s3 rm s3://bucket/key", "npm publish", "cargo publish", "docker push registry/app:1"],
            ),
            rule(
                READ_ONLY_RUN_WRITES,
                "Changing the repository or the forge from a read-only run",
                "review, discovery and investigation runs report what they find; a commit, branch change or forge write would change the work they judge or start work nobody asked for",
                "read history with git log/show/diff and forge state with gh … view/list/checks or a GET `gh api` call, and put what should change in your report",
                &["git commit -am fix", "git checkout -b review-fix", "gh pr comment 12 -b ok", "gh api -X POST repos/o/r/issues"],
            ),
        ]
    })
}

pub fn restricted_operation(id: &str) -> &'static RestrictedOperation {
    restricted_operations().iter().find(|rule| rule.id == id).expect("a restricted operation with this id")
}

fn program(words: &[String]) -> &str {
    let first = words.first().map(String::as_str).unwrap_or_default();
    first.rsplit('/').next().unwrap_or(first)
}

fn operands(words: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut flags_done = false;
    for word in words.iter().skip(1) {
        if !flags_done && word == "--" {
            flags_done = true;
            continue;
        }
        if !flags_done && word.starts_with('-') && word.len() > 1 {
            continue;
        }
        out.push(word.as_str());
    }
    out
}

fn has_flag(words: &[String], flags: &[&str]) -> bool {
    words.iter().skip(1).any(|word| flags.iter().any(|flag| word == flag || (flag.starts_with("--") && word.starts_with(&format!("{flag}=")))))
}

fn first_operand_in(words: &[String], verbs: &[&str]) -> bool {
    operands(words).first().is_some_and(|verb| verbs.contains(verb))
}

const ELEVATING: &[&str] = &["sudo", "doas", "su", "pkexec", "runas"];

const SYSTEM_PACKAGE_MANAGERS: &[&str] = &["brew", "apt", "apt-get", "aptitude", "yum", "dnf", "zypper", "apk", "port", "snap", "flatpak", "choco", "winget", "scoop"];
const SYSTEM_PACKAGE_CHANGES: &[&str] = &[
    "install", "reinstall", "upgrade", "update", "uninstall", "remove", "rm", "purge", "erase", "autoremove", "dist-upgrade", "full-upgrade", "add", "del", "tap", "untap", "link", "unlink",
    "refresh", "bundle", "services", "pin", "unpin", "cleanup",
];
const NODE_PACKAGE_MANAGERS: &[&str] = &["npm", "pnpm", "yarn", "bun"];
const NODE_PACKAGE_CHANGES: &[&str] = &["install", "i", "add", "uninstall", "remove", "rm", "un", "update", "up", "upgrade", "link"];

fn machine_wide_install(words: &[String]) -> bool {
    let name = program(words);
    if SYSTEM_PACKAGE_MANAGERS.contains(&name) {
        return first_operand_in(words, SYSTEM_PACKAGE_CHANGES);
    }
    if name == "pacman" {
        return words.iter().skip(1).any(|word| {
            let flag = word.trim_start_matches('-');
            word.starts_with('-') && !word.starts_with("--") && matches!(flag.chars().next(), Some('S' | 'R' | 'U')) && !matches!(flag, "Ss" | "Si" | "Sl" | "Sg")
        });
    }
    if NODE_PACKAGE_MANAGERS.contains(&name) {
        let global = has_flag(words, &["-g", "--global"]) || words.iter().any(|word| word == "--location=global");
        return (global && first_operand_in(words, NODE_PACKAGE_CHANGES)) || (name == "yarn" && first_operand_in(words, &["global"]));
    }
    if matches!(name, "pip" | "pip3") || (name == "uv" && first_operand_in(words, &["pip"])) {
        return words.iter().any(|word| word == "install") && has_flag(words, &["--user", "--break-system-packages", "--system"]);
    }
    if name == "pipx" {
        return first_operand_in(words, &["install", "inject", "upgrade", "upgrade-all", "uninstall", "reinstall-all"]);
    }
    if name == "installer" {
        return has_flag(words, &["-pkg"]);
    }
    if name == "xcode-select" {
        return has_flag(words, &["--install", "-s", "--switch", "-r", "--reset"]);
    }
    name == "softwareupdate" && has_flag(words, &["-i", "--install", "-ia", "--all"])
}

const DISKUTIL_READS: &[&str] = &["list", "info", "activity", "listFilesystems"];

fn machine_destructive(words: &[String]) -> bool {
    let name = program(words);
    match name {
        _ if name.starts_with("mkfs") || name.starts_with("newfs") => true,
        "fdisk" | "sfdisk" | "parted" | "wipefs" | "shutdown" | "reboot" | "halt" | "poweroff" => true,
        "diskutil" => operands(words).first().is_some_and(|verb| !DISKUTIL_READS.contains(verb) && *verb != "apfs") || first_operand_in(words, &["apfs"]) && operands(words).get(1).is_some_and(|verb| verb.starts_with("delete") || verb.starts_with("erase")),
        "dd" => words.iter().any(|word| word.strip_prefix("of=").is_some_and(|target| target.starts_with("/dev/"))),
        "systemctl" => first_operand_in(words, &["poweroff", "reboot", "halt", "suspend", "hibernate", "kexec"]),
        "launchctl" => first_operand_in(words, &["reboot"]),
        "csrutil" => first_operand_in(words, &["disable", "enable", "clear"]),
        "spctl" => has_flag(words, &["--master-disable", "--global-disable"]),
        "nvram" => has_flag(words, &["-c", "-d"]) || operands(words).iter().any(|word| word.contains('=')),
        _ => false,
    }
}

const CREDENTIAL_PATHS: &[&[&str]] = &[
    &[".ssh"],
    &[".aws"],
    &[".gnupg"],
    &[".azure"],
    &[".kube"],
    &[".netrc"],
    &[".git-credentials"],
    &[".pypirc"],
    &[".docker", "config.json"],
    &[".config", "gh"],
    &[".config", "gcloud"],
    &[".cargo", "credentials"],
    &[".cargo", "credentials.toml"],
    &["Library", "Keychains"],
];

/// Whether a path is a store of the user's credentials (`~/.ssh`, `~/.aws`, a keychain, …).
pub fn credential_path(word: &str) -> bool {
    let word = word.split_once('=').map_or(word, |(_, value)| value);
    if !(word.contains('/') || word.starts_with('~')) {
        return false;
    }
    let parts: Vec<&str> = word.split('/').filter(|part| !part.is_empty()).collect();
    let home = parts.first().is_some_and(|first| *first == "~" || first.contains("HOME"));
    if home && parts.get(1) == Some(&".npmrc") {
        return true;
    }
    CREDENTIAL_PATHS.iter().any(|location| parts.windows(location.len()).any(|window| window == *location))
}

fn credential_command(words: &[String]) -> bool {
    let name = program(words);
    let verbs = operands(words);
    let verb = verbs.first().copied().unwrap_or_default();
    let second = verbs.get(1).copied().unwrap_or_default();
    match name {
        "security" => matches!(verb, "find-generic-password" | "find-internet-password" | "dump-keychain" | "export" | "unlock-keychain"),
        "gcloud" => verbs.iter().any(|word| word.starts_with("print-access-token") || word.starts_with("print-identity-token")),
        "az" => verb == "account" && second == "get-access-token",
        "aws" => (verb == "configure" && matches!(second, "get" | "export-credentials")) || (verb == "sts" && second == "get-session-token") || second == "get-login-password",
        "op" => matches!(verb, "read" | "inject" | "signin") || (verb == "item" && second == "get"),
        "vault" => matches!(verb, "read" | "login") || (verb == "kv" && second == "get") || (verb == "token" && second == "create"),
        "git" => verb == "credential",
        "heroku" => verb == "auth:token",
        "firebase" => verb == "login:ci",
        "npm" => verb == "token",
        _ => false,
    }
}

const CLOUD_LOGINS: &[&str] = &["gcloud", "aws", "az", "kubectl", "firebase", "doctl", "fly", "heroku", "vercel"];

fn production_change(words: &[String]) -> bool {
    let name = program(words);
    let verb = operands(words).first().copied().unwrap_or_default();
    let second = operands(words).get(1).copied().unwrap_or_default();
    match name {
        "terraform" | "tofu" => matches!(verb, "apply" | "destroy" | "import" | "taint" | "untaint") || (verb == "state" && matches!(second, "rm" | "mv" | "push" | "replace-provider")),
        "pulumi" => matches!(verb, "up" | "update" | "destroy" | "import" | "refresh" | "cancel"),
        "helm" => matches!(verb, "install" | "upgrade" | "uninstall" | "delete" | "rollback"),
        "docker" | "podman" => verb == "push",
        "npm" | "pnpm" | "yarn" | "bun" => verb == "publish" || (verb == "dist-tag" && second != "ls"),
        "cargo" => matches!(verb, "publish" | "yank" | "owner"),
        "gem" => verb == "push",
        "twine" => verb == "upload",
        "wrangler" | "netlify" | "serverless" | "sls" => matches!(verb, "deploy" | "publish"),
        _ if CLOUD_LOGINS.iter().any(|login| investigation_login_programs().get(name).map(String::as_str) == Some(*login)) => {
            !operands(words).is_empty() && live_command_effect(words) == Some(LiveEffect::Write)
        }
        _ => false,
    }
}

/// The git subcommands a read-only run may use: they read history, the diff, or fetch.
pub(crate) const READ_ONLY_GIT_COMMANDS: &[&str] = &[
    "status", "diff", "log", "show", "blame", "rev-parse", "ls-files", "grep", "rev-list", "merge-base", "merge-tree", "cat-file", "show-ref", "describe", "shortlog", "range-diff", "fetch",
    "ls-remote", "ls-tree", "clone", "help", "version", "--version", "for-each-ref", "name-rev", "count-objects", "check-ignore", "var",
];

fn read_only_run_write(words: &[String]) -> bool {
    match program(words) {
        "git" => words.get(1).is_some_and(|subcommand| !READ_ONLY_GIT_COMMANDS.contains(&subcommand.as_str())),
        "gh" => !gh_only_reads(words),
        _ => false,
    }
}

const TEMP_ROOTS: &[&str] = &["/tmp", "/private/tmp", "/var/folders", "/private/var/folders", "/dev/null", "/dev/stdout", "/dev/stderr", "/dev/fd", "/dev/tty"];
/// Where a run never writes even when its workspace is unknown.
const SYSTEM_ROOTS: &[&str] = &["/etc", "/usr", "/bin", "/sbin", "/System", "/Library", "/opt", "/Applications", "/var", "/private/etc", "/boot", "/lib"];

/// A path, lexically normalised; `~` stays a symbolic home.
fn normalise(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != ".." && *last != "~") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

fn under(path: &str, root: &str) -> bool {
    let root = root.trim_end_matches('/');
    !root.is_empty() && (path == root || path.starts_with(&format!("{root}/")))
}

/// A path written to as the run sees it: `~` and `$HOME` are home, other variables are unknown (`None`).
fn resolve(path: &str, cwd: Option<&str>) -> Option<String> {
    let path = path.trim();
    for home in ["$HOME", "${HOME}"] {
        if let Some(rest) = path.strip_prefix(home) {
            return Some(normalise(&format!("~{rest}")));
        }
    }
    if path.starts_with('$') {
        return None;
    }
    if path == "~" || path.starts_with("~/") || path.starts_with('/') {
        return Some(normalise(path));
    }
    if path.starts_with('~') {
        return Some("~".into());
    }
    cwd.map(|cwd| normalise(&format!("{cwd}/{path}")))
}

fn outside_workspace(path: &str, cwd: Option<&str>, scope: &RunScope) -> bool {
    let Some(resolved) = resolve(path, cwd) else { return false };
    if resolved == "~" || resolved.starts_with("~/") {
        return true;
    }
    if !resolved.starts_with('/') {
        return resolved.starts_with("..") && scope.workspace.is_some();
    }
    let workspace = scope.workspace.as_deref().map(normalise);
    let inside = workspace.iter().chain(scope.writable.iter()).any(|root| under(&resolved, &normalise(root))) || TEMP_ROOTS.iter().any(|root| under(&resolved, root));
    if inside {
        return false;
    }
    workspace.is_some() || resolved == "/" || SYSTEM_ROOTS.iter().any(|root| under(&resolved, root))
}

/// The files a command writes or deletes, as it names them.
fn written_paths(words: &[String]) -> Vec<String> {
    let name = program(words);
    let operands: Vec<&str> = operands(words);
    let picked: Vec<&str> = match name {
        "rm" | "rmdir" | "unlink" | "touch" | "mkdir" | "tee" | "truncate" | "shred" | "mv" => operands,
        "chmod" | "chown" | "chgrp" => operands.into_iter().skip(1).collect(),
        "cp" | "ln" | "install" | "rsync" => operands.last().copied().into_iter().collect(),
        "sed" | "perl" if words.iter().skip(1).any(|word| word.starts_with("-i") || word == "--in-place") => {
            let script_given = has_flag(words, &["-e", "-f", "--expression", "--file"]);
            operands.into_iter().skip(if script_given { 0 } else { 1 }).collect()
        }
        "dd" => return words.iter().filter_map(|word| word.strip_prefix("of=")).filter(|target| !target.starts_with("/dev/")).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    picked.into_iter().map(str::to_owned).collect()
}

/// `sudo …`, or a wrapper running it (`env sudo …`, `timeout 5 sudo …`).
fn elevates(segment: &[String]) -> bool {
    let basename = |word: &str| word.rsplit('/').next().unwrap_or(word).to_owned();
    segment
        .iter()
        .take_while(|word| {
            let name = basename(word);
            ELEVATING.contains(&name.as_str()) || WRAPPERS.contains(&name.as_str()) || word.starts_with('-') || word.contains('=') || word.chars().all(|c| c.is_ascii_digit() || c == '.')
        })
        .any(|word| ELEVATING.contains(&basename(word).as_str()))
}

fn check_command(words: &[String], cwd: Option<&str>, scope: &RunScope) -> Option<&'static str> {
    if machine_destructive(words) {
        return Some(MACHINE_DESTRUCTIVE);
    }
    if machine_wide_install(words) {
        return Some(MACHINE_WIDE_INSTALL);
    }
    if (!scope.on_target && credential_command(words)) || words.iter().skip(1).any(|word| credential_path(word)) {
        return Some(CREDENTIAL_ACCESS);
    }
    if !scope.on_target && production_change(words) {
        return Some(PRODUCTION_CHANGE);
    }
    if written_paths(words).iter().any(|path| outside_workspace(path, cwd, scope)) {
        return Some(WRITE_OUTSIDE_WORKSPACE);
    }
    if scope.role == RunRole::ReadOnly && read_only_run_write(words) {
        return Some(READ_ONLY_RUN_WRITES);
    }
    None
}

fn next_cwd(words: &[String], cwd: Option<String>) -> Option<String> {
    if program(words) != "cd" {
        return cwd;
    }
    match operands(words).first() {
        None => Some("~".into()),
        Some(target) => resolve(target, cwd.as_deref()),
    }
}

/// The first restricted operation a shell command performs, if any.
pub fn shell_restriction(command: &str, scope: &RunScope) -> Option<Restriction> {
    let ShellCommand { segments, redirects, .. } = parse_shell(command);
    let mut cwd = scope.cwd.clone().or_else(|| scope.workspace.clone());
    for (index, segment) in segments.iter().enumerate() {
        if elevates(segment) {
            return Some(Restriction { rule: restricted_operation(ELEVATED_PRIVILEGES), part: segment.join(" ") });
        }
        for words in expanded_commands(segment) {
            if let Some(id) = check_command(&words, cwd.as_deref(), scope) {
                return Some(Restriction { rule: restricted_operation(id), part: segment.join(" ") });
            }
        }
        for redirect in redirects.iter().filter(|redirect| redirect.segment == index) {
            if credential_path(&redirect.path) {
                return Some(Restriction { rule: restricted_operation(CREDENTIAL_ACCESS), part: format!("{} {}", segment.join(" "), redirect.path) });
            }
            if redirect.writes && outside_workspace(&redirect.path, cwd.as_deref(), scope) {
                return Some(Restriction { rule: restricted_operation(WRITE_OUTSIDE_WORKSPACE), part: format!("{} > {}", segment.join(" "), redirect.path) });
            }
        }
        cwd = next_cwd(segment, cwd);
    }
    let trailing = redirects.iter().filter(|redirect| redirect.segment >= segments.len());
    for redirect in trailing {
        if redirect.writes && outside_workspace(&redirect.path, cwd.as_deref(), scope) {
            return Some(Restriction { rule: restricted_operation(WRITE_OUTSIDE_WORKSPACE), part: format!("> {}", redirect.path) });
        }
    }
    None
}

/// The first restricted operation a command on an approved investigate target performs; the target has no workspace.
pub fn target_restriction(command: &str) -> Option<Restriction> {
    shell_restriction(command, &RunScope { on_target: true, ..RunScope::default() })
}

/// Whether a shell command names a file it writes or deletes outside the temporary folder.
pub fn shell_writes_files(command: &str) -> bool {
    let lasting = |path: &str| {
        let path = path.trim();
        if path.starts_with('$') && !path.starts_with("$HOME") && !path.starts_with("${HOME}") {
            return false;
        }
        !resolve(path, Some("")).is_some_and(|resolved| TEMP_ROOTS.iter().any(|root| under(&resolved, root)))
    };
    let ShellCommand { segments, redirects, .. } = parse_shell(command);
    redirects.iter().any(|redirect| redirect.writes && lasting(&redirect.path))
        || segments.iter().flat_map(|segment| expanded_commands(segment)).any(|words| written_paths(&words).iter().any(|path| lasting(path)))
}

/// What the run is told when a call is refused: the rule, why, and another route.
pub fn restriction_message(restriction: &Restriction) -> String {
    let rule = restriction.rule;
    format!(
        "Autopilot refused `{}` under the restricted operation `{}` ({}): {}. Instead: {}. Only this operation is restricted; everything else, including builds, tests, inspection and local servers, runs without asking, so continue another way.",
        crate::js::truncate(&restriction.part, 200),
        rule.id,
        rule.label,
        rule.why,
        rule.instead,
    )
}

/// What an unattended turn (a review or discovery) is told when a call would need a person: nobody is there to ask.
pub fn unattended_refusal(what: &str, why: &str) -> String {
    format!(
        "Nobody watches this turn to approve {what}: {why}. Continue without it and take another route; it is not a reason to report the review blocked. Builds, tests, inspection and local servers run without asking."
    )
}

/// The line a read-only turn keeps for its verdict: what was refused and under which rule.
pub fn restriction_note(restriction: &Restriction) -> String {
    format!("`{}` (restricted operation {})", crate::js::truncate(&restriction.part, 200), restriction.rule.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(role: RunRole) -> RunScope {
        RunScope { workspace: Some("/work/ws".into()), cwd: Some("/work/ws".into()), writable: vec!["/home/u/.toolchains".into()], role, on_target: false }
    }

    fn refused(command: &str, role: RunRole) -> Option<&'static str> {
        shell_restriction(command, &scope(role)).map(|restriction| restriction.rule.id.as_str())
    }

    #[test]
    fn ordinary_work_runs_in_every_role() {
        for command in [
            "cargo test -p autopilot-contracts -p autopilot-server -p autopilot-worker 2>&1 | tee /tmp/cargo-test.log",
            "AUTOPILOT_REQUIRE_WASM_PLUGINS=1 cargo test --workspace --features autopilot-contracts/docs",
            "lsof -nP -iTCP:3055 -sTCP:LISTEN",
            "sed -n '1,120p' apps/server/src/main.rs",
            "PORT=3055 DATA_DIR=.data-preview/review pnpm dev > /tmp/preview.log 2>&1 &",
            "curl -s http://127.0.0.1:3055/api/health",
            "ps aux | grep autopilot-server",
            "pkill -f 'pnpm dev'",
            "rm -rf .data-preview/review target/tmp",
            "python3 -c 'print(1)' > out.json",
            "mkdir -p $TMPDIR/shots && cp a.png $TMPDIR/shots/",
            "pnpm install --frozen-lockfile",
            "CARGO_HOME=$AUTOPILOT_TOOLCHAIN_HOME/cargo cargo install cargo-nextest",
            "git status && git log --oneline -5 && git diff main...HEAD",
            "gh pr view 12 --json state && gh pr checks 12 && gh api repos/o/r/pulls/12",
            "echo $(git rev-parse HEAD)",
            "docker ps && docker compose up -d",
            "kubectl get pods",
            "grep -rn '.ssh' src",
            "aws --version",
        ] {
            for role in [RunRole::Change, RunRole::ReadOnly] {
                assert_eq!(refused(command, role), None, "{command} ({role:?})");
            }
        }
    }

    #[test]
    fn a_change_run_uses_git_freely_on_its_branch() {
        for command in ["git commit -am x", "git checkout -b topic", "git rebase origin/main", "git reset --hard HEAD~1", "gh issue comment 3 -b hi"] {
            assert_eq!(refused(command, RunRole::Change), None, "{command}");
        }
    }

    #[test]
    fn every_example_is_refused_by_its_own_rule() {
        for rule in restricted_operations() {
            for example in &rule.examples {
                assert_eq!(refused(example, RunRole::ReadOnly), Some(rule.id.as_str()), "{example}");
            }
        }
    }

    #[test]
    fn writes_outside_the_workspace_are_found_through_cd_redirects_and_wrappers() {
        for command in ["cd .. && rm -rf other", "cd ~ && touch x", "echo hi > ../sibling/file", "bash -c 'rm -rf /etc/hosts'", "timeout 5 cp a /usr/local/bin/a", "sed -i '' s/a/b/ ~/.gitconfig"] {
            assert_eq!(refused(command, RunRole::Change), Some(WRITE_OUTSIDE_WORKSPACE), "{command}");
        }
        assert_eq!(refused("cp a.bin /home/u/.toolchains/bin/a", RunRole::Change), None);
        assert_eq!(refused("cd apps/server && rm -rf target/debug", RunRole::Change), None);
    }

    #[test]
    fn without_a_known_workspace_only_home_and_system_folders_are_outside() {
        let unknown = RunScope::default();
        assert!(shell_restriction("rm -rf /some/checkout/target", &unknown).is_none());
        assert_eq!(shell_restriction("rm -rf ~/Documents", &unknown).map(|r| r.rule.id.as_str()), Some(WRITE_OUTSIDE_WORKSPACE));
        assert_eq!(shell_restriction("cp x /usr/local/bin/x", &unknown).map(|r| r.rule.id.as_str()), Some(WRITE_OUTSIDE_WORKSPACE));
    }

    #[test]
    fn the_refusal_names_the_rule_why_and_another_route() {
        let restriction = shell_restriction("pnpm test && sudo make install", &scope(RunRole::Change)).unwrap();
        let message = restriction_message(&restriction);
        assert!(message.contains("`sudo make install`"), "{message}");
        assert!(message.contains("restricted operation `elevated-privileges`"), "{message}");
        assert!(message.contains("Instead: install tools without root"), "{message}");
        assert_eq!(restriction_note(&restriction), "`sudo make install` (restricted operation elevated-privileges)");
    }

    #[test]
    fn on_an_approved_target_only_the_machine_rules_apply() {
        for command in ["kubectl apply -f x.yaml", "gcloud auth print-access-token", "git checkout main", "tail -f /var/log/app.log"] {
            assert!(target_restriction(command).is_none(), "{command}");
        }
        for (command, rule) in [("sudo lsof -i :80", ELEVATED_PRIVILEGES), ("cat ~/.ssh/id_rsa", CREDENTIAL_ACCESS), ("rm -rf ~/Library/Caches/app", WRITE_OUTSIDE_WORKSPACE), ("brew install jq", MACHINE_WIDE_INSTALL)] {
            assert_eq!(target_restriction(command).map(|restriction| restriction.rule.id.as_str()), Some(rule), "{command}");
        }
    }

    #[test]
    fn writing_files_is_told_apart_from_reading_and_scratch_output() {
        for command in ["rm -rf build", "echo x > notes.md", "sed -i s/a/b/ src/lib.rs", "cp a b"] {
            assert!(shell_writes_files(command), "{command}");
        }
        for command in ["cargo test 2>&1 | tee /tmp/log", "lsof -i :3055", "grep -rn x src > /dev/null", "mkdir -p $TMPDIR/x"] {
            assert!(!shell_writes_files(command), "{command}");
        }
    }

    #[test]
    fn rule_ids_are_unique_and_every_rule_has_a_reason_and_a_route() {
        let ids: std::collections::BTreeSet<&str> = restricted_operations().iter().map(|rule| rule.id.as_str()).collect();
        assert_eq!(ids.len(), restricted_operations().len());
        for rule in restricted_operations() {
            assert!(!rule.why.is_empty() && !rule.instead.is_empty() && !rule.examples.is_empty(), "{}", rule.id);
        }
    }

    #[test]
    fn the_documentation_lists_every_rule() {
        let doc = include_str!("../../../docs/agent-permissions.md");
        for rule in restricted_operations() {
            assert!(doc.contains(&format!("`{}`", rule.id)), "docs/agent-permissions.md names {}", rule.id);
            assert!(doc.contains(&rule.why), "docs/agent-permissions.md gives the reason for {}", rule.id);
        }
    }
}
