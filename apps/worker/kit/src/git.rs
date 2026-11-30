//! Git as the platform uses it: one runner with the platform's identity, and
//! the commit the platform owns in every adapter.

use std::path::{Path, PathBuf};

use anyhow::bail;
use serde_json::{json, Value};

use crate::command::{self, CommandError, CommandOptions};
use crate::context::{AdapterContext, AdapterResult};

const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Autopilot"),
    ("GIT_AUTHOR_EMAIL", "agent@localhost"),
    ("GIT_COMMITTER_NAME", "Autopilot"),
    ("GIT_COMMITTER_EMAIL", "agent@localhost"),
];

/// `git <args>` in `cwd` with the platform's identity; trimmed stdout.
pub async fn git<S: AsRef<str>>(cwd: &Path, args: &[S]) -> Result<String, CommandError> {
    git_with_env(cwd, &[], args).await
}

/// `git` with extra environment for this one command (a forge credential, say).
pub async fn git_with_env<S: AsRef<str>>(cwd: &Path, env: &[(String, String)], args: &[S]) -> Result<String, CommandError> {
    let mut vars: Vec<(String, String)> = IDENTITY.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    vars.extend(env.iter().cloned());
    command::run("git", args, CommandOptions { cwd: Some(cwd), env: vars, ..Default::default() }).await
}

/// `git_with_env` for a command that can run for minutes: stderr (git's
/// progress) goes to `on_stderr` as it arrives, and a failure carries its
/// tail. The error names no argument, since one may carry a lease token.
pub async fn git_streaming<S: AsRef<str>>(
    cwd: &Path,
    env: &[(String, String)],
    on_stderr: &mut (dyn FnMut(&str) + Send),
    args: &[S],
) -> Result<String, CommandError> {
    use tokio::io::AsyncReadExt;
    let mut command = tokio::process::Command::new("git");
    command
        .args(args.iter().map(AsRef::as_ref))
        .current_dir(cwd)
        .envs(IDENTITY.iter().map(|(k, v)| (*k, *v)))
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let failed = |stderr: String, code: i32| CommandError {
        command: format!("git exited with code {code}"),
        output: crate::command::CommandOutput { code, stderr, ..Default::default() },
    };
    let mut child = command.spawn().map_err(|err| failed(err.to_string(), 1))?;
    let mut stdout_pipe = child.stdout.take().expect("piped");
    let mut stderr_pipe = child.stderr.take().expect("piped");
    let mut stdout = Vec::new();
    let mut stderr = String::new();
    let mut buf = vec![0u8; 8192];
    let reader = tokio::spawn(async move {
        let mut out = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut out).await;
        out
    });
    loop {
        match stderr_pipe.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                crate::buffers::append_tail(&mut stderr, &text, crate::buffers::MAX_STDERR_CHARS);
                on_stderr(&text);
            }
        }
    }
    stdout.extend(reader.await.unwrap_or_default());
    let status = child.wait().await.map_err(|err| failed(err.to_string(), 1))?;
    match status.code() {
        Some(0) => Ok(String::from_utf8_lossy(&stdout).trim().to_owned()),
        code => Err(failed(stderr, code.unwrap_or(1))),
    }
}

/// `path` resolved against `base` when it is relative.
pub fn resolve(base: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        normalize(path)
    } else {
        normalize(&base.join(path))
    }
}

/// Lexically normalise `.` and `..`, as `path.resolve` does.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The run's absolute git dir.
pub async fn absolute_git_dir(worktree: &Path) -> Result<PathBuf, CommandError> {
    Ok(PathBuf::from(git(worktree, &["rev-parse", "--absolute-git-dir"]).await?))
}

/// The common git dir every worktree of the repository shares.
pub async fn common_git_dir(worktree: &Path) -> Result<PathBuf, CommandError> {
    let raw = git(worktree, &["rev-parse", "--git-common-dir"]).await?;
    Ok(resolve(worktree, &raw))
}

/// The scratch area every worktree keeps out of its commits.
pub const AUTOPILOT_SCRATCH_PATTERN: &str = ".autopilot/";

