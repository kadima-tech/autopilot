//! Investigation: an agent looks where the user's problem happens, a computer or an app on one.
//! Commands follow Claude Code's permission model: deny beats ask beats allow, compound commands are checked part by part.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::constant_table;
use crate::restricted_operations::{credential_path, restricted_operation, restriction_message, target_restriction, Restriction, CREDENTIAL_ACCESS};
use crate::tool_approval::parse_shell;

/// The approval actions investigation adds to `approvals.action`. Never decided by auto-approve.
pub const INVESTIGATE_APPROVAL_ACTIONS: &[&str] = &["investigate_target", "investigate_command"];

pub fn is_investigate_approval_action(action: &str) -> bool {
    INVESTIGATE_APPROVAL_ACTIONS.contains(&action)
}

/// Where an approval applies.
#[crate::contract(derive(Default))]
pub enum InvestigationReach {
    /// The computer it was asked for.
    #[default]
    Computer,
    /// Every computer the project uses, including ones added later.
    Project,
}

pub const INVESTIGATION_REACHES: &[InvestigationReach] = InvestigationReach::ALL;

impl InvestigationReach {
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

/// The project-wide default for commands no rule decides. The default asks once, when the target is requested;
/// the approval covers the commands and reads on it. Bypass is never the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum InvestigationMode {
    #[default]
    Once,
    Ask,
    AcceptReads,
    Bypass,
}

pub const INVESTIGATION_MODES: &[InvestigationMode] = &[InvestigationMode::Once, InvestigationMode::Ask, InvestigationMode::AcceptReads, InvestigationMode::Bypass];

impl InvestigationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Ask => "ask",
            Self::AcceptReads => "acceptReads",
            Self::Bypass => "bypass",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Once => "Ask once mode",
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
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        rule: Regex::new(r"(?s)^(Run|Read|Fetch)(?:\((.*)\))?$").unwrap(),
        url_host: Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://(?:[^@/]*@)?(\[[^\]]+\]|[^:/?#]+)").unwrap(),
        subcommand: Regex::new(r"^[A-Za-z][\w:.-]*$").unwrap(),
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

/// The words after the program that are not a flag, a flag's value, a count, or a pattern.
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

/// What a command does to a live system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LiveEffect {
    Read,
    Write,
}

/// The login a program signs in with, by program name.
pub fn investigation_login_programs() -> &'static BTreeMap<String, String> {
    constant_table!("INVESTIGATION_LOGIN_PROGRAMS", BTreeMap<String, String>)
}

/// Every login a command can run under.
pub fn investigation_logins() -> Vec<String> {
    investigation_login_programs().values().cloned().collect::<BTreeSet<_>>().into_iter().collect()
}

fn live_table(name: &'static str) -> &'static [String] {
    match name {
        "LIVE_READ_VERBS" => constant_table!("LIVE_READ_VERBS", Vec<String>),
        "LIVE_WRITE_VERBS" => constant_table!("LIVE_WRITE_VERBS", Vec<String>),
        "LIVE_READ_PREFIXES" => constant_table!("LIVE_READ_PREFIXES", Vec<String>),
        "LIVE_WRITE_PREFIXES" => constant_table!("LIVE_WRITE_PREFIXES", Vec<String>),
        "SQL_WRITE_WORDS" => constant_table!("SQL_WRITE_WORDS", Vec<String>),
        "SQL_READ_STARTS" => constant_table!("SQL_READ_STARTS", Vec<String>),
        "LIVE_HTTP_DATA_FLAGS" => constant_table!("LIVE_HTTP_DATA_FLAGS", Vec<String>),
        "LIVE_READ_METHODS" => constant_table!("LIVE_READ_METHODS", Vec<String>),
        _ => &[],
    }
}

pub fn live_read_verbs() -> &'static [String] {
    live_table("LIVE_READ_VERBS")
}
pub fn live_write_verbs() -> &'static [String] {
    live_table("LIVE_WRITE_VERBS")
}
pub fn live_read_prefixes() -> &'static [String] {
    live_table("LIVE_READ_PREFIXES")
}
pub fn live_write_prefixes() -> &'static [String] {
    live_table("LIVE_WRITE_PREFIXES")
}
pub fn sql_write_words() -> &'static [String] {
    live_table("SQL_WRITE_WORDS")
}
pub fn sql_read_starts() -> &'static [String] {
    live_table("SQL_READ_STARTS")
}
pub fn live_http_data_flags() -> &'static [String] {
    live_table("LIVE_HTTP_DATA_FLAGS")
}
pub fn live_read_methods() -> &'static [String] {
    live_table("LIVE_READ_METHODS")
}

