//! Tool approvals (`tool-approval.ts`).
//!
//! A request that matches an approval rule is allowed at once; anything else
//! becomes an `approval.requested` the user decides from the app. A rule is
//! `bash:<words>` (a command whose leading words match) or `tool:<Name>`.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::{constant_table, view};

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
}

/// The `project.configuration` key that switches auto-approve on.
pub const AUTO_APPROVE_TOOLS_KEY: &str = "autoApproveTools";

/// Whether a project allows every tool call without asking; off unless explicitly on.
pub fn project_auto_approves_tools(configuration: &Value) -> bool {
    configuration
        .as_object()
        .and_then(|config| config.get(AUTO_APPROVE_TOOLS_KEY))
        == Some(&Value::Bool(true))
}

const SHELL_TOOLS: &[&str] = &["Bash", "bash", "shell", "Shell"];

fn is_shell(tool: &str) -> bool {
    SHELL_TOOLS.contains(&tool)
}

/// Checks and read-only commands every coding run needs.
pub fn default_tool_approval_rules() -> &'static [String] {
    constant_table!("DEFAULT_TOOL_APPROVAL_RULES", Vec<String>)
}

struct Patterns {
    separators: Regex,
    harmless_redirect: Regex,
    substitution: Regex,
    redirect: Regex,
    subcommand: Regex,
    rule_prefix: Regex,
    whitespace: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        separators: Regex::new(r"&&|\|\||[;|&\n]").unwrap(),
        harmless_redirect: Regex::new(r"(?:\d?>&\d|\d?>\s*/dev/null)").unwrap(),
        substitution: Regex::new(r"\$\(|`|<\(|>\(").unwrap(),
        redirect: Regex::new(r"[<>]").unwrap(),
        subcommand: Regex::new(r"^[A-Za-z][\w:.-]*$").unwrap(),
        rule_prefix: Regex::new(r"^(bash|tool):").unwrap(),
        whitespace: Regex::new(r"\s+").unwrap(),
    })
}

