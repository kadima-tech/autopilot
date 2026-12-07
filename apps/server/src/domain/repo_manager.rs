//! Port of the mirror half of `apps/plugin-host/src/domain/repo-manager.ts`: where
//! the mirrors and checkouts are, the git reads the diff routes make, and the
//! mirror writes (cloning, configuring, fetching, fast-forwarding), run with
//! the same arguments, environment, timeouts and error text as there.
//!
//! A write holds the mirror's advisory lock (`MIRROR_LOCK_KEY`), which the
//! TypeScript `RepoManager` takes too, so the two processes never write one
//! mirror at once. A fetch or clone carries the forge's credential, which only
//! the TypeScript API's forge plugin has (`providers::forge_git_env`). The
//! checkout writes a workstream lease and its completion make (`resetTo`,
//! `commitAll`, `mergeFastForward`, the completion's diff reads and
//! `checkMerge`) are here too, for the Rust run lifecycle; the TypeScript
//! `RepoManager` keeps its copies for the runs it still owns.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use autopilot_contracts::git_access::MIRROR_LOCK_KEY;
use autopilot_contracts::schema::js_trim;
use regex::Regex;
use serde::Serialize;
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres};
use tokio::io::AsyncReadExt;

use crate::domain::ids::random_uuid;
use crate::domain::providers::forge_git_env;
use crate::domain::worker_hub::WorkerHub;

/// `GIT_NETWORK_TIMEOUT_MS`: generous, since the control plane may be a small machine cloning a large repository.
pub const GIT_NETWORK_TIMEOUT_MS: u64 = 30 * 60 * 1000;

/// Node's `maxBuffer` for one git command's output.
const MAX_BUFFER: usize = 64 * 1024 * 1024;

/// What `ensureMirrorConfig` writes on every `prepareMirror`.
const MIRROR_CONFIG: [(&str, &str); 9] = [
    ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
    ("gc.auto", "0"),
    ("maintenance.auto", "false"),
    ("pack.threads", "1"),
    ("pack.windowMemory", "64m"),
    ("pack.deltaCacheSize", "32m"),
    ("core.packedGitLimit", "128m"),
    ("core.packedGitWindowSize", "16m"),
    ("core.deltaBaseCacheLimit", "32m"),
];

pub fn mirror_path(data_dir: &Path, repo_id: &str) -> PathBuf {
    data_dir.join("repos").join(format!("{repo_id}.git"))
}

pub fn home_path(data_dir: &Path, workstream_id: &str) -> PathBuf {
    data_dir.join("worktrees").join(workstream_id).join("home")
}

/// `mainPath`: a repository's main-branch checkout, for the planning view's
/// terminals: beside, never inside, the workstream worktrees.
pub fn main_path(data_dir: &Path, repo_id: &str) -> PathBuf {
    data_dir.join("main").join(repo_id)
}

async fn read_capped(mut pipe: impl tokio::io::AsyncRead + Unpin) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    let mut buffer = vec![0u8; 64 * 1024];
    while let Ok(read) = pipe.read(&mut buffer).await {
        if read == 0 {
            break;
        }
        out.extend_from_slice(&buffer[..read]);
        if out.len() > MAX_BUFFER {
            return (out, true);
        }
    }
    (out, false)
}

/// `git(args)`: trimmed stdout, or the message Node's `execFile` failed with.
pub async fn git(args: &[&str]) -> Result<String, String> {
    git_with(args, &[], 0).await
}

fn format_timeout(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{} minutes", (ms as f64 / 60_000.0).round())
    } else {
        format!("{ms} ms")
    }
}

enum Failure {
    Killed,
    Buffer(String),
    Message(String),
}

/// `git(args, undefined, extraEnv, timeoutMs)`; a timeout of 0 means none.
pub async fn git_with(args: &[&str], extra_env: &[(String, String)], timeout_ms: u64) -> Result<String, String> {
    let run = run_git(args, extra_env);
    let outcome = if timeout_ms == 0 {
        run.await
    } else {
        tokio::time::timeout(Duration::from_millis(timeout_ms), run).await.unwrap_or(Err(Failure::Killed))
    };
    outcome.map_err(|failure| match failure {
        // Node marks a child it killed for its buffer as `killed` too, which the timeout branch reads.
        Failure::Killed | Failure::Buffer(_) if timeout_ms > 0 => {
            let operation = if args.contains(&"clone") { "clone" } else { "fetch" };
            format!(
                "git {operation} did not finish within {} and was stopped; the remote may be unreachable or too slow",
                format_timeout(timeout_ms)
            )
        }
        Failure::Killed => "git was stopped".into(),
        Failure::Buffer(message) | Failure::Message(message) => message,
    })
}