fn has(table: &[String], word: &str) -> bool {
    table.iter().any(|entry| entry == word)
}

/// The program a command runs, without its folder.
fn program_name(words: &[String]) -> &str {
    let program = words.first().map(String::as_str).unwrap_or_default();
    program.rsplit('/').next().unwrap_or(program)
}

/// The login of the user's that one command of a compound uses.
pub fn investigation_login(words: &[String]) -> Option<String> {
    investigation_login_programs().get(program_name(words)).cloned()
}

/// The logins a whole command uses, each once, in order.
pub fn investigation_logins_of(command: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for words in parse_shell(command).segments {
        if let Some(login) = investigation_login(&words) {
            if !out.contains(&login) {
                out.push(login);
            }
        }
    }
    out
}

fn plain_words(words: &[String]) -> Vec<String> {
    words.iter().skip(1).filter(|word| !word.starts_with('-')).cloned().collect()
}

fn verb_effect(words: &[String]) -> LiveEffect {
    let plain: Vec<String> = plain_words(words).iter().map(|word| word.to_lowercase()).collect();
    let writes = plain.iter().any(|word| has(live_write_verbs(), word) || live_write_prefixes().iter().any(|prefix| word.starts_with(prefix.as_str())));
    if writes {
        return LiveEffect::Write;
    }
    let reads = plain.iter().any(|word| has(live_read_verbs(), word) || live_read_prefixes().iter().any(|prefix| word.starts_with(prefix.as_str())));
    if reads {
        LiveEffect::Read
    } else {
        LiveEffect::Write
    }
}

/// The values a flag carries; None when it is absent.
fn flag_values(words: &[String], short: &[&str], long: &[&str]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut seen = false;
    let mut i = 1;
    while i < words.len() {
        let word = &words[i];
        if let Some(flag) = long.iter().find(|flag| word == *flag || word.starts_with(&format!("{flag}="))) {
            seen = true;
            if word == flag {
                out.push(words.get(i + 1).cloned().unwrap_or_default());
                i += 1;
            } else {
                out.push(word[flag.len() + 1..].to_owned());
            }
        } else if let Some(flag) = short.iter().find(|flag| word.starts_with(*flag)) {
            seen = true;
            if word == flag {
                out.push(words.get(i + 1).cloned().unwrap_or_default());
                i += 1;
            } else {
                out.push(word[flag.len()..].to_owned());
            }
        }
        i += 1;
    }
    seen.then_some(out)
}

struct SqlPatterns {
    meta: Regex,
    dollar: Regex,
    word: Regex,
}

fn sql_patterns() -> &'static SqlPatterns {
    static PATTERNS: OnceLock<SqlPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| SqlPatterns {
        meta: Regex::new(r"^\\(?:d[a-zA-Z]*\+?|l\+?|conninfo|x)(?:\s|$)").unwrap(),
        dollar: Regex::new(r"^\$[A-Za-z_]*\$").unwrap(),
        word: Regex::new(r"[a-z_][a-z0-9_]*").unwrap(),
    })
}

