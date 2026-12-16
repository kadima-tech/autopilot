//! GitHub access for a worker: allowed by default, except the intercepted operations; see `docs/github-access.md`.

use std::sync::OnceLock;

use regex::Regex;

use crate::tool_approval::parse_shell;
use crate::{constant_table, contract, view};

#[contract]
pub enum GithubInterceptHandling {
    Platform,
    Approval,
    Allow,
}

/// One intercepted operation in the table.
#[view]
pub struct GithubIntercept {
    pub operation: String,
    pub words: Vec<String>,
    pub args: Vec<String>,
    pub methods: Vec<String>,
    pub path: Option<String>,
    pub handling: GithubInterceptHandling,
    pub why: String,
    pub instead: Option<String>,
    pub examples: Vec<String>,
}

/// An intercepted command, as a tool approval carries it (`handling` is never `allow`).
#[view]
pub struct GithubInterceptMatch {
    pub operation: String,
    pub handling: GithubInterceptHandling,
    pub why: String,
    pub instead: Option<String>,
}

/// Ordered: the first matching entry decides `platform` (refused), `approval` (always asks) or `allow` (a carve-out).
pub fn github_intercepts() -> &'static [GithubIntercept] {
    constant_table!("GITHUB_INTERCEPTS", Vec<GithubIntercept>)
}

pub(crate) const WRAPPERS: &[&str] = &["env", "command", "exec", "nohup", "nice", "sudo", "timeout", "xargs", "stdbuf", "time"];
const SHELLS: &[&str] = &["bash", "sh", "zsh", "dash"];
const GIT_VALUE_OPTIONS: &[&str] = &["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path", "--config-env"];
const GH_API_VALUE_OPTIONS: &[&str] =
    &["-X", "--method", "-H", "--header", "-f", "--raw-field", "-F", "--field", "--input", "-q", "--jq", "-t", "--template", "--hostname", "--cache", "-p", "--preview"];
const GH_API_BODY_OPTIONS: &[&str] = &["-f", "--raw-field", "-F", "--field", "--input"];
const MAX_DEPTH: usize = 4;

struct Patterns {
    program: Regex,
    duration: Regex,
    assignment: Regex,
    shell_c: Regex,
    short_flags: Regex,
    short_flag: Regex,
    method_attached: Regex,
    mutation: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        program: Regex::new(r"^[A-Za-z_./][A-Za-z0-9_./+-]*$").unwrap(),
        duration: Regex::new(r"^[0-9]+(\.[0-9]+)?[smhd]?$").unwrap(),
        assignment: Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").unwrap(),
        shell_c: Regex::new(r"^-[A-Za-z]*c[A-Za-z]*$").unwrap(),
        short_flags: Regex::new(r"^-[A-Za-z]+$").unwrap(),
        short_flag: Regex::new(r"^-[A-Za-z]$").unwrap(),
        method_attached: Regex::new(r"^-X[A-Za-z]+$").unwrap(),
        mutation: Regex::new(r"(?i)\bmutation\b").unwrap(),
    })
}

/// The compiled `path` of each entry, by position in the table.
fn entry_paths() -> &'static [Option<Regex>] {
    static PATHS: OnceLock<Vec<Option<Regex>>> = OnceLock::new();
    PATHS.get_or_init(|| github_intercepts().iter().map(|entry| entry.path.as_deref().map(|path| Regex::new(path).expect("an intercept path compiles"))).collect())
}