fn git_command(args: &[&str], extra_env: &[(String, String)]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("git");
    command.args(args).envs(extra_env.iter().map(|(name, value)| (name, value))).env("GIT_TERMINAL_PROMPT", "0");
    for (name, default) in [
        ("GIT_AUTHOR_NAME", "Autopilot"),
        ("GIT_AUTHOR_EMAIL", "agent@localhost"),
        ("GIT_COMMITTER_NAME", "Autopilot"),
        ("GIT_COMMITTER_EMAIL", "agent@localhost"),
    ] {
        command.env(name, std::env::var_os(name).unwrap_or_else(|| default.into()));
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    command
}

async fn run_git(args: &[&str], extra_env: &[(String, String)]) -> Result<String, Failure> {
    let mut command = git_command(args, extra_env);
    let mut child = command.spawn().map_err(|err| Failure::Message(format!("spawn git ENOENT: {err}")))?;
    let (stdout, stderr) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let ((out, out_over), (err, err_over)) = tokio::join!(read_capped(stdout), read_capped(stderr));
    if out_over || err_over {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(Failure::Buffer(format!("{} maxBuffer length exceeded", if out_over { "stdout" } else { "stderr" })));
    }
    let status = child.wait().await.map_err(|err| Failure::Message(err.to_string()))?;
    if !status.success() {
        return Err(Failure::Message(format!("Command failed: git {}\n{}", args.join(" "), String::from_utf8_lossy(&err))));
    }
    Ok(js_trim(&String::from_utf8_lossy(&out)).to_string())
}

fn at<'a>(repo: &'a Path, rest: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["-C", repo.to_str().unwrap_or_default()];
    args.extend_from_slice(rest);
    args
}

pub async fn has_ref(repo: &Path, reference: &str) -> bool {
    git(&at(repo, &["rev-parse", "--verify", &format!("{reference}^{{commit}}")])).await.is_ok()
}

pub async fn rev_parse(repo: &Path, reference: &str) -> Result<String, String> {
    git(&at(repo, &["rev-parse", &format!("{reference}^{{commit}}")])).await
}

pub async fn is_ancestor(repo: &Path, ancestor: &str, descendant: &str) -> bool {
    git(&at(repo, &["merge-base", "--is-ancestor", ancestor, descendant])).await.is_ok()
}

pub async fn merge_base(repo: &Path, left: &str, right: &str) -> Option<String> {
    let out = git(&at(repo, &["merge-base", left, right])).await.ok()?;
    let first = out.split('\n').next().map(str::trim).unwrap_or_default();
    (!first.is_empty()).then(|| first.to_string())
}

/// Whether `git rev-parse --git-dir` answers in `repo`: the mirror exists.
pub async fn is_repository(repo: &Path) -> bool {
    git(&at(repo, &["rev-parse", "--git-dir"])).await.is_ok()
}

/// Why a mirror write did not happen.
#[derive(Debug)]
pub enum WriteError {
    /// It needs a forge's credential and the TypeScript API, which holds it, is not linked.
    Unlinked,
    /// What the TypeScript write would have failed with.
    Failed(String),
}

impl WriteError {
    pub fn message(self) -> String {
        match self {
            WriteError::Failed(message) => message,
            WriteError::Unlinked => "the control plane could not reach the forge's credential".into(),
        }
    }
}

impl From<String> for WriteError {
    fn from(message: String) -> Self {
        WriteError::Failed(message)
    }
}

/// One mirror's advisory lock on its own connection, closed (which releases the lock) if dropped mid-write.
struct MirrorLock {
    conn: Option<PoolConnection<Postgres>>,
    name: String,
}

impl MirrorLock {
    async fn release(mut self) {
        let Some(mut conn) = self.conn.take() else { return };
        let unlocked = sqlx::query(&format!("select pg_advisory_unlock({MIRROR_LOCK_KEY})")).bind(&self.name).execute(&mut *conn).await;
        if unlocked.is_err() {
            drop(conn.detach());
        }
    }
}

impl Drop for MirrorLock {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            drop(conn.detach());
        }
    }
}

/// One waiter per mirror in this process, so a long write elsewhere holds one pool connection here, not one per request.
static LOCAL_LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Mutex::default);

/// Runs `work` holding the mirror's lock, which `RepoManager.withLock` takes in the TypeScript API too.
pub async fn with_mirror_lock<T>(db: &PgPool, mirror: &Path, work: impl std::future::Future<Output = T>) -> Result<T, String> {
    let name = mirror.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let local = LOCAL_LOCKS.lock().expect("mirror locks").entry(name.clone()).or_default().clone();
    let _local = local.lock().await;
    let mut conn = db.acquire().await.map_err(|err| err.to_string())?;
    sqlx::query(&format!("select pg_advisory_lock({MIRROR_LOCK_KEY})"))
        .bind(&name)
        .execute(&mut *conn)
        .await
        .map_err(|err| err.to_string())?;
    let lock = MirrorLock { conn: Some(conn), name };
    let result = work.await;
    lock.release().await;
    Ok(result)
}

/// What [`Mirrors::ensure_home_checkout`] needs to know of a workstream and its repository.
pub struct HomeCheckout<'a> {
    pub workstream_id: &'a str,
    pub repo_id: &'a str,
    /// The repository's stored `mirror_path`.
    pub stored: &'a Path,
    pub remote_url: Option<&'a str>,
    pub branch: &'a str,
    pub base_branch: &'a str,
}

/// The mirror writes of `RepoManager`, for one control plane's data directory.
pub struct Mirrors<'a> {
    pub db: &'a PgPool,
    pub data_dir: &'a Path,
    pub hub: Option<&'a WorkerHub>,
    pub network_timeout_ms: u64,
}

