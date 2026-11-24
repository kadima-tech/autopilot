//! The investigation on a repeat report: a ticket whose failure an earlier
//! ticket already claimed to fix starts with a run that looks where it
//! happens and writes why the earlier fixes didn't hold, before any code.
//!
//! The server owns the state's wording (`TaskInvestigation::label`) and the
//! rules; this module only reads it for the ticket's Now section.

use crate::design::{ProjectTask, TaskInvestigation};

/// The investigation a ticket carries; design tickets never do.
pub fn investigation_of(task: &ProjectTask) -> Option<&TaskInvestigation> {
    if task.kind == "design" {
        return None;
    }
    task.investigation.as_ref()
}

/// Whether the investigation waits on the user (it could not reach where the failure happens).
pub fn needs_you(task: &ProjectTask) -> bool {
    investigation_of(task).is_some_and(|i| i.status == "blocked")
}

/// What is happening now while the investigation has something to say.
pub fn now_line(task: &ProjectTask) -> Option<&'static str> {
    match investigation_of(task)?.status.as_str() {
        "investigating" => Some(
            "Investigating · Looking where the failure happens to find why the earlier fixes didn't hold. No code is changed until that is on the ticket.",
        ),
        "blocked" => Some(
            "The investigation stopped: it cannot reach where the failure happens. Nothing is implemented.",
        ),
        _ => None,
    }
}

/// What the user is asked to do when the investigation waits on them.
pub const BLOCKED_NEEDED: &str =
    "Supply the access named below, then start the ticket again. The investigation runs again before any fix.";

/// The investigation as the ticket shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvestigationPanel {
    pub heading: String,
    /// Waits on the user.
    pub needs_you: bool,
    /// Written: the engineering run starts from it.
    pub recorded: bool,
    /// "Earlier attempts: #573 …, #583 …".
    pub earlier: Option<String>,
    /// Why the earlier fixes didn't hold, or what it is still finding out.
    pub body: String,
    pub evidence: Vec<String>,
}

pub fn panel(task: &ProjectTask) -> Option<InvestigationPanel> {
    let investigation = investigation_of(task)?;
    let body = match investigation.status.as_str() {
        "recorded" => investigation.why_earlier_fixes_did_not_hold.clone(),
        "blocked" => format!(
            "It needs {}. Nothing is implemented until it can look.",
            investigation
                .missing_access
                .clone()
                .unwrap_or_else(|| "access it has not named".to_owned())
        ),
        _ => "This report repeats a failure an earlier ticket claimed to fix. The first run investigates where it happens and writes why the earlier fixes didn't hold; the engineering run starts from that.".to_owned(),
    };
    Some(InvestigationPanel {
        heading: investigation.label.clone(),
        needs_you: investigation.status == "blocked",
        recorded: investigation.status == "recorded",
        earlier: (!investigation.earlier.is_empty())
            .then(|| format!("Earlier attempts: {}", investigation.earlier.join(", "))),
        body,
        evidence: investigation.evidence.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(status: &str) -> ProjectTask {
        ProjectTask {
            kind: "feature".into(),
            investigation: Some(TaskInvestigation {
                status: status.into(),
                earlier: vec!["#573 Capture fails".into(), "#583".into()],
                why_earlier_fixes_did_not_hold:
                    "Both fixed the workbench; the caller had no workstream.".into(),
                evidence: vec!["select … returned no checkout".into()],
                missing_access: (status == "blocked").then(|| "the MacBook's logs".to_owned()),
                label: format!("label {status}"),
                open: status != "recorded",
            }),
            ..Default::default()
        }
    }

    #[test]
    fn a_recorded_investigation_shows_why_the_earlier_fixes_did_not_hold() {
        let shown = panel(&task("recorded")).unwrap();
        assert!(shown.recorded && !shown.needs_you);
        assert_eq!(
            shown.body,
            "Both fixed the workbench; the caller had no workstream."
        );
        assert_eq!(
            shown.earlier.as_deref(),
            Some("Earlier attempts: #573 Capture fails, #583")
        );
        assert_eq!(
            shown.evidence,
            vec!["select … returned no checkout".to_owned()]
        );
        assert_eq!(now_line(&task("recorded")), None);
    }

    #[test]
    fn a_blocked_investigation_needs_the_user_and_names_the_access() {
        let t = task("blocked");
        assert!(needs_you(&t));
        assert!(panel(&t).unwrap().body.contains("the MacBook's logs"));
        assert!(now_line(&t)
            .unwrap()
            .starts_with("The investigation stopped"));
    }

    #[test]
    fn design_tickets_and_plain_tickets_have_none() {
        let mut t = task("investigating");
        assert!(now_line(&t).unwrap().starts_with("Investigating"));
        t.kind = "design".into();
        assert!(panel(&t).is_none());
        assert!(panel(&ProjectTask::default()).is_none());
    }
}
