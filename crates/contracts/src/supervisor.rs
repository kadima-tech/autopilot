//! The operator's portfolio (`supervisor.ts`). It consolidates PM reports and
//! routes instructions; it grants no runtime or PM access.

use crate::pm_reports::PmReport;
use crate::schema::Issue;
use crate::{contract, view};

pub const SUPERVISOR_ID: &str = "head-of-product";
pub const SUPERVISOR_LIMITS: &str = "I consolidate PM reports and route your instructions to a named project manager. I do not do engineering, approve requests, merge, deploy or change project autonomy. A queued instruction is not a completed outcome.";

fn reply_needs_project(value: &serde_json::Value) -> Vec<Issue> {
    let source = value.get("sourceSeq").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
    let project = value.get("projectId").and_then(serde_json::Value::as_str).is_some_and(|id| !id.is_empty());
    if source != 0.0 && !project {
        vec![Issue::custom(Vec::new(), "An escalation reply needs its originating project")]
    } else {
        Vec::new()
    }
}

#[contract(refine = reply_needs_project)]
pub struct SupervisorMessage {
    #[contract(trim, min = 1, max = 20000)]
    pub text: String,
    #[contract(min = 1, max = 200)]
    pub request_key: String,
    #[contract(id)]
    pub project_id: Option<String>,
    #[contract(positive)]
    pub source_seq: Option<i64>,
}

#[contract]
pub enum ProjectCondition {
    Healthy,
    AtRisk,
    Blocked,
    NeedsDecision,
    Unknown,
}

#[view]
pub struct SupervisorReport {
    pub seq: i64,
    pub conversation_id: String,
    pub report: PmReport,
    /// Derived from current work/attention, not the report's disposition.
    pub unresolved: bool,
}

#[contract]
pub enum SupervisorCoverage {
    Current,
    Older,
    Missing,
    Partial,
}

/// One of a project's major initiatives as the Head of Product tracks it: the
/// outcome and where it stands, one level above the PM's view. Items, phases
/// and evidence stay with the project's PM.
#[view]
pub struct SupervisorInitiative {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub owner: String,
    pub status: String,
    pub status_label: String,
    pub tone: String,
    /// One line on what is still open.
    pub headline: String,
    pub updated_at: String,
}

/// How long an initiative's summary is in the portfolio; the PM holds the whole text.
pub const SUPERVISOR_INITIATIVE_SUMMARY_MAX: usize = 280;

#[view]
pub struct SupervisorProject {
    pub id: String,
    pub name: String,
    pub stage: String,
    pub conversation_id: Option<String>,
    pub conditions: Vec<ProjectCondition>,
    pub reports: Vec<SupervisorReport>,
    pub active_work: i64,
    pub source_at: Option<String>,
    pub coverage: SupervisorCoverage,
    /// Open major initiatives, most recently changed first.
    pub initiatives: Vec<SupervisorInitiative>,
    /// How many initiatives were signed off; they are not listed.
    pub initiatives_signed_off: i64,
}

#[contract]
pub enum SupervisorDelegationState {
    Queued,
    Acknowledged,
    Responded,
    Failed,
    Cancelled,
}

#[view]
pub struct SupervisorDelegation {
    pub seq: i64,
    pub project_id: String,
    pub project_name: String,
    pub conversation_id: String,
    pub turn_id: String,
    pub text: String,
    pub source_seq: Option<i64>,
    pub created_at: String,
    pub state: SupervisorDelegationState,
    pub response: Option<String>,
}

#[view]
pub struct SupervisorOverview {
    pub read_at: String,
    pub limits: String,
    pub projects: Vec<SupervisorProject>,
    pub attention_count: i64,
    pub delegations: Vec<SupervisorDelegation>,
}

/// Health and lifecycle stage are separate; decision and blocked may coexist.
pub fn project_conditions(
    reports: &[SupervisorReport],
    blocked: bool,
    failed: bool,
    needs_decision: bool,
    coverage_known: Option<bool>,
) -> Vec<ProjectCondition> {
    let mut conditions = Vec::new();
    if blocked {
        conditions.push(ProjectCondition::Blocked);
    }
    if needs_decision {
        conditions.push(ProjectCondition::NeedsDecision);
    }
    if failed {
        conditions.push(ProjectCondition::AtRisk);
    }
    if conditions.is_empty() {
        conditions.push(if !reports.is_empty() && coverage_known != Some(false) {
            ProjectCondition::Healthy
        } else {
            ProjectCondition::Unknown
        });
    }
    conditions
}

