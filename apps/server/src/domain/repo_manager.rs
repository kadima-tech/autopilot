//! The read-only half of `apps/api/src/domain/repo-manager.ts`: where the
//! mirrors and checkouts are, and the git reads the diff routes make, run
//! with the same arguments, buffer cap and error text as there.
//!
//! Everything that writes a mirror (cloning, fetching, configuring, moving a
//! branch) stays in the TypeScript `RepoManager`: it serialises those writes
//! per mirror in its own memory, and its fetches carry the forge plugin's
//! credentials (`forgeGitEnv`). A caller here that would need one forwards
//! the request instead (`domain/diffs.rs`).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use autopilot_contracts::schema::js_trim;
use regex::Regex;
use serde::Serialize;
use tokio::io::AsyncReadExt;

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
    let mut command = tokio::process::Command::new("git");
    command.args(args).env("GIT_TERMINAL_PROMPT", "0");
    for (name, default) in [
        ("GIT_AUTHOR_NAME", "Autopilot"),
        ("GIT_AUTHOR_EMAIL", "agent@localhost"),
        ("GIT_COMMITTER_NAME", "Autopilot"),
        ("GIT_COMMITTER_EMAIL", "agent@localhost"),
    ] {
        command.env(name, std::env::var_os(name).unwrap_or_else(|| default.into()));
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = command.spawn().map_err(|err| format!("spawn git ENOENT: {err}"))?;
    let (stdout, stderr) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
    let ((out, out_over), (err, err_over)) = tokio::join!(read_capped(stdout), read_capped(stderr));
    if out_over || err_over {
        let _ = child.start_kill();
        let _ = child.wait().await;
        return Err(format!("{} maxBuffer length exceeded", if out_over { "stdout" } else { "stderr" }));
    }
    let status = child.wait().await.map_err(|err| err.to_string())?;
    if !status.success() {
        return Err(format!("Command failed: git {}\n{}", args.join(" "), String::from_utf8_lossy(&err)));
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

/// Whether `ensureMirrorConfig` would leave the mirror's config as it is: each key holds exactly its one value.
pub async fn mirror_config_current(repo: &Path) -> bool {
    let Ok(listed) = git(&at(repo, &["config", "--local", "--list"])).await else { return false };
    let entries: Vec<(String, &str)> =
        listed.lines().filter_map(|line| line.split_once('=')).map(|(key, value)| (key.to_ascii_lowercase(), value)).collect();
    MIRROR_CONFIG.iter().all(|(key, value)| {
        let values: Vec<&str> = entries.iter().filter(|(name, _)| *name == key.to_ascii_lowercase()).map(|(_, value)| *value).collect();
        values == [*value]
    })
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
}
