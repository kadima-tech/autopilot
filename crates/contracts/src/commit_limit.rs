//! The per-run commit file limit: what the worker refuses, how the refusal
//! reads, and the approval that lets one run of the workstream commit past it.
//!
//! The limit exists so a run never commits `node_modules`, a cargo `target/`
//! or another generated tree. A legitimate large change (bringing the base into
//! an old branch, say) is refused the same way; the user can then approve one
//! run of that workstream to commit it. The worker formats the refusal with
//! [`CommitLimitRefusal::message`] and the control plane reads it back with
//! [`CommitLimitRefusal::parse`], so the wording exists once.

/// Files one ordinary run may commit, unless the runtime sets
/// `AUTOPILOT_MAX_COMMIT_FILES`.
pub const DEFAULT_MAX_COMMIT_FILES: usize = 1000;

/// The approval a run refused for its size opens on its workstream. Approving
/// it lets the next run of that workstream commit beyond the limit, once.
pub const COMMIT_LIMIT_ACTION: &str = "commit_limit";

/// How many of the largest directories a refusal names.
pub const LARGEST_DIRECTORIES_SHOWN: usize = 5;

/// Directory names that only ever hold generated or cached files. Under an
/// approved override, a directory with one of these names that the branch
/// does not track yet is still left out of the commit, and the run says so.
pub const GENERATED_DIRECTORY_NAMES: [&str; 16] = [
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".tox",
    ".gradle",
    ".next",
    ".nuxt",
    ".turbo",
    ".parcel-cache",
    ".dart_tool",
    ".pnpm-store",
    "DerivedData",
];

const LEAD: &str = "Not committed: this run changed ";
const MORE_THAN: &str = " files, more than the ";
const MAY_COMMIT: &str = " one run may commit. Largest directories: ";
const ADVICE: &str = ". Remove generated, cache or data directories from the worktree or add them to .gitignore, then retry. \
                      If the change is legitimate, approve committing it from the workstream; the next run commits it.";

/// A change refused for its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitLimitRefusal {
    pub files: usize,
    pub limit: usize,
    /// The directories holding the most changed files, largest first.
    pub largest: Vec<(String, usize)>,
}

impl CommitLimitRefusal {
    /// The refusal for `paths` (the staged files) over `limit`.
    pub fn for_paths<S: AsRef<str>>(paths: &[S], limit: usize) -> Self {
        Self { files: paths.len(), limit, largest: largest_directories(paths, LARGEST_DIRECTORIES_SHOWN) }
    }

    /// The run's error: the count, the limit, the largest directories and what to do.
    pub fn message(&self) -> String {
        format!("{LEAD}{}{MORE_THAN}{}{MAY_COMMIT}{}{ADVICE}", self.files, self.limit, directory_list(&self.largest))
    }

    /// The refusal inside a run's error, wherever the error wraps it.
    pub fn parse(error: &str) -> Option<Self> {
        let rest = &error[error.find(LEAD)? + LEAD.len()..];
        let (files, rest) = rest.split_once(MORE_THAN)?;
        let (limit, rest) = rest.split_once(MAY_COMMIT)?;
        let list = rest.split_once(ADVICE).map_or(rest, |(list, _)| list);
        Some(Self { files: files.parse().ok()?, limit: limit.parse().ok()?, largest: parse_directory_list(list) })
    }

    /// The approval card's title.
    pub fn approval_title(&self) -> String {
        format!("Commit {} files, over the {}-file limit?", self.files, self.limit)
    }

    /// The approval card's detail: why it was refused and what approving does.
    pub fn approval_detail(&self) -> String {
        let generated: Vec<&str> = self.largest.iter().map(|(dir, _)| dir.as_str()).filter(|dir| has_generated_directory(dir)).collect();
        let mut lines = vec![
            format!("This run changed {} files; one run may commit {}.", self.files, self.limit),
            format!("Largest directories: {}.", directory_list(&self.largest)),
        ];
        if !generated.is_empty() {
            lines.push(format!("Looks generated: {}. Those stay out of the commit even if you approve.", generated.join(", ")));
        }
        lines.push(
            "Approve when the change is legitimate (bringing the base branch into an old branch, say): the next run of this workstream commits it once. \
             node_modules, target and other generated directories new to the branch are still left out."
                .to_owned(),
        );
        lines.join("\n")
    }
}

fn directory_list(largest: &[(String, usize)]) -> String {
    largest.iter().map(|(dir, count)| format!("{dir} ({count})")).collect::<Vec<_>>().join(", ")
}

