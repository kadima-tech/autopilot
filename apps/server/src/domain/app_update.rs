//! The control plane's own build and its updates: `GET /api/version`,
//! `GET /api/updates` (which doubles as the automatic-update tick) and the
//! `app.update` command. Port of `AppUpdater`, `countActiveRuns` and
//! `activeRunRefusal` in `apps/plugin-host/src/domain/app-update.ts`, the pure rules
//! of `update-compare.ts`, and `resolveUpdateAction` in `app-settings.ts`.
//!
//! The running commit is read once, when this process starts, from the
//! checkout it runs in (its working directory), falling back to
//! `AUTOPILOT_COMMIT`, which a container image sets at build time. Applying
//! an update pulls `origin/main` into that checkout, installs dependencies
//! when the lockfile changed and writes `DATA_DIR/restart.request`, on which
//! the dev supervisor (`scripts/dev.mjs`) rebuilds and restarts this server.
//! The TypeScript API keeps `countActiveRuns` and `activeRunRefusal` for the
//! app-bundle update route and reads its own start commit for design grounding.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::process::Command;
use futures_util::future::{BoxFuture, FutureExt, Shared};

use crate::domain::app_settings::load_app_settings;

pub const MAX_UPDATE_COMMITS: usize = 20;

struct Updater {
    root: PathBuf,
    data_dir: PathBuf,
    branch: String,
    started_at: String,
    sha: Mutex<String>,
    /// Two clients (or a poll and a button press) share one attempt, so the restart request is one write.
    applying: Mutex<Option<Shared<BoxFuture<'static, Applied>>>>,
}

static UPDATER: OnceLock<Updater> = OnceLock::new();

/// A git command's failure, as Node's `execFile` reports it.
struct GitError {
    message: String,
    stderr: String,
}

impl GitError {
    /// `describeError`: the last three lines of stderr, else the message.
    fn describe(&self) -> String {
        let stderr = self.stderr.trim();
        if stderr.is_empty() {
            return self.message.clone();
        }
        let lines: Vec<&str> = stderr.split('\n').collect();
        lines[lines.len().saturating_sub(3)..].join(" ")
    }
}

async fn run(program: &str, args: &[&str], cwd: &Path) -> Result<String, GitError> {
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd).env("GIT_TERMINAL_PROMPT", "0").stdin(std::process::Stdio::null());
    let output = command.output().await.map_err(|err| GitError { message: err.to_string(), stderr: String::new() })?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    Err(GitError { message: format!("Command failed: {program} {}\n{stderr}", args.join(" ")), stderr })
}

async fn git(args: &[&str], cwd: &Path) -> Result<String, GitError> {
    run("git", args, cwd).await
}

/// The commit a container image was built from, when it says.
fn image_commit() -> Option<String> {
    fn usable(sha: &str) -> Option<String> {
        let sha = sha.trim();
        (!sha.is_empty() && sha != "unknown").then(|| sha.to_string())
    }
    std::env::var("AUTOPILOT_COMMIT").ok().and_then(|sha| usable(&sha)).or_else(|| option_env!("AUTOPILOT_COMMIT").and_then(usable))
}

/// Read the running commit and remember where updates apply. Called once at start.
pub async fn init(data_dir: &Path) {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root = git(&["rev-parse", "--show-toplevel"], &cwd).await.map(PathBuf::from).unwrap_or(cwd);
    let started_at = autopilot_contracts::js::now_iso();
    let sha = git(&["rev-parse", "HEAD"], &root).await.unwrap_or_default();
    let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"], &root).await.unwrap_or_default();
    let sha = if sha.is_empty() { image_commit().unwrap_or_default() } else { sha };
    let data_dir = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let _ = UPDATER.set(Updater { root, data_dir, branch, started_at, sha: Mutex::new(sha), applying: Mutex::new(None) });
}

fn updater() -> &'static Updater {
    UPDATER.get().expect("app_update::init runs before the routes")
}