/// Whether every statement starts like a read and no writing word appears outside a literal or comment.
pub fn sql_is_read(sql: &str) -> bool {
    let p = sql_patterns();
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('\\') {
        return trimmed.split('\n').all(|line| line.trim().is_empty() || p.meta.is_match(line.trim()));
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut bare = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '-' && chars.get(i + 1) == Some(&'-') {
            i = (i..chars.len()).find(|&j| chars[j] == '\n').unwrap_or(chars.len());
            bare.push(' ');
            i += 1;
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            let Some(end) = (i + 2..chars.len().saturating_sub(1)).find(|&j| chars[j] == '*' && chars[j + 1] == '/') else { return false };
            i = end + 2;
            bare.push(' ');
            continue;
        }
        if c == '\'' || c == '"' || c == '`' {
            let mut j = i + 1;
            while j < chars.len() {
                if chars[j] == c {
                    if chars.get(j + 1) == Some(&c) {
                        j += 1;
                    } else {
                        break;
                    }
                }
                j += 1;
            }
            if j >= chars.len() {
                return false;
            }
            i = j + 1;
            bare.push_str(" x ");
            continue;
        }
        if c == '$' && p.dollar.is_match(&chars[i..].iter().collect::<String>()) {
            return false;
        }
        bare.push(c);
        i += 1;
    }
    let statements: Vec<&str> = bare.split(';').map(str::trim).filter(|statement| !statement.is_empty()).collect();
    if statements.is_empty() {
        return false;
    }
    statements.iter().all(|statement| {
        let lower = statement.to_lowercase();
        let words: Vec<&str> = p.word.find_iter(&lower).map(|m| m.as_str()).collect();
        if !has(sql_read_starts(), words.first().copied().unwrap_or_default()) {
            return false;
        }
        !words.iter().any(|word| has(sql_write_words(), word))
    })
}

fn sql_client_effect(words: &[String], short: &[&str], long: &[&str]) -> LiveEffect {
    if words.iter().any(|word| word == "-f" || word == "--file" || word.starts_with("--file=") || word.starts_with("-f")) {
        return LiveEffect::Write;
    }
    match flag_values(words, short, long) {
        Some(queries) if !queries.is_empty() && queries.iter().all(|query| sql_is_read(query)) => LiveEffect::Read,
        _ => LiveEffect::Write,
    }
}

fn methods_read(methods: Option<Vec<String>>) -> LiveEffect {
    if methods.unwrap_or_default().iter().all(|method| has(live_read_methods(), &method.to_uppercase())) {
        LiveEffect::Read
    } else {
        LiveEffect::Write
    }
}

fn http_effect(words: &[String]) -> LiveEffect {
    if program_name(words) == "curl" {
        let sends = words.iter().any(|word| {
            live_http_data_flags().iter().any(|flag| {
                word == flag || word.starts_with(&format!("{flag}=")) || (flag.len() == 2 && word.starts_with(flag.as_str()) && word.len() > 2)
            })
        });
        if sends {
            return LiveEffect::Write;
        }
        return methods_read(flag_values(words, &["-X"], &["--request"]));
    }
    let posts = words.iter().any(|word| {
        ["--post-data", "--post-file", "--body-data", "--body-file"].iter().any(|flag| word == flag || word.starts_with(&format!("{flag}=")))
    });
    if posts {
        return LiveEffect::Write;
    }
    methods_read(flag_values(words, &[], &["--method"]))
}

fn gh_api_effect(words: &[String]) -> LiveEffect {
    let fields = words.iter().any(|word| {
        ["-f", "-F", "--field", "--raw-field", "--input"].iter().any(|flag| word == flag || word.starts_with(&format!("{flag}=")))
            || ((word.starts_with("-f") || word.starts_with("-F")) && word.chars().count() > 2)
    });
    if fields {
        return LiveEffect::Write;
    }
    methods_read(flag_values(words, &["-X"], &["--method"]))
}

/// What one command of a compound does to a live system; None for a client this module does not know.
pub fn live_command_effect(words: &[String]) -> Option<LiveEffect> {
    let program = program_name(words);
    Some(match program {
        "psql" => sql_client_effect(words, &["-c"], &["--command"]),
        "mysql" | "mariadb" => sql_client_effect(words, &["-e"], &["--execute"]),
        "pg_dump" | "mysqldump" => LiveEffect::Read,
        "pg_restore" => LiveEffect::Write,
        "curl" | "wget" => http_effect(words),
        "bq" => {
            let plain = plain_words(words);
            if plain.first().map(String::as_str) == Some("query") {
                let sql = &plain[1..];
                if sql.len() == 1 && sql_is_read(&sql[0]) && !words.iter().any(|word| word == "--destination_table") {
                    LiveEffect::Read
                } else {
                    LiveEffect::Write
                }
            } else {
                verb_effect(words)
            }
        }
        "gh" => {
            if plain_words(words).first().map(String::as_str) == Some("api") {
                gh_api_effect(words)
            } else {
                verb_effect(words)
            }
        }
        _ if investigation_login_programs().contains_key(program) => verb_effect(words),
        _ => return None,
    })
}

