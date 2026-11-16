//! A PM status report (`pm.report`), the port of
//! `packages/contracts/src/pm-reports.ts` the native client renders.
//!
//! The server writes every sentence of a report; this module only reads the
//! payload leniently and lays out the lines the card shows, so the card and
//! the contract's plain-text form say the same thing.

use crate::de::text_at;
use crate::images::image_outputs;
use crate::visual_evidence::{RunVisuals, VisualEvidenceView};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PmReportView {
    pub title: String,
    pub happened: String,
    pub means: String,
    /// "Your action: …"; empty for an informational report.
    pub user_action: String,
    /// "I can: …", or empty when the PM only reports.
    pub pm_handles: String,
    /// "Only you can: …", or empty when nothing is escalated.
    pub escalated: String,
    pub workstream_title: String,
    pub decision_required: bool,
    pub terse: bool,
    /// A completed run's screenshots and visual-evidence decision.
    pub visuals: RunVisuals,
}

impl PmReportView {
    /// The pill status for the report's disposition.
    pub fn pill_status(&self) -> &'static str {
        if self.decision_required {
            "needs_action"
        } else {
            "done"
        }
    }

    pub fn pill_label(&self) -> &'static str {
        if self.decision_required {
            "Needs your decision"
        } else {
            "For your information"
        }
    }

    /// One line for a terse report, matching `pmReportText`.
    pub fn line(&self) -> String {
        format!("{}: {}", self.title, self.happened)
    }
}

fn labels(report: &Value, key: &str, skip: &[&str]) -> Vec<String> {
    report[key]
        .as_array()
        .map(|steps| {
            steps
                .iter()
                .filter(|step| !skip.contains(&text_at(step, "operation").as_str()))
                .map(|step| text_at(step, "label"))
                .filter(|label| !label.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn sentence(prefix: &str, items: Vec<String>) -> String {
    if items.is_empty() {
        String::new()
    } else {
        format!("{prefix}: {}.", items.join("; "))
    }
}

/// Read a report from a `pm.report` widget's data (`{ report }`) or the raw payload.
pub fn pm_report(data: &Value) -> PmReportView {
    let report = if data.get("report").is_some() {
        &data["report"]
    } else {
        data
    };
    PmReportView {
        title: text_at(report, "title"),
        happened: text_at(report, "happened"),
        means: text_at(report, "means"),
        user_action: match text_at(report, "userAction") {
            action if action.is_empty() => action,
            action => format!("Your action: {action}"),
        },
        pm_handles: sentence("I can", labels(report, "pmHandles", &["report"])),
        escalated: sentence("Only you can", labels(report, "escalated", &[])),
        workstream_title: text_at(report, "workstreamTitle"),
        decision_required: text_at(report, "disposition") == "decision_required",
        terse: report.get("terse") == Some(&Value::Bool(true)),
        visuals: RunVisuals {
            images: image_outputs(report.get("images")),
            evidence: VisualEvidenceView::from_value(report.get("visualEvidence")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_decision_report_lists_what_the_pm_and_the_user_can_do() {
        let view = pm_report(&json!({ "report": {
            "title": "Needs your decision · Failed",
            "disposition": "decision_required",
            "happened": "“Checkout” failed: boom.",
            "means": "The work stopped before it finished. Nothing was merged.",
            "userAction": "Retry the run, or ask me to file the failure as a follow-up.",
            "pmHandles": [
                { "operation": "report", "label": "Keep this thread up to date" },
                { "operation": "file_note", "label": "File the outcome as a follow-up note" }
            ],
            "escalated": [{ "operation": "retry_run", "label": "Retry the run" }],
            "terse": false
        }}));
        assert!(view.decision_required);
        assert_eq!(view.pill_status(), "needs_action");
        assert_eq!(
            view.pm_handles,
            "I can: File the outcome as a follow-up note."
        );
        assert_eq!(view.escalated, "Only you can: Retry the run.");
        assert_eq!(
            view.user_action,
            "Your action: Retry the run, or ask me to file the failure as a follow-up."
        );
    }

    #[test]
    fn an_informational_terse_report_is_one_line() {
        let view = pm_report(&json!({
            "title": "For your information · Completed",
            "disposition": "informational",
            "happened": "“Docs” finished with no changes.",
            "pmHandles": [{ "operation": "report", "label": "Keep this thread up to date" }],
            "escalated": [],
            "terse": true
        }));
        assert!(!view.decision_required);
        assert!(view.terse);
        assert_eq!(view.pm_handles, "");
        assert_eq!(
            view.line(),
            "For your information · Completed: “Docs” finished with no changes."
        );
    }

    #[test]
    fn a_completion_report_carries_its_screenshots_and_evidence() {
        let view = pm_report(&json!({ "report": {
            "title": "For your information · Completed",
            "disposition": "informational",
            "happened": "“Checkout” finished: 1 file changed, 1 screenshot.",
            "images": [{ "id": "att_1", "name": "after.png", "mimeType": "image/png", "size": 9, "caption": "After" }],
            "visualEvidence": { "status": "attached", "visual": true, "text": "Visual change: 1 screenshot of the result attached." }
        }}));
        assert_eq!(view.visuals.images.len(), 1);
        assert_eq!(view.visuals.images[0].caption, "After");
        assert_eq!(
            view.visuals.evidence.unwrap().text,
            "Visual change: 1 screenshot of the result attached."
        );
    }

    #[test]
    fn a_partial_payload_still_reads() {
        let view = pm_report(&json!({}));
        assert_eq!(view, PmReportView::default());
    }
}