impl Mirrors<'_> {
    async fn locked<T>(&self, mirror: &Path, work: impl std::future::Future<Output = Result<T, WriteError>>) -> Result<T, WriteError> {
        with_mirror_lock(self.db, mirror, work).await?
    }

    async fn env(&self, remote_url: &str) -> Result<Vec<(String, String)>, WriteError> {
        forge_git_env(self.db, self.hub, remote_url).await
    }

    /// `ensureMirror`: the mirror, cloned from `remote_url` when it is not a repository yet, with its config current.
    pub async fn ensure_mirror(&self, repo_id: &str, remote_url: Option<&str>) -> Result<PathBuf, WriteError> {
        let target = mirror_path(self.data_dir, repo_id);
        self.locked(&target, async {
            if !is_repository(&target).await {
                let Some(remote_url) = remote_url.filter(|url| !url.is_empty()) else {
                    return Err(WriteError::Failed("No remote URL or local source path to clone from".into()));
                };
                self.clone_mirror(remote_url, &target).await?;
            }
            ensure_mirror_config(&target).await?;
            Ok(target.clone())
        })
        .await
    }

    /// `cloneMirror`: into a sibling, renamed into place, so a clone killed half-way never blocks the next attempt.
    async fn clone_mirror(&self, remote_url: &str, target: &Path) -> Result<(), WriteError> {
        let repos_dir = self.data_dir.join("repos");
        let name = target.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        if target.parent() != Some(repos_dir.as_path()) {
            return Err(WriteError::Failed(format!("Refusing to clone outside {}: {}", repos_dir.display(), target.display())));
        }
        tokio::fs::create_dir_all(&repos_dir).await.map_err(|err| err.to_string())?;
        let mut entries = tokio::fs::read_dir(&repos_dir).await.map_err(|err| err.to_string())?;
        let partial_prefix = format!("{name}.partial-");
        while let Ok(Some(entry)) = entries.next_entry().await {
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            if entry_name == name || entry_name.starts_with(&partial_prefix) {
                remove_all(&entry.path()).await;
            }
        }
        let partial = PathBuf::from(format!("{}.partial-{}", target.display(), random_uuid()));
        let cloned = async {
            let env = self.env(remote_url).await?;
            let partial_arg = partial.to_string_lossy();
            git_with(&["clone", "--bare", remote_url, &partial_arg], &env, self.network_timeout_ms).await?;
            tokio::fs::rename(&partial, target).await.map_err(|err| WriteError::Failed(err.to_string()))
        }
        .await;
        if cloned.is_err() {
            remove_all(&partial).await;
        }
        cloned
    }

    /// `prepareMirror`: seeded from a local checkout when there is one, with `origin` still the real remote.
    pub async fn prepare_mirror(&self, repo_id: &str, source_path: Option<&str>, remote_url: Option<&str>) -> Result<PathBuf, WriteError> {
        let mirror = self.ensure_mirror(repo_id, source_path.or(remote_url)).await?;
        if let (Some(_), Some(remote_url)) = (source_path, remote_url) {
            self.set_remote(&mirror, remote_url).await?;
        }
        Ok(mirror)
    }

    /// `setRemote`: `origin` is the real remote, so pushes and base fetches reach it.
    pub async fn set_remote(&self, mirror: &Path, remote_url: &str) -> Result<(), WriteError> {
        self.locked(mirror, async {
            git(&at(mirror, &["remote", "set-url", "origin", remote_url])).await?;
            Ok(ensure_mirror_config(mirror).await?)
        })
        .await
    }

    /// `fetchBase`: one base branch into its tracking ref, answered as `(sha, ref)`.
    pub async fn fetch_base(&self, mirror: &Path, remote_url: &str, base_branch: &str) -> Result<(String, String), WriteError> {
        let tracking = format!("refs/remotes/origin/{base_branch}");
        self.locked(mirror, async {
            let env = self.env(remote_url).await?;
            let refspec = format!("+refs/heads/{base_branch}:{tracking}");
            git_with(&at(mirror, &["fetch", "--no-tags", remote_url, &refspec]), &env, self.network_timeout_ms).await?;
            Ok((rev_parse(mirror, &tracking).await?, tracking.clone()))
        })
        .await
    }

    /// `fetchBranch`: one branch from a local checkout or a remote into the mirror's own branch.
    pub async fn fetch_branch(&self, mirror: &Path, from: &str, branch: &str) -> Result<(), WriteError> {
        self.locked(mirror, async {
            let env = self.env(from).await?;
            let refspec = format!("+refs/heads/{branch}:refs/heads/{branch}");
            git_with(&at(mirror, &["fetch", "--no-tags", from, &refspec]), &env, self.network_timeout_ms).await?;
            Ok(())
        })
        .await
    }

    /// `fastForward`: a compare-and-swap ref update; a target that moved is a conflict, never rewritten.
    pub async fn fast_forward(&self, mirror: &Path, source_ref: &str, target_branch: &str) -> Result<String, WriteError> {
        self.locked(mirror, async {
            let sha = rev_parse(mirror, source_ref).await?;
            let target = format!("refs/heads/{target_branch}");
            let Ok(old) = rev_parse(mirror, &target).await else {
                git(&at(mirror, &["update-ref", &target, &sha])).await?;
                return Ok(sha);
            };
            if old == sha {
                return Ok(sha);
            }
            if !is_ancestor(mirror, &old, &sha).await {
                return Err(WriteError::Failed(format!("{target_branch} has diverged; manual merge required")));
            }
            git(&at(mirror, &["update-ref", &target, &sha, &old])).await?;
            Ok(sha)
        })
        .await
    }

    /// `usableMirror`: the stored mirror when it is a repository, else this
    /// control plane's own path, cloned from the remote.
    async fn usable_mirror(&self, repo_id: &str, stored: &Path, remote_url: Option<&str>) -> Result<PathBuf, WriteError> {
        if is_repository(stored).await {
            return Ok(stored.to_path_buf());
        }
        let Some(remote_url) = remote_url.filter(|url| !js_trim(url).is_empty()) else {
            return Err(WriteError::Failed("Autopilot has no copy of this repository yet and no remote to clone it from. Add the repository's remote URL in the project settings and try again.".into()));
        };
        self.ensure_mirror(repo_id, Some(remote_url)).await
    }

    /// `fetchRefspec`: one refspec from the remote, with the forge's credential.
    async fn fetch_refspec(&self, mirror: &Path, remote_url: &str, refspec: &str) -> Result<(), WriteError> {
        let env = self.env(remote_url).await?;
        self.locked(mirror, async {
            git_with(&at(mirror, &["fetch", "--no-tags", remote_url, refspec]), &env, self.network_timeout_ms).await?;
            Ok(())
        })
        .await
    }

    /// `defaultBranchCommit`: a commit for the default branch that exists once
    /// the mirror has any history: the fetched tracking ref, then (after
    /// refreshing every branch) the local branch, HEAD, and any branch at all.
    async fn default_branch_commit(&self, mirror: &Path, remote_url: Option<&str>, default_branch: &str) -> Result<String, WriteError> {
        if let Some(remote_url) = remote_url.filter(|url| !js_trim(url).is_empty()) {
            if self.fetch_base(mirror, remote_url, default_branch).await.is_err() {
                let _ = self.fetch_refspec(mirror, remote_url, "+refs/heads/*:refs/remotes/origin/*").await;
            }
        }
        let mut candidates =
            vec![base_ref_for(remote_url, default_branch), format!("refs/heads/{default_branch}"), "refs/remotes/origin/HEAD".into(), "HEAD".into()];
        let others = git(&at(mirror, &["for-each-ref", "--format=%(refname)", "refs/remotes/origin", "refs/heads"])).await.unwrap_or_default();
        candidates.extend(others.lines().map(js_trim).filter(|line| !line.is_empty() && !line.ends_with("/HEAD")).map(str::to_string));
        for reference in candidates {
            let commit = git(&at(mirror, &["rev-parse", "--verify", "--quiet", &format!("{reference}^{{commit}}")])).await.unwrap_or_default();
            if !commit.is_empty() {
                return Ok(commit);
            }
        }
        Err(WriteError::Failed(format!(
            "Autopilot refreshed this repository's copy but the remote has no commits to open a terminal on (looked for {default_branch}). Push a first commit to the repository, then try again."
        )))
    }

    /// `ensureMainCheckout`: a detached worktree of the mirror that follows the
    /// default branch's latest known commit while it is clean; local edits are kept.
    pub async fn ensure_main_checkout(&self, repo_id: &str, stored: &Path, remote_url: Option<&str>, default_branch: &str) -> Result<PathBuf, WriteError> {
        let target = main_path(self.data_dir, repo_id);
        let mirror = self.usable_mirror(repo_id, stored, remote_url).await?;
        let commit = self.default_branch_commit(&mirror, remote_url, default_branch).await?;
        self.locked(&mirror, async {
            let target_arg = target.to_string_lossy();
            if target.join(".git").exists() {
                let dirty = git(&at(&target, &["status", "--porcelain"])).await.unwrap_or_else(|_| "dirty".into());
                if dirty.is_empty() {
                    let _ = git(&at(&target, &["checkout", "--detach", "--quiet", &commit])).await;
                }
                return Ok(target.clone());
            }
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|err| WriteError::Failed(err.to_string()))?;
            }
            let _ = git(&at(&mirror, &["worktree", "prune"])).await;
            git(&at(&mirror, &["worktree", "add", "--detach", "--force", &target_arg, &commit])).await?;
            Ok(target.clone())
        })
        .await
    }

    /// `ensureHomeCheckout`: a workstream's `home` checkout, made when it is
    /// missing. The branch comes from the remote when it is there; a local
    /// branch is only fast-forwarded, never rewound; a branch that exists
    /// nowhere starts from the base branch. An existing checkout is returned untouched.
    pub async fn ensure_home_checkout(&self, checkout: &HomeCheckout<'_>) -> Result<PathBuf, WriteError> {
        let home = home_path(self.data_dir, checkout.workstream_id);
        if home.join(".git").exists() {
            return Ok(home);
        }
        let mirror = self.usable_mirror(checkout.repo_id, checkout.stored, checkout.remote_url).await?;
        let (local, tracking) = (format!("refs/heads/{}", checkout.branch), format!("refs/remotes/origin/{}", checkout.branch));
        if let Some(remote_url) = checkout.remote_url.filter(|url| !js_trim(url).is_empty()) {
            let _ = self.fetch_refspec(&mirror, remote_url, &format!("+{local}:{tracking}")).await;
        }
        let remote_sha = git(&at(&mirror, &["rev-parse", "--verify", "--quiet", &format!("{tracking}^{{commit}}")])).await.unwrap_or_default();
        if !has_ref(&mirror, &local).await {
            let start = if remote_sha.is_empty() { self.default_branch_commit(&mirror, checkout.remote_url, checkout.base_branch).await? } else { remote_sha };
            self.locked(&mirror, async { Ok(git(&at(&mirror, &["update-ref", &local, &start])).await?) }).await?;
        } else if !remote_sha.is_empty() && is_ancestor(&mirror, &local, &remote_sha).await {
            self.locked(&mirror, async { Ok(git(&at(&mirror, &["update-ref", &local, &remote_sha])).await?) }).await?;
        }
        self.reset_to(&mirror, &home, checkout.branch, None).await?;
        Ok(home)
    }

    /// `createBranch`: the branch at `base_ref`, unless it exists.
    pub async fn create_branch(&self, mirror: &Path, branch: &str, base_ref: &str) -> Result<(), WriteError> {
        self.locked(mirror, async {
            let local = format!("refs/heads/{branch}");
            if has_ref(mirror, &local).await {
                return Ok(());
            }
            let sha = rev_parse(mirror, base_ref).await?;
            git(&at(mirror, &["update-ref", &local, &sha])).await?;
            Ok(())
        })
        .await
    }

    /// `resetTo`: the workstream's worktree on its branch, at the branch tip,
    /// clean. With `keep`, what an interrupted attempt left uncommitted is
    /// committed under that subject first; answers the kept commit.
    pub async fn reset_to(&self, mirror: &Path, worktree: &Path, branch: &str, keep: Option<&str>) -> Result<Option<String>, WriteError> {
        self.locked(mirror, async {
            if let Some(parent) = worktree.parent() {
                tokio::fs::create_dir_all(parent).await.map_err(|err| WriteError::Failed(err.to_string()))?;
            }
            let present = git(&at(worktree, &["rev-parse", "--git-dir"])).await.is_ok();
            let kept = match keep.filter(|subject| present && !subject.is_empty()) {
                Some(subject) => keep_leftovers(worktree, branch, subject).await,
                None => None,
            };
            let worktree_arg = worktree.to_string_lossy();
            if !present {
                if has_ref(mirror, &format!("refs/heads/{branch}")).await {
                    git(&at(mirror, &["worktree", "add", "--force", &worktree_arg, branch])).await?;
                } else {
                    git(&at(mirror, &["worktree", "add", "-b", branch, &worktree_arg, "HEAD"])).await?;
                }
            }
            git(&at(worktree, &["checkout", "--force", branch])).await?;
            git(&at(worktree, &["reset", "--hard", "HEAD"])).await?;
            // Ignored paths (the .autopilot scratch area) are left alone.
            git(&at(worktree, &["clean", "-fd", "--quiet"])).await?;
            Ok(kept)
        })
        .await
    }
}

