//! Tool approvals: a request matching a rule (`bash:<words>` or `tool:<Name>`) is allowed at once; anything
//! else becomes an `approval.requested`. An intercepted GitHub operation carries an `intercept` and no rule allows it.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::github_access::{github_intercept, GithubInterceptMatch};
use crate::{constant_table, view};

/// Where a tool approval rule comes from: built in, the operator's playbook commands, or "always allow".
#[crate::contract]
pub enum ToolApprovalRuleSource {
    Default,
    Playbook,
    Project,
}

#[crate::contract]
pub enum ToolApprovalDecision {
    Allow,
    Deny,
    Pending,
}

/// The parsed request: what to show the user and the rule "always allow" would store.
#[view]
pub struct ToolApprovalSubject {
    pub tool: String,
    pub summary: String,
    pub detail: String,
    /// The rule "always allow" stores; null when no rule can be safe.
    pub rule: Option<String>,
    /// Shell command segments; empty for non-shell tools.
    pub segments: Vec<Vec<String>>,
    /// The command does something no rule may cover (substitution, a redirect to a file).
    #[contract(rename = "unsafe")]
    pub unsafe_: bool,
    /// An intercepted GitHub operation: refused for the platform, or always asked.
    pub intercept: Option<GithubInterceptMatch>,
}

/// The `project.configuration` key that switches auto-approve on.
pub const AUTO_APPROVE_TOOLS_KEY: &str = "autoApproveTools";

/// Whether a project allows every tool call without asking; off unless explicitly on.
pub fn project_auto_approves_tools(configuration: &Value) -> bool {
    configuration.as_object().and_then(|config| config.get(AUTO_APPROVE_TOOLS_KEY)) == Some(&Value::Bool(true))
}

const SHELL_TOOLS: &[&str] = &["Bash", "bash", "shell", "Shell"];

fn is_shell(tool: &str) -> bool {
    SHELL_TOOLS.contains(&tool)
}

/// Checks and read-only commands every coding run needs.
pub fn default_tool_approval_rules() -> &'static [String] {
    constant_table!("DEFAULT_TOOL_APPROVAL_RULES", Vec<String>)
}

/// The git commands a review run may use: they read history or the diff, or fetch refs.
const REVIEW_GIT_COMMANDS: &[&str] = &[
    "status", "diff", "log", "show", "blame", "rev-parse", "ls-files", "grep", "rev-list", "merge-base", "merge-tree", "cat-file", "show-ref", "describe", "shortlog", "range-diff", "fetch",
    "ls-remote",
];
/// The GitHub commands a review run may use: they only read.
const REVIEW_GH_COMMANDS: &[&str] = &["pr view", "pr checks", "pr diff", "pr list", "issue view", "issue list", "run view", "run list", "repo view", "auth status"];

/// Commands that are never a review's: it posts nothing and changes nothing through a shell.
const REVIEW_WITHHELD_PROGRAMS: &[&str] = &["autopilot", "gh"];

/// Why a review run's call was refused, said to the model; the review then reports the access as missing.
pub const REVIEW_ACCESS_REFUSAL: &str = "A review run reads and verifies; it cannot change anything and nobody is available to approve a command. This command is not available to review runs. Do not retry it or work around it: say in your verdict which check you could not make because of it, with outcome \"blocked\".";

/// Why a discovery run's call was refused, said to the model; discovery then finds the fact another read-only way or asks the platform to investigate it.
pub const DISCOVERY_ACCESS_REFUSAL: &str = "A discovery run only reads; it cannot change anything and nobody is available to approve a command. This command is not available to discovery. Do not retry it or work around it: establish the fact another read-only way, or list it under `investigations` in discovery.json so the platform investigates it on a computer that can. Name it in `couldNotInspect` only when neither can reach it.";

fn review_may_run(rule: &str) -> bool {
    let Some(words) = rule.strip_prefix("bash:") else { return true };
    let mut words = words.split_whitespace();
    match words.next() {
        Some("git") => words.next().is_some_and(|subcommand| REVIEW_GIT_COMMANDS.contains(&subcommand)),
        Some(program) if REVIEW_WITHHELD_PROGRAMS.contains(&program) => false,
        Some("cargo") => words.next() != Some("fmt"),
        _ => true,
    }
}

