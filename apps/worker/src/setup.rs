//! Installing a checkout's dependencies before the agent starts.
//!
//! A new worktree has nothing installed. Leaving that to the agent meant a
//! run could skip it and report its checks as unverified, so the worker does
//! it: the playbook's `setup` command, or one worked out from the lockfile.
//! It runs again only when the lockfile (or the command) changes; the
//! fingerprint of the last install is kept in the worktree's own git dir.
//! The outcome reaches the agent as a note, and a failure names its error.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use autopilot_contracts::command_line::split_command_line;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

/// How long an install may take before it is given up.
const SETUP_LIMIT: Duration = Duration::from_secs(15 * 60);
/// The end of the output kept for a failure.
const OUTPUT_TAIL: usize = 1500;

/// Lockfiles and the install each one implies, first match wins.
const DETECTED: &[(&str, &str)] = &[
    ("pnpm-lock.yaml", "pnpm install --frozen-lockfile --prefer-offline"),
    ("bun.lock", "bun install --frozen-lockfile"),
    ("bun.lockb", "bun install --frozen-lockfile"),
    ("yarn.lock", "yarn install --frozen-lockfile"),
    ("package-lock.json", "npm ci --prefer-offline"),
    ("uv.lock", "uv sync --frozen"),
];

/// What an install did, for the agent and the run's activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setup {
    /// No playbook command and no known lockfile.
    Nothing,
    /// The last install in this worktree used the same lockfile and command.
    UpToDate { command: String },
    Installed { command: String },
    Failed { command: String, error: String },
}

impl Setup {
    /// The line the agent reads at the top of its task; `None` when there is nothing to say.
    pub fn note(&self) -> Option<String> {
        match self {
            Setup::Nothing => None,
            Setup::UpToDate { command } | Setup::Installed { command } => {
                Some(format!("Dependencies are installed: the platform ran `{command}` in this checkout before you started."))
            }
            Setup::Failed { command, error } => Some(format!(
                "Installing dependencies failed before you started: `{command}` said:\n{error}\nFix what stops the install and run it again before building or testing; checks that need dependencies are not verified until it works."
            )),
        }
    }
}

/// The install command for `worktree`: the playbook's, else the one its lockfile implies.
pub fn command_for(worktree: &Path, explicit: Option<&str>) -> Option<String> {
    if let Some(command) = explicit.map(str::trim).filter(|command| !command.is_empty()) {
        return Some(command.to_owned());
    }
    DETECTED.iter().find(|(lockfile, _)| worktree.join(lockfile).is_file()).map(|(_, command)| (*command).to_owned())
}

