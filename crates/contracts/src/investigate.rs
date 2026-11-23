//! Investigation: the port of `packages/contracts/src/investigate.ts`.
//!
//! An agent looks where the user's problem happens: a computer, or an app on
//! one. Commands follow Claude Code's permission model (allow, ask and deny
//! rules; deny beats ask beats allow; reads inside the approved target and a
//! built-in set of read-only commands never ask; compound commands are
//! checked part by part; modes ask, accept reads and bypass).
//!
//! `fixtures/investigate.json` holds inputs with the TypeScript answers, and
//! the tests below hold this port to them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::constant_table;
use crate::tool_approval::parse_shell;

/// The approval actions investigation adds to `approvals.action`. Never decided by auto-approve.
pub const INVESTIGATE_APPROVAL_ACTIONS: &[&str] = &["investigate_target", "investigate_command"];

pub fn is_investigate_approval_action(action: &str) -> bool {
    INVESTIGATE_APPROVAL_ACTIONS.contains(&action)
}

/* ------------------------------------------------------------------ */
/* Reach, levels and modes                                             */
/* ------------------------------------------------------------------ */

/// Where an approval applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum InvestigationReach {
    /// The computer it was asked for.
    #[default]
    Computer,
    /// Every computer the project uses, including ones added later.
    Project,
}

pub const INVESTIGATION_REACHES: &[InvestigationReach] = &[InvestigationReach::Computer, InvestigationReach::Project];

impl InvestigationReach {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Computer => "computer",
            Self::Project => "project",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Computer => "This computer",
            Self::Project => "All my computers in this project",
        }
    }

    pub fn parse(value: &str) -> Self {
        if value == "project" {
            Self::Project
        } else {
            Self::Computer
        }
    }
}

pub fn investigation_reach_labels() -> BTreeMap<&'static str, &'static str> {
    INVESTIGATION_REACHES.iter().map(|reach| (reach.as_str(), reach.label())).collect()
}

/// Who a rule belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum InvestigationRuleLevel {
    #[default]
    User,
    Project,
    Computer,
}

pub const INVESTIGATION_RULE_LEVELS: &[InvestigationRuleLevel] =
    &[InvestigationRuleLevel::User, InvestigationRuleLevel::Project, InvestigationRuleLevel::Computer];

impl InvestigationRuleLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
            Self::Computer => "computer",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::User => "User rule",
            Self::Project => "Project rule",
            Self::Computer => "Computer rule",
        }
    }
}

pub fn investigation_level_labels() -> BTreeMap<&'static str, &'static str> {
    INVESTIGATION_RULE_LEVELS.iter().map(|level| (level.as_str(), level.label())).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum InvestigationBehavior {
    #[default]
    Allow,
    Ask,
    Deny,
}

pub const INVESTIGATION_BEHAVIORS: &[InvestigationBehavior] =
    &[InvestigationBehavior::Allow, InvestigationBehavior::Ask, InvestigationBehavior::Deny];

impl InvestigationBehavior {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Allow => "Allow",
            Self::Ask => "Ask",
            Self::Deny => "Deny",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        INVESTIGATION_BEHAVIORS.iter().copied().find(|behavior| behavior.as_str() == value)
    }

    fn rank(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::Ask => 1,
            Self::Deny => 2,
        }
    }
}

pub fn investigation_behavior_labels() -> BTreeMap<&'static str, &'static str> {
    INVESTIGATION_BEHAVIORS.iter().map(|behavior| (behavior.as_str(), behavior.label())).collect()
}

/// The project-wide default for commands no rule decides. Bypass is never the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum InvestigationMode {
    #[default]
    Ask,
    AcceptReads,
    Bypass,
}

pub const INVESTIGATION_MODES: &[InvestigationMode] = &[InvestigationMode::Ask, InvestigationMode::AcceptReads, InvestigationMode::Bypass];

