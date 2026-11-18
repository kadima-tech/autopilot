//! Git as the platform uses it: one runner with the platform's identity, and
//! the commit the platform owns in every adapter.

use std::path::{Path, PathBuf};

use anyhow::bail;
use serde_json::json;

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
    let mut args = vec!["reset", "-q", "--"];
    args.extend(DEPENDENCY_CACHE_PATHSPECS);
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

/// Refuse a staged change larger than one run should ever commit. The index
/// is reset so the worktree is left as the agent wrote it, for inspection.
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
    bail!(
        "Not committed: this run changed {} files, more than the {limit} one run may commit. Largest directories: {largest}. \
         Remove generated, cache or data directories from the worktree or add them to .gitignore, then retry; raise \
         AUTOPILOT_MAX_COMMIT_FILES on the runtime for a genuinely large change.",
        staged.len()
    )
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
pub struct CommittedChange {
    pub sha: String,
    pub subject: String,
    pub files: Vec<String>,
    pub parents: Vec<String>,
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
        assert_commit_size(worktree, max_commit_files()).await?;
    }
    let status = git(worktree, &["diff", "--cached", "--name-only"]).await?;
    if status.is_empty() && merging.is_empty() {
        return Ok(None);
    }

    // The platform's commit must not depend on the repository's own tooling:
    // a hook or a signing key the runtime lacks would fail a resolved run.
    git(worktree, &["-c", "commit.gpgsign=false", "commit", "--no-verify", "-m", subject]).await?;
    let sha = git(worktree, &["rev-parse", "HEAD"]).await?;
    let parents = git(worktree, &["show", "-s", "--format=%P", "HEAD"]).await?.split(' ').filter(|p| !p.is_empty()).map(str::to_owned).collect();
    let committed_subject = git(worktree, &["log", "-1", "--format=%s"]).await?;
    let files = git(worktree, &["diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD", "HEAD~1"])
        .await?
        .split('\n')
        .filter(|f| !f.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(Some(CommittedChange { sha, subject: committed_subject, files, parents }))
}

/// `text.slice(0, max)` in UTF-16 units, as the TypeScript subjects were cut.
fn cut(text: &str, max: usize) -> String {
    autopilot_contracts::js::truncate(text, max)
}

/// Emit `file.changed` for every file in HEAD's numstat.
pub async fn emit_head_numstat(ctx: &AdapterContext) -> anyhow::Result<usize> {
    let numstat = git(&ctx.worktree, &["show", "--numstat", "--format=", "HEAD"]).await?;
    let mut count = 0;
    for line in numstat.split('\n').filter(|line| !line.is_empty()) {
        let mut parts = line.split('\t');
        let additions = parts.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        let deletions = parts.next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
        let file = parts.next().unwrap_or_default();
        ctx.emit("file.changed", json!({ "path": file, "additions": additions, "deletions": deletions }));
        count += 1;
    }
    Ok(count)
}

/// Commit whatever the harness produced, and report it as events.
///
/// The platform owns the commit in every adapter — that is what keeps a PR a
/// single clean branch whether or not the harness also manages worktrees.
pub async fn finalize_run(ctx: &AdapterContext, last_text: &str, tool_calls: usize, fallback_summary: &str) -> anyhow::Result<AdapterResult> {
    if ctx.is_scratch() {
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

    let Some(committed) = commit_worktree_changes(&ctx.worktree, &subject).await? else {
        let summary = cut(last_text, 400);
        return Ok(AdapterResult { summary: if summary.is_empty() { fallback_summary.to_owned() } else { summary }, reply: None });
    };

    emit_head_numstat(ctx).await?;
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

    #[test]
    fn paths_resolve_lexically() {
        assert_eq!(resolve(Path::new("/a/b"), "../c"), PathBuf::from("/a/c"));
        assert_eq!(resolve(Path::new("/a/b"), "/x/./y"), PathBuf::from("/x/y"));
    }
}