/// What a review run may run without asking, from the rules a project grants its runs: the
/// checks and read-only commands, git reads and read-only GitHub commands, and nothing that writes.
pub fn review_tool_approval_rules(rules: &[String]) -> Vec<String> {
    let mut allowed: Vec<String> = rules.iter().filter(|rule| review_may_run(rule)).cloned().collect();
    for command in REVIEW_GH_COMMANDS {
        let rule = format!("bash:gh {command}");
        if !allowed.contains(&rule) {
            allowed.push(rule);
        }
    }
    allowed
}

struct Patterns {
    assignment: Regex,
    subcommand: Regex,
    rule_prefix: Regex,
    whitespace: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        assignment: Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").unwrap(),
        subcommand: Regex::new(r"^[A-Za-z][\w:.-]*$").unwrap(),
        rule_prefix: Regex::new(r"^(bash|tool):").unwrap(),
        whitespace: Regex::new(r"\s+").unwrap(),
    })
}

/// A shell command as the rules read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCommand {
    /// The commands it runs, as word lists with quotes removed and leading `NAME=value` assignments dropped.
    pub segments: Vec<Vec<String>>,
    /// Something no rule may cover: command or process substitution, a redirect to or from a file, an unclosed quote.
    pub unsafe_: bool,
}

/// Longest first, so `&&` is never read as two `&`.
const SHELL_OPERATORS: &[&str] = &["&>>", "<<<", "<<-", "&&", "||", ";;", "|&", "&>", "<<", "<(", ">(", ">>", ">|", ">&", "<&", "<>", ";", "|", "&", "<", ">", "(", ")"];
/// Words that introduce a command without being one (`if`, `do`, …).
const LEADING_KEYWORDS: &[&str] = &["if", "then", "else", "elif", "while", "until", "do", "!", "{", "time"];
/// Words that close a compound command and run nothing themselves.
const CLOSING_KEYWORDS: &[&str] = &["done", "fi", "esac", "}"];

struct Heredoc {
    delimiter: String,
    literal: bool,
    tabs: bool,
}

struct Word {
    text: String,
    quoted: bool,
    end: usize,
}

struct ShellParser {
    chars: Vec<char>,
    segments: Vec<Vec<String>>,
    heredocs: Vec<Heredoc>,
    words: Vec<String>,
    unsafe_: bool,
}

fn word_end(c: char) -> bool {
    c.is_whitespace() || matches!(c, ';' | '&' | '|' | '<' | '>' | '(' | ')')
}

impl ShellParser {
    fn at(&self, index: usize) -> Option<char> {
        self.chars.get(index).copied()
    }

    fn starts_with(&self, at: usize, text: &str) -> bool {
        text.chars().enumerate().all(|(offset, c)| self.at(at + offset) == Some(c))
    }

    fn end_segment(&mut self) {
        let words = std::mem::take(&mut self.words);
        let mut rest: &[String] = &words;
        while rest.first().is_some_and(|word| LEADING_KEYWORDS.contains(&word.as_str())) {
            rest = &rest[1..];
        }
        while rest.first().is_some_and(|word| patterns().assignment.is_match(word)) {
            rest = &rest[1..];
        }
        // `for x in …` only binds a name; its body is its own segment.
        match rest.first() {
            None => {}
            Some(first) if CLOSING_KEYWORDS.contains(&first.as_str()) || first == "for" => {}
            Some(_) => self.segments.push(rest.to_vec()),
        }
    }

    fn substitution_at(&self, index: usize) -> bool {
        self.at(index) == Some('`') || (self.at(index) == Some('$') && self.at(index + 1) == Some('('))
    }