/// `keepLeftovers`: commit an interrupted attempt's uncommitted work when the
/// worktree is on the branch and holds no merge in progress. Best-effort.
async fn keep_leftovers(worktree: &Path, branch: &str, subject: &str) -> Option<String> {
    if current_branch(worktree).await.ok()? != branch {
        return None;
    }
    let merging = git(&at(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])).await.unwrap_or_default();
    if !merging.is_empty() || !git(&at(worktree, &["ls-files", "--unmerged"])).await.ok()?.is_empty() {
        return None;
    }
    commit_all(worktree, subject).await.ok().flatten().map(|commit| commit.sha)
}

/// `baseRefFor`: the fetched tracking ref with a remote, else the mirror's own branch.
pub fn base_ref_for(remote_url: Option<&str>, base_branch: &str) -> String {
    if remote_url.is_some_and(|url| !js_trim(url).is_empty()) {
        format!("refs/remotes/origin/{base_branch}")
    } else {
        format!("refs/heads/{base_branch}")
    }
}

/// `deleteRef`; a ref that is not there is not an error.
pub async fn delete_ref(repo: &Path, reference: &str) {
    drop(git(&at(repo, &["update-ref", "-d", reference])).await);
}

pub async fn current_branch(worktree: &Path) -> Result<String, String> {
    git(&at(worktree, &["rev-parse", "--abbrev-ref", "HEAD"])).await
}