pub const INVESTIGATION_CREDENTIAL_ENV: &str = "AUTOPILOT_ACCESS_CREDENTIAL";

/// Whether a name can be an environment variable a credential is put in.
pub fn is_investigation_env_var(name: &str) -> bool {
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_uppercase() || c == '_');
    first_ok
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !["PATH", "HOME", "SHELL", "USER", "PWD"].contains(&name)
}

/// How a run proposes an agent identity of its own for an environment no grant covers yet.
pub const PROPOSE_ACCESS_COMMAND: &str = r#"autopilot investigate propose --environment "<org / project / environment>" --kind "<a database, an API, a cloud project>" --identity "<agent identity to create>" --setup <manual|pull_request|both> [--step "<owner>: <what they do>"]... [--found "<how access is managed today>"]"#;

pub const CONTROL_PLANE_TARGET_NAME: &str = "Autopilot control plane";
pub const CONTROL_PLANE_VIEWS: &[&str] = &["runtimes", "checkouts", "tool-errors"];

pub fn control_plane_view_labels() -> BTreeMap<&'static str, &'static str> {
    [
        ("runtimes", "Computers with their capabilities and worker version"),
        ("checkouts", "Where this project's repositories are checked out"),
        ("tool-errors", "Recent failed tool calls in this project"),
    ]
    .into_iter()
    .collect()
}

pub const LIVE_WRITE_REASON: &str = "Writes to a live system: always asks";
pub const LIVE_READ_REASON: &str = "Reads a live system through approved access";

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
    /// The target is a live system reached through a grant.
    #[serde(default)]
    pub live_system: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvestigationPart {
    pub text: String,
    pub decision: InvestigationBehavior,
    pub reason: String,
    pub rule: Option<String>,
    /// The part writes to a live system: it always asks, and nothing remembers it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub write: bool,
    /// The part is a restricted operation (`docs/agent-permissions.md`): no rule or approval allows it, and `reason` is the refusal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restricted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvestigationCheck {
    pub decision: InvestigationBehavior,
    pub parts: Vec<InvestigationPart>,
    pub prefix: Option<String>,
    #[serde(default)]
    pub write: bool,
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
    InvestigationPart { text: text.to_owned(), decision, reason: reason.into(), rule, write: false, restricted: false }
}

fn write_part(text: &str, reason: impl Into<String>) -> InvestigationPart {
    InvestigationPart { write: true, ..part(text, InvestigationBehavior::Ask, reason, None) }
}

fn restricted_part(restriction: &Restriction) -> InvestigationPart {
    InvestigationPart { restricted: true, ..part(&restriction.part, InvestigationBehavior::Deny, restriction_message(restriction), Some(restriction.rule.id.clone())) }
}

/// The reason a read or command covered only by the approved target gives.
pub const COVERED_BY_TARGET_REASON: &str = "Covered by the approved target";