impl InvestigationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::AcceptReads => "acceptReads",
            Self::Bypass => "bypass",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask mode",
            Self::AcceptReads => "Accept reads mode",
            Self::Bypass => "Bypass mode",
        }
    }
}

pub fn investigation_mode_labels() -> BTreeMap<&'static str, &'static str> {
    INVESTIGATION_MODES.iter().map(|mode| (mode.as_str(), mode.label())).collect()
}

pub const INVESTIGATION_MODE_KEY: &str = "investigateMode";
pub const INVESTIGATION_HOOK_KEY: &str = "investigateHook";

pub fn project_investigation_mode(configuration: &Value) -> InvestigationMode {
    let value = configuration.as_object().and_then(|map| map.get(INVESTIGATION_MODE_KEY)).and_then(Value::as_str);
    INVESTIGATION_MODES.iter().copied().find(|mode| Some(mode.as_str()) == value).unwrap_or_default()
}

pub fn project_investigation_hook(configuration: &Value) -> Option<String> {
    let value = configuration.as_object()?.get(INVESTIGATION_HOOK_KEY)?.as_str()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// What a hook's exit status means: 0 allows, 2 denies, anything else asks.
pub fn investigation_hook_decision(exit_code: Option<i64>) -> InvestigationBehavior {
    match exit_code {
        Some(0) => InvestigationBehavior::Allow,
        Some(2) => InvestigationBehavior::Deny,
        _ => InvestigationBehavior::Ask,
    }
}

/* ------------------------------------------------------------------ */
/* Rules                                                               */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvestigationRule {
    pub behavior: InvestigationBehavior,
    pub pattern: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvestigationTool {
    Run,
    Read,
    Fetch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedInvestigationRule {
    pub tool: InvestigationTool,
    pub specifier: Option<String>,
}

struct Patterns {
    rule: Regex,
    url_host: Regex,
    subcommand: Regex,
    secrets: Vec<Regex>,
    assignment: Regex,
    bearer: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        rule: Regex::new(r"(?s)^(Run|Read|Fetch)(?:\((.*)\))?$").unwrap(),
        url_host: Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://(?:[^@/]*@)?(\[[^\]]+\]|[^:/?#]+)").unwrap(),
        subcommand: Regex::new(r"^[A-Za-z][\w:.-]*$").unwrap(),
        secrets: [
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b",
            r"\bgithub_pat_[A-Za-z0-9_]{20,}\b",
            r"\bglpat-[A-Za-z0-9_-]{20,}\b",
            r"\bsk-[A-Za-z0-9_-]{20,}\b",
            r"\bxox[abprs]-[A-Za-z0-9-]{10,}\b",
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
        ]
        .iter()
        .map(|source| Regex::new(source).unwrap())
        .collect(),
        assignment: Regex::new(
            r#"(?i)\b((?:[A-Za-z0-9_]*(?:password|passwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key)[A-Za-z0-9_]*)["']?\s*[=:]\s*["']?)([^\s"',;]{4,})"#,
        )
        .unwrap(),
        bearer: Regex::new(r"\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}").unwrap(),
    })
}

pub fn parse_investigation_rule(pattern: &str) -> Option<ParsedInvestigationRule> {
    let captures = patterns().rule.captures(pattern.trim())?;
    let tool = match &captures[1] {
        "Run" => InvestigationTool::Run,
        "Read" => InvestigationTool::Read,
        _ => InvestigationTool::Fetch,
    };
    let specifier = captures.get(2).map(|m| m.as_str().trim().to_owned()).filter(|text| !text.is_empty());
    Some(ParsedInvestigationRule { tool, specifier })
}

/// A rule as the user reads it: the command or path without the tool.
pub fn investigation_rule_label(pattern: &str) -> String {
    let Some(parsed) = parse_investigation_rule(pattern) else { return pattern.to_owned() };
    match (parsed.tool, parsed.specifier) {
        (InvestigationTool::Run, None) => "any command".to_owned(),
        (InvestigationTool::Read, None) => "any file".to_owned(),
        (InvestigationTool::Fetch, None) => "any URL".to_owned(),
        (InvestigationTool::Run, Some(spec)) => spec.strip_suffix(":*").map(str::to_owned).unwrap_or(spec),
        (_, Some(spec)) => spec,
    }
}

fn command_glob(glob: &str) -> Regex {
    let source: Vec<String> = glob.split('*').map(regex::escape).collect();
    Regex::new(&format!("(?s)^{}$", source.join(".*"))).unwrap()
}

fn path_glob(glob: &str) -> Regex {
    let chars: Vec<char> = glob.chars().collect();
    let mut source = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '*' && chars.get(i + 1) == Some(&'*') {
            source.push_str(".*");
            i += 2;
        } else if chars[i] == '*' {
            source.push_str("[^/]*");
            i += 1;
        } else {
            source.push_str(&regex::escape(&chars[i].to_string()));
            i += 1;
        }
    }
    Regex::new(&format!("(?s)^{source}$")).unwrap()
}