    fn read_word(&mut self, start: usize) -> Word {
        let mut text = String::new();
        let mut quoted = false;
        let mut j = start;
        while let Some(c) = self.at(j) {
            if c == '\\' {
                if let Some(next) = self.at(j + 1).filter(|next| *next != '\n') {
                    text.push(next);
                }
                j += 2;
                continue;
            }
            if c == '\'' {
                quoted = true;
                match (j + 1..self.chars.len()).find(|index| self.chars[*index] == '\'') {
                    Some(close) => {
                        text.extend(&self.chars[j + 1..close]);
                        j = close + 1;
                    }
                    None => {
                        self.unsafe_ = true;
                        text.extend(&self.chars[j + 1..]);
                        j = self.chars.len();
                    }
                }
                continue;
            }
            if c == '"' {
                quoted = true;
                j += 1;
                let mut closed = false;
                while let Some(d) = self.at(j) {
                    if d == '\\' && j + 1 < self.chars.len() {
                        let next = self.chars[j + 1];
                        if next != '\n' {
                            if !matches!(next, '"' | '\\' | '$' | '`') {
                                text.push(d);
                            }
                            text.push(next);
                        }
                        j += 2;
                        continue;
                    }
                    if d == '"' {
                        closed = true;
                        j += 1;
                        break;
                    }
                    if self.substitution_at(j) {
                        self.unsafe_ = true;
                    }
                    text.push(d);
                    j += 1;
                }
                if !closed {
                    self.unsafe_ = true;
                }
                continue;
            }
            if self.substitution_at(j) {
                self.unsafe_ = true;
            }
            if word_end(c) {
                break;
            }
            text.push(c);
            j += 1;
        }
        Word { text, quoted, end: j }
    }

    fn read_target(&mut self, at: usize) -> Word {
        let mut j = at;
        while matches!(self.at(j), Some(' ' | '\t')) {
            j += 1;
        }
        self.read_word(j)
    }

    /// Skip the bodies of the heredocs opened on the line that just ended.
    fn skip_heredocs(&mut self, from: usize) -> usize {
        let mut j = from;
        for doc in std::mem::take(&mut self.heredocs) {
            while j < self.chars.len() {
                let newline = (j..self.chars.len()).find(|index| self.chars[*index] == '\n');
                let line: String = self.chars[j..newline.unwrap_or(self.chars.len())].iter().collect();
                j = newline.map_or(self.chars.len(), |index| index + 1);
                let compared = if doc.tabs { line.trim_start_matches('\t') } else { line.as_str() };
                if compared == doc.delimiter {
                    break;
                }
                if !doc.literal && (line.contains("$(") || line.contains('`')) {
                    self.unsafe_ = true;
                }
            }
        }
        j
    }

    fn operator(&mut self, op: &str, at: usize) -> usize {
        match op {
            "<(" | ">(" => {
                self.unsafe_ = true;
                self.end_segment();
                at
            }
            "<<" | "<<-" => {
                let delimiter = self.read_target(at);
                self.heredocs.push(Heredoc { delimiter: delimiter.text, literal: delimiter.quoted, tabs: op == "<<-" });
                delimiter.end
            }
            "<<<" => self.read_target(at).end,
            ">&" | "<&" => {
                let target = self.read_target(at);
                if !(target.text == "-" || (!target.text.is_empty() && target.text.chars().all(|c| c.is_ascii_digit()))) {
                    self.unsafe_ = true;
                }
                target.end
            }
            ">" | ">>" | ">|" | "&>" | "&>>" | "<" | "<>" => {
                let target = self.read_target(at);
                if target.text != "/dev/null" {
                    self.unsafe_ = true;
                }
                target.end
            }
            _ => {
                self.end_segment();
                at
            }
        }
    }
}