/// An exclude pattern matching exactly `path` from the repository root, with
/// git's pattern characters taken literally.
pub fn literal_exclude_pattern(path: &str) -> String {
    let mut pattern = String::from("/");
    for ch in path.chars() {
        if matches!(ch, '\\' | '*' | '?' | '[' | ']') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern
}

/// Add `patterns` to the repository's shared `info/exclude`, so neither
/// `git add -A` nor `git status` picks those paths up in any worktree. `cwd`
/// is a worktree or the bare repository itself.
pub async fn exclude_from_commits(cwd: &Path, patterns: &[String]) -> anyhow::Result<()> {
    let exclude = common_git_dir(cwd).await?.join("info").join("exclude");
    let existing = tokio::fs::read_to_string(&exclude).await.unwrap_or_default();
    let missing: Vec<&str> = patterns.iter().map(String::as_str).filter(|pattern| !existing.lines().any(|line| line == *pattern)).collect();
    if missing.is_empty() {
        return Ok(());
    }
    if let Some(dir) = exclude.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let lead = if !existing.is_empty() && !existing.ends_with('\n') { "\n" } else { "" };
    tokio::fs::write(&exclude, format!("{existing}{lead}{}\n", missing.join("\n"))).await?;
    Ok(())
}

/// Package-manager caches an agent can create inside the worktree. They are
/// never part of the change, at any depth, and one of them is tens of
/// thousands of files.
const DEPENDENCY_CACHE_PATHSPECS: [&str; 5] = [
    ":(glob)**/.cargo/registry/**",
    ":(glob)**/.cargo/git/**",
    ":(glob)**/node_modules/**",
    ":(glob)**/.pnpm-store/**",
    ":(glob)**/.npm/_cacache/**",
];

/// Stage every change in the worktree except the `.autopilot/` scratch area.
///
/// Git treats an exclude pathspec naming an already-ignored path as a request
/// to add it and fails, so everything is staged and the scratch directory is
/// unstaged afterwards: a no-op when it was ignored, still correct when not.
pub async fn stage_worktree(worktree: &Path) -> Result<(), CommandError> {
    git(worktree, &["add", "-A", "--", "."]).await?;
    git(worktree, &["rm", "-r", "-f", "--cached", "--ignore-unmatch", "--quiet", "--", ".autopilot"]).await?;
    // `reset`, not `rm --cached`: a repository that deliberately tracks one of
    // these keeps it; only the run's additions and edits there are dropped.
    let mut args: Vec<String> = ["reset", "-q", "--"].map(str::to_owned).to_vec();
    args.extend(DEPENDENCY_CACHE_PATHSPECS.map(str::to_owned));
    // Files restored from the project vault never enter a commit, even when an agent force-added one.
    args.extend(crate::project_files::recorded_project_files(worktree).await.iter().map(|file| format!(":(literal){}", file.path)));
    git(worktree, &args).await?;
    Ok(())
}

/// Files one ordinary run may commit; `AUTOPILOT_MAX_COMMIT_FILES` overrides it.
pub fn max_commit_files() -> usize {
    std::env::var("AUTOPILOT_MAX_COMMIT_FILES")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .map(|value| value.floor())
        .filter(|value| *value > 0.0)
        .map(|value| value as usize)
        .unwrap_or(1000)
}

/// A staged change larger than one run commits without asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OversizedCommit {
    pub files: usize,
    pub limit: usize,
    /// The five directories with the most changed files, as `dir/ (count)`.
    pub largest: String,
}

impl std::fmt::Display for OversizedCommit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Not committed: this run changed {} files, more than the {} one run may commit. Largest directories: {}. \
             Remove generated, cache or data directories from the worktree or add them to .gitignore, then retry; \
             approve the commit in Autopilot when the files are meant to be committed.",
            self.files, self.limit, self.largest
        )
    }
}

impl std::error::Error for OversizedCommit {}