fn basename(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// One command as the table reads it, and the repository `gh`'s `--repo` named.
struct ReadCommand {
    words: Vec<String>,
    repo: Option<String>,
}

/// The commands a segment runs, as the table reads them.
fn commands_of(words: &[String], depth: usize) -> Vec<ReadCommand> {
    let p = patterns();
    let mut rest = words;
    while rest.first().is_some_and(|word| WRAPPERS.contains(&basename(word))) {
        rest = &rest[1..];
        while rest.first().is_some_and(|word| word.starts_with('-') || p.assignment.is_match(word) || p.duration.is_match(word) || !p.program.is_match(word)) {
            rest = &rest[1..];
        }
    }
    let Some(first) = rest.first() else { return Vec::new() };
    let program = basename(first);
    if SHELLS.contains(&program) && depth < MAX_DEPTH {
        let flag = rest.iter().enumerate().skip(1).find(|(_, word)| p.shell_c.is_match(word)).map(|(index, _)| index);
        return match flag.and_then(|flag| rest.get(flag + 1)) {
            Some(script) => parse_shell(script).segments.iter().flat_map(|segment| commands_of(segment, depth + 1)).collect(),
            None => Vec::new(),
        };
    }
    let args = &rest[1..];
    if program == "git" {
        let mut i = 0;
        while i < args.len() && args[i].starts_with('-') {
            i += if GIT_VALUE_OPTIONS.contains(&args[i].as_str()) { 2 } else { 1 };
        }
        let mut out = vec!["git".to_string()];
        out.extend(args.iter().skip(i).cloned());
        return vec![ReadCommand { words: out, repo: None }];
    }
    if program == "gh" {
        let mut kept = vec!["gh".to_string()];
        let mut repo = None;
        let mut i = 0;
        while i < args.len() {
            let word = &args[i];
            if word == "-R" || word == "--repo" {
                repo = args.get(i + 1).cloned();
                i += 1;
            } else if let Some(value) = word.strip_prefix("--repo=") {
                repo = Some(value.to_string());
            } else if word.starts_with("-R") && word.chars().count() > 2 {
                repo = Some(word[2..].to_string());
            } else {
                kept.push(word.clone());
            }
            i += 1;
        }
        return vec![ReadCommand { words: kept, repo }];
    }
    let mut out = vec![program.to_string()];
    out.extend(args.iter().cloned());
    vec![ReadCommand { words: out, repo: None }]
}

/// The commands one shell segment runs once wrappers (`env`, `timeout`, `sh -c`, …) are unwrapped.
pub(crate) fn expanded_commands(segment: &[String]) -> Vec<Vec<String>> {
    commands_of(segment, 0).into_iter().map(|command| command.words).collect()
}

/// Whether an unwrapped `gh` command only reads.
pub(crate) fn gh_only_reads(words: &[String]) -> bool {
    let group = words.get(1).map(String::as_str).unwrap_or_default();
    if group == "api" {
        return matches!(gh_api_request(&words[2..]).0.as_str(), "GET" | "QUERY");
    }
    let verb = words.get(2).map(String::as_str).unwrap_or_default();
    GH_READS.contains(&group) || GH_READS.contains(&verb) || (group == "auth" && verb == "status") || group.is_empty() || group.starts_with('-')
}

/// Every command a shell command runs; with a substitution, also each `gh`/`git` run of words in it.
fn commands_in(segments: &[Vec<String>], command: &str, unsafe_: bool) -> Vec<ReadCommand> {
    let mut commands: Vec<ReadCommand> = segments.iter().flat_map(|segment| commands_of(segment, 0)).collect();
    if unsafe_ {
        commands.extend(substituted_commands(command).iter().flat_map(|words| commands_of(words, 0)));
    }
    commands
}

fn argument_matches(pattern: &str, word: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        return word.starts_with(prefix);
    }
    if let Some(suffix) = pattern.strip_prefix('*') {
        return word.ends_with(suffix);
    }
    if pattern.starts_with("--") {
        return word == pattern || word.starts_with(&format!("{pattern}="));
    }
    let p = patterns();
    if p.short_flag.is_match(pattern) {
        return p.short_flags.is_match(word) && word.contains(&pattern[1..]);
    }
    word == pattern
}