fn current_sha() -> String {
    updater().sha.lock().expect("the version is not poisoned").clone()
}

/// `GET /api/version`.
pub fn snapshot() -> Value {
    let updater = updater();
    json!({ "sha": current_sha(), "branch": updater.branch, "startedAt": updater.started_at })
}

/// Chat turns queued, leased, running or recovering: work an update must not happen underneath.
pub async fn count_active_runs(db: &PgPool) -> sqlx::Result<i64> {
    sqlx::query_scalar("select count(*)::int8 from chat_turns_all where status in ('queued','leased','running','recovering')").fetch_one(db).await
}

/// Why an update is refused while `count` runs are active, or `None` when it may go ahead.
pub fn active_run_refusal(count: i64) -> Option<String> {
    (count > 0).then(|| format!("A run is active ({count} queued, leased, or running). Wait for it to finish or cancel it before updating."))
}

/// `git log --format=%H%x00%cI%x00%s`, one record per line (`parseCommitLog`).
fn parse_commit_log(output: &str) -> Vec<Value> {
    output
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| {
            let mut fields = line.split('\u{0}');
            let sha = fields.next().unwrap_or_default().trim();
            let date = fields.next().unwrap_or_default().trim();
            let subject = fields.next().unwrap_or_default();
            (!sha.is_empty()).then(|| json!({ "sha": sha, "subject": subject, "date": date }))
        })
        .collect()
}

/// Behind means on a different commit with remote commits the local HEAD lacks;
/// a preview ahead of `origin/main` stays quiet instead of offering a downgrade.
fn compare_updates(current: &str, remote: &str, mut commits: Vec<Value>) -> Value {
    let (current, remote) = (current.trim(), remote.trim());
    commits.truncate(MAX_UPDATE_COMMITS);
    let behind = !current.is_empty() && !remote.is_empty() && current.to_lowercase() != remote.to_lowercase() && !commits.is_empty();
    json!({ "behind": behind, "currentSha": current, "remoteSha": remote, "commits": commits })
}

fn update_error(current: &str, error: &str) -> Value {
    json!({ "behind": false, "currentSha": current.trim(), "remoteSha": "", "commits": [], "error": error })
}

