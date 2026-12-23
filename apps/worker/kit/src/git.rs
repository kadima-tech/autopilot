
use std::path::{Path, PathBuf};

use anyhow::bail;
use serde_json::json;

use crate::command::{self, CommandError, CommandOptions};
use crate::context::{AdapterContext, AdapterResult};
use autopilot_contracts::commit_limit::{generated_directory, CommitLimitRefusal, DEFAULT_MAX_COMMIT_FILES};

const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Autopilot"),
    ("GIT_AUTHOR_EMAIL", "agent@localhost"),
    ("GIT_COMMITTER_NAME", "Autopilot"),
    ("GIT_COMMITTER_EMAIL", "agent@localhost"),
];

pub async fn git<S: AsRef<str>>(cwd: &Path, args: &[S]) -> Result<String, CommandError> {
    git_with_env(cwd, &[], args).await
}

pub async fn git_with_env<S: AsRef<str>>(cwd: &Path, env: &[(String, String)], args: &[S]) -> Result<String, CommandError> {
    let mut vars: Vec<(String, String)> = IDENTITY.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    vars.extend(env.iter().cloned());
    command::run("git", args, CommandOptions { cwd: Some(cwd), env: vars, ..Default::default() }).await
}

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

pub fn resolve(base: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        normalize(path)
    } else {
        normalize(&base.join(path))
    }
}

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

pub async fn absolute_git_dir(worktree: &Path) -> Result<PathBuf, CommandError> {
    Ok(PathBuf::from(git(worktree, &["rev-parse", "--absolute-git-dir"]).await?))
}

pub async fn common_git_dir(worktree: &Path) -> Result<PathBuf, CommandError> {
    let raw = git(worktree, &["rev-parse", "--git-common-dir"]).await?;
    Ok(resolve(worktree, &raw))
}

pub const AUTOPILOT_SCRATCH_PATTERN: &str = ".autopilot/";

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

/// `info/exclude` is shared by every worktree of the repository.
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

const DEPENDENCY_CACHE_PATHSPECS: [&str; 5] = [
    ":(glob)**/.cargo/registry/**",
    ":(glob)**/.cargo/git/**",
    ":(glob)**/node_modules/**",
    ":(glob)**/.pnpm-store/**",
    ":(glob)**/.npm/_cacache/**",
];

/// An exclude pathspec naming an already-ignored path makes git fail, so the scratch directory is unstaged afterwards instead.
pub async fn stage_worktree(worktree: &Path) -> Result<(), CommandError> {
    stage_worktree_in(worktree, &[]).await
}

async fn stage_worktree_in(worktree: &Path, index: &[(String, String)]) -> Result<(), CommandError> {
    git_with_env(worktree, index, &["add", "-A", "--", "."]).await?;
    git_with_env(worktree, index, &["rm", "-r", "-f", "--cached", "--ignore-unmatch", "--quiet", "--", ".autopilot"]).await?;
    let mut args: Vec<String> = ["reset", "-q", "--"].map(str::to_owned).to_vec();
    args.extend(DEPENDENCY_CACHE_PATHSPECS.map(str::to_owned));
    args.extend(crate::project_files::recorded_project_files(worktree).await.iter().map(|file| format!(":(literal){}", file.path)));
    git_with_env(worktree, index, &args).await?;
    Ok(())
}

/// A commit of everything the worktree holds that `stage_worktree` would commit, on top of HEAD; HEAD itself when that is nothing.
/// The worktree's own index, branch and files stay as they are.
pub async fn snapshot(worktree: &Path) -> Result<String, CommandError> {
    let git_dir = absolute_git_dir(worktree).await?;
    let file = git_dir.join("autopilot-snapshot-index");
    let _ = tokio::fs::copy(git_dir.join("index"), &file).await;
    let index = [("GIT_INDEX_FILE".to_owned(), file.display().to_string())];
    let taken = async {
        stage_worktree_in(worktree, &index).await?;
        unstage_generated_in(worktree, &index).await?;
        let tree = git_with_env(worktree, &index, &["write-tree"]).await?;
        let head = git(worktree, &["rev-parse", "HEAD"]).await?;
        if git(worktree, &["rev-parse", "HEAD^{tree}"]).await? == tree {
            return Ok(head);
        }
        git(worktree, &["commit-tree", &tree, "-p", &head, "-m", "Uncommitted work"]).await
    }
    .await;
    let _ = tokio::fs::remove_file(&file).await;
    taken
}