/// The method and endpoint of a `gh api` call; a GraphQL call is `QUERY` or `MUTATION`.
pub fn gh_api_request(args: &[String]) -> (String, String) {
    let p = patterns();
    let mut method: Option<String> = None;
    let mut path = String::new();
    let mut body = false;
    let mut i = 0;
    while i < args.len() {
        let word = args[i].as_str();
        let (name, inline) = match word.find('=') {
            Some(at) if word.starts_with("--") => (&word[..at], Some(&word[at + 1..])),
            _ => (word, None),
        };
        if name == "-X" || name == "--method" {
            method = Some(inline.or(args.get(i + 1).map(String::as_str)).unwrap_or("").to_uppercase());
            if inline.is_none() {
                i += 1;
            }
        } else if p.method_attached.is_match(word) {
            method = Some(word[2..].to_uppercase());
        } else if GH_API_VALUE_OPTIONS.contains(&name) {
            if GH_API_BODY_OPTIONS.contains(&name) {
                body = true;
            }
            if inline.is_none() {
                i += 1;
            }
        } else if !word.starts_with('-') && path.is_empty() {
            let trimmed = word.trim_start_matches('/');
            path = trimmed.split('?').next().unwrap_or("").to_string();
        }
        i += 1;
    }
    if path == "graphql" {
        let mutation = args.iter().any(|word| p.mutation.is_match(word));
        return ((if mutation { "MUTATION" } else { "QUERY" }).to_string(), path);
    }
    (method.unwrap_or_else(|| (if body { "POST" } else { "GET" }).to_string()), path)
}

fn entry_matches(index: usize, rule: &GithubIntercept, words: &[String]) -> bool {
    if words.len() < rule.words.len() {
        return false;
    }
    if !rule.words.iter().enumerate().all(|(i, word)| word == "*" || words[i] == *word) {
        return false;
    }
    let rest = &words[rule.words.len()..];
    if !rule.args.is_empty() && !rest.iter().any(|word| rule.args.iter().any(|pattern| argument_matches(pattern, word))) {
        return false;
    }
    let path = &entry_paths()[index];
    if !rule.methods.is_empty() || path.is_some() {
        let (method, endpoint) = gh_api_request(rest);
        if !rule.methods.is_empty() && !rule.methods.contains(&method) {
            return false;
        }
        if path.as_ref().is_some_and(|path| !path.is_match(&endpoint)) {
            return false;
        }
    }
    true
}

fn intercept_of(words: &[String]) -> Option<GithubInterceptMatch> {
    let rule = github_intercepts().iter().enumerate().find(|(index, rule)| entry_matches(*index, rule, words)).map(|(_, rule)| rule)?;
    if rule.handling == GithubInterceptHandling::Allow {
        return None;
    }
    Some(GithubInterceptMatch { operation: rule.operation.clone(), handling: rule.handling, why: rule.why.clone(), instead: rule.instead.clone() })
}

/// `gh` and `git` invocations hidden inside a substitution: every run of words from one to the next.
fn substituted_commands(command: &str) -> Vec<Vec<String>> {
    let tokens: Vec<&str> = command.split(|c: char| c.is_whitespace() || ";&|()`'\"<>".contains(c)).filter(|token| !token.is_empty()).collect();
    let starts: Vec<usize> = tokens.iter().enumerate().filter(|(_, token)| matches!(basename(token), "gh" | "git")).map(|(index, _)| index).collect();
    starts
        .iter()
        .enumerate()
        .map(|(n, start)| tokens[*start..*starts.get(n + 1).unwrap_or(&tokens.len())].iter().map(|token| token.to_string()).collect())
        .collect()
}

/// Whether a shell command is an intercepted GitHub operation; `platform` wins over `approval`.
pub fn github_intercept(segments: &[Vec<String>], command: &str, unsafe_: bool) -> Option<GithubInterceptMatch> {
    let found: Vec<GithubInterceptMatch> = commands_in(segments, command, unsafe_).iter().filter_map(|command| intercept_of(&command.words)).collect();
    let platform = found.iter().position(|found| found.handling == GithubInterceptHandling::Platform);
    platform.or(if found.is_empty() { None } else { Some(0) }).map(|index| found[index].clone())
}

