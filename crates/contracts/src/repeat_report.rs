//! A repeat report's investigation: the parts of
//! `packages/contracts/src/repeat-report.ts` Rust reads.

pub const INVESTIGATION_STATUSES: &[&str] = &["investigating", "recorded", "blocked"];

/// The words the ticket, the board and the conversation share for a state.
pub fn investigation_state_label(status: &str) -> Option<&'static str> {
    Some(match status {
        "investigating" => "Investigating · Why the earlier fixes didn't hold",
        "recorded" => "Investigated · Earlier fixes explained",
        "blocked" => "Needs you · Missing access to investigate",
        _ => return None,
    })
}

pub fn investigation_is_open(status: &str) -> bool {
    status != "recorded"
}

/// The heading a bug report puts above the earlier reports of its symptom.
pub const BUG_REPORT_EARLIER_HEADING: &str = "### Earlier attempts";

/// What makes a ticket a repeat report, read from its text (`RepeatReport`).
#[derive(Debug, Clone, PartialEq)]
pub struct RepeatReport {
    pub earlier_issues: Vec<i64>,
    pub symptom: Option<String>,
}

/// `repeatReportOf`: the earlier attempts and symptom a ticket's text carries, or `None` when it names neither.
pub fn repeat_report_of(text: &str) -> Option<RepeatReport> {
    use std::sync::LazyLock;
    static SYMPTOM: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?-u:\b)sym_[0-9a-f]{12}(?-u:\b)").expect("static pattern"));
    static SECTION_END: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\n#{1,3} ").expect("static pattern"));
    static ISSUE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?m)^- \[?#([0-9]+)(?-u:\b)").expect("static pattern"));
    let symptom = SYMPTOM.find(text).map(|found| found.as_str().to_string());
    let mut earlier_issues: Vec<i64> = Vec::new();
    if let Some(start) = text.find(BUG_REPORT_EARLIER_HEADING) {
        let rest = &text[start + BUG_REPORT_EARLIER_HEADING.len()..];
        let section = SECTION_END.find(rest).map_or(rest, |end| &rest[..end.start()]);
        for captures in ISSUE.captures_iter(section) {
            let Ok(number) = captures[1].parse::<i64>() else { continue };
            if number > 0 && !earlier_issues.contains(&number) {
                earlier_issues.push(number);
            }
        }
    }
    (!earlier_issues.is_empty() || symptom.is_some()).then_some(RepeatReport { earlier_issues, symptom })
}

/// `investigationMessage`: the conversation's and the ticket's account of an
/// investigation, over its view (`status`, `earlier`, `whyEarlierFixesDidNotHold`,
/// `evidence`, `missingAccess`).
pub fn investigation_message(investigation: &serde_json::Value) -> String {
    use serde_json::Value;
    let status = investigation.get("status").and_then(Value::as_str).unwrap_or("");
    let list = |key: &str| -> Vec<String> {
        investigation.get(key).and_then(Value::as_array).into_iter().flatten().map(|item| crate::js::to_string(Some(item)).unwrap_or_else(|| "null".into())).collect()
    };
    let mut lines = vec![format!("Investigation · {}", investigation_state_label(status).unwrap_or("undefined"))];
    let earlier = list("earlier");
    if !earlier.is_empty() {
        lines.push(format!("Earlier attempts: {}", earlier.join(", ")));
    }
    let why = investigation.get("whyEarlierFixesDidNotHold").and_then(Value::as_str).unwrap_or("");
    if !why.is_empty() {
        lines.push(format!("Why the earlier fixes didn't hold: {why}"));
    }
    let evidence = list("evidence");
    if !evidence.is_empty() {
        lines.push(format!("Evidence: {}", evidence.join("; ")));
    }
    if status == "blocked" {
        lines.push(format!("Missing access: {}", investigation.get("missingAccess").and_then(Value::as_str).unwrap_or("not named")));
        lines.push("Nothing is implemented until the investigation can look where the failure happens.".into());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_has_a_label() {
        for status in INVESTIGATION_STATUSES {
            assert!(investigation_state_label(status).is_some(), "{status}");
        }
        assert!(!investigation_is_open("recorded") && investigation_is_open("blocked"));
    }

    #[test]
    fn a_repeat_report_names_its_earlier_issues_and_symptom() {
        let text = "Broken\n\n### Earlier attempts\n- [#573](u) one\n  - [#600](pr)\n- #574 two\n- [#573](u) again\n## Next\n- #9\nkey sym_0123456789ab.";
        assert_eq!(repeat_report_of(text), Some(RepeatReport { earlier_issues: vec![573, 574], symptom: Some("sym_0123456789ab".into()) }));
        assert_eq!(repeat_report_of("nothing here sym_0123456789abc"), None);
        let blocked = serde_json::json!({ "status": "blocked", "earlier": ["#1"], "whyEarlierFixesDidNotHold": "", "evidence": [], "missingAccess": null });
        assert_eq!(
            investigation_message(&blocked),
            "Investigation · Needs you · Missing access to investigate\nEarlier attempts: #1\nMissing access: not named\nNothing is implemented until the investigation can look where the failure happens."
        );
    }
}