/// What `commitAll` committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub sha: String,
    pub subject: String,
    pub files: Vec<String>,
}

/// `commitAll`: everything in the worktree as one commit; none when nothing changed.
pub async fn commit_all(worktree: &Path, message: &str) -> Result<Option<Commit>, String> {
    git(&at(worktree, &["add", "-A"])).await?;
    if git(&at(worktree, &["status", "--porcelain"])).await?.is_empty() {
        return Ok(None);
    }
    git(&at(worktree, &["commit", "-m", message])).await?;
    let sha = git(&at(worktree, &["rev-parse", "HEAD"])).await?;
    let subject = git(&at(worktree, &["log", "-1", "--format=%s"])).await?;
    let files = git(&at(worktree, &["diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD", "HEAD~1"]))
        .await?
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    Ok(Some(Commit { sha, subject, files }))
}

/// `mergeFastForward`: inside a live worktree, so its index and HEAD stay coherent; answers the new head.
pub async fn merge_fast_forward(worktree: &Path, source_ref: &str) -> Result<String, String> {
    git(&at(worktree, &["merge", "--ff-only", source_ref])).await?;
    git(&at(worktree, &["rev-parse", "HEAD"])).await
}

/// Where a workstream home's head is kept when a run's rewritten branch replaces it.
pub const REPLACED_HEADS_PREFIX: &str = "refs/autopilot/replaced/";