/// Split a shell command into word lists, one per `&&`/`||`/`;`/`|`/`&` segment.
pub fn shell_segments(command: &str) -> Vec<Vec<String>> {
    let p = patterns();
    let cleaned = p.harmless_redirect.replace_all(command, " ");
    p.separators
        .split(&cleaned)
        .map(|segment| {
            segment
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|words| !words.is_empty())
        .collect()
}

fn unsafe_shell(command: &str) -> bool {
    let p = patterns();
    p.substitution.is_match(command)
        || p.redirect
            .is_match(&p.harmless_redirect.replace_all(command, ""))
}

fn shell_rule_matches(rule: &str, words: &[String]) -> bool {
    let Some(expected) = rule.strip_prefix("bash:") else {
        return false;
    };
    patterns()
        .whitespace
        .split(expected)
        .enumerate()
        .all(|(index, word)| words.get(index).map(String::as_str) == Some(word))
}

/// The rule "always allow" proposes: the program plus its subcommand when there is one.
fn shell_rule(segments: &[Vec<String>]) -> Option<String> {
    let mut uncovered: Vec<String> = Vec::new();
    for words in segments {
        if default_tool_approval_rules()
            .iter()
            .any(|rule| shell_rule_matches(rule, words))
        {
            continue;
        }
        let program = words[0].clone();
        let rule = match words.get(1) {
            Some(next) if patterns().subcommand.is_match(next) => format!("{program} {next}"),
            _ => program,
        };
        if !uncovered.contains(&rule) {
            uncovered.push(rule);
        }
    }
    // One rule per approval: a compound of several unknown programs is decided once.
    (uncovered.len() == 1).then(|| format!("bash:{}", uncovered[0]))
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
    keys.iter()
        .find_map(|key| input.get(*key).filter(|value| !value.is_null()))
}

pub fn tool_approval_subject(tool: &str, input: &Map<String, Value>) -> ToolApprovalSubject {
    if is_shell(tool) {
        let command = crate::js::trim(&text(input.get("command"))).to_string();
        let segments = shell_segments(&command);
        let unsafe_ = unsafe_shell(&command);
        let description = crate::js::trim(&text(input.get("description"))).to_string();
        let shown = if crate::js::length(&command) > 80 {
            format!("{}…", crate::js::slice(&command, 0, 77))
        } else {
            command.clone()
        };
        let detail = if description.is_empty() {
            command.clone()
        } else {
            format!("{description}\n\n{command}")
        };
        return ToolApprovalSubject {
            tool: tool.to_string(),
            summary: format!("Run `{shown}`"),
            detail: crate::js::truncate(&detail, 4000),
            rule: if unsafe_ { None } else { shell_rule(&segments) },
            segments,
            unsafe_,
        };
    }
    let target = crate::js::trim(&text(Some(
        first_present(input, &["url", "query", "file_path"])
            .unwrap_or(&Value::String(String::new())),
    )))
    .to_string();
    ToolApprovalSubject {
        tool: tool.to_string(),
        summary: if target.is_empty() {
            format!("Use {tool}")
        } else {
            format!("Use {tool} on {}", crate::js::truncate(&target, 80))
        },
        detail: crate::js::truncate(
            &serde_json::to_string_pretty(input).unwrap_or_default(),
            4000,
        ),
        rule: Some(format!("tool:{tool}")),
        segments: Vec::new(),
        unsafe_: false,
    }
}

/// Whether `rules` cover the whole request; a shell command needs every segment covered.
pub fn tool_approval_allowed(subject: &ToolApprovalSubject, rules: &[String]) -> bool {
    if !is_shell(&subject.tool) {
        return rules
            .iter()
            .any(|rule| *rule == format!("tool:{}", subject.tool));
    }
    if subject.unsafe_ || subject.segments.is_empty() {
        return false;
    }
    subject
        .segments
        .iter()
        .all(|words| rules.iter().any(|rule| shell_rule_matches(rule, words)))
}

/// A rule as the user reads it on an "Always allow" button.
pub fn tool_approval_rule_label(rule: &str) -> String {
    patterns().rule_prefix.replace(rule, "").into_owned()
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
        let subject = tool_approval_subject(
            "Bash",
            &input(json!({ "command": "git status && pnpm test 2>&1" })),
        );
        assert!(tool_approval_allowed(
            &subject,
            default_tool_approval_rules()
        ));
        assert_eq!(
            subject.segments,
            vec![vec!["git", "status"], vec!["pnpm", "test"]]
        );
    }

    #[test]
    fn unknown_commands_propose_one_rule_and_redirects_none() {
        let subject =
            tool_approval_subject("Bash", &input(json!({ "command": "docker compose up" })));
        assert_eq!(subject.rule.as_deref(), Some("bash:docker compose"));
        assert!(!tool_approval_allowed(
            &subject,
            default_tool_approval_rules()
        ));
        let redirect =
            tool_approval_subject("Bash", &input(json!({ "command": "echo hi > out.txt" })));
        assert!(redirect.unsafe_);
        assert_eq!(redirect.rule, None);
        let two = tool_approval_subject(
            "Bash",
            &input(json!({ "command": "docker ps; kubectl get pods" })),
        );
        assert_eq!(two.rule, None);
    }

    #[test]
    fn other_tools_use_a_tool_rule() {
        let subject =
            tool_approval_subject("WebFetch", &input(json!({ "url": "https://example.com" })));
        assert_eq!(subject.summary, "Use WebFetch on https://example.com");
        assert_eq!(subject.rule.as_deref(), Some("tool:WebFetch"));
        assert!(tool_approval_allowed(
            &subject,
            &["tool:WebFetch".to_string()]
        ));
        assert_eq!(tool_approval_rule_label("bash:git push"), "git push");
        assert!(project_auto_approves_tools(
            &json!({ "autoApproveTools": true })
        ));
        assert!(!project_auto_approves_tools(
            &json!({ "autoApproveTools": "true" })
        ));
    }
}