pub fn max_commit_files() -> usize {
    std::env::var("AUTOPILOT_MAX_COMMIT_FILES")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .map(|value| value.floor())
        .filter(|value| *value > 0.0)
        .map(|value| value as usize)
        .unwrap_or(DEFAULT_MAX_COMMIT_FILES)
}

async fn staged_paths(worktree: &Path, index: &[(String, String)], filter: Option<&str>) -> Result<Vec<String>, CommandError> {
    let mut args = vec!["diff", "--cached", "--name-only", "--no-renames", "-z"];
    if let Some(filter) = filter {
        args.push(filter);
    }
    Ok(git_with_env(worktree, index, &args).await?.split('\0').filter(|path| !path.is_empty()).map(str::to_owned).collect())
}

pub async fn assert_commit_size(worktree: &Path, limit: usize) -> anyhow::Result<()> {
    let staged = staged_paths(worktree, &[], None).await?;
    if staged.len() <= limit {
        return Ok(());
    }
    let _ = git(worktree, &["reset", "-q"]).await;
    bail!(CommitLimitRefusal::for_paths(&staged, limit).message())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub directory: String,
    pub files: usize,
}

pub async fn unstage_new_generated_directories(worktree: &Path) -> Result<Vec<LeftOut>, CommandError> {
    unstage_generated_in(worktree, &[]).await
}

async fn unstage_generated_in(worktree: &Path, index: &[(String, String)]) -> Result<Vec<LeftOut>, CommandError> {
    let mut found: Vec<LeftOut> = Vec::new();
    for path in staged_paths(worktree, index, Some("--diff-filter=A")).await? {
        let Some(directory) = generated_directory(&path) else { continue };
        match found.iter_mut().find(|entry| entry.directory == directory) {
            Some(entry) => entry.files += 1,
            None => found.push(LeftOut { directory, files: 1 }),
        }
    }
    let mut left_out = Vec::new();
    for entry in found {
        let tracked = git(worktree, &["ls-tree", "-r", "--name-only", "HEAD", "--", &entry.directory]).await.unwrap_or_default();
        if tracked.is_empty() {
            left_out.push(entry);
        }
    }
    if !left_out.is_empty() {
        let mut args: Vec<String> = ["reset", "-q", "--"].map(str::to_owned).to_vec();
        args.extend(left_out.iter().map(|entry| format!(":(literal){}", entry.directory)));
        git_with_env(worktree, index, &args).await?;
    }
    left_out.sort_by_key(|entry| std::cmp::Reverse(entry.files));
    Ok(left_out)
}

fn override_note_text(approval_id: &str, files: usize, left_out: &[LeftOut]) -> String {
    let lead = format!("Committing {files} files: the user approved going over the per-run file limit for this run ({approval_id}).");
    if left_out.is_empty() {
        return lead;
    }
    let dirs = left_out.iter().map(|entry| format!("{} ({})", entry.directory, entry.files)).collect::<Vec<_>>().join(", ");
    format!("{lead} Generated directories left out: {dirs}.")
}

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
    pub override_note: Option<String>,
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

/// A merge reports only the paths it reconciled, each against the merged-in parent; its diff against the first parent is not this branch's work.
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

pub async fn commit_worktree_changes(worktree: &Path, message: &str) -> anyhow::Result<Option<CommittedChange>> {
    commit_worktree_changes_with(worktree, message, None).await
}