/// Refuse a staged change larger than `limit` with an [`OversizedCommit`].
/// The index is reset so the worktree is left as the agent wrote it, for
/// inspection.
pub async fn assert_commit_size(worktree: &Path, limit: usize) -> anyhow::Result<()> {
    let staged_raw = git(worktree, &["diff", "--cached", "--name-only", "--no-renames"]).await?;
    let staged: Vec<&str> = staged_raw.split('\n').filter(|line| !line.is_empty()).collect();
    if staged.len() <= limit {
        return Ok(());
    }
    let mut by_dir: Vec<(String, usize)> = Vec::new();
    for file in &staged {
        let parts: Vec<&str> = file.split('/').collect();
        let dir = match parts.len() {
            n if n > 2 => format!("{}/{}/", parts[0], parts[1]),
            2 => format!("{}/", parts[0]),
            _ => "(root)".to_owned(),
        };
        match by_dir.iter_mut().find(|(name, _)| *name == dir) {
            Some((_, count)) => *count += 1,
            None => by_dir.push((dir, 1)),
        }
    }
    by_dir.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    let largest = by_dir.iter().take(5).map(|(dir, count)| format!("{dir} ({count})")).collect::<Vec<_>>().join(", ");
    let _ = git(worktree, &["reset", "-q"]).await;
    Err(OversizedCommit { files: staged.len(), limit, largest }.into())
}