pub fn supervisor_status_text(overview: &SupervisorOverview) -> String {
    if overview.projects.is_empty() {
        return "No projects are visible in this control plane yet. Create a project to begin.".to_string();
    }
    let lines: Vec<String> = overview
        .projects
        .iter()
        .map(|project| {
            let reports = project
                .reports
                .iter()
                .map(|report| format!("  PM: {} (source {})", report.report.text, report.report.occurred_at))
                .collect::<Vec<_>>()
                .join("\n");
            let conditions = project.conditions.iter().map(|condition| condition.as_str()).collect::<Vec<_>>().join(", ").replace('_', " ");
            let initiatives: String = project
                .initiatives
                .iter()
                .map(|initiative| {
                    let headline = if initiative.headline.is_empty() { String::new() } else { format!(" ({})", initiative.headline) };
                    format!("\n  Initiative: {} — {}{headline}", initiative.title, initiative.status_label)
                })
                .collect();
            format!(
                "{} — {conditions} · stage {} · {} active · {} source coverage\n{}{initiatives}",
                project.name,
                project.stage,
                project.active_work,
                project.coverage.as_str(),
                if reports.is_empty() { "  No PM report yet; health is unknown.".to_string() } else { reports }
            )
        })
        .collect();
    format!(
        "{} project(s) need attention. Read at {}. These are the latest source reports, not a claim of real-time health.\n\n{}\n\n{SUPERVISOR_LIMITS}\nChoose a project destination to delegate a task or reply to a PM escalation. Portfolio messages request a consolidated report; they do not broadcast instructions.",
        overview.attention_count,
        overview.read_at,
        lines.join("\n\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_portfolio_report_names_each_projects_major_initiatives() {
        let project: SupervisorProject = serde_json::from_value(serde_json::json!({
            "id": "one", "name": "One", "stage": "active", "conversationId": null, "conditions": ["unknown"], "reports": [],
            "activeWork": 0, "sourceAt": null, "coverage": "missing", "initiativesSignedOff": 1,
            "initiatives": [{ "id": "init_1", "title": "Self-serve checkout", "summary": "", "owner": "", "status": "needs_check",
                "statusLabel": "Needs a check", "tone": "attention", "headline": "Waiting on the staging check", "updatedAt": "now" }],
        }))
        .unwrap();
        let overview = SupervisorOverview { read_at: "now".into(), limits: SUPERVISOR_LIMITS.into(), projects: vec![project], attention_count: 0, delegations: vec![] };
        assert!(supervisor_status_text(&overview).contains("Initiative: Self-serve checkout — Needs a check (Waiting on the staging check)"));
    }

    #[test]
    fn conditions_overlap_and_absent_coverage_never_implies_health() {
        use ProjectCondition as C;
        assert_eq!(project_conditions(&[], false, false, false, None), vec![C::Unknown]);
        assert_eq!(project_conditions(&[], true, true, true, None), vec![C::Blocked, C::NeedsDecision, C::AtRisk]);
    }

    #[test]
    fn an_escalation_reply_names_its_originating_project() {
        use serde_json::json;
        assert!(crate::parse::<SupervisorMessage>(&json!({ "text": "Proceed", "requestKey": "one", "sourceSeq": 7 })).is_err());
        assert!(crate::parse::<SupervisorMessage>(&json!({ "text": "Proceed", "requestKey": "one", "sourceSeq": 7, "projectId": "project-one" })).is_ok());
        assert!(crate::parse::<SupervisorMessage>(&json!({ "text": " ", "requestKey": "one" })).is_err());
    }

    #[test]
    fn an_empty_portfolio_and_missing_reports_are_honest_about_coverage() {
        let mut overview = SupervisorOverview { read_at: "now".into(), limits: SUPERVISOR_LIMITS.into(), projects: vec![], attention_count: 0, delegations: vec![] };
        assert!(supervisor_status_text(&overview).contains("No projects"));
        assert!(SUPERVISOR_LIMITS.contains("queued instruction is not a completed outcome"));
        overview.projects.push(
            serde_json::from_value(serde_json::json!({
                "id": "one", "name": "One", "stage": "active", "conversationId": null, "conditions": ["unknown"], "reports": [],
                "activeWork": 1, "sourceAt": null, "coverage": "missing", "initiatives": [], "initiativesSignedOff": 0,
            }))
            .unwrap(),
        );
        assert!(supervisor_status_text(&overview).contains("health is unknown"));
    }
}