fn check_path(input: &InvestigationCheckInput, raw: &str) -> InvestigationPart {
    use InvestigationBehavior::*;
    let url = url_host(raw).is_some();
    if !url && credential_path(raw) {
        return restricted_part(&Restriction { rule: restricted_operation(CREDENTIAL_ACCESS), part: raw.to_owned() });
    }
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
    if url && input.live_system {
        return part(raw, Allow, LIVE_READ_REASON, None);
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
    if input.mode == InvestigationMode::Once {
        return part(raw, Allow, COVERED_BY_TARGET_REASON, None);
    }
    part(raw, Ask, if url { "Not covered by a rule" } else { "Outside the approved target" }, None)
}

/// What a command of a compound does to a live system, or None when it reaches none.
fn live_effect_of(input: &InvestigationCheckInput, words: &[String]) -> Option<LiveEffect> {
    if investigation_login(words).is_some() {
        return Some(live_command_effect(words).unwrap_or(LiveEffect::Write));
    }
    if !input.live_system || read_only_kind(words).is_some() {
        return None;
    }
    Some(live_command_effect(words).unwrap_or(LiveEffect::Write))
}

fn check_command(input: &InvestigationCheckInput, words: &[String]) -> InvestigationPart {
    use InvestigationBehavior::*;
    let text = words.join(" ");
    let live = live_effect_of(input, words);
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
    if live == Some(LiveEffect::Write) {
        return write_part(&text, LIVE_WRITE_REASON);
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
    if live == Some(LiveEffect::Read) {
        return part(&text, Allow, LIVE_READ_REASON, None);
    }
    match kind {
        Some(ReadOnly::System) => part(&text, Allow, "Read-only command", None),
        Some(ReadOnly::File) => match file_parts.iter().find(|part| part.decision != Allow) {
            None => part(&text, Allow, if files.is_empty() { "Read-only command" } else { "Read-only command inside the target" }, None),
            Some(outside) => part(&text, Ask, format!("Reads {}, outside the approved target", outside.text), None),
        },
        None if input.mode == InvestigationMode::Once => part(&text, Allow, COVERED_BY_TARGET_REASON, None),
        None => part(&text, Ask, "Not covered by a rule", None),
    }
}

fn folder_read_rule(path: &str) -> String {
    match path.rfind('/') {
        None => format!("Read({path})"),
        Some(cut) => format!("Read({}/**)", &path[..cut]),
    }
}

pub fn check_investigation(input: &InvestigationCheckInput) -> InvestigationCheck {
    use InvestigationBehavior::*;
    if input.op == InvestigationOp::Read {
        let checked = check_path(input, &input.subject);
        let host = url_host(&input.subject);
        let prefix = (checked.decision == Ask && checked.rule.is_none()).then(|| match &host {
            Some(host) => format!("Fetch(domain:{host})"),
            None => folder_read_rule(&normalize_investigation_path(&input.subject, input.cwd.as_deref())),
        });
        return InvestigationCheck { decision: checked.decision, parts: vec![checked], prefix, write: false };
    }
    if let Some(restriction) = target_restriction(&input.subject) {
        return InvestigationCheck { decision: Deny, parts: vec![restricted_part(&restriction)], prefix: None, write: false };
    }
    let parsed = parse_shell(&input.subject);
    if parsed.segments.is_empty() {
        return InvestigationCheck { decision: Ask, parts: vec![part(input.subject.trim(), Ask, "Nothing to run", None)], prefix: None, write: false };
    }
    let mut parts: Vec<InvestigationPart> = parsed.segments.iter().map(|words| check_command(input, words)).collect();
    let reaches_live = parsed.segments.iter().any(|words| live_effect_of(input, words).is_some());
    if parsed.unsafe_ && !parts.iter().any(|part| part.decision == Deny) {
        if reaches_live {
            parts.push(write_part(input.subject.trim(), format!("{LIVE_WRITE_REASON} (uses substitution or a file redirect)")));
        } else if !matches!(input.mode, InvestigationMode::Bypass | InvestigationMode::Once) {
            parts.push(part(input.subject.trim(), Ask, "Uses substitution or a file redirect", None));
        }
    }
    let write = parts.iter().any(|part| part.write);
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
    let prefix = (decision == Ask && !write && !parsed.unsafe_ && !explicit_ask && offers.len() == 1).then(|| offers.into_iter().next().unwrap());
    InvestigationCheck { decision, parts, prefix, write }
}

pub const INVESTIGATION_OUTPUT_LIMIT: usize = 16_000;
/// Command output is redacted by the shared [`crate::redaction`] rules.
pub use crate::redaction::{redact_secrets, REDACTED};

/// The tail of `text` within `limit` UTF-16 units, marked when cut.
pub fn cap_investigation_output(text: &str, limit: usize) -> String {
    let length = text.encode_utf16().count();
    if length <= limit {
        return text.to_owned();
    }
    format!("[… {} earlier characters not kept]\n{}", length - limit, crate::js::slice(text, length - limit, length))
}

pub const INVESTIGATION_TARGET_KINDS: &[&str] = &["computer", "app", "system", "control_plane", "login"];

pub fn investigation_target_kind_labels() -> BTreeMap<&'static str, &'static str> {
    [("computer", "Computer"), ("app", "App"), ("system", "Live system"), ("control_plane", "Control plane"), ("login", "Your login")].into_iter().collect()
}

/// A target kind as the user reads it.
pub fn investigation_target_kind_label(kind: &str) -> &'static str {
    investigation_target_kind_labels().get(kind).copied().unwrap_or("App")
}

/// A stored target kind, or `app` for anything else.
pub fn investigation_target_kind(value: &str) -> &'static str {
    INVESTIGATION_TARGET_KINDS.iter().copied().find(|kind| *kind == value).unwrap_or("app")
}