/// The Git directories a harness must be able to write for ordinary git work:
/// the worktree's own admin dir and the shared object, ref and reflog stores —
/// never the common root with its hooks and config. Empty for a scratch dir.
pub async fn writable_git_dirs(worktree: &Path) -> Vec<PathBuf> {
    let (Ok(git_dir), Ok(common)) = (absolute_git_dir(worktree).await, common_git_dir(worktree).await) else {
        return Vec::new();
    };
    let _ = tokio::fs::create_dir_all(common.join("logs")).await;
    let mut dirs = vec![git_dir];
    for store in ["objects", "refs", "logs"] {
        let path = common.join(store);
        if !dirs.contains(&path) {
            dirs.push(path);
        }
    }
    dirs
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnmergedPath {
    pub path: String,
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
}

/// Parse `git ls-files -u` into one entry per conflicted path.
pub async fn unmerged_paths(worktree: &Path) -> Vec<UnmergedPath> {
    let out = git(worktree, &["ls-files", "-u", "-z"]).await.unwrap_or_default();
    parse_unmerged(&out)
}

fn parse_unmerged(out: &str) -> Vec<UnmergedPath> {
    let mut entries: Vec<UnmergedPath> = Vec::new();
    for record in out.split('\0').filter(|record| !record.is_empty()) {
        let Some((meta, file)) = record.split_once('\t') else { continue };
        let fields: Vec<&str> = meta.split(' ').collect();
        let (sha, stage) = (fields.get(1).copied().unwrap_or_default(), fields.get(2).copied().unwrap_or_default());
        let index = match entries.iter().position(|entry| entry.path == file) {
            Some(index) => index,
            None => {
                entries.push(UnmergedPath { path: file.to_owned(), ..Default::default() });
                entries.len() - 1
            }
        };
        let entry = &mut entries[index];
        match stage {
            "1" => entry.base = Some(sha.to_owned()),
            "2" => entry.ours = Some(sha.to_owned()),
            "3" => entry.theirs = Some(sha.to_owned()),
            _ => {}
        }
    }
    entries.sort_by(|a, b| autopilot_contracts::js::locale_compare(&a.path, &b.path));
    entries
}

/// A real unresolved conflict has an opening and a closing marker line; a
/// lone `=======` (a Markdown heading underline) is ordinary content.
pub fn has_conflict_markers(text: &str) -> bool {
    let marker = |ch: char| {
        text.lines().any(|line| {
            let rest = line.strip_prefix(&ch.to_string().repeat(7)[..]);
            matches!(rest, Some(rest) if rest.is_empty() || rest.starts_with(' '))
        })
    };
    marker('<') && marker('>')
}

async fn conflict_diagnosis(worktree: &Path, conflicts: &[UnmergedPath]) -> String {
    let or = |result: Result<String, CommandError>, fallback: &str| result.unwrap_or_else(|_| fallback.to_owned());
    let head = or(git(worktree, &["rev-parse", "--short", "HEAD"]).await, "unknown");
    let merge_head = or(git(worktree, &["rev-parse", "--short", "MERGE_HEAD"]).await, "unknown");
    let head_subject = or(git(worktree, &["log", "-1", "--format=%s", "HEAD"]).await, "");
    let merge_subject = or(git(worktree, &["log", "-1", "--format=%s", "MERGE_HEAD"]).await, "");
    let files = conflicts
        .iter()
        .map(|entry| {
            format!(
                "  {} (ours {}, theirs {})",
                entry.path,
                entry.ours.as_deref().unwrap_or("missing"),
                entry.theirs.as_deref().unwrap_or("missing")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    [
        format!("Unresolved merge conflicts in {} file{}:", conflicts.len(), if conflicts.len() == 1 { "" } else { "s" }),
        files,
        format!("ours: {head} {head_subject}").trim().to_owned(),
        format!("theirs: {merge_head} {merge_subject}").trim().to_owned(),
    ]
    .join("\n")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedChange {
    pub sha: String,
    pub subject: String,
    pub files: Vec<FileChange>,
    pub parents: Vec<String>,
}

fn parse_numstat(numstat: &str) -> Vec<FileChange> {
    let count = |field: Option<&str>| field.and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
    numstat
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut parts = line.split('\t');
            let (additions, deletions) = (count(parts.next()), count(parts.next()));
            FileChange { path: parts.next().unwrap_or_default().to_owned(), additions, deletions }
        })
        .collect()
}

async fn head_parents(worktree: &Path) -> Result<Vec<String>, CommandError> {
    Ok(git(worktree, &["show", "-s", "--format=%P", "HEAD"]).await?.split(' ').filter(|p| !p.is_empty()).map(str::to_owned).collect())
}

/// What HEAD itself changed, per file.
///
/// A merge's diff against its first parent is everything the merged-in branch
/// gained, which is not this branch's work. A merge reports only the paths it
/// had to reconcile (those that differ from every parent), each measured
/// against the merged-in parent.
pub async fn head_changes(worktree: &Path, parents: &[String]) -> Result<Vec<FileChange>, CommandError> {
    let Some(merged_in) = parents.get(1) else {
        return Ok(parse_numstat(&git(worktree, &["show", "--numstat", "--format=", "HEAD"]).await?));
    };
    let reconciled = git(worktree, &["diff-tree", "--no-commit-id", "--name-only", "-r", "--cc", "HEAD"]).await?;
    let paths: Vec<&str> = reconciled.split('\n').filter(|path| !path.is_empty()).collect();
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["diff", "--numstat", "--no-renames", merged_in.as_str(), "HEAD", "--"];
    args.extend(paths);
    Ok(parse_numstat(&git(worktree, &args).await?))
}

async fn merge_head(worktree: &Path) -> String {
    git(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).await.unwrap_or_default()
}

/// Commit the worktree, preserving merge state when a merge is in progress.
///
/// A plain `git commit` while `MERGE_HEAD` exists is a merge commit, so the
/// branch gets both parents even when the agent only resolved file contents.
/// A genuinely unresolved conflict is never committed: the merge is aborted
/// first and the error names every path plus the two sides.
pub async fn commit_worktree_changes(worktree: &Path, subject: &str) -> anyhow::Result<Option<CommittedChange>> {
    commit_worktree_changes_up_to(worktree, subject, max_commit_files()).await
}

/// [`commit_worktree_changes`] with its own file limit; `usize::MAX` once the
/// user approved a larger commit.
pub async fn commit_worktree_changes_up_to(worktree: &Path, subject: &str, limit: usize) -> anyhow::Result<Option<CommittedChange>> {
    let merging = merge_head(worktree).await;
    let conflicts = unmerged_paths(worktree).await;
    if !conflicts.is_empty() {
        let mut unresolved = false;
        for entry in &conflicts {
            let contents = tokio::fs::read_to_string(worktree.join(&entry.path)).await.unwrap_or_default();
            unresolved |= has_conflict_markers(&contents);
        }
        // An agent may resolve contents without staging them. Stage only when
        // no marker remains; otherwise abort rather than commit markers.
        if !unresolved {
            let mut args = vec!["add", "-A", "--"];
            args.extend(conflicts.iter().map(|entry| entry.path.as_str()));
            git(worktree, &args).await?;
        }
        let remaining = unmerged_paths(worktree).await;
        if !remaining.is_empty() {
            let details = conflict_diagnosis(worktree, &remaining).await;
            let aborted = git(worktree, &["merge", "--abort"]).await.is_ok();
            bail!(
                "{details}\n{}",
                if aborted {
                    "The merge was aborted and the branch was left unchanged."
                } else {
                    "The merge could not be aborted; the worktree was left unchanged for inspection."
                }
            );
        }
    }

    stage_worktree(worktree).await?;
    // A merge legitimately brings in everything the base gained; only the
    // agent's own commit is bounded.
    if merging.is_empty() {
        assert_commit_size(worktree, limit).await?;
    }
    let status = git(worktree, &["diff", "--cached", "--name-only"]).await?;
    if status.is_empty() && merging.is_empty() {
        return Ok(None);
    }

    // The platform's commit must not depend on the repository's own tooling:
    // a hook or a signing key the runtime lacks would fail a resolved run.
    git(worktree, &["-c", "commit.gpgsign=false", "commit", "--no-verify", "-m", subject]).await?;
    let sha = git(worktree, &["rev-parse", "HEAD"]).await?;
    let parents = head_parents(worktree).await?;
    let committed_subject = git(worktree, &["log", "-1", "--format=%s"]).await?;
    let files = head_changes(worktree, &parents).await?;
    Ok(Some(CommittedChange { sha, subject: committed_subject, files, parents }))
}

/// `text.slice(0, max)` in UTF-16 units, as the TypeScript subjects were cut.
fn cut(text: &str, max: usize) -> String {
    autopilot_contracts::js::truncate(text, max)
}

fn emit_file_changes(ctx: &AdapterContext, files: &[FileChange]) {
    for file in files {
        ctx.emit("file.changed", json!({ "path": file.path, "additions": file.additions, "deletions": file.deletions }));
    }
}

/// Emit `file.changed` for every file HEAD changed.
pub async fn emit_head_numstat(ctx: &AdapterContext) -> anyhow::Result<usize> {
    let files = head_changes(&ctx.worktree, &head_parents(&ctx.worktree).await?).await?;
    emit_file_changes(ctx, &files);
    Ok(files.len())
}

/// Commit whatever the harness produced, and report it as events.
///
/// The platform owns the commit in every adapter — that is what keeps a PR a
/// single clean branch whether or not the harness also manages worktrees.
pub async fn finalize_run(ctx: &AdapterContext, last_text: &str, tool_calls: usize, fallback_summary: &str) -> anyhow::Result<AdapterResult> {
    if ctx.is_scratch() || ctx.read_only_checkout {
        let summary = if last_text.is_empty() { fallback_summary.to_owned() } else { last_text.to_owned() };
        return Ok(AdapterResult { summary, reply: Some(last_text.to_owned()) });
    }
    ctx.step("Committing harness changes", 2, 3);

    let merging = merge_head(&ctx.worktree).await;
    let subject = if merging.is_empty() {
        cut(&ctx.task.title, 72)
    } else {
        cut(&format!("Merge {} into {}", ctx.base_branch.as_deref().unwrap_or("the base branch"), ctx.branch), 72)
    };

    let committed = match commit_worktree_changes(&ctx.worktree, &subject).await {
        Err(err) => match err.downcast::<OversizedCommit>() {
            Ok(oversized) => {
                approve_oversized_commit(ctx, &oversized).await?;
                commit_worktree_changes_up_to(&ctx.worktree, &subject, usize::MAX).await?
            }
            Err(err) => return Err(err),
        },
        Ok(committed) => committed,
    };
    let Some(committed) = committed else {
        let summary = cut(last_text, 400);
        return Ok(AdapterResult { summary: if summary.is_empty() { fallback_summary.to_owned() } else { summary }, reply: None });
    };

    emit_file_changes(ctx, &committed.files);
    ctx.emit(
        "git.commit",
        json!({ "sha": committed.sha, "subject": committed.subject, "branch": ctx.branch, "parents": committed.parents }),
    );
    ctx.step("Committed", 3, 3);
    let lead = cut(last_text, 240);
    Ok(AdapterResult {
        summary: format!(
            "{} (commit {}, {tool_calls} tool calls)",
            if lead.is_empty() { "Completed" } else { &lead },
            &committed.sha[..committed.sha.len().min(7)]
        ),
        reply: None,
    })
}

/// Ask the user to approve a commit over the file limit and wait for them.
/// Anything but an approval fails the run with the oversized message and
/// what the user decided, leaving the worktree as the agent wrote it.
async fn approve_oversized_commit(ctx: &AdapterContext, oversized: &OversizedCommit) -> anyhow::Result<()> {
    let Some((url, token)) = ctx.tools.as_ref().and_then(|tools| Some((tools.approval_url.clone()?, tools.token.clone()))) else {
        bail!("{oversized} This control plane cannot ask for approval; raise AUTOPILOT_MAX_COMMIT_FILES on the runtime instead.");
    };
    ctx.step(format!("Waiting for you to approve committing {} files", oversized.files), 2, 3);
    let body = json!({
        "tool": autopilot_contracts::tool_approval::LARGE_COMMIT_TOOL,
        "input": { "files": oversized.files, "limit": oversized.limit, "largest": oversized.largest },
    });
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(crate::process::APPROVAL_WAIT_MS);
    let answer = crate::tools::request_approval(&url, &token, &body, deadline).await;
    match answer.as_ref().ok().and_then(|result| result.get("decision")).and_then(Value::as_str) {
        Some("allow") => Ok(()),
        Some("deny") => bail!("{oversized} You chose not to commit them."),
        Some(_) => bail!("{oversized} Nobody approved the commit in time."),
        None => bail!("{oversized} Autopilot could not ask for approval: {}", answer.err().unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_markers_need_both_ends() {
        assert!(has_conflict_markers("<<<<<<< HEAD\na\n=======\nb\n>>>>>>> theirs\n"));
        assert!(!has_conflict_markers("Title\n=======\n"));
        assert!(!has_conflict_markers("<<<<<<<< not a marker\n>>>>>>> x"));
    }

    #[test]
    fn unmerged_paths_group_by_file() {
        let out = ["100644 aaa 1\tb.txt", "100644 bbb 2\tb.txt", "100644 ccc 3\tb.txt", "100644 ddd 2\ta.txt", ""].join("\u{0}");
        let entries = parse_unmerged(&out);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "a.txt");
        assert_eq!(entries[1], UnmergedPath { path: "b.txt".into(), base: Some("aaa".into()), ours: Some("bbb".into()), theirs: Some("ccc".into()) });
    }

    fn write(dir: &Path, file: &str, contents: &str) {
        std::fs::write(dir.join(file), contents).unwrap();
    }

    async fn commit(dir: &Path, subject: &str) -> CommittedChange {
        commit_worktree_changes(dir, subject).await.unwrap().unwrap()
    }

    fn change(path: &str, additions: u64, deletions: u64) -> FileChange {
        FileChange { path: path.to_owned(), additions, deletions }
    }

    async fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]).await.unwrap();
        write(dir.path(), "shared.txt", "a\nb\nc\n");
        commit(dir.path(), "base").await;
        dir
    }

    /// `ws` adds a file (and, when `conflicting`, edits the shared line); `main` then gains three files and its own edit to that line.
    async fn diverged(conflicting: bool) -> tempfile::TempDir {
        let dir = repo().await;
        let at = dir.path();
        git(at, &["checkout", "-q", "-b", "ws"]).await.unwrap();
        if conflicting {
            write(at, "shared.txt", "a\nws\nc\n");
        }
        write(at, "ws.txt", "mine\n");
        commit(at, "ws work").await;
        git(at, &["checkout", "-q", "main"]).await.unwrap();
        write(at, "shared.txt", "a\nmain\nc\n");
        for file in ["one.txt", "two.txt", "three.txt"] {
            write(at, file, "theirs\n");
        }
        commit(at, "main work").await;
        git(at, &["checkout", "-q", "ws"]).await.unwrap();
        dir
    }

    #[tokio::test]
    async fn an_oversized_change_is_refused_with_its_directories_and_commits_once_allowed() {
        let dir = repo().await;
        std::fs::create_dir_all(dir.path().join("vendor/lib")).unwrap();
        for index in 0..4 {
            write(dir.path(), &format!("vendor/lib/{index}.c"), "int x;\n");
        }
        write(dir.path(), "README.md", "fork\n");
        let err = commit_worktree_changes_up_to(dir.path(), "import", 3).await.unwrap_err();
        let oversized = err.downcast::<OversizedCommit>().expect("a typed refusal the run can ask about");
        assert_eq!(oversized, OversizedCommit { files: 5, limit: 3, largest: "vendor/lib/ (4), (root) (1)".into() });
        assert_eq!(git(dir.path(), &["diff", "--cached", "--name-only"]).await.unwrap(), "", "the index is left unstaged");

        let committed = commit_worktree_changes_up_to(dir.path(), "import", usize::MAX).await.unwrap().unwrap();
        assert_eq!(committed.files.len(), 5);
    }

    #[tokio::test]
    async fn a_normal_commit_reports_its_own_numstat() {
        let dir = repo().await;
        write(dir.path(), "shared.txt", "a\nb\nc\nd\n");
        write(dir.path(), "new.txt", "one\ntwo\n");
        let committed = commit(dir.path(), "change").await;
        assert_eq!(committed.parents.len(), 1);
        assert_eq!(committed.files, vec![change("new.txt", 2, 0), change("shared.txt", 1, 0)]);
    }

    #[tokio::test]
    async fn a_merge_commit_reports_only_the_paths_it_resolved() {
        let dir = diverged(true).await;
        let at = dir.path();
        assert!(git(at, &["merge", "main"]).await.is_err(), "the merge conflicts");
        write(at, "shared.txt", "a\nboth\nc\n");
        let committed = commit(at, "Merge main into ws").await;
        assert_eq!(committed.parents.len(), 2);
        assert_eq!(committed.files, vec![change("shared.txt", 1, 1)]);
    }

    #[tokio::test]
    async fn a_merge_without_conflicts_reports_no_files() {
        let dir = diverged(false).await;
        let at = dir.path();
        git(at, &["merge", "-q", "--no-ff", "--no-commit", "main"]).await.unwrap();
        let committed = commit(at, "Merge main into ws").await;
        assert_eq!(committed.parents.len(), 2);
        assert_eq!(committed.files, Vec::new());
    }

    #[tokio::test]
    async fn an_octopus_merge_is_measured_without_failing() {
        let dir = repo().await;
        let at = dir.path();
        for branch in ["left", "right"] {
            git(at, &["checkout", "-q", "-b", branch, "main"]).await.unwrap();
            write(at, &format!("{branch}.txt"), "x\n");
            commit(at, branch).await;
        }
        git(at, &["checkout", "-q", "main"]).await.unwrap();
        write(at, "main.txt", "x\n");
        commit(at, "main work").await;
        git(at, &["merge", "-q", "--no-commit", "left", "right"]).await.unwrap();
        let committed = commit(at, "Merge left and right").await;
        assert_eq!(committed.parents.len(), 3);
        assert_eq!(committed.files, Vec::new());
    }

    #[test]
    fn an_exclude_pattern_names_one_path_literally() {
        assert_eq!(literal_exclude_pattern(".env"), "/.env");
        assert_eq!(literal_exclude_pattern("certs/[dev]*?.p12"), "/certs/\\[dev\\]\\*\\?.p12");
    }

    #[tokio::test]
    async fn excludes_are_added_once_to_the_shared_file_from_a_worktree_or_the_bare_repository() {
        let root = tempfile::tempdir().unwrap();
        let bare = root.path().join("repo.git");
        tokio::fs::create_dir_all(&bare).await.unwrap();
        git(&bare, &["init", "-q", "--bare"]).await.unwrap();
        let patterns = [AUTOPILOT_SCRATCH_PATTERN.to_owned(), "/.env".to_owned()];
        exclude_from_commits(&bare, &patterns[..1]).await.unwrap();
        exclude_from_commits(&bare, &patterns).await.unwrap();
        exclude_from_commits(&bare, &patterns).await.unwrap();
        let written = tokio::fs::read_to_string(bare.join("info/exclude")).await.unwrap();
        assert_eq!(written.lines().filter(|line| *line == ".autopilot/").count(), 1);
        assert_eq!(written.lines().filter(|line| *line == "/.env").count(), 1);
    }

    #[test]
    fn paths_resolve_lexically() {
        assert_eq!(resolve(Path::new("/a/b"), "../c"), PathBuf::from("/a/c"));
        assert_eq!(resolve(Path::new("/a/b"), "/x/./y"), PathBuf::from("/x/y"));
    }
}