/// Move a workstream's home to what its run left on the run's own branch.
///
/// Usually a fast-forward. A run may also rewrite its own branch (a rebase,
/// a reset); the branch is the run's, so its head then replaces the home's,
/// and the replaced head is kept under `REPLACED_HEADS_PREFIX`. A home with
/// uncommitted changes is never reset: that refusal is returned instead.
pub async fn adopt_run_head(worktree: &Path, source_ref: &str) -> Result<String, String> {
    let refused = match merge_fast_forward(worktree, source_ref).await {
        Ok(head) => return Ok(head),
        Err(err) => err,
    };
    let (Ok(old), Ok(new)) = (rev_parse(worktree, "HEAD").await, rev_parse(worktree, source_ref).await) else { return Err(refused) };
    if !git(&at(worktree, &["status", "--porcelain", "--untracked-files=no"])).await.is_ok_and(|status| status.is_empty()) {
        return Err(refused);
    }
    git(&at(worktree, &["update-ref", &format!("{REPLACED_HEADS_PREFIX}{old}"), &old])).await?;
    git(&at(worktree, &["reset", "--quiet", "--hard", &new])).await?;
    git(&at(worktree, &["rev-parse", "HEAD"])).await
}

/// `diffStat`: the counts of `base..head`.
pub async fn diff_stat(repo: &Path, base: &str, head: &str) -> Result<DiffStat, String> {
    Ok(parse_shortstat(&git(&at(repo, &["diff", "--shortstat", &format!("{base}..{head}")])).await?))
}

/// `branchDiffStat`: what a branch changed since it left its base, from the fetched base when there is one.
pub async fn branch_diff_stat(repo: &Path, base_branch: &str, head: &str) -> Result<DiffStat, String> {
    let fetched = format!("refs/remotes/origin/{base_branch}");
    let base = if has_ref(repo, &fetched).await { fetched } else { base_branch.to_string() };
    Ok(parse_shortstat(&git(&at(repo, &["diff", "--shortstat", &format!("{base}...{head}")])).await?))
}

/// `commitsAhead`: how many commits `head_ref` has beyond `base_ref`; none when unreadable.
pub async fn commits_ahead(repo: &Path, base_ref: &str, head_ref: &str) -> Option<u64> {
    git(&at(repo, &["rev-list", "--count", &format!("{base_ref}..{head_ref}")])).await.ok()?.parse().ok()
}

/// `releaseWorkstream`: keep the home's head under `refs/autopilot/released/<id>`, then remove its worktrees.
pub async fn release_workstream(db: &PgPool, data_dir: &Path, mirror: &Path, workstream_id: &str) -> Result<(), String> {
    let home = home_path(data_dir, workstream_id);
    with_mirror_lock(db, mirror, async {
        if let Ok(head) = git(&at(&home, &["rev-parse", "--verify", "HEAD^{commit}"])).await {
            drop(git(&at(mirror, &["update-ref", &format!("refs/autopilot/released/{workstream_id}"), &head])).await);
        }
    })
    .await?;
    let root = data_dir.join("worktrees").join(workstream_id);
    let listed = git(&at(mirror, &["worktree", "list", "--porcelain"])).await.unwrap_or_default();
    for path in listed.lines().filter_map(|line| line.strip_prefix("worktree ")).map(PathBuf::from) {
        if path.starts_with(&root) {
            let path = path.to_string_lossy().into_owned();
            with_mirror_lock(db, mirror, async {
                drop(git(&at(mirror, &["worktree", "remove", "--force", &path])).await);
                drop(git(&at(mirror, &["worktree", "prune"])).await);
            })
            .await?;
        }
    }
    remove_all(&root).await;
    with_mirror_lock(db, mirror, async { drop(git(&at(mirror, &["worktree", "prune"])).await) }).await
}

/// `diffNames`: the paths `base..head` changed.
pub async fn diff_names(repo: &Path, base: &str, head: &str) -> Result<Vec<String>, String> {
    let out = git(&at(repo, &["diff", "--name-only", &format!("{base}..{head}")])).await?;
    Ok(out.split('\n').filter(|line| !line.is_empty()).map(str::to_string).collect())
}

/// What `checkMerge` decided: `conflict` is none when git could not tell, with its words in `detail`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeCheck {
    pub conflict: Option<bool>,
    pub detail: Option<String>,
}

/// `checkMerge`: whether `head_ref` merges cleanly into `base_ref`. A head
/// containing the base tip is mergeable without a trial merge; otherwise
/// the trial merge runs, once more if git failed for a reason other than a
/// conflict (exit 1).
pub async fn check_merge(repo: &Path, base_ref: &str, head_ref: &str) -> MergeCheck {
    for reference in [base_ref, head_ref] {
        if rev_parse(repo, reference).await.is_err() {
            return MergeCheck { conflict: None, detail: Some(format!("{reference} does not exist in the mirror")) };
        }
    }
    if is_ancestor(repo, base_ref, head_ref).await {
        return MergeCheck { conflict: Some(false), detail: None };
    }
    let mut detail = String::new();
    for _ in 0..2 {
        let mut command = git_command(&at(repo, &["merge-tree", "--write-tree", "--quiet", base_ref, head_ref]), &[]);
        match command.output().await {
            Ok(output) if output.status.success() => return MergeCheck { conflict: Some(false), detail: None },
            Ok(output) if output.status.code() == Some(1) => return MergeCheck { conflict: Some(true), detail: None },
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                let words = if stderr.is_empty() {
                    format!("Command failed: git -C {} merge-tree --write-tree --quiet {base_ref} {head_ref}\n", repo.display())
                } else {
                    stderr
                };
                detail = autopilot_contracts::js::slice(js_trim(&words), 0, 400);
            }
            Err(err) => detail = autopilot_contracts::js::slice(js_trim(&format!("spawn git ENOENT: {err}")), 0, 400),
        }
    }
    MergeCheck { conflict: None, detail: Some(detail) }
}