/// A stored reach, read leniently: anything but `project` is `computer`.
pub fn investigation_reach(value: Option<&str>) -> InvestigationReach {
    if value == Some("project") {
        InvestigationReach::Project
    } else {
        InvestigationReach::Computer
    }
}

/// The paths a target covers, which its reads stay inside.
pub fn investigation_target_paths(logs: &[String], data_dir: Option<&str>) -> Vec<String> {
    logs.iter().map(String::as_str).chain(data_dir).filter(|path| !path.trim().is_empty()).map(str::to_owned).collect()
}

/// One investigation target as Settings › Access lists it.
#[crate::view]
pub struct InvestigationTargetView {
    pub id: String,
    pub project_id: String,
    pub project_name: String,
    pub name: String,
    /// One of [`INVESTIGATION_TARGET_KINDS`].
    pub kind: String,
    /// The computer it was asked for.
    pub runtime_id: String,
    pub computer: String,
    /// What and why, in the agent's words.
    pub scope: String,
    pub logs: Vec<String>,
    pub data_dir: Option<String>,
    pub process: Option<String>,
    pub port: Option<i64>,
    /// Where relative paths resolve.
    pub cwd: Option<String>,
    /// A live system: the grant its credential comes from, that grant's environment, and the
    /// variable it is in.
    pub grant_id: Option<String>,
    pub environment: Option<String>,
    pub env_var: Option<String>,
    /// A login target: which login (`gcloud`, `aws`, …).
    pub login: Option<String>,
    pub reach: InvestigationReach,
    /// `awaiting_approval`, `approved`, `declined` or `revoked`, as stored.
    pub state: String,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub last_used_at: Option<String>,
    pub last_used_for: Option<String>,
    pub created_at: String,
}

/// One investigation rule as Settings › Access lists it.
#[crate::view]
pub struct InvestigationRuleView {
    pub id: String,
    /// `user`, `project` or `computer`, as stored.
    pub level: String,
    /// `allow`, `ask` or `deny`, as stored.
    pub behavior: String,
    pub pattern: String,
    /// `None`: every project (a user or computer rule).
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    /// `None`: every computer the rule's project uses.
    pub runtime_id: Option<String>,
    pub computer: Option<String>,
    pub created_by: Option<String>,
    pub created_at: String,
}

/// The name a login target has: "gcloud login".
pub fn investigation_login_target_name(login: &str) -> String {
    format!("{login} login")
}