/// What the run is told when a platform-tracked operation is refused.
pub fn github_platform_message(found: &GithubInterceptMatch) -> String {
    let instead = found.instead.as_deref().filter(|instead| !instead.is_empty()).map(|instead| format!("Instead: {instead}."));
    [Some(format!("Autopilot does not let a run perform `{}`: {}", found.operation, found.why)), instead, Some("Do not retry it another way.".to_string())]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The reach line on an approval-gated GitHub operation's approval.
pub fn github_approval_reach(found: &GithubInterceptMatch) -> String {
    format!("This GitHub operation always asks ({}) Approve allows this one call; Always allow and auto-approve do not apply.", found.why)
}


const OWNER_NAME: &str = r"([A-Za-z0-9_.-]+)/([A-Za-z0-9_.-]+?)(?:\.git)?/?";
/// `gh` groups and verbs that only read.
const GH_READS: &[&str] = &["view", "list", "diff", "checks", "status", "clone", "download", "watch", "browse", "get", "check", "verify", "search"];
/// `gh` groups whose writes are not work in the repository: an issue and its comments.
const GH_NOT_REPOSITORY_WORK: &[&str] = &["issue"];
/// `gh repo` verbs that change the repository they are given as an argument.
const GH_REPO_VERBS_WITH_ARGUMENT: &[&str] = &["edit", "archive", "unarchive", "delete", "sync"];
const API_WRITE_METHODS: &[&str] = &["POST", "PUT", "PATCH", "DELETE"];

struct RepositoryPatterns {
    github_url: Regex,
    gh_repo_option: Regex,
    api_repository: Regex,
    api_issue: Regex,
    graphql_repository: Regex,
}

fn repository_patterns() -> &'static RepositoryPatterns {
    static PATTERNS: OnceLock<RepositoryPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| RepositoryPatterns {
        github_url: Regex::new(&format!(r"(?i)^(?:(?:https?|git|ssh)://(?:[^@/]+@)?github\.com(?::\d+)?/|git@github\.com:){OWNER_NAME}$")).unwrap(),
        gh_repo_option: Regex::new(&format!(r"(?i)^(?:github\.com/)?{OWNER_NAME}$")).unwrap(),
        api_repository: Regex::new(r"^repos/([^/]+)/([^/]+)(?:/(.*))?$").unwrap(),
        api_issue: Regex::new(r"^issues(/|$)").unwrap(),
        graphql_repository: Regex::new(r#"repositoryNameWithOwner\s*:\s*\\?"([^"\\\s]+)\\?""#).unwrap(),
    })
}

fn owner_name(pattern: &Regex, value: &str) -> Option<String> {
    pattern.captures(value.trim()).map(|found| format!("{}/{}", &found[1], &found[2]).to_lowercase())
}

/// `owner/name` (lower case) of the github.com repository a clone URL points at.
pub fn github_repository_of_remote(remote_url: Option<&str>) -> Option<String> {
    owner_name(&repository_patterns().github_url, remote_url.unwrap_or_default())
}

fn github_repository_of_option(value: &str) -> Option<String> {
    owner_name(&repository_patterns().gh_repo_option, value).or_else(|| github_repository_of_remote(Some(value)))
}

/// The repositories one command changes, as far as it names them.
fn repository_writes_of(command: &ReadCommand) -> Vec<String> {
    let words = &command.words;
    let program = words.first().map(String::as_str);
    let group = words.get(1).map(String::as_str);
    let verb = words.get(2).map(String::as_str);
    if program == Some("git") {
        if group != Some("push") {
            return Vec::new();
        }
        return words[2..].iter().filter_map(|word| github_repository_of_remote(Some(word.strip_prefix("--repo=").unwrap_or(word)))).collect();
    }
    let Some(group) = group.filter(|_| program == Some("gh")) else { return Vec::new() };
    if group == "api" {
        let rest = &words[2..];
        let (method, path) = gh_api_request(rest);
        let patterns = repository_patterns();
        if method == "MUTATION" {
            let query = rest.join(" ");
            return patterns.graphql_repository.captures_iter(&query).filter_map(|found| github_repository_of_option(&found[1])).collect();
        }
        let Some(target) = patterns.api_repository.captures(&path) else { return Vec::new() };
        if !API_WRITE_METHODS.contains(&method.as_str()) || patterns.api_issue.is_match(target.get(3).map_or("", |rest| rest.as_str())) {
            return Vec::new();
        }
        return github_repository_of_option(&format!("{}/{}", &target[1], &target[2])).into_iter().collect();
    }
    if GH_READS.contains(&group) || GH_NOT_REPOSITORY_WORK.contains(&group) || verb.is_some_and(|verb| GH_READS.contains(&verb)) {
        return Vec::new();
    }
    let mut named: Vec<String> = command.repo.as_deref().and_then(github_repository_of_option).into_iter().collect();
    if group == "repo" && verb.is_some_and(|verb| GH_REPO_VERBS_WITH_ARGUMENT.contains(&verb)) {
        named.extend(words[3..].iter().filter(|word| !word.starts_with('-')).filter_map(|word| github_repository_of_option(word)));
    }
    named
}