pub async fn commit_worktree_changes_with(worktree: &Path, message: &str, limit_override: Option<&str>) -> anyhow::Result<Option<CommittedChange>> {
    let merging = merge_head(worktree).await;
    let conflicts = unmerged_paths(worktree).await;
    if !conflicts.is_empty() {
        let mut unresolved = false;
        for entry in &conflicts {
            let contents = tokio::fs::read_to_string(worktree.join(&entry.path)).await.unwrap_or_default();
            unresolved |= has_conflict_markers(&contents);
        }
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
    let mut override_note = None;
    if merging.is_empty() {
        let limit = max_commit_files();
        match limit_override {
            None => assert_commit_size(worktree, limit).await?,
            Some(approval_id) => {
                let left_out = unstage_new_generated_directories(worktree).await?;
                let files = staged_paths(worktree, &[], None).await?.len();
                if files > limit || !left_out.is_empty() {
                    override_note = Some(override_note_text(approval_id, files, &left_out));
                }
            }
        }
    }
    let status = git(worktree, &["diff", "--cached", "--name-only"]).await?;
    if status.is_empty() && merging.is_empty() {
        return Ok(None);
    }

    git(worktree, &["-c", "commit.gpgsign=false", "commit", "--no-verify", "-m", message]).await?;
    let sha = git(worktree, &["rev-parse", "HEAD"]).await?;
    let parents = head_parents(worktree).await?;
    let committed_subject = git(worktree, &["log", "-1", "--format=%s"]).await?;
    let files = head_changes(worktree, &parents).await?;
    Ok(Some(CommittedChange { sha, subject: committed_subject, files, parents, override_note }))
}

/// `max` counts UTF-16 units.
fn cut(text: &str, max: usize) -> String {
    autopilot_contracts::js::truncate(text, max)
}

fn emit_file_changes(ctx: &AdapterContext, files: &[FileChange]) {
    for file in files {
        ctx.emit("file.changed", json!({ "path": file.path, "additions": file.additions, "deletions": file.deletions }));
    }
}

pub async fn emit_head_numstat(ctx: &AdapterContext) -> anyhow::Result<usize> {
    let files = head_changes(&ctx.worktree, &head_parents(&ctx.worktree).await?).await?;
    emit_file_changes(ctx, &files);
    Ok(files.len())
}

pub fn commit_message(raw: &str) -> Option<String> {
    let text = raw.replace("\r\n", "\n");
    let mut lines = text.lines().skip_while(|line| line.trim().is_empty());
    let subject = cut(lines.next()?.trim(), 72);
    let body: Vec<&str> = lines.skip_while(|line| line.trim().is_empty()).map(str::trim_end).collect();
    let body = body.join("\n");
    let body = body.trim_end();
    Some(if body.is_empty() { subject } else { format!("{subject}\n\n{body}") })
}

pub async fn take_commit_message(worktree: &Path) -> Option<String> {
    let path = worktree.join(autopilot_contracts::prompt_parts::COMMIT_MESSAGE_FILE);
    let raw = tokio::fs::read_to_string(&path).await.ok();
    let _ = tokio::fs::remove_file(&path).await;
    commit_message(&raw?)
}

pub async fn clear_commit_message(worktree: &Path) {
    let _ = tokio::fs::remove_file(worktree.join(autopilot_contracts::prompt_parts::COMMIT_MESSAGE_FILE)).await;
}

pub async fn finalize_run(ctx: &AdapterContext, last_text: &str, tool_calls: usize, fallback_summary: &str) -> anyhow::Result<AdapterResult> {
    if ctx.is_scratch() || ctx.read_only_checkout || ctx.sink.leaving() {
        let summary = if last_text.is_empty() { fallback_summary.to_owned() } else { last_text.to_owned() };
        return Ok(AdapterResult { summary, reply: Some(last_text.to_owned()) });
    }
    ctx.step("Committing harness changes", 2, 3);

    let written = take_commit_message(&ctx.worktree).await;
    let merging = merge_head(&ctx.worktree).await;
    let message = written.unwrap_or_else(|| {
        if merging.is_empty() {
            cut(&ctx.task.title, 72)
        } else {
            cut(&format!("Merge {} into {}", ctx.base_branch.as_deref().unwrap_or("the base branch"), ctx.branch), 72)
        }
    });

    let Some(committed) = commit_worktree_changes_with(&ctx.worktree, &message, ctx.commit_limit_override.as_deref()).await? else {
        let summary = cut(last_text, 400);
        return Ok(AdapterResult { summary: if summary.is_empty() { fallback_summary.to_owned() } else { summary }, reply: None });
    };

    if let Some(note) = &committed.override_note {
        ctx.progress(note.clone());
    }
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

    #[tokio::test]
    async fn a_snapshot_holds_the_uncommitted_work_and_leaves_the_checkout_as_it_was() {
        let dir = repo().await;
        let at = dir.path();
        let head = git(at, &["rev-parse", "HEAD"]).await.unwrap();
        assert_eq!(snapshot(at).await.unwrap(), head, "nothing to hold");
        write(at, "shared.txt", "a\nchanged\nc\n");
        write(at, "new.txt", "new\n");
        write(at, ".gitignore", "ignored.txt\n");
        write(at, "ignored.txt", "secret\n");
        for folder in ["node_modules/pkg", ".autopilot"] {
            std::fs::create_dir_all(at.join(folder)).unwrap();
            write(&at.join(folder), "file.js", "x\n");
        }
        git(at, &["add", "new.txt"]).await.unwrap();
        let before = git(at, &["status", "--porcelain"]).await.unwrap();
        let held = snapshot(at).await.unwrap();
        assert_eq!(git(at, &["rev-parse", &format!("{held}^")]).await.unwrap(), head);
        assert_eq!(git(at, &["diff", "--name-only", &head, &held]).await.unwrap(), ".gitignore\nnew.txt\nshared.txt");
        assert_eq!(git(at, &["status", "--porcelain"]).await.unwrap(), before);
        assert_eq!(git(at, &["rev-parse", "HEAD"]).await.unwrap(), head);
    }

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
    fn a_written_commit_message_keeps_its_body_and_trailers() {
        let trailer = "Co-authored-by: Claude Opus 5.5 <noreply@anthropic.com>";
        let raw = format!("\r\n  Use the worker's commit message  \r\n\r\n\r\nThe prompt is no longer the subject.\r\n\r\n{trailer}\r\n\r\n");
        assert_eq!(commit_message(&raw).unwrap(), format!("Use the worker's commit message\n\nThe prompt is no longer the subject.\n\n{trailer}"));
        assert_eq!(commit_message("Only a subject\n").unwrap(), "Only a subject");
        assert_eq!(commit_message(&"x".repeat(100)).unwrap(), "x".repeat(72), "the subject is cut, as the fallback is");
        for blank in ["", "\n", "  \n\t\n"] {
            assert_eq!(commit_message(blank), None);
        }
    }

    async fn finalized(title: &str, message: Option<&str>) -> String {
        let dir = repo().await;
        let at = dir.path();
        git(at, &["config", "user.name", "Autopilot"]).await.unwrap();
        exclude_from_commits(at, &[AUTOPILOT_SCRATCH_PATTERN.to_owned()]).await.unwrap();
        write(at, "feature.txt", "done\n");
        if let Some(message) = message {
            std::fs::create_dir_all(at.join(".autopilot")).unwrap();
            write(at, autopilot_contracts::prompt_parts::COMMIT_MESSAGE_FILE, message);
        }
        let mut ctx = crate::testing::context(at);
        ctx.task.title = title.to_owned();
        finalize_run(&ctx, "Done.", 3, "nothing").await.unwrap();
        assert!(!at.join(autopilot_contracts::prompt_parts::COMMIT_MESSAGE_FILE).exists(), "the message is used once");
        let files = git(at, &["show", "--name-only", "--format=", "HEAD"]).await.unwrap();
        assert_eq!(files, "feature.txt", "the message file is never committed");
        git(at, &["log", "-1", "--format=%B"]).await.unwrap()
    }

    #[tokio::test]
    async fn a_run_commits_with_the_message_its_worker_wrote_not_the_prompt() {
        let prompt = "Please fix CI";
        let written = "Pin the toolchain so the lint job passes\n\nCI used a newer clippy.\n\nCo-authored-by: Agent <agent@example.com>\n";
        assert_eq!(finalized(prompt, Some(written)).await, written.trim_end());
    }

    #[tokio::test]
    async fn a_run_without_a_usable_message_falls_back_to_its_title() {
        assert_eq!(finalized("Add the feature", None).await, "Add the feature");
        assert_eq!(finalized("Add the feature", Some(" \n\n")).await, "Add the feature");
    }

    #[tokio::test]
    async fn clearing_removes_a_message_an_earlier_turn_left() {
        let dir = tempfile::tempdir().unwrap();
        clear_commit_message(dir.path()).await;
        std::fs::create_dir_all(dir.path().join(".autopilot")).unwrap();
        write(dir.path(), autopilot_contracts::prompt_parts::COMMIT_MESSAGE_FILE, "Old change\n");
        clear_commit_message(dir.path()).await;
        assert_eq!(take_commit_message(dir.path()).await, None);
    }

    fn many(at: &Path, dir: &str, count: usize) {
        std::fs::create_dir_all(at.join(dir)).unwrap();
        for n in 0..count {
            write(at, &format!("{dir}/f{n}.txt"), "x\n");
        }
    }

    #[tokio::test]
    async fn without_approval_a_change_over_the_limit_is_refused_as_before() {
        let dir = repo().await;
        let at = dir.path();
        many(at, "vendor/merged", DEFAULT_MAX_COMMIT_FILES + 1);
        let error = commit_worktree_changes(at, "Too big").await.unwrap_err().to_string();
        let refusal = CommitLimitRefusal::parse(&error).expect("the refusal reads back");
        assert_eq!((refusal.files, refusal.limit), (DEFAULT_MAX_COMMIT_FILES + 1, DEFAULT_MAX_COMMIT_FILES));
        assert_eq!(refusal.largest, vec![("vendor/merged/".to_owned(), DEFAULT_MAX_COMMIT_FILES + 1)]);
        assert_eq!(git(at, &["log", "--format=%s"]).await.unwrap(), "base", "nothing was committed");
        assert_eq!(git(at, &["diff", "--cached", "--name-only"]).await.unwrap(), "", "the index is reset");
        assert!(at.join("vendor/merged/f0.txt").exists(), "the work stays in the worktree");
    }

    #[tokio::test]
    async fn an_approved_override_commits_past_the_limit_but_leaves_generated_directories_out() {
        let dir = repo().await;
        let at = dir.path();
        many(at, "vendor/merged", DEFAULT_MAX_COMMIT_FILES + 1);
        many(at, "crates/app/target/debug", 3);
        many(at, "web/node_modules/pkg", 2);
        let committed = commit_worktree_changes_with(at, "Merge main", Some("apv_1")).await.unwrap().unwrap();
        assert_eq!(committed.files.len(), DEFAULT_MAX_COMMIT_FILES + 1);
        let note = committed.override_note.expect("the override is recorded");
        assert_eq!(
            note,
            format!(
                "Committing {} files: the user approved going over the per-run file limit for this run (apv_1). Generated directories left out: crates/app/target/ (3).",
                DEFAULT_MAX_COMMIT_FILES + 1
            )
        );
        let tracked = git(at, &["ls-files"]).await.unwrap();
        assert!(!tracked.contains("target/") && !tracked.contains("node_modules/"), "generated directories never enter the commit");
        assert!(at.join("crates/app/target/debug/f0.txt").exists(), "what was left out stays on disk");
    }

    #[tokio::test]
    async fn an_override_keeps_a_generated_named_directory_the_branch_already_tracks() {
        let dir = repo().await;
        let at = dir.path();
        many(at, "docs/target", 1);
        commit(at, "Track docs/target").await;
        many(at, "docs/target", 2);
        let committed = commit_worktree_changes_with(at, "More", Some("apv_1")).await.unwrap().unwrap();
        assert_eq!(committed.files, vec![change("docs/target/f1.txt", 1, 0)]);
        assert_eq!(committed.override_note, None, "a commit under the limit with nothing left out needs no note");
    }

    #[test]
    fn paths_resolve_lexically() {
        assert_eq!(resolve(Path::new("/a/b"), "../c"), PathBuf::from("/a/c"));
        assert_eq!(resolve(Path::new("/a/b"), "/x/./y"), PathBuf::from("/x/y"));
    }
}
