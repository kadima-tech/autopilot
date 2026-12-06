//! The Engineering container's `ci.failed` handler (`handleBranchFailed` in
//! `apps/plugin-host/src/domain/ci-responder.ts`) with the wording and the secret
//! redaction it sends (`branchFixMessage`, `redactSecrets`). The CI
//! responder that watches the branches and decides to send it stays plugin
//! code in the built-in host, which delivers `ci.failed` through this
//! server's `workflow.deliver`.
//!
//! Telling the engineer is a message to its workstream, which is the chat
//! engine's and still asked of the TypeScript API.

use std::sync::OnceLock;

use anyhow::Result;
use autopilot_contracts::js;
use regex::Regex;
use serde_json::{json, Value};

use crate::domain::hosted_commands::Reach;

pub const CI_FAILED_EVENT: &str = "ci.failed";
const BRANCH_ATTEMPTS: f64 = 2.0;
const LOG_CHARS: usize = 4_000;
const OBJECTIVE_CHARS: usize = 16_000;

fn secret_patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            r"gh[pousr]_[A-Za-z0-9_]{20,}",
            r"github_pat_[A-Za-z0-9_]{20,}",
            r"glpat-[A-Za-z0-9\-_]{8,}",
            r"xox[baprs]-[A-Za-z0-9-]{10,}",
            r"sk-[A-Za-z0-9]{20,}",
            r"AKIA[0-9A-Z]{16}",
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
            r"(?i)(authorization:\s*bearer\s+)\S+",
            r#"(?i)((?:token|password|secret|api[_-]?key)\s*[=:]\s*)(["']?)[^\s"',]+"#,
        ]
        .iter()
        .map(|pattern| Regex::new(pattern).expect("a valid secret pattern"))
        .collect()
    })
}

/// `redactSecrets`: credentials in text a person or an engineer will read; a second pass changes nothing.
pub fn redact_secrets(value: &str) -> String {
    let mut out = value.to_string();
    for pattern in secret_patterns() {
        out = pattern
            .replace_all(&out, |captures: &regex::Captures<'_>| match captures.get(1) {
                Some(kept) => format!("{}[redacted]", kept.as_str()),
                None => "[redacted]".to_string(),
            })
            .into_owned();
    }
    out
}

/// `clip`: at most `max` UTF-16 units, marked when cut.
fn clip(text: &str, max: usize) -> String {
    if js::length(text) <= max {
        return text.to_string();
    }
    format!("{}\n…[truncated]", js::truncate(text, max))
}

/// `failureSections`: the failing runs as a list, and the first three runs' logs, redacted and shortened.
fn failure_sections(failing: &[Value]) -> (String, String) {
    let field = |run: &Value, key: &str| run.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
    let name = |run: &Value| js::to_string(run.get("name")).unwrap_or_else(|| "undefined".into());
    let runs = failing
        .iter()
        .map(|run| {
            let conclusion = field(run, "conclusion").map(|conclusion| format!(" ({conclusion})")).unwrap_or_default();
            let url = field(run, "url").map(|url| format!(" {url}")).unwrap_or_default();
            format!("- {}{conclusion}{url}", name(run))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let logs = failing
        .iter()
        .filter(|run| field(run, "log").is_some())
        .take(3)
        .map(|run| format!("### {}\n{}", name(run), clip(&redact_secrets(&field(run, "log").unwrap_or_default()), LOG_CHARS)))
        .collect::<Vec<_>>()
        .join("\n\n");
    (runs, logs)
}

/// `branchFixMessage`: what the engineer is told about its red branch.
pub fn branch_fix_message(branch: &str, sha: &str, runs: &[Value], attempt: f64, attempts: f64) -> String {
    let (runs, logs) = failure_sections(runs);
    let sha = if sha.is_empty() { "unknown" } else { sha };
    let parts = [
        format!(
            "CI failed on this ticket's branch `{branch}` at `{sha}` (automatic retry {} of {}).",
            autopilot_contracts::schema::js_number(attempt),
            autopilot_contracts::schema::js_number(attempts)
        ),
        String::new(),
        "Fix the failure and push to the same branch so the pull request's checks run again. Do not force-push, do not skip or disable checks, and do not merge.".into(),
        String::new(),
        if runs.is_empty() { "No individual failing run was named.".into() } else { format!("Failing runs:\n{runs}") },
        if logs.is_empty() { String::new() } else { format!("\nLogs:\n{logs}") },
    ];
    let text = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
    clip(&redact_secrets(&text), OBJECTIVE_CHARS)
}

/// `handleBranchFailed`: tell the engineer that owns the ticket, in its own
/// workstream, so it runs again on the same branch. Answers `{ sent }`.
pub async fn handle_branch_failed(reach: &Reach<'_>, payload: &Value) -> Result<Value> {
    if reach.hub.is_none() {
        return Ok(json!({ "sent": false, "error": "Engineering dispatch is not available." }));
    }
    let string = |key: &str| payload.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let number = |key: &str, fallback: f64| payload.get(key).and_then(Value::as_f64).unwrap_or(fallback);
    let workstream_id = string("workstreamId");
    if workstream_id.is_empty() {
        return Ok(json!({ "sent": false, "error": "The failure names no workstream." }));
    }
    let runs = payload.get("runs").and_then(Value::as_array).cloned().unwrap_or_default();
    let text = branch_fix_message(&string("branch"), &string("sha"), &runs, number("attempt", 1.0), number("attempts", BRANCH_ATTEMPTS));
    Ok(match crate::domain::discovery_decisions::message_workstream(reach, &workstream_id, &text, "ci-responder").await? {
        Ok(()) => json!({ "sent": true }),
        Err(error) => {
            let error = if error.is_empty() { "The engineer could not be told.".to_string() } else { error };
            json!({ "sent": false, "error": error })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_redacted_once_and_keep_their_label() {
        let text = "token=abc123 Authorization: Bearer xyz ghp_0123456789abcdefghijABCD password: \"hunter2\" AKIA0123456789ABCDEF";
        let redacted = redact_secrets(text);
        assert_eq!(redacted, "token=[redacted] Authorization: Bearer [redacted] [redacted] password: [redacted]\" [redacted]");
        assert_eq!(redact_secrets(&redacted), redacted);
        let key = "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----";
        assert_eq!(redact_secrets(key), "[redacted]");
    }

    #[test]
    fn the_fix_message_names_the_runs_and_their_logs() {
        let runs = vec![
            json!({ "id": "1", "name": "test", "conclusion": "failure", "url": "https://ci/1", "log": "boom secret=shh" }),
            json!({ "id": "2", "name": "lint", "conclusion": null, "url": null, "log": null }),
        ];
        assert_eq!(
            branch_fix_message("feature", "", &runs, 1.0, 2.0),
            "CI failed on this ticket's branch `feature` at `unknown` (automatic retry 1 of 2).\nFix the failure and push to the same branch so the pull request's checks run again. Do not force-push, do not skip or disable checks, and do not merge.\nFailing runs:\n- test (failure) https://ci/1\n- lint\n\nLogs:\n### test\nboom secret=[redacted]"
        );
        assert!(branch_fix_message("b", "abc", &[], 2.0, 3.0).ends_with("No individual failing run was named."));
    }
}