/// What a login approval asks, in one line.
pub fn investigation_login_question(login: &str, computer: &str) -> String {
    format!("Let agents use your {login} login on {computer}")
}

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

    const VECTORS: &str = include_str!("../data/fixtures/investigate.json");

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
    fn live_effects_sql_and_logins_match_typescript() {
        let all = vectors();
        for case in all["live"].as_array().unwrap() {
            let words: Vec<String> = serde_json::from_value(case["words"].clone()).unwrap();
            let expected: Option<LiveEffect> = serde_json::from_value(case["expected"].clone()).unwrap();
            assert_eq!(live_command_effect(&words), expected, "{words:?}");
        }
        for case in all["sql"].as_array().unwrap() {
            assert_eq!(sql_is_read(case["text"].as_str().unwrap()), case["expected"].as_bool().unwrap(), "{}", case["text"]);
        }
        for case in all["logins"].as_array().unwrap() {
            let expected: Vec<String> = serde_json::from_value(case["expected"].clone()).unwrap();
            assert_eq!(investigation_logins_of(case["command"].as_str().unwrap()), expected);
        }
    }

    #[test]
    fn modes_hooks_and_lines() {
        assert_eq!(project_investigation_mode(&json!({})), InvestigationMode::Once);
        assert_eq!(project_investigation_mode(&json!({ "investigateMode": "ask" })), InvestigationMode::Ask);
        assert_eq!(project_investigation_mode(&json!({ "investigateMode": "acceptReads" })), InvestigationMode::AcceptReads);
        assert_eq!(investigation_hook_decision(Some(2)), InvestigationBehavior::Deny);
        assert_eq!(investigation_rule_line(InvestigationRuleLevel::User, Some("rt_1")), "User rule · This computer");
        assert_eq!(investigation_watch_stopped_label("App log", ""), "Watching stopped · App log");
    }

    /// The check's answer as JSON, from an input built on the approved app's target.
    fn run(subject: &str, more: Value) -> Value {
        let mut input = json!({ "op": "run", "subject": subject, "rules": [], "mode": "ask", "scope": ["~/Library/Logs/MyApp"], "cwd": "~/Library/Logs/MyApp" });
        input.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::to_value(check_investigation(&serde_json::from_value(input).unwrap())).unwrap()
    }

    fn live(subject: &str, more: Value) -> Value {
        let mut more_live = json!({ "scope": [], "cwd": null, "liveSystem": true });
        more_live.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        run(subject, more_live)
    }

    fn allow(pattern: &str) -> Value {
        json!({ "behavior": "allow", "pattern": pattern })
    }

    #[test]
    fn the_default_mode_asks_once_for_the_target_and_runs_what_it_implies() {
        let once = json!({ "mode": "once" });
        for command in ["appctl restart --soft", "cat /etc/hosts", "lsof -nP -iTCP:3001 | head", "ps aux > /tmp/ps.txt", "tail -n 50 ~/Library/Logs/Other/x.log"] {
            let checked = run(command, once.clone());
            assert_eq!(checked["decision"], "allow", "{command}: {checked}");
        }
        let read = serde_json::to_value(check_investigation(&serde_json::from_value(json!({ "op": "read", "subject": "/var/log/system.log", "rules": [], "mode": "once", "scope": [] })).unwrap())).unwrap();
        assert_eq!(read["decision"], "allow", "{read}");
        let denied = run("appctl restart", json!({ "mode": "once", "rules": [{ "behavior": "deny", "pattern": "Run(appctl:*)" }] }));
        assert_eq!(denied["decision"], "deny", "a deny rule still wins");
        let asked = run("appctl restart", json!({ "mode": "once", "rules": [{ "behavior": "ask", "pattern": "Run(appctl:*)" }] }));
        assert_eq!(asked["decision"], "ask", "an ask rule still asks");
        assert_eq!(live("kubectl delete pod web-1", once.clone())["decision"], "ask", "a live write still asks each time");
        assert_eq!(run("aws s3 ls", once.clone())["decision"], "allow", "a login's first use is the server's to ask");
    }

    #[test]
    fn a_restricted_operation_is_refused_in_every_mode_and_names_its_rule() {
        for mode in ["once", "ask", "acceptReads", "bypass"] {
            let refused = run("sudo lsof -i :80", json!({ "mode": mode, "rules": [allow("Run(sudo:*)")] }));
            assert_eq!(refused["decision"], "deny", "{mode}: {refused}");
            assert_eq!(refused["parts"][0]["rule"], "elevated-privileges");
            assert_eq!(refused["parts"][0]["restricted"], true);
            assert!(refused["parts"][0]["reason"].as_str().unwrap().contains("restricted operation `elevated-privileges`"), "{refused}");
        }
        let key = serde_json::to_value(check_investigation(&serde_json::from_value(json!({ "op": "read", "subject": "~/.ssh/id_rsa", "rules": [], "mode": "bypass", "scope": [] })).unwrap())).unwrap();
        assert_eq!((key["decision"].as_str(), key["parts"][0]["rule"].as_str()), (Some("deny"), Some("credential-access")));
    }

    #[test]
    fn a_dont_ask_again_rule_covers_its_prefix_and_nothing_longer() {
        let first = run("appctl restart --soft", json!({}));
        assert_eq!(first["decision"], "ask");
        assert_eq!(first["prefix"], "Run(appctl restart:*)");
        let rules = json!({ "rules": [allow("Run(appctl restart:*)")] });
        assert_eq!(run("appctl restart", rules.clone())["decision"], "allow");
        assert_eq!(run("appctl restartall", rules)["decision"], "ask");
    }

    #[test]
    fn a_compound_command_is_checked_part_by_part() {
        let check = run("appctl status && appctl restart", json!({ "rules": [allow("Run(appctl status)")] }));
        assert_eq!(check["decision"], "ask");
        let parts: Vec<&Value> = check["parts"].as_array().unwrap().iter().map(|part| &part["decision"]).collect();
        assert_eq!(parts, [&json!("allow"), &json!("ask")]);
        assert_eq!(check["prefix"], "Run(appctl restart:*)");
        assert_eq!(run("git status; appctl reset", json!({ "rules": [allow("Run(git status)")] }))["decision"], "ask");
        assert_eq!(run("git status; rm -rf ~", json!({ "rules": [allow("Run(git status)")] }))["decision"], "deny", "a restricted second command is refused");
    }

    #[test]
    fn modes_ask_once_by_default_and_a_hook_decides_like_a_pre_tool_use_hook() {
        assert_eq!(project_investigation_mode(&json!({ "investigateMode": "bypass" })), InvestigationMode::Bypass);
        assert_eq!(project_investigation_mode(&json!({ "investigateMode": "everything" })), InvestigationMode::Once);
        assert_eq!(run("cat /etc/hosts", json!({}))["decision"], "ask");
        assert_eq!(run("cat /etc/hosts", json!({ "mode": "acceptReads" }))["decision"], "allow");
        assert_eq!(investigation_hook_decision(Some(0)), InvestigationBehavior::Allow);
        assert_eq!(investigation_hook_decision(Some(1)), InvestigationBehavior::Ask);
        assert_eq!(run("ls", json!({ "hook": "deny" }))["decision"], "deny");
        assert_eq!(investigation_rule_line(InvestigationRuleLevel::Project, None), "Project rule · All my computers in this project");
    }

    #[test]
    fn a_live_write_always_asks_whatever_the_rules_hook_or_mode() {
        for command in [r#"psql "$DATABASE_URL" -c "$(cat q.sql)""#, r#"psql "$DATABASE_URL""#, r#"psql "$DATABASE_URL" -c "select * into backup from runs""#] {
            for more in [json!({}), json!({ "rules": [allow("Run")] }), json!({ "hook": "allow" }), json!({ "mode": "bypass" })] {
                let check = live(command, more.clone());
                assert_eq!((check["decision"].as_str(), check["write"].as_bool(), &check["prefix"]), (Some("ask"), Some(true), &Value::Null), "{command} {more}");
            }
        }
        let read = live(r#"psql "$DATABASE_URL" -c '\dt+'"#, json!({}));
        assert_eq!((read["decision"].as_str(), read["write"].as_bool()), (Some("allow"), Some(false)));
    }

    #[test]
    fn a_command_under_one_of_the_users_logins_is_a_live_read_or_write_anywhere() {
        for command in ["gcloud logging read 'severity>=ERROR' --limit 50", "kubectl get pods -n prod", "aws sts get-caller-identity", "bq query --use_legacy_sql=false 'SELECT count(*) FROM ds.t'", "gh api repos/o/r/actions/runs"] {
            assert_eq!(run(command, json!({}))["decision"], "allow", "{command}");
        }
        for command in ["kubectl delete pod x", "aws s3 rm s3://b/k", "gh api -X POST repos/o/r/issues", "gcloud sql instances patch db --tier x"] {
            let check = run(command, json!({ "mode": "bypass", "rules": [allow("Run")] }));
            assert_eq!((check["decision"].as_str(), check["write"].as_bool()), (Some("ask"), Some(true)), "{command}");
        }
        assert_eq!(investigation_logins_of("gcloud config list && bq ls | grep x; kubectl get ns; gsutil ls"), ["gcloud", "kubectl"]);
    }

    #[test]
    fn sql_only_reads_when_every_statement_does() {
        assert!(!sql_is_read("set role admin"));
        assert!(!sql_is_read("do $$ begin delete from t; end $$"));
        assert!(!sql_is_read("select 'unterminated"));
        assert!(!sql_is_read(""));
        assert_eq!(live_command_effect(&["ls".to_string()]), None);
    }
}