fn run_rule_matches(specifier: Option<&str>, words: &[String]) -> bool {
    let Some(specifier) = specifier else { return true };
    if let Some(prefix) = specifier.strip_suffix(":*") {
        let prefix = prefix.split_whitespace().collect::<Vec<_>>().join(" ");
        let joined = words.join(" ");
        let next = joined.get(prefix.len()..).and_then(|rest| rest.chars().next());
        return !prefix.is_empty()
            && joined.starts_with(&prefix)
            && !next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    }
    command_glob(specifier).is_match(&words.join(" "))
}

/// Normalise a path: `.` and `..` resolved, no trailing slash; relative paths join `cwd`.
pub fn normalize_investigation_path(path: &str, cwd: Option<&str>) -> String {
    let raw = path.trim();
    let absolute = raw.starts_with('/') || raw.starts_with('~');
    let joined = match cwd {
        Some(cwd) if !absolute => format!("{}/{raw}", cwd.trim_end_matches('/')),
        _ => raw.to_owned(),
    };
    let leading = if joined.starts_with('/') { "/" } else { "" };
    let mut out: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            match out.last() {
                Some(last) if *last != "~" && *last != ".." => {
                    out.pop();
                }
                _ => out.push(part),
            }
            continue;
        }
        out.push(part);
    }
    let body = format!("{leading}{}", out.join("/"));
    if body.is_empty() {
        ".".to_owned()
    } else {
        body
    }
}

fn path_rule_matches(specifier: Option<&str>, path: &str) -> bool {
    let Some(specifier) = specifier else { return true };
    let glob = normalize_investigation_path(specifier, None);
    if path_glob(&glob).is_match(path) {
        return true;
    }
    !glob.contains('*') && (path == glob || path.starts_with(&format!("{glob}/")))
}

fn url_host(url: &str) -> Option<String> {
    patterns().url_host.captures(url.trim()).map(|captures| captures[1].to_lowercase())
}

fn fetch_rule_matches(specifier: Option<&str>, url: &str) -> bool {
    let Some(specifier) = specifier else { return true };
    if let Some(domain) = specifier.strip_prefix("domain:") {
        return url_host(url).is_some_and(|host| host == domain.trim().to_lowercase());
    }
    command_glob(specifier).is_match(url)
}

pub fn path_in_investigation_scope(path: &str, scope: &[String]) -> bool {
    scope.iter().any(|entry| !entry.trim().is_empty() && path_rule_matches(Some(entry), path))
}

/* ------------------------------------------------------------------ */
/* Read-only commands                                                  */
/* ------------------------------------------------------------------ */

pub fn read_only_file_commands() -> &'static [String] {
    constant_table!("READ_ONLY_FILE_COMMANDS", Vec<String>)
}

pub fn read_only_system_commands() -> &'static [String] {
    constant_table!("READ_ONLY_SYSTEM_COMMANDS", Vec<String>)
}