/// The GitHub repositories (`owner/name`, lower case) a shell command would change.
pub fn github_repository_writes(segments: &[Vec<String>], command: &str, unsafe_: bool) -> Vec<String> {
    let mut writes: Vec<String> = Vec::new();
    for repository in commands_in(segments, command, unsafe_).iter().flat_map(repository_writes_of) {
        if !writes.contains(&repository) {
            writes.push(repository);
        }
    }
    writes
}

/// The first repository in `writes` that is none of the project's (`linked_remotes`, its repositories' remote URLs).
pub fn unlinked_github_repository(writes: &[String], linked_remotes: &[Option<&str>]) -> Option<String> {
    let linked: Vec<String> = linked_remotes.iter().filter_map(|remote| github_repository_of_remote(*remote)).collect();
    writes.iter().find(|repository| !linked.contains(repository)).cloned()
}

/// What the run is told when it would change a repository outside the project.
pub fn github_unlinked_repository_message(repository: &str) -> String {
    [
        format!("Autopilot does not let a run change `{repository}`: it is not one of this project's repositories."),
        "A run may read any repository its GitHub sign-in reaches (clone it, `gh api` reads, `gh … view`),".to_string(),
        "but it creates branches, commits, pushes, tags, releases and pull requests only in the project's own repositories.".to_string(),
        "Do not retry it another way; if the work belongs in that repository, say so in your summary so the user can link it to the project.".to_string(),
    ]
    .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_approval::{default_tool_approval_rules, tool_approval_allowed, tool_approval_subject};
    use serde_json::json;

    fn bash(command: &str) -> crate::tool_approval::ToolApprovalSubject {
        tool_approval_subject("Bash", json!({ "command": command }).as_object().unwrap())
    }

    #[test]
    fn every_example_in_the_table_is_decided_by_its_own_entry() {
        let extra: Vec<String> = [default_tool_approval_rules(), &["bash:gh".to_string(), "bash:git push".to_string()]].concat();
        for entry in github_intercepts() {
            assert!(!entry.examples.is_empty(), "{}", entry.operation);
            assert!(entry.why.ends_with('.'), "{}: its reason is a sentence", entry.operation);
            assert_eq!(entry.handling == GithubInterceptHandling::Platform, entry.instead.is_some(), "{}: only a platform entry says what to do instead", entry.operation);
            for example in &entry.examples {
                let subject = bash(example);
                let expected = (entry.handling != GithubInterceptHandling::Allow).then(|| entry.operation.clone());
                assert_eq!(subject.intercept.as_ref().map(|found| found.operation.clone()), expected, "{example}");
                if expected.is_some() {
                    assert_eq!(subject.rule, None, "{example}");
                    assert!(!tool_approval_allowed(&subject, &extra), "{example}");
                }
            }
        }
    }

    #[test]
    fn github_work_outside_the_list_runs_without_a_new_rule() {
        for command in [
            "gh pr view 499 --json headRefName,commits",
            "gh run view 123 --log-failed | tail -50",
            "gh api repos/kadima-tech/autopilot/issues/505/comments -f body=thanks",
            "gh api graphql -f query='query { viewer { login } }'",
            "gh auth status",
            "git ls-remote origin main",
        ] {
            let subject = bash(command);
            assert_eq!(subject.intercept, None, "{command}");
            assert!(tool_approval_allowed(&subject, default_tool_approval_rules()), "{command}");
        }
    }

    #[test]
    fn wrappers_shells_and_substitutions_do_not_hide_an_operation() {
        for command in [
            "env GH_DEBUG=1 gh repo delete acme/app --yes",
            "timeout 30 git push --force origin feature",
            "bash -lc 'gh release delete v1 --yes'",
            "echo $(gh repo delete acme/app --yes)",
            "git -C ../other push -f",
            "gh -R acme/app repo edit --visibility public",
        ] {
            assert_eq!(bash(command).intercept.map(|found| found.handling), Some(GithubInterceptHandling::Approval), "{command}");
        }
        assert_eq!(bash("gh repo delete x --yes && gh pr create --fill").intercept.map(|found| found.handling), Some(GithubInterceptHandling::Platform));
    }

    #[test]
    fn a_push_to_main_is_refused_and_the_run_s_own_git_work_is_not_intercepted() {
        for command in ["git push origin main", "git push origin HEAD:main", "git push -f origin main", "git push origin :refs/heads/master"] {
            let found = bash(command).intercept.unwrap_or_else(|| panic!("{command} is not intercepted"));
            assert_eq!((found.operation.as_str(), found.handling), ("git push to main", GithubInterceptHandling::Platform), "{command}");
            assert!(github_platform_message(&found).contains("main changes only through the workstream's pull request"), "{command}");
        }
        assert_eq!(bash("git push origin HEAD:feature").intercept.map(|found| found.operation), Some("git push".to_string()));
        for command in ["git fetch origin main", "git merge --no-ff origin/main", "git commit --no-edit", "git rebase origin/main", "git reset --hard HEAD~1", "git merge-base HEAD origin/main"] {
            let subject = bash(command);
            assert_eq!(subject.intercept, None, "{command}");
            assert!(tool_approval_allowed(&subject, default_tool_approval_rules()), "{command}");
        }
    }

    #[test]
    fn gh_api_reads_its_method_and_endpoint() {
        let words = |list: &[&str]| list.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert_eq!(gh_api_request(&words(&["/repos/a/b/pulls?state=open", "--jq", ".[]"])), ("GET".into(), "repos/a/b/pulls".into()));
        assert_eq!(gh_api_request(&words(&["repos/a/b/pulls", "-f", "title=x"])), ("POST".into(), "repos/a/b/pulls".into()));
        assert_eq!(gh_api_request(&words(&["-XPATCH", "repos/a/b"])), ("PATCH".into(), "repos/a/b".into()));
        assert_eq!(gh_api_request(&words(&["--method=delete", "repos/a/b"])), ("DELETE".into(), "repos/a/b".into()));
        assert_eq!(gh_api_request(&words(&["graphql", "-f", "query=mutation { x }"])), ("MUTATION".into(), "graphql".into()));
    }

    #[test]
    fn a_platform_tracked_operation_is_refused_with_the_platform_way_to_do_it() {
        let create = bash("gh pr create --fill").intercept.unwrap();
        assert_eq!(create.handling, GithubInterceptHandling::Platform);
        assert!(github_platform_message(&create).contains("autopilot pr open"));
        assert_eq!(bash("git push origin HEAD").intercept.map(|found| found.handling), Some(GithubInterceptHandling::Platform));
        assert_eq!(github_intercept(&[vec!["ls".to_string()]], "ls", false), None);
    }

    fn writes(command: &str) -> Vec<String> {
        let parsed = parse_shell(command);
        github_repository_writes(&parsed.segments, command, parsed.unsafe_)
    }

    #[test]
    fn a_command_that_changes_a_named_repository_names_it() {
        let sibling = vec!["acme/sibling".to_string()];
        for command in [
            "gh api -X PUT repos/Acme/Sibling/contents/a.md -f message=x -f content=eA==",
            "gh api repos/acme/sibling/git/commits -f message=x -f tree=abc",
            "gh api -X PATCH repos/acme/sibling/git/refs/heads/main -f sha=abc",
            "gh api repos/acme/sibling/pulls -f title=x -f head=a -f base=main",
            "gh api -X DELETE repos/acme/sibling",
            r#"gh api graphql -f query='mutation { createCommitOnBranch(input: {branch: {repositoryNameWithOwner: \"acme/sibling\", branchName: \"x\"}}) { commit { oid } } }'"#,
            "gh pr create -R acme/sibling --fill",
            "gh pr merge 3 --repo=github.com/acme/sibling --squash",
            "gh release create v9 -Racme/sibling",
            "gh -R https://github.com/acme/sibling.git pr comment 3 -b hi",
            "gh repo edit acme/sibling --visibility public",
            "gh repo sync acme/sibling --force",
            "git push https://github.com/acme/sibling.git HEAD:main",
            "git -C /tmp/sibling push --force git@github.com:acme/sibling.git main",
            "git push --repo=https://x-access-token:t@github.com/acme/sibling main",
            "bash -c 'gh pr create -R acme/sibling --fill'",
            "echo $(gh api -X PUT repos/acme/sibling/contents/a -f content=x)",
        ] {
            assert_eq!(writes(command), sibling, "{command}");
        }
        assert_eq!(writes("gh api repos/acme/one/git/blobs -f content=x && gh pr create -R acme/two"), vec!["acme/one".to_string(), "acme/two".to_string()]);
    }

    #[test]
    fn reads_issues_and_commands_that_name_no_repository_change_nothing_named() {
        for command in [
            "gh repo clone acme/sibling /tmp/sibling",
            "git clone https://github.com/acme/sibling /tmp/sibling",
            "gh api repos/acme/sibling/contents/README.md",
            "gh api repos/acme/sibling/git/trees/main?recursive=1",
            r#"gh api graphql -f query='query { repository(owner: \"acme\", name: \"sibling\") { name } }'"#,
            "gh pr view 3 -R acme/sibling",
            "gh pr list --repo acme/sibling",
            "gh pr diff 3 -R acme/sibling",
            "gh release download v1 -R acme/sibling",
            "gh run view 9 -R acme/sibling --log",
            "gh repo view acme/sibling",
            "gh issue create -R acme/sibling --title x --body y",
            "gh api repos/acme/sibling/issues/4/comments -f body=thanks",
            "gh repo create acme/new --private",
            "gh repo fork acme/sibling",
            "git push origin feature/sibling",
            "git push",
            "gh pr create --fill",
            "gh api -X PUT repos/{owner}/{repo}/contents/a -f content=x",
            "git ls-remote https://github.com/acme/sibling",
        ] {
            assert_eq!(writes(command), Vec::<String>::new(), "{command}");
        }
    }

    #[test]
    fn a_write_is_refused_only_for_a_repository_outside_the_project() {
        let linked = [Some("https://github.com/Acme/App.git"), Some("git@github.com:acme/web.git"), None, Some("/Users/me/local-only")];
        let names = |list: &[&str]| list.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        assert_eq!(unlinked_github_repository(&names(&["acme/app", "acme/web"]), &linked), None);
        assert_eq!(unlinked_github_repository(&names(&["acme/app", "acme/sibling"]), &linked).as_deref(), Some("acme/sibling"));
        assert_eq!(unlinked_github_repository(&[], &[]), None);
        assert_eq!(unlinked_github_repository(&names(&["acme/app"]), &[]).as_deref(), Some("acme/app"));
        assert_eq!(github_repository_of_remote(Some("ssh://git@github.com/acme/app.git")).as_deref(), Some("acme/app"));
        assert_eq!(github_repository_of_remote(Some("https://gitlab.com/acme/app.git")), None);
        assert_eq!(github_repository_of_remote(Some("https://github.com/acme/app/pulls")), None);
        let message = github_unlinked_repository_message("acme/sibling");
        assert!(message.contains("`acme/sibling`: it is not one of this project's repositories"));
        assert!(message.contains("Do not retry"));
    }
}