/// `dir (count), dir (count)` back into its entries. An entry ends at the
/// first ` (<digits>)` followed by `, ` or the end, so a directory name with
/// parentheses or commas in it still reads back.
fn parse_directory_list(list: &str) -> Vec<(String, usize)> {
    let mut entries = Vec::new();
    let mut rest = list;
    let mut from = 0;
    while let Some(found) = rest[from..].find(" (") {
        let open = from + found;
        let after = &rest[open + 2..];
        let digits = after.len() - after.trim_start_matches(|ch: char| ch.is_ascii_digit()).len();
        let tail = &after[digits..];
        let ends = tail.strip_prefix(')').filter(|tail| tail.is_empty() || tail.starts_with(", "));
        match (digits > 0, ends) {
            (true, Some(tail)) => {
                if let Ok(count) = after[..digits].parse() {
                    entries.push((rest[..open].to_owned(), count));
                }
                rest = tail.strip_prefix(", ").unwrap_or(tail);
                from = 0;
            }
            _ => from = open + 2,
        }
    }
    entries
}

/// The directory a changed file is counted under: its first two levels.
fn directory_of(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.len() {
        n if n > 2 => format!("{}/{}/", parts[0], parts[1]),
        2 => format!("{}/", parts[0]),
        _ => "(root)".to_owned(),
    }
}

/// The `shown` directories holding the most of `paths`, largest first; ties keep first-seen order.
pub fn largest_directories<S: AsRef<str>>(paths: &[S], shown: usize) -> Vec<(String, usize)> {
    let mut by_dir: Vec<(String, usize)> = Vec::new();
    for path in paths {
        let dir = directory_of(path.as_ref());
        match by_dir.iter_mut().find(|(name, _)| *name == dir) {
            Some((_, count)) => *count += 1,
            None => by_dir.push((dir, 1)),
        }
    }
    by_dir.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    by_dir.truncate(shown);
    by_dir
}

fn has_generated_directory(dir: &str) -> bool {
    dir.split('/').any(|segment| GENERATED_DIRECTORY_NAMES.contains(&segment))
}

/// The generated directory `path` sits in, up to and including it
/// (`crates/app/target/`), or `None` when it is in none.
pub fn generated_directory(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('/').collect();
    let (_, dirs) = segments.split_last()?;
    let at = dirs.iter().position(|segment| GENERATED_DIRECTORY_NAMES.contains(segment))?;
    Some(format!("{}/", dirs[..=at].join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_names_the_count_the_limit_and_the_largest_directories() {
        let mut paths: Vec<String> = (0..7).map(|n| format!("apps/web/f{n}")).collect();
        paths.extend((0..3).map(|n| format!("docs/f{n}")));
        paths.push("README.md".into());
        let refusal = CommitLimitRefusal::for_paths(&paths, 10);
        assert_eq!(refusal.largest, vec![("apps/web/".into(), 7), ("docs/".into(), 3), ("(root)".into(), 1)]);
        let message = refusal.message();
        assert!(message.starts_with("Not committed: this run changed 11 files, more than the 10 one run may commit."), "{message}");
        assert!(message.contains("Largest directories: apps/web/ (7), docs/ (3), (root) (1)."), "{message}");
    }

    #[test]
    fn a_refusal_reads_back_from_a_wrapped_run_error() {
        let refusal = CommitLimitRefusal { files: 1060, limit: 1000, largest: vec![("apps/my (odd), dir/".into(), 900), ("(root)".into(), 160)] };
        let error = format!("claude exited with 1: {}", refusal.message());
        assert_eq!(CommitLimitRefusal::parse(&error), Some(refusal));
        assert_eq!(CommitLimitRefusal::parse("Not committed: the worktree is dirty"), None);
        assert_eq!(CommitLimitRefusal::parse("boom"), None);
    }

    #[test]
    fn the_approval_flags_generated_directories() {
        let refusal = CommitLimitRefusal { files: 1200, limit: 1000, largest: vec![("crates/app/".into(), 700), ("target/debug/".into(), 500)] };
        assert_eq!(refusal.approval_title(), "Commit 1200 files, over the 1000-file limit?");
        let detail = refusal.approval_detail();
        assert!(detail.contains("Looks generated: target/debug/."), "{detail}");
        let clean = CommitLimitRefusal { largest: vec![("crates/app/".into(), 1200)], ..refusal };
        assert!(!clean.approval_detail().contains("Looks generated"));
    }

    #[test]
    fn a_generated_directory_is_found_at_any_depth_but_never_as_a_file_name() {
        assert_eq!(generated_directory("target/debug/app"), Some("target/".into()));
        assert_eq!(generated_directory("crates/app/target/debug/app"), Some("crates/app/target/".into()));
        assert_eq!(generated_directory("web/node_modules/x/index.js"), Some("web/node_modules/".into()));
        assert_eq!(generated_directory("src/target"), None);
        assert_eq!(generated_directory("src/targets/a.rs"), None);
    }
}