async fn remove_all(path: &Path) {
    let removed = match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_dir() => tokio::fs::remove_dir_all(path).await,
        Ok(_) => tokio::fs::remove_file(path).await,
        Err(_) => Ok(()),
    };
    drop(removed);
}

/// `ensureMirrorConfig`: the fetch mapping a normal clone gets, no auto-gc, and git kept inside a small control plane's memory.
async fn ensure_mirror_config(mirror: &Path) -> Result<(), String> {
    for (index, (key, value)) in MIRROR_CONFIG.iter().enumerate() {
        let args = if index == 0 { vec!["config", "--replace-all", key, value] } else { vec!["config", key, value] };
        git(&at(mirror, &args)).await?;
    }
    Ok(())
}

#[derive(Clone, Copy, Default, Serialize)]
pub struct DiffStat {
    pub files: u64,
    pub additions: u64,
    pub deletions: u64,
}

pub struct DiffResult {
    pub patch: String,
    pub stat: DiffStat,
}

fn parse_shortstat(shortstat: &str) -> DiffStat {
    let count = |pattern: &str| {
        Regex::new(pattern).expect("static pattern").captures(shortstat).and_then(|captures| captures[1].parse().ok()).unwrap_or(0)
    };
    DiffStat {
        files: count(r"(\d+) files? changed"),
        additions: count(r"(\d+) insertions?"),
        deletions: count(r"(\d+) deletions?"),
    }
}

#[derive(Serialize)]
pub struct NumstatEntry {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

fn parse_numstat(out: &str) -> Vec<NumstatEntry> {
    out.split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut parts = line.split('\t');
            let number = |part: Option<&str>| part.and_then(|text| text.trim().parse::<u64>().ok()).unwrap_or(0);
            let additions = number(parts.next());
            let deletions = number(parts.next());
            NumstatEntry { path: parts.next().unwrap_or_default().to_string(), additions, deletions }
        })
        .collect()
}

#[derive(Serialize)]
pub struct CommitEntry {
    pub sha: String,
    pub subject: String,
}

pub async fn diff(repo: &Path, base: &str, head: &str) -> Result<DiffResult, String> {
    let range = format!("{base}..{head}");
    let patch = git(&at(repo, &["diff", "--no-color", &range])).await?;
    let stat = git(&at(repo, &["diff", "--shortstat", &range])).await.map(|out| parse_shortstat(&out)).unwrap_or_default();
    Ok(DiffResult { patch, stat })
}

pub async fn diff_numstat(repo: &Path, base: &str, head: &str) -> Result<Vec<NumstatEntry>, String> {
    Ok(parse_numstat(&git(&at(repo, &["diff", "--numstat", &format!("{base}..{head}")])).await?))
}

/// A live checkout against a base, working tree included.
pub async fn diff_worktree(worktree: &Path, base: &str) -> Result<DiffResult, String> {
    let patch = git(&at(worktree, &["diff", "--no-color", base])).await?;
    let shortstat = git(&at(worktree, &["diff", "--shortstat", base])).await.unwrap_or_default();
    Ok(DiffResult { patch, stat: parse_shortstat(&shortstat) })
}

pub async fn diff_numstat_worktree(worktree: &Path, base: &str) -> Result<Vec<NumstatEntry>, String> {
    Ok(parse_numstat(&git(&at(worktree, &["diff", "--numstat", base])).await?))
}