async fn check() -> Value {
    let root = &updater().root;
    let current = current_sha();
    let compared: Result<Value, String> = async {
        git(&["fetch", "--quiet", "origin", "main"], root).await.map_err(|err| err.describe())?;
        // A checkout without a remote-tracking refspec only moves FETCH_HEAD.
        let remote = match git(&["rev-parse", "--verify", "origin/main^{commit}"], root).await {
            Ok(remote) => remote,
            Err(_) => git(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"], root).await.map_err(|err| err.describe())?,
        };
        if current.is_empty() {
            return Err("The running commit is unknown".to_string());
        }
        let range = format!("{current}..{remote}");
        let log = git(&["log", "--format=%H%x00%cI%x00%s", "--max-count=20", &range], root).await.map_err(|err| err.describe())?;
        Ok(compare_updates(&current, &remote, parse_commit_log(&log)))
    }
    .await;
    compared.unwrap_or_else(|error| update_error(&current, &error))
}

type Applied = Result<Value, String>;

/// `app.update`: update the running checkout, but never underneath active work.
pub async fn apply_app_update(db: &PgPool) -> anyhow::Result<Applied> {
    if let Some(refusal) = active_run_refusal(count_active_runs(db).await?) {
        return Ok(Err(refusal));
    }
    let updater = updater();
    let (attempt, first) = {
        let mut applying = updater.applying.lock().expect("the update attempt is not poisoned");
        match applying.as_ref() {
            Some(attempt) => (attempt.clone(), false),
            None => {
                let attempt = apply_once().boxed().shared();
                *applying = Some(attempt.clone());
                (attempt, true)
            }
        }
    };
    let applied = attempt.await;
    if first {
        *updater.applying.lock().expect("the update attempt is not poisoned") = None;
    }
    Ok(applied)
}

async fn apply_once() -> Applied {
    let updater = updater();
    let root = &updater.root;
    let sha_before = git(&["rev-parse", "HEAD"], root).await.unwrap_or_else(|_| current_sha());
    let applied: Result<String, GitError> = async {
        git(&["pull", "--ff-only", "origin", "main"], root).await?;
        let sha_after = git(&["rev-parse", "HEAD"], root).await?;
        if lockfile_changed(root, &sha_before, &sha_after).await {
            run("pnpm", &["install", "--frozen-lockfile"], root).await?;
        }
        let request = json!({ "requestedAt": autopilot_contracts::js::now_iso(), "shaBefore": sha_before, "shaAfter": sha_after });
        let write = async {
            tokio::fs::create_dir_all(&updater.data_dir).await?;
            tokio::fs::write(updater.data_dir.join("restart.request"), request.to_string()).await
        };
        write.await.map_err(|err| GitError { message: err.to_string(), stderr: String::new() })?;
        Ok(sha_after)
    }
    .await;
    match applied {
        Ok(sha_after) => {
            *updater.sha.lock().expect("the version is not poisoned") = sha_after.clone();
            Ok(json!({ "shaBefore": sha_before, "shaAfter": sha_after, "restarted": true }))
        }
        Err(err) => Err(err.describe()),
    }
}

async fn lockfile_changed(root: &Path, before: &str, after: &str) -> bool {
    if before == after {
        return false;
    }
    let changed = git(&["diff", "--name-only", before, after, "--", "pnpm-lock.yaml"], root).await.unwrap_or_default();
    changed.split('\n').any(|line| line.trim() == "pnpm-lock.yaml")
}

/// `GET /api/updates`: the update status, applying it when automatic updates
/// are on and no run is active. Applying here keeps the decision where active
/// runs are visible, so an update never fires as a side effect of a run finishing.
pub async fn poll(db: &PgPool) -> anyhow::Result<Value> {
    let auto_update = load_app_settings(db).await?.auto_update;
    let mut active_runs = count_active_runs(db).await?;
    let mut status = check().await;
    let behind = status["behind"] == Value::Bool(true);
    let mut applied = false;
    let mut auto_update_error = None;
    if behind && auto_update && active_runs == 0 {
        match apply_app_update(db).await? {
            Ok(_) => applied = true,
            Err(error) => {
                auto_update_error = Some(error);
                // A run can be queued between the count and the command's own guard.
                active_runs = count_active_runs(db).await?;
            }
        }
    }
    status["behind"] = json!(behind && !applied);
    status["autoUpdate"] = json!(auto_update);
    status["activeRuns"] = json!(active_runs);
    status["waitingForRun"] = json!(!applied && auto_update && behind && active_runs > 0);
    status["applied"] = json!(applied);
    if let Some(error) = auto_update_error {
        status["autoUpdateError"] = json!(error);
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_checkout_ahead_of_the_remote_is_not_behind() {
        let commits = parse_commit_log("abc\u{0}2026-01-01T00:00:00Z\u{0}Fix it\r\n\n");
        assert_eq!(commits, vec![json!({ "sha": "abc", "subject": "Fix it", "date": "2026-01-01T00:00:00Z" })]);
        assert_eq!(compare_updates("aaa", "bbb", commits.clone())["behind"], json!(true));
        assert_eq!(compare_updates("aaa", "AAA", commits)["behind"], json!(false));
        assert_eq!(compare_updates("aaa", "bbb", Vec::new())["behind"], json!(false));
    }

    #[test]
    fn a_failed_git_command_says_its_last_lines() {
        let err = GitError { message: "Command failed".into(), stderr: "fatal: one\nfatal: two\n\nthree\nfour\n".into() };
        assert_eq!(err.describe(), " three four");
        assert_eq!(GitError { message: "Command failed".into(), stderr: " ".into() }.describe(), "Command failed");
        assert_eq!(active_run_refusal(0), None);
    }
}