pub fn read_only_commands() -> Vec<String> {
    read_only_file_commands().iter().chain(read_only_system_commands()).cloned().collect()
}

fn starts_with_words(words: &[String], command: &str) -> bool {
    command.split(' ').enumerate().all(|(index, word)| words.get(index).is_some_and(|w| w == word))
}

#[derive(PartialEq)]
enum ReadOnly {
    File,
    System,
}

fn read_only_kind(words: &[String]) -> Option<ReadOnly> {
    if read_only_system_commands().iter().any(|command| starts_with_words(words, command)) {
        return Some(ReadOnly::System);
    }
    if read_only_file_commands().iter().any(|command| starts_with_words(words, command)) {
        return Some(ReadOnly::File);
    }
    None
}

/// Flags of the file readers that take the next word as their value, not a file.
fn value_flags(program: &str) -> &'static [&'static str] {
    match program {
        "head" | "tail" => &["-n", "-c"],
        "grep" | "egrep" | "zgrep" => &["-e", "-m", "-A", "-B", "-C", "-f"],
        "cut" => &["-d", "-f", "-c", "-b"],
        "sort" => &["-k", "-t"],
        "du" => &["-d"],
        "jq" => &["--arg", "--argjson"],
        _ => &[],
    }
}

/// The arguments of a file reader that name files: the words after the
/// program that are not a flag, a flag's value, a count, or a pattern.
fn file_arguments(words: &[String]) -> Vec<String> {
    let program = words.first().map(String::as_str).unwrap_or_default();
    let valued = value_flags(program);
    let mut out = Vec::new();
    let mut pattern_taken = !matches!(program, "grep" | "egrep" | "zgrep" | "jq") || words.iter().any(|word| word == "-e");
    let mut i = 1;
    while i < words.len() {
        let word = &words[i];
        if valued.contains(&word.as_str()) {
            i += if program == "jq" { 3 } else { 2 };
            continue;
        }
        i += 1;
        if word.starts_with('-') || (!word.is_empty() && word.chars().all(|c| c.is_ascii_digit())) {
            continue;
        }
        if !pattern_taken {
            pattern_taken = true;
            continue;
        }
        out.push(word.clone());
    }
    out
}