pub async fn log_range(repo: &Path, range: &str) -> Result<Vec<CommitEntry>, String> {
    let out = git(&at(repo, &["log", "--format=%H%x00%s", range])).await?;
    Ok(out
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut parts = line.split('\0');
            CommitEntry { sha: parts.next().unwrap_or_default().into(), subject: parts.next().unwrap_or_default().into() }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortstat_and_numstat_read_as_the_typescript_side_does() {
        let stat = parse_shortstat(" 2 files changed, 3 insertions(+), 1 deletion(-)");
        assert_eq!((stat.files, stat.additions, stat.deletions), (2, 3, 1));
        let stat = parse_shortstat(" 1 file changed, 1 deletion(-)");
        assert_eq!((stat.files, stat.additions, stat.deletions), (1, 0, 1));
        let rows = parse_numstat("1\t2\ta.txt\n-\t-\tbin.png");
        assert_eq!((rows[0].additions, rows[0].deletions, rows[0].path.as_str()), (1, 2, "a.txt"));
        assert_eq!((rows[1].additions, rows[1].deletions), (0, 0));
    }

    #[test]
    fn base_ref_prefers_the_fetched_ref_with_a_remote() {
        assert_eq!(base_ref_for(Some(" https://example.test/a.git "), "main"), "refs/remotes/origin/main");
        assert_eq!(base_ref_for(Some("  "), "main"), "refs/heads/main");
        assert_eq!(base_ref_for(None, "dev"), "refs/heads/dev");
    }

    async fn write(dir: &Path, name: &str, text: &str) {
        tokio::fs::write(dir.join(name), text).await.unwrap();
    }

    #[tokio::test]
    async fn checkout_writes_commit_merge_and_check_as_the_typescript_side_does() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        tokio::fs::create_dir_all(&repo).await.unwrap();
        git(&at(&repo, &["init", "-q", "-b", "main"])).await.unwrap();
        assert_eq!(commit_all(&repo, "empty").await.unwrap(), None);
        write(&repo, "a.txt", "one\n").await;
        let first = commit_all(&repo, "first").await;
        // `diff-tree HEAD HEAD~1` has no parent on the root commit, as in TypeScript.
        assert!(first.is_err());
        git(&at(&repo, &["checkout", "-q", "-b", "work"])).await.unwrap();
        write(&repo, "a.txt", "two\n").await;
        let commit = commit_all(&repo, "change a").await.unwrap().unwrap();
        assert_eq!((commit.subject.as_str(), commit.files.as_slice()), ("change a", &["a.txt".to_string()][..]));
        assert_eq!(current_branch(&repo).await.unwrap(), "work");
        assert_eq!(diff_names(&repo, "main", "work").await.unwrap(), ["a.txt"]);
        let stat = diff_stat(&repo, "main", "work").await.unwrap();
        assert_eq!((stat.files, stat.additions, stat.deletions), (1, 1, 1));

        assert_eq!(check_merge(&repo, "main", "work").await, MergeCheck { conflict: Some(false), detail: None });
        git(&at(&repo, &["checkout", "-q", "main"])).await.unwrap();
        write(&repo, "a.txt", "three\n").await;
        commit_all(&repo, "conflicting").await.unwrap();
        assert_eq!(check_merge(&repo, "main", "work").await.conflict, Some(true));
        let missing = check_merge(&repo, "main", "nope").await;
        assert_eq!(missing, MergeCheck { conflict: None, detail: Some("nope does not exist in the mirror".into()) });

        git(&at(&repo, &["checkout", "-q", "work"])).await.unwrap();
        assert!(merge_fast_forward(&repo, "main").await.is_err());
        write(&repo, "b.txt", "left over\n").await;
        let kept = keep_leftovers(&repo, "work", "Interrupted: task").await.unwrap();
        assert_eq!(git(&at(&repo, &["log", "-1", "--format=%s"])).await.unwrap(), "Interrupted: task");
        assert_eq!(rev_parse(&repo, "HEAD").await.unwrap(), kept);
        assert_eq!(keep_leftovers(&repo, "main", "Interrupted: task").await, None);
        delete_ref(&repo, "refs/autopilot/runs/none").await;
    }

    #[tokio::test]
    async fn the_home_takes_a_run_s_merge_commit_and_its_rewritten_branch() {
        let dir = tempfile::tempdir().unwrap();
        let (repo, home) = (dir.path().join("repo"), dir.path().join("home"));
        tokio::fs::create_dir_all(&repo).await.unwrap();
        git(&at(&repo, &["init", "-q", "-b", "main"])).await.unwrap();
        for (key, value) in [("user.email", "t@example.com"), ("user.name", "T")] {
            git(&at(&repo, &["config", key, value])).await.unwrap();
        }
        write(&repo, "a.txt", "one\n").await;
        git(&at(&repo, &["add", "."])).await.unwrap();
        git(&at(&repo, &["commit", "-q", "-m", "start"])).await.unwrap();
        git(&at(&repo, &["worktree", "add", "-q", "-b", "ws", home.to_str().unwrap()])).await.unwrap();
        write(&home, "b.txt", "workstream\n").await;
        commit_all(&home, "workstream work").await.unwrap();
        write(&repo, "c.txt", "main moved\n").await;
        commit_all(&repo, "main moves on").await.unwrap();

        // The run merges main into its own branch: a two-parent commit the home fast-forwards to.
        git(&at(&repo, &["branch", "run", "ws"])).await.unwrap();
        git(&at(&repo, &["checkout", "-q", "run"])).await.unwrap();
        git(&at(&repo, &["merge", "-q", "--no-ff", "--no-edit", "main"])).await.unwrap();
        let merged = rev_parse(&repo, "run").await.unwrap();
        assert_eq!(adopt_run_head(&home, "run").await.unwrap(), merged);
        assert_eq!(git(&at(&home, &["rev-list", "--parents", "-n", "1", "HEAD"])).await.unwrap().split(' ').count(), 3, "both parents are kept");

        // The run rebases its branch onto main: the home takes the rewritten head and keeps the old one.
        git(&at(&repo, &["reset", "-q", "--hard", "main"])).await.unwrap();
        git(&at(&repo, &["cherry-pick", "ws~1"])).await.unwrap();
        let rebased = rev_parse(&repo, "run").await.unwrap();
        assert_eq!(adopt_run_head(&home, "run").await.unwrap(), rebased);
        assert_eq!(rev_parse(&repo, &format!("{REPLACED_HEADS_PREFIX}{merged}")).await.unwrap(), merged);

        // Uncommitted changes in the home are never reset away.
        git(&at(&repo, &["commit", "-q", "--amend", "-m", "rewritten again"])).await.unwrap();
        write(&home, "a.txt", "uncommitted\n").await;
        assert!(adopt_run_head(&home, "run").await.is_err());
        assert_eq!(rev_parse(&home, "HEAD").await.unwrap(), rebased);
    }
}