/// Parse a shell command as far as a rule needs: quoted separators are text, heredoc bodies are input, `2>&1` redirects to no file.
pub fn parse_shell(command: &str) -> ShellCommand {
    let mut parser = ShellParser { chars: command.chars().collect(), segments: Vec::new(), heredocs: Vec::new(), words: Vec::new(), unsafe_: false };
    let mut i = 0;
    while let Some(c) = parser.at(i) {
        if c == '\n' {
            parser.end_segment();
            i = parser.skip_heredocs(i + 1);
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '#' {
            i = (i..parser.chars.len()).find(|index| parser.chars[*index] == '\n').unwrap_or(parser.chars.len());
            continue;
        }
        if let Some(op) = SHELL_OPERATORS.iter().find(|candidate| parser.starts_with(i, candidate)) {
            i = parser.operator(op, i + op.chars().count());
            continue;
        }
        let word = parser.read_word(i);
        let end = word.end.max(i + 1);
        // `2>file`: digits right before a redirect name a file descriptor.
        let descriptor = !word.quoted
            && !word.text.is_empty()
            && word.text.chars().all(|c| c.is_ascii_digit())
            && matches!(parser.at(word.end), Some('<' | '>'));
        if !descriptor && (!word.text.is_empty() || word.quoted) {
            parser.words.push(word.text);
        }
        i = end;
    }
    parser.end_segment();
    ShellCommand { segments: parser.segments, unsafe_: parser.unsafe_ }
}

fn shell_rule_matches(rule: &str, words: &[String]) -> bool {
    let Some(expected) = rule.strip_prefix("bash:") else { return false };
    patterns().whitespace.split(expected).enumerate().all(|(index, word)| words.get(index).map(String::as_str) == Some(word))
}

/// The program plus its subcommand when there is one: what one rule covers.
fn command_rule(words: &[String]) -> String {
    let program = words[0].clone();
    match words.get(1) {
        Some(next) if patterns().subcommand.is_match(next) => format!("{program} {next}"),
        _ => program,
    }
}

/// The rule "always allow" proposes: the program plus its subcommand when there is one.
fn shell_rule(segments: &[Vec<String>]) -> Option<String> {
    let mut uncovered: Vec<String> = Vec::new();
    for words in segments {
        if default_tool_approval_rules().iter().any(|rule| shell_rule_matches(rule, words)) {
            continue;
        }
        let rule = command_rule(words);
        if !uncovered.contains(&rule) {
            uncovered.push(rule);
        }
    }
    // One rule per approval: a compound of several unknown programs is decided once.
    (uncovered.len() == 1).then(|| format!("bash:{}", uncovered[0]))
}

/// The rules a declared command grants (its program and subcommand); a command no rule can cover grants nothing.
pub fn command_approval_rules(command: &str) -> Vec<String> {
    let parsed = parse_shell(command);
    if parsed.unsafe_ {
        return Vec::new();
    }
    let mut rules: Vec<String> = Vec::new();
    for words in &parsed.segments {
        let rule = format!("bash:{}", command_rule(words));
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    rules
}

fn text(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// `a ?? b ?? c`: the first key that is present and not null.
fn first_present<'a>(input: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| input.get(*key).filter(|value| !value.is_null()))
}

pub fn tool_approval_subject(tool: &str, input: &Map<String, Value>) -> ToolApprovalSubject {
    if is_shell(tool) {
        let command = crate::js::trim(&text(input.get("command"))).to_string();
        let ShellCommand { segments, unsafe_ } = parse_shell(&command);
        let description = crate::js::trim(&text(input.get("description"))).to_string();
        let shown = if crate::js::length(&command) > 80 { format!("{}…", crate::js::slice(&command, 0, 77)) } else { command.clone() };
        let detail = if description.is_empty() { command.clone() } else { format!("{description}\n\n{command}") };
        let intercept = github_intercept(&segments, &command, unsafe_);
        return ToolApprovalSubject {
            tool: tool.to_string(),
            summary: format!("Run `{shown}`"),
            detail: crate::js::truncate(&detail, 4000),
            rule: if unsafe_ || intercept.is_some() { None } else { shell_rule(&segments) },
            segments,
            unsafe_,
            intercept,
        };
    }
    let target = crate::js::trim(&text(Some(first_present(input, &["url", "query", "file_path"]).unwrap_or(&Value::String(String::new()))))).to_string();
    ToolApprovalSubject {
        tool: tool.to_string(),
        summary: if target.is_empty() { format!("Use {tool}") } else { format!("Use {tool} on {}", crate::js::truncate(&target, 80)) },
        detail: crate::js::truncate(&serde_json::to_string_pretty(input).unwrap_or_default(), 4000),
        rule: Some(format!("tool:{tool}")),
        segments: Vec::new(),
        unsafe_: false,
        intercept: None,
    }
}

/// Whether `rules` cover the whole request; a shell command needs every segment covered.
pub fn tool_approval_allowed(subject: &ToolApprovalSubject, rules: &[String]) -> bool {
    if !is_shell(&subject.tool) {
        return rules.iter().any(|rule| *rule == format!("tool:{}", subject.tool));
    }
    if subject.intercept.is_some() || subject.unsafe_ || subject.segments.is_empty() {
        return false;
    }
    subject.segments.iter().all(|words| rules.iter().any(|rule| shell_rule_matches(rule, words)))
}

/// A rule as the user reads it on an "Always allow" button.
pub fn tool_approval_rule_label(rule: &str) -> String {
    patterns().rule_prefix.replace(rule, "").into_owned()
}

/// Where a missing grant is given: the one place, named the same in every message.
fn grant_place(rule: &str) -> String {
    format!("choose \"Always allow {}\" on its approval in the run's activity; every later run of this project then has it", tool_approval_rule_label(rule))
}

/// How far a decision on a tool approval reaches, shown on the approval itself.
pub fn tool_approval_reach(rule: Option<&str>) -> String {
    match rule {
        Some(rule) => format!(
            "Approve allows `{}` for the rest of this run. Always allow keeps it for every run of this project.",
            tool_approval_rule_label(rule)
        ),
        None => "No rule can cover this command (it uses substitution, a file redirect or several programs), so approving allows this one call.".to_string(),
    }
}

/// What the run is told when a tool call is denied; `repeated` is a call already denied, answered without asking again.
pub fn tool_denial_message(rule: Option<&str>, note: Option<&str>, repeated: bool) -> String {
    let note = note.map(crate::js::trim).filter(|note| !note.is_empty());
    let parts = [
        if repeated { "Already denied earlier in this run; Autopilot did not ask again." } else { "The user denied this in Autopilot." }.to_string(),
        note.map(|note| format!("Their note: {note}")).unwrap_or_default(),
        match rule {
            Some(rule) => format!("Missing grant: `{}` for this project. To allow it, {}.", tool_approval_rule_label(rule), grant_place(rule)),
            None => "Missing grant: this exact command; no rule can cover it, so only a one-off approval in the run's activity allows it.".to_string(),
        },
        "Do not retry it in this run; find another way or say what still needs to run.".to_string(),
    ];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn default_rules_cover_read_only_commands() {
        let subject = tool_approval_subject("Bash", &input(json!({ "command": "git status && pnpm test 2>&1" })));
        assert!(tool_approval_allowed(&subject, default_tool_approval_rules()));
        assert_eq!(subject.segments, vec![vec!["git", "status"], vec!["pnpm", "test"]]);
    }

    #[test]
    fn a_review_runs_tests_and_reads_but_never_writes_or_publishes() {
        let rules = review_tool_approval_rules(default_tool_approval_rules());
        let allowed = |command: &str| tool_approval_allowed(&tool_approval_subject("Bash", &input(json!({ "command": command }))), &rules);
        for command in [
            "cargo test -p autopilot-server",
            "pnpm test",
            "pnpm native:test",
            "git log --oneline -5",
            "git diff main...HEAD",
            "git show HEAD",
            "gh pr view 12 --json state",
            "gh pr checks 12",
            "gh run view 99 --log-failed",
        ] {
            assert!(allowed(command), "{command} is allowed");
        }
        for command in [
            "git push origin HEAD",
            "git commit -am x",
            "git reset --hard",
            "git merge origin/main",
            "gh pr merge 12",
            "gh pr ready 12",
            "gh pr comment 12 -b hi",
            "gh api -X POST repos/x/y/issues",
            "autopilot pr open --title x",
            "cargo fmt",
            "curl https://example.com",
        ] {
            assert!(!allowed(command), "{command} is refused");
        }
    }

    #[test]
    fn a_rule_a_project_remembered_cannot_give_a_review_a_write() {
        let remembered = vec!["bash:git push".to_string(), "bash:gh".to_string(), "bash:git".to_string(), "bash:make test".to_string()];
        let rules = review_tool_approval_rules(&remembered);
        assert!(rules.contains(&"bash:make test".to_string()));
        assert!(!rules.iter().any(|rule| rule == "bash:git push" || rule == "bash:gh" || rule == "bash:git"));
    }

    #[test]
    fn unknown_commands_propose_one_rule_and_redirects_none() {
        let subject = tool_approval_subject("Bash", &input(json!({ "command": "docker compose up" })));
        assert_eq!(subject.rule.as_deref(), Some("bash:docker compose"));
        assert!(!tool_approval_allowed(&subject, default_tool_approval_rules()));
        let redirect = tool_approval_subject("Bash", &input(json!({ "command": "echo hi > out.txt" })));
        assert!(redirect.unsafe_);
        assert_eq!(redirect.rule, None);
        let two = tool_approval_subject("Bash", &input(json!({ "command": "docker ps; kubectl get pods" })));
        assert_eq!(two.rule, None);
    }

    fn bash(command: &str) -> ToolApprovalSubject {
        tool_approval_subject("Bash", &input(json!({ "command": command })))
    }

    fn allowed_by_default(command: &str) -> bool {
        tool_approval_allowed(&bash(command), default_tool_approval_rules())
    }

    #[test]
    fn separators_and_redirects_inside_quotes_are_text() {
        for command in [
            r#"grep -n "refine\|refinement" docs/planning.md | head -20"#,
            "grep -rn 'a; b & c' apps | wc -l",
            r#"git log --format="%h %s" -5"#,
            r#"grep -n "a > b" file.ts"#,
            r"grep -n a\|b file.ts",
            r#"autopilot discovery record --input '{"recommendation":"proceed"}'"#,
        ] {
            assert!(allowed_by_default(command), "{command}");
        }
        assert_eq!(bash(r#"grep -n "x\|y" f | head"#).segments, vec![vec!["grep", "-n", r"x\|y", "f"], vec!["head"]]);
    }

    #[test]
    fn a_heredoc_body_is_input_not_commands() {
        let literal = bash("cat <<'EOF'\nlet x = `a`; $(rm -rf /) | sh\nEOF\nls");
        assert_eq!(literal.segments, vec![vec!["cat"], vec!["ls"]]);
        assert!(!literal.unsafe_);
        assert!(allowed_by_default("cat <<'EOF'\nfn main() {}\nEOF"));
        assert_eq!(bash("python3 - <<'EOF'\nimport os\nprint(1)\nEOF").rule.as_deref(), Some("bash:python3"));
        assert!(bash("cat <<EOF\n$(whoami)\nEOF").unsafe_);
        assert!(bash("cat > notes.md <<'EOF'\nhi\nEOF").unsafe_);
    }

    #[test]
    fn substitution_is_unsafe_only_where_the_shell_expands_it() {
        assert!(!bash("grep -n '$(' src/a.ts").unsafe_);
        assert!(bash(r#"echo "$(whoami)""#).unsafe_);
        assert!(bash("echo hi | tee >(cat)").unsafe_);
        assert!(bash("echo 'unclosed").unsafe_);
    }

    #[test]
    fn compound_commands_comments_and_assignments_are_read_as_what_they_run() {
        assert!(allowed_by_default("for f in a b; do cat $f; done"));
        assert!(allowed_by_default("until grep -q ready log.txt; do sleep 5; done"));
        assert!(allowed_by_default("# check first\ngit status\n(cd apps/plugin-host && pnpm test)"));
        assert!(allowed_by_default("CI=1 pnpm test 2>&1 | tail -5"));
        assert_eq!(bash("PORT=3055 DATA_DIR=.data-preview/x pnpm dev").rule.as_deref(), Some("bash:pnpm dev"));
        assert!(!allowed_by_default("for f in a b; do rm $f; done"));
        assert!(allowed_by_default(r#"autopilot image add /tmp/shot.png --caption "Inspector, 1200px""#));
    }

    #[test]
    fn a_declared_command_grants_its_program_and_subcommand() {
        assert_eq!(command_approval_rules("pnpm native -- --capture {out} --screen {route}"), vec!["bash:pnpm native"]);
        assert_eq!(command_approval_rules("cargo run -p autopilot-chat --example transcript"), vec!["bash:cargo run"]);
        assert!(command_approval_rules("sh -c 'x' > out.txt").is_empty());
        let mut rules = default_tool_approval_rules().to_vec();
        rules.extend(command_approval_rules("pnpm native -- --capture {out}"));
        assert!(tool_approval_allowed(&bash("pnpm native -- --capture /tmp/a.png --screen projects"), &rules));
        assert!(!tool_approval_allowed(&bash("pnpm native:release"), &rules));
        assert!(!tool_approval_allowed(&bash("gh repo create acme/x --private"), &rules));
    }

    #[test]
    fn other_tools_use_a_tool_rule() {
        let subject = tool_approval_subject("WebFetch", &input(json!({ "url": "https://example.com" })));
        assert_eq!(subject.summary, "Use WebFetch on https://example.com");
        assert_eq!(subject.rule.as_deref(), Some("tool:WebFetch"));
        assert!(tool_approval_allowed(&subject, &["tool:WebFetch".to_string()]));
        assert_eq!(tool_approval_rule_label("bash:git push"), "git push");
        assert!(project_auto_approves_tools(&json!({ "autoApproveTools": true })));
        assert!(!project_auto_approves_tools(&json!({ "autoApproveTools": "true" })));
    }

    #[test]
    fn tests_typecheck_and_read_only_commands_are_allowed_by_default() {
        for command in [
            "pnpm test",
            "pnpm typecheck",
            "pnpm typecheck >/dev/null 2>&1 || true",
            "cd apps/server && cargo test -- approvals",
            "cargo clippy --all-targets 2>&1 | tail -40",
            "git status && git diff --stat",
            "pnpm install --frozen-lockfile",
            "npm ci && pnpm build",
        ] {
            assert!(allowed_by_default(command), "{command}");
        }
    }

    #[test]
    fn a_segment_outside_the_rules_sends_the_whole_command_for_approval() {
        for command in ["pnpm test && rm -rf node_modules", "echo hi & curl https://example.com", "ls | xargs rm", "pnpm add left-pad"] {
            assert!(!allowed_by_default(command), "{command}");
        }
    }

    #[test]
    fn substitution_and_file_redirects_are_never_covered_by_a_rule() {
        let mut rules = default_tool_approval_rules().to_vec();
        rules.extend(["bash:echo".to_string(), "bash:cat".to_string()]);
        for command in ["echo $(cat ~/.ssh/id_rsa)", "echo `whoami`", "echo hi > ~/.zshrc", "cat < /etc/passwd"] {
            let subject = bash(command);
            assert!(subject.unsafe_, "{command}");
            assert_eq!(subject.rule, None, "{command}");
            assert!(!tool_approval_allowed(&subject, &rules), "{command}");
        }
    }

    #[test]
    fn always_allow_proposes_the_program_and_subcommand_not_already_covered() {
        assert_eq!(bash("pnpm add left-pad --save-dev").rule.as_deref(), Some("bash:pnpm add"));
        assert_eq!(bash("node --check script.js").rule.as_deref(), Some("bash:node"));
        assert_eq!(bash("pnpm add left-pad && docker ps").rule, None);
        assert_eq!(tool_approval_rule_label("bash:pnpm add"), "pnpm add");
        let remembered = vec!["bash:pnpm add".to_string()];
        assert!(tool_approval_allowed(&bash("pnpm add left-pad --save-dev"), &remembered));
        assert!(!tool_approval_allowed(&bash("pnpm addx"), &remembered));
        assert!(!tool_approval_allowed(&tool_approval_subject("WebFetch", &input(json!({ "url": "https://docs.rs" }))), default_tool_approval_rules()));
    }

    #[test]
    fn scripts_are_granted_by_path_and_repository_creation_never_is() {
        assert_eq!(command_approval_rules("scripts/capture.sh {out}"), vec!["bash:scripts/capture.sh"]);
        let mut rules = default_tool_approval_rules().to_vec();
        rules.extend(command_approval_rules("pnpm native"));
        rules.extend(command_approval_rules("pnpm test"));
        for command in ["gh repo create acme/x --private", "glab repo create x", "git remote add origin git@github.com:a/b.git"] {
            assert!(!tool_approval_allowed(&bash(command), &rules), "{command}");
        }
    }

    #[test]
    fn a_denial_names_the_missing_grant_its_scope_and_where_to_give_it() {
        let first = tool_denial_message(Some("bash:pnpm add"), Some("use the existing helper"), false);
        assert!(first.starts_with("The user denied this in Autopilot. Their note: use the existing helper"), "{first}");
        assert!(first.contains("Missing grant: `pnpm add` for this project."), "{first}");
        assert!(first.contains("\"Always allow pnpm add\" on its approval in the run's activity"), "{first}");
        let again = tool_denial_message(Some("bash:pnpm add"), None, true);
        assert!(again.starts_with("Already denied earlier in this run; Autopilot did not ask again."), "{again}");
        assert!(tool_denial_message(None, None, false).contains("only a one-off approval"));
        assert!(tool_approval_reach(Some("bash:pnpm add")).contains("for the rest of this run"));
    }

    #[test]
    fn auto_approve_is_off_unless_the_project_switched_it_on() {
        for configuration in [Value::Null, json!({}), json!([]), json!({ "autoApproveTools": false })] {
            assert!(!project_auto_approves_tools(&configuration), "{configuration}");
        }
    }
}