/* ------------------------------------------------------------------ */
/* The decision                                                        */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InvestigationOp {
    Run,
    Read,
    Watch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationCheckInput {
    pub op: InvestigationOp,
    pub subject: String,
    pub rules: Vec<InvestigationRule>,
    pub mode: InvestigationMode,
    pub scope: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub hook: Option<InvestigationBehavior>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvestigationPart {
    pub text: String,
    pub decision: InvestigationBehavior,
    pub reason: String,
    pub rule: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvestigationCheck {
    pub decision: InvestigationBehavior,
    pub parts: Vec<InvestigationPart>,
    pub prefix: Option<String>,
}

fn deciding_rule(rules: &[InvestigationRule], matches: impl Fn(&ParsedInvestigationRule) -> bool) -> Option<(InvestigationBehavior, String)> {
    let mut found: Option<(InvestigationBehavior, String)> = None;
    for rule in rules {
        let Some(parsed) = parse_investigation_rule(&rule.pattern) else { continue };
        if !matches(&parsed) {
            continue;
        }
        if found.as_ref().is_none_or(|(behavior, _)| rule.behavior.rank() > behavior.rank()) {
            found = Some((rule.behavior, rule.pattern.clone()));
        }
    }
    found
}

fn rule_reason(behavior: InvestigationBehavior) -> String {
    format!("{} rule", behavior.label())
}

/// The program plus its subcommand when there is one: what "don't ask again" covers.
pub fn investigation_command_prefix(words: &[String]) -> String {
    match (words.first(), words.get(1)) {
        (Some(program), Some(next)) if patterns().subcommand.is_match(next) => format!("{program} {next}"),
        (Some(program), _) => program.clone(),
        _ => String::new(),
    }
}

fn part(text: &str, decision: InvestigationBehavior, reason: impl Into<String>, rule: Option<String>) -> InvestigationPart {
    InvestigationPart { text: text.to_owned(), decision, reason: reason.into(), rule }
}

fn check_path(input: &InvestigationCheckInput, raw: &str) -> InvestigationPart {
    use InvestigationBehavior::*;
    let url = url_host(raw).is_some();
    let path = if url { raw.trim().to_owned() } else { normalize_investigation_path(raw, input.cwd.as_deref()) };
    let rule = deciding_rule(&input.rules, |parsed| {
        if url {
            parsed.tool == InvestigationTool::Fetch && fetch_rule_matches(parsed.specifier.as_deref(), &path)
        } else {
            parsed.tool == InvestigationTool::Read && path_rule_matches(parsed.specifier.as_deref(), &path)
        }
    });
    if let Some((behavior, pattern)) = rule {
        return part(raw, behavior, rule_reason(behavior), Some(pattern));
    }
    if input.mode == InvestigationMode::Bypass {
        return part(raw, Allow, InvestigationMode::Bypass.label(), None);
    }
    if !url && path_in_investigation_scope(&path, &input.scope) {
        return part(raw, Allow, "Read inside the target", None);
    }
    if input.mode == InvestigationMode::AcceptReads {
        return part(raw, Allow, InvestigationMode::AcceptReads.label(), None);
    }
    part(raw, Ask, if url { "Not covered by a rule" } else { "Outside the approved target" }, None)
}

fn check_command(input: &InvestigationCheckInput, words: &[String]) -> InvestigationPart {
    use InvestigationBehavior::*;
    let text = words.join(" ");
    let kind = read_only_kind(words);
    let files = if kind == Some(ReadOnly::File) { file_arguments(words) } else { Vec::new() };
    let file_parts: Vec<InvestigationPart> = files.iter().map(|file| check_path(input, file)).collect();
    let rule = deciding_rule(&input.rules, |parsed| parsed.tool == InvestigationTool::Run && run_rule_matches(parsed.specifier.as_deref(), words));
    let behavior = rule.as_ref().map(|(behavior, _)| *behavior);
    let pattern = rule.as_ref().map(|(_, pattern)| pattern.clone());
    if behavior == Some(Deny) {
        return part(&text, Deny, rule_reason(Deny), pattern);
    }
    if let Some(denied) = file_parts.iter().find(|part| part.decision == Deny) {
        return part(&text, Deny, format!("Reads {}, which a deny rule blocks", denied.text), denied.rule.clone());
    }
    if input.hook == Some(Deny) {
        return part(&text, Deny, "The project's hook denied it", None);
    }
    if behavior == Some(Ask) {
        return part(&text, Ask, rule_reason(Ask), pattern);
    }
    if input.hook == Some(Allow) {
        return part(&text, Allow, "The project's hook allowed it", None);
    }
    if behavior == Some(Allow) {
        return part(&text, Allow, rule_reason(Allow), pattern);
    }
    if input.mode == InvestigationMode::Bypass {
        return part(&text, Allow, InvestigationMode::Bypass.label(), None);
    }
    if input.hook == Some(Ask) {
        return part(&text, Ask, "The project's hook asks", None);
    }
    match kind {
        Some(ReadOnly::System) => part(&text, Allow, "Read-only command", None),
        Some(ReadOnly::File) => match file_parts.iter().find(|part| part.decision != Allow) {
            None => part(&text, Allow, if files.is_empty() { "Read-only command" } else { "Read-only command inside the target" }, None),
            Some(outside) => part(&text, Ask, format!("Reads {}, outside the approved target", outside.text), None),
        },
        None => part(&text, Ask, "Not covered by a rule", None),
    }
}

fn folder_read_rule(path: &str) -> String {
    match path.rfind('/') {
        None => format!("Read({path})"),
        Some(cut) => format!("Read({}/**)", &path[..cut]),
    }
}

/// Decide one investigation call.
pub fn check_investigation(input: &InvestigationCheckInput) -> InvestigationCheck {
    use InvestigationBehavior::*;
    if input.op == InvestigationOp::Read {
        let checked = check_path(input, &input.subject);
        let host = url_host(&input.subject);
        let prefix = (checked.decision == Ask && checked.rule.is_none()).then(|| match &host {
            Some(host) => format!("Fetch(domain:{host})"),
            None => folder_read_rule(&normalize_investigation_path(&input.subject, input.cwd.as_deref())),
        });
        return InvestigationCheck { decision: checked.decision, parts: vec![checked], prefix };
    }
    let parsed = parse_shell(&input.subject);
    if parsed.segments.is_empty() {
        return InvestigationCheck { decision: Ask, parts: vec![part(input.subject.trim(), Ask, "Nothing to run", None)], prefix: None };
    }
    let mut parts: Vec<InvestigationPart> = parsed.segments.iter().map(|words| check_command(input, words)).collect();
    if parsed.unsafe_ && !parts.iter().any(|part| part.decision == Deny) && input.mode != InvestigationMode::Bypass {
        parts.push(part(input.subject.trim(), Ask, "Uses substitution or a file redirect", None));
    }
    let decision = parts.iter().map(|part| part.decision).max_by_key(|decision| decision.rank()).unwrap_or(Allow);
    let explicit_ask = parts.iter().any(|part| part.decision == Ask && part.rule.is_some());
    let mut offers = BTreeSet::new();
    for (index, words) in parsed.segments.iter().enumerate() {
        if parts[index].decision != Ask {
            continue;
        }
        if read_only_kind(words) == Some(ReadOnly::File) {
            for file in file_arguments(words) {
                if check_path(input, &file).decision == Ask {
                    offers.insert(folder_read_rule(&normalize_investigation_path(&file, input.cwd.as_deref())));
                }
            }
        } else {
            offers.insert(format!("Run({}:*)", investigation_command_prefix(words)));
        }
    }
    let prefix = (decision == Ask && !parsed.unsafe_ && !explicit_ask && offers.len() == 1).then(|| offers.into_iter().next().unwrap());
    InvestigationCheck { decision, parts, prefix }
}

/* ------------------------------------------------------------------ */
/* Output                                                              */
/* ------------------------------------------------------------------ */

pub const INVESTIGATION_OUTPUT_LIMIT: usize = 16_000;
pub const REDACTED: &str = "[redacted]";

/// Redact secrets from command output.
pub fn redact_secrets(text: &str, known: &[String]) -> String {
    let p = patterns();
    let mut out = text.to_owned();
    let mut known: Vec<&String> = known.iter().filter(|value| value.encode_utf16().count() >= 6).collect();
    known.sort_by_key(|value| std::cmp::Reverse(value.encode_utf16().count()));
    for value in known {
        out = out.replace(value.as_str(), REDACTED);
    }
    for pattern in &p.secrets {
        out = pattern.replace_all(&out, REDACTED).into_owned();
    }
    out = p.bearer.replace_all(&out, |caps: &regex::Captures| format!("{} {REDACTED}", &caps[1])).into_owned();
    out = p.assignment.replace_all(&out, |caps: &regex::Captures| format!("{}{REDACTED}", &caps[1])).into_owned();
    out
}

/// The tail of `text` within `limit` UTF-16 units, marked when cut.
pub fn cap_investigation_output(text: &str, limit: usize) -> String {
    let length = text.encode_utf16().count();
    if length <= limit {
        return text.to_owned();
    }
    format!("[… {} earlier characters not kept]\n{}", length - limit, crate::js::slice(text, length - limit, length))
}

/* ------------------------------------------------------------------ */
/* Read models                                                         */
/* ------------------------------------------------------------------ */

pub fn investigation_target_state_labels() -> BTreeMap<&'static str, &'static str> {
    [
        ("awaiting_approval", "Awaiting approval"),
        ("approved", "Reads retained"),
        ("declined", "Declined"),
        ("revoked", "Revoked"),
    ]
    .into_iter()
    .collect()
}

/// A target state as the user reads it.
pub fn investigation_target_state_label(state: &str) -> &'static str {
    investigation_target_state_labels().get(state).copied().unwrap_or("Unknown")
}

/// "User rule · This computer".
pub fn investigation_rule_line(level: InvestigationRuleLevel, runtime_id: Option<&str>) -> String {
    let reach = if runtime_id.is_some_and(|id| !id.is_empty()) { InvestigationReach::Computer } else { InvestigationReach::Project };
    format!("{} · {}", level.label(), reach.label())
}

/// What the agent is told when the user says no, with their instructions.
pub fn investigation_declined_message(note: Option<&str>) -> String {
    match note.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => format!("The user declined this and said what to do instead: {text}"),
        None => "The user declined this. Do not retry it; continue with what is approved, or ask the user what to do instead.".to_owned(),
    }
}

/// The watching bar's label.
pub fn investigation_watch_label(stream: &str, computer: &str) -> String {
    format!("The agent is watching · {stream} · {computer}")
}

/// The line a stopped watch leaves in the conversation.
pub fn investigation_watch_stopped_label(stream: &str, reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        format!("Watching stopped · {stream}")
    } else {
        format!("Watching stopped · {stream} · {reason}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const VECTORS: &str = include_str!("../../../packages/contracts/src/fixtures/investigate.json");

    fn vectors() -> Value {
        serde_json::from_str(VECTORS).expect("investigate.json parses")
    }

    #[test]
    fn decisions_match_typescript() {
        let all = vectors();
        for case in all["checks"].as_array().unwrap() {
            let input: InvestigationCheckInput = serde_json::from_value(case["input"].clone()).unwrap();
            let expected: InvestigationCheck = serde_json::from_value(case["expected"].clone()).unwrap();
            assert_eq!(check_investigation(&input), expected, "{}", case["name"]);
        }
    }

    #[test]
    fn redaction_paths_labels_and_caps_match_typescript() {
        let all = vectors();
        for case in all["redactions"].as_array().unwrap() {
            let known: Vec<String> = serde_json::from_value(case["known"].clone()).unwrap();
            assert_eq!(redact_secrets(case["text"].as_str().unwrap(), &known), case["expected"].as_str().unwrap());
        }
        for case in all["paths"].as_array().unwrap() {
            assert_eq!(normalize_investigation_path(case["path"].as_str().unwrap(), case["cwd"].as_str()), case["expected"].as_str().unwrap());
        }
        for case in all["labels"].as_array().unwrap() {
            assert_eq!(investigation_rule_label(case["pattern"].as_str().unwrap()), case["expected"].as_str().unwrap());
        }
        for case in all["caps"].as_array().unwrap() {
            let limit = case["limit"].as_u64().unwrap() as usize;
            assert_eq!(cap_investigation_output(case["text"].as_str().unwrap(), limit), case["expected"].as_str().unwrap());
        }
    }

    #[test]
    fn modes_hooks_and_lines() {
        assert_eq!(project_investigation_mode(&json!({})), InvestigationMode::Ask);
        assert_eq!(project_investigation_mode(&json!({ "investigateMode": "acceptReads" })), InvestigationMode::AcceptReads);
        assert_eq!(investigation_hook_decision(Some(2)), InvestigationBehavior::Deny);
        assert_eq!(investigation_rule_line(InvestigationRuleLevel::User, Some("rt_1")), "User rule · This computer");
        assert_eq!(investigation_watch_stopped_label("App log", ""), "Watching stopped · App log");
    }
}