/// What decides whether an install is still current: the command and every lockfile present.
fn fingerprint(worktree: &Path, command: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(command.as_bytes());
    for (lockfile, _) in DETECTED {
        if let Ok(bytes) = std::fs::read(worktree.join(lockfile)) {
            hash.update(lockfile.as_bytes());
            hash.update(&bytes);
        }
    }
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Where the last install's fingerprint is kept: in the worktree's own git dir, never in the checkout.
async fn marker(worktree: &Path) -> Option<PathBuf> {
    let dir = autopilot_worker_kit::git::git(worktree, &["rev-parse", "--absolute-git-dir"]).await.ok()?;
    Some(PathBuf::from(dir.trim()).join("autopilot-setup"))
}

/// Install `worktree`'s dependencies unless the last install there is still current.
pub async fn prepare(worktree: &Path, explicit: Option<&str>, env: &[(String, String)], on_progress: &(dyn Fn(&str) + Sync)) -> Setup {
    let Some(command) = command_for(worktree, explicit) else { return Setup::Nothing };
    let print = fingerprint(worktree, &command);
    let marker = marker(worktree).await;
    if let Some(path) = marker.as_ref() {
        if tokio::fs::read_to_string(path).await.ok().as_deref().map(str::trim) == Some(print.as_str()) {
            on_progress(&format!("Dependencies are up to date (`{command}`)"));
            return Setup::UpToDate { command };
        }
    }
    on_progress(&format!("Installing dependencies: `{command}`"));
    match run(worktree, &command, env).await {
        Ok(()) => {
            if let Some(path) = marker.as_ref() {
                let _ = tokio::fs::write(path, &print).await;
            }
            on_progress(&format!("Installed dependencies (`{command}`)"));
            Setup::Installed { command }
        }
        Err(error) => {
            if let Some(path) = marker.as_ref() {
                let _ = tokio::fs::remove_file(path).await;
            }
            on_progress(&format!("Installing dependencies failed (`{command}`): {}", error.lines().last().unwrap_or_default()));
            Setup::Failed { command, error }
        }
    }
}

async fn run(worktree: &Path, command: &str, env: &[(String, String)]) -> Result<(), String> {
    let argv = split_command_line(command);
    let Some((bin, args)) = argv.split_first() else { return Err("The setup command is empty.".into()) };
    let program = autopilot_worker_kit::binaries::which_all(bin, &[]).into_iter().next().unwrap_or_else(|| PathBuf::from(bin));
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .current_dir(worktree)
        .envs(env.iter().map(|(key, value)| (key.as_str(), value.as_str())))
        .env("CI", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| format!("Could not start `{bin}`: {err}. Install it, or set the playbook's setup command."))?;
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let read = async {
        let mut text = Vec::new();
        if let Some(stream) = out.as_mut() {
            let _ = stream.read_to_end(&mut text).await;
        }
        if let Some(stream) = err.as_mut() {
            let _ = stream.read_to_end(&mut text).await;
        }
        let status = child.wait().await;
        (status, String::from_utf8_lossy(&text).into_owned())
    };
    match tokio::time::timeout(SETUP_LIMIT, read).await {
        Err(_) => Err(format!("It did not finish within {} minutes.", SETUP_LIMIT.as_secs() / 60)),
        Ok((Err(err), _)) => Err(format!("It could not be waited for: {err}")),
        Ok((Ok(status), _)) if status.success() => Ok(()),
        Ok((Ok(status), output)) => {
            let start = output.len().saturating_sub(OUTPUT_TAIL);
            let start = (start..=output.len()).find(|i| output.is_char_boundary(*i)).unwrap_or(output.len());
            Err(format!("Exited with {status}.\n{}", output[start..].trim()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        autopilot_worker_kit::git::git(dir.path(), &["init", "-q"]).await.unwrap();
        dir
    }

    #[test]
    fn the_lockfile_decides_the_install_unless_the_playbook_says() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(command_for(dir.path(), None), None);
        std::fs::write(dir.path().join("pnpm-lock.yaml"), "lock").unwrap();
        assert_eq!(command_for(dir.path(), None).as_deref(), Some("pnpm install --frozen-lockfile --prefer-offline"));
        assert_eq!(command_for(dir.path(), Some("  make deps ")).as_deref(), Some("make deps"));
        assert_eq!(command_for(dir.path(), Some("   ")).as_deref(), Some("pnpm install --frozen-lockfile --prefer-offline"));
    }

    #[tokio::test]
    async fn an_install_runs_once_per_lockfile_and_a_failure_says_why() {
        let dir = repo().await;
        std::fs::write(dir.path().join("package-lock.json"), "{}").unwrap();
        let quiet = |_: &str| {};
        let ok = "sh -c 'echo installed > installed.txt'";
        assert_eq!(prepare(dir.path(), Some(ok), &[], &quiet).await, Setup::Installed { command: ok.into() });
        assert!(dir.path().join("installed.txt").is_file());
        assert_eq!(prepare(dir.path(), Some(ok), &[], &quiet).await, Setup::UpToDate { command: ok.into() });

        std::fs::write(dir.path().join("package-lock.json"), "{\"changed\":true}").unwrap();
        assert_eq!(prepare(dir.path(), Some(ok), &[], &quiet).await, Setup::Installed { command: ok.into() }, "a new lockfile installs again");

        let bad = "sh -c 'echo ERR_PNPM_NO_LOCKFILE >&2; exit 3'";
        let Setup::Failed { error, .. } = prepare(dir.path(), Some(bad), &[], &quiet).await else { panic!("expected a failure") };
        assert!(error.contains("ERR_PNPM_NO_LOCKFILE"), "{error}");
        let note = Setup::Failed { command: bad.into(), error }.note().unwrap();
        assert!(note.starts_with("Installing dependencies failed before you started"));
        assert_eq!(prepare(dir.path(), Some(bad), &[], &quiet).await.note().map(|n| n.contains("failed")), Some(true), "a failure is tried again next time");
    }
}
