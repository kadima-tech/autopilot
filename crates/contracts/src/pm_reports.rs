use serde_json::{Map, Value};

use crate::attachments::{parse_image_outputs, ImageOutput};
use crate::questions::AGENT_QUESTION_ACTION;
use crate::visual_evidence::{parse_visual_evidence, VisualEvidence};
use crate::{constants, contract};

#[contract]
pub enum PmReportKind {
    Completed,
    Failed,
    Blocked,
    NeedsDecision,
    Cancelled,
    /// How work that goes on is going.
    Update,
}

impl PmReportKind {
    fn label(self) -> &'static str {
        match self {
            PmReportKind::Completed => "Completed",
            PmReportKind::Failed => "Failed",
            PmReportKind::Blocked => "Blocked",
            PmReportKind::NeedsDecision => "Needs a decision",
            PmReportKind::Cancelled => "Cancelled",
            PmReportKind::Update => "Update",
        }
    }
}

#[contract]
pub enum PmReportDisposition {
    Informational,
    DecisionRequired,
}

impl PmReportDisposition {
    fn label(self) -> &'static str {
        match self {
            PmReportDisposition::Informational => "For your information",
            PmReportDisposition::DecisionRequired => "Needs your decision",
        }
    }
}

#[contract]
pub enum PmOperation {
    Report,
    FileNote,
    UpdatePlan,
    ProposeFollowUp,
    ReviewChange,
    Merge,
    Deploy,
    ApproveRequest,
    AnswerQuestion,
    ApproveDesign,
    RetryRun,
    StartWork,
    PublishChange,
    ChangeProjectState,
}

pub const PM_HANDLED_OPERATIONS: &[PmOperation] =
    &[PmOperation::Report, PmOperation::FileNote, PmOperation::UpdatePlan, PmOperation::ProposeFollowUp];

/// What the project manager may also do where the project lets it start workers without asking.
pub const PM_DELEGATED_OPERATIONS: &[PmOperation] = &[PmOperation::RetryRun, PmOperation::StartWork];

impl PmOperation {
    pub fn label(self) -> &'static str {
        match self {
            PmOperation::Report => "Keep this thread up to date",
            PmOperation::FileNote => "File the outcome as a follow-up note",
            PmOperation::UpdatePlan => "Update the project plan",
            PmOperation::ProposeFollowUp => "Propose a follow-up ticket for approval",
            PmOperation::ReviewChange => "Review the change",
            PmOperation::Merge => "Merge the change",
            PmOperation::Deploy => "Deploy",
            PmOperation::ApproveRequest => "Approve or deny the request",
            PmOperation::AnswerQuestion => "Answer the question",
            PmOperation::ApproveDesign => "Approve the design",
            PmOperation::RetryRun => "Retry the run",
            PmOperation::StartWork => "Start new work",
            PmOperation::PublishChange => "Open the review request",
            PmOperation::ChangeProjectState => "Change the project's state",
        }
    }
}

pub fn pm_report_rules() -> &'static str {
    constants::text("PM_REPORT_RULES")
}

pub fn pm_may_handle(operation: PmOperation, acts: bool) -> bool {
    PM_HANDLED_OPERATIONS.contains(&operation) || acts && PM_DELEGATED_OPERATIONS.contains(&operation)
}

/// Splits what can follow a report between the project manager and the user. `acts` is a project that lets its manager
/// start workers without asking.
pub fn apply_escalation_boundary(operations: &[PmOperation], acts: bool) -> (Vec<PmOperation>, Vec<PmOperation>) {
    let mut unique: Vec<PmOperation> = Vec::new();
    for operation in operations {
        if !unique.contains(operation) {
            unique.push(*operation);
        }
    }
    let handles = unique.iter().copied().filter(|operation| pm_may_handle(*operation, acts)).collect();
    let escalated = unique.iter().copied().filter(|operation| !pm_may_handle(*operation, acts)).collect();
    (handles, escalated)
}

#[contract]
pub struct PmReportStep {
    pub operation: PmOperation,
    pub label: String,
}

#[contract]
pub struct PmReport {
    #[contract(id)]
    pub dedupe_key: String,
    pub kind: PmReportKind,
    pub disposition: PmReportDisposition,
    /// A short report for work with nothing to review.
    #[contract(default)]
    pub terse: bool,
    pub title: String,
    pub happened: String,
    pub means: String,
    /// What the user must do; null for an informational report.
    #[contract(nullable, default)]
    pub user_action: Option<String>,
    #[contract(default)]
    pub pm_handles: Vec<PmReportStep>,
    #[contract(default)]
    pub escalated: Vec<PmReportStep>,
    /// Empty when the work ended before a workstream was made for it.
    pub workstream_id: String,
    pub workstream_title: String,
    #[contract(nullable, default)]
    pub project_task_id: Option<String>,
    #[contract(nullable, default)]
    pub run_id: Option<String>,
    /// The workstream attention item that notifies about the same event.
    #[contract(nullable, default)]
    pub attention_key: Option<String>,
    pub source_seq: f64,
    pub occurred_at: String,
    #[contract(default)]
    pub images: Vec<ImageOutput>,
    #[contract(nullable, default)]
    pub visual_evidence: Option<VisualEvidence>,
    /// The whole report as plain text.
    pub text: String,
}

pub const PM_REPORT_EVENT: &str = "pm.report";

/// Delegated work that ended before a run was made for it. No event of that name is stored; its report is the record.
pub const WORK_NOT_STARTED: &str = "work.not_started";

/// How the review of delegated work ended. The payload is that of the reviewed run's `run.completed`, with the review's
/// words as `review` and its number as `round`. No events of these names are stored either.
pub const REVIEW_APPROVED: &str = "review.approved";
pub const REVIEW_OUT_OF_ROUNDS: &str = "review.out_of_rounds";
pub const REVIEW_NEEDS_PERSON: &str = "review.needs_person";

/// What a worker, or the user for it, tells the project manager while the work goes on. No event of that name is stored either.
pub const WORK_UPDATE: &str = "work.update";

/// A project manager whose turns for reports keep failing. No event of that name is stored either.
pub const PM_NOT_WOKEN: &str = "pm.not_woken";

pub const PM_REPORTABLE_EVENT_TYPES: &[&str] = &[
    "run.completed",
    "run.failed",
    "run.stalled",
    "run.paused",
    "run.cancelled",
    REVIEW_APPROVED,
    REVIEW_OUT_OF_ROUNDS,
    REVIEW_NEEDS_PERSON,
    WORK_NOT_STARTED,
    PM_NOT_WOKEN,
    WORK_UPDATE,
    "change.failed",
    "approval.requested",
];

#[derive(Debug, Clone, PartialEq)]
pub struct PmReportSource {
    pub seq: f64,
    pub kind: String,
    pub payload: Map<String, Value>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PmReportSubject {
    pub workstream_id: String,
    pub workstream_title: String,
    pub project_task_id: Option<String>,
    pub changed_files: Option<f64>,
    /// The project lets its manager start workers without asking.
    pub pm_acts: bool,
}

fn text(payload: &Map<String, Value>, key: &str) -> String {
    payload.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn first_line(payload: &Map<String, Value>, key: &str) -> String {
    let max = 240;
    let value = text(payload, key);
    let line = value
        .split('\n')
        .map(|part| crate::js::trim(part.strip_suffix('\r').unwrap_or(part)))
        .find(|part| !part.is_empty())
        .unwrap_or_default();
    if crate::js::length(line) > max {
        format!("{}…", crate::js::slice(line, 0, max - 1).trim_end_matches(crate::js::is_whitespace))
    } else {
        line.to_string()
    }
}

fn count(value: f64, noun: &str) -> String {
    format!("{} {noun}{}", crate::js::number(value), if value == 1.0 { "" } else { "s" })
}

pub fn pm_report_dedupe_key(kind: &str, payload: &Map<String, Value>) -> Option<String> {
    let run_id = text(payload, "runId");
    let keyed = |prefix: &str, id: String| (!id.is_empty()).then(|| format!("{prefix}{id}"));
    match kind {
        "run.completed" | "run.failed" | "run.stalled" | "run.paused" | "run.cancelled" => keyed("run:", run_id),
        REVIEW_APPROVED | REVIEW_OUT_OF_ROUNDS | REVIEW_NEEDS_PERSON => keyed("review:", run_id),
        WORK_NOT_STARTED => keyed("delegation:", text(payload, "delegationId")),
        WORK_UPDATE => keyed("update:", text(payload, "updateId")),
        PM_NOT_WOKEN => keyed("wake:", text(payload, "wakeId")),
        "change.failed" => keyed("change-failed:", run_id),
        "approval.requested" => keyed("approval:", text(payload, "approvalId")),
        _ => None,
    }
}

struct Draft {
    kind: PmReportKind,
    images: Vec<ImageOutput>,
    visual_evidence: Option<VisualEvidence>,
    terse: bool,
    happened: String,
    means: String,
    user_action: Option<String>,
    operations: Vec<PmOperation>,
    attention_key: Option<String>,
}

impl Draft {
    fn new(kind: PmReportKind, happened: String, means: &str, user_action: Option<&str>, operations: &[PmOperation]) -> Self {
        Draft {
            kind,
            images: Vec::new(),
            visual_evidence: None,
            terse: false,
            happened,
            means: means.to_string(),
            user_action: user_action.map(str::to_string),
            operations: operations.to_vec(),
            attention_key: None,
        }
    }
}

/// "3 files changed (+40 −2), 1 screenshot", or nothing when the run changed nothing.
fn changed(p: &Map<String, Value>, files: f64, images: f64) -> String {
    let number = |key: &str| p.get("diffstat").and_then(|stat| stat.get(key)).and_then(Value::as_f64);
    let lines = match (number("additions"), number("deletions")) {
        (Some(additions), Some(deletions)) => format!(" (+{} −{})", crate::js::number(additions), crate::js::number(deletions)),
        _ => String::new(),
    };
    [if files > 0.0 { format!("{} changed{lines}", count(files, "file")) } else { String::new() }, if images > 0.0 { count(images, "screenshot") } else { String::new() }]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn changed_files(p: &Map<String, Value>, subject: &PmReportSubject) -> f64 {
    p.get("diffstat").and_then(|stat| stat.get("files")).and_then(Value::as_f64).unwrap_or(subject.changed_files.unwrap_or(0.0))
}

fn draft_for(source: &PmReportSource, subject: &PmReportSubject) -> Option<Draft> {
    use PmOperation as Op;
    let p = &source.payload;
    let name = format!("“{}”", subject.workstream_title);
    let run_id = text(p, "runId");
    let run_attention = (!run_id.is_empty()).then(|| format!("run-failed:{run_id}"));
    match source.kind.as_str() {
        "run.completed" => {
            let files = changed_files(p, subject);
            let shots = parse_image_outputs(p.get("images").unwrap_or(&Value::Null));
            let images = shots.len() as f64;
            let visual_evidence = parse_visual_evidence(p.get("visualEvidence").unwrap_or(&Value::Null));
            if files == 0.0 && images == 0.0 {
                let summary = first_line(p, "summary");
                let mut draft = Draft::new(
                    PmReportKind::Completed,
                    format!("{name} finished with no changes.{}", if summary.is_empty() { String::new() } else { format!(" {summary}") }),
                    "Nothing to review.",
                    None,
                    &[Op::Report],
                );
                draft.terse = true;
                return Some(draft);
            }
            let changed = changed(p, files, images);
            let summary = first_line(p, "summary");
            let mut draft = Draft::new(
                PmReportKind::Completed,
                format!("{name} finished: {changed}.{}", if summary.is_empty() { String::new() } else { format!(" {summary}") }),
                "The change is ready for review. Nothing is merged or deployed until you do it.",
                None,
                &[Op::Report, Op::UpdatePlan, Op::ReviewChange, Op::Merge],
            );
            draft.images = shots;
            draft.visual_evidence = visual_evidence;
            Some(draft)
        }
        "run.failed" => {
            let error = first_line(p, "error");
            let mut draft = Draft::new(
                PmReportKind::Failed,
                format!("{name} failed: {}.", if error.is_empty() { "the run did not complete" } else { &error }),
                "The work stopped before it finished. Nothing was merged.",
                Some("Retry the run, or ask me to file the failure as a follow-up."),
                &[Op::Report, Op::FileNote, Op::ProposeFollowUp, Op::RetryRun],
            );
            draft.attention_key = run_attention;
            Some(draft)
        }
        "run.stalled" => {
            let reason = first_line(p, "reason");
            let mut draft = Draft::new(
                PmReportKind::Blocked,
                format!("{name} is blocked: {}.", if reason.is_empty() { "the worker stopped responding" } else { &reason }),
                "The run cannot resume on its own.",
                Some("Retry the run once a runtime is available."),
                &[Op::Report, Op::FileNote, Op::RetryRun],
            );
            draft.attention_key = run_attention;
            Some(draft)
        }
        "run.paused" => {
            let reason = first_line(p, "reason");
            let mut draft = Draft::new(
                PmReportKind::Blocked,
                format!("{name} stopped before it finished: {}.", if reason.is_empty() { "the account reached its usage limit" } else { reason.trim_end_matches('.') }),
                "No one is working on it now.",
                Some("Resume the run, or run it with another account."),
                &[Op::Report, Op::FileNote, Op::RetryRun],
            );
            draft.attention_key = run_attention;
            Some(draft)
        }
        "run.cancelled" => {
            let reason = first_line(p, "reason");
            Some(Draft::new(
                PmReportKind::Cancelled,
                format!("{name} was stopped: {}.", if reason.is_empty() { "cancelled" } else { reason.trim_end_matches('.') }),
                "No one is working on it now.",
                None,
                &[Op::Report, Op::UpdatePlan, Op::StartWork],
            ))
        }
        REVIEW_APPROVED | REVIEW_OUT_OF_ROUNDS | REVIEW_NEEDS_PERSON => {
            let shots = parse_image_outputs(p.get("images").unwrap_or(&Value::Null));
            let changed = changed(p, changed_files(p, subject), shots.len() as f64);
            let changed = if changed.is_empty() { String::new() } else { format!(": {changed}") };
            let review = first_line(p, "review");
            let review = if review.is_empty() { String::new() } else { format!(" {review}") };
            let rounds = count(p.get("round").and_then(Value::as_f64).unwrap_or(1.0), "round");
            let after = if p.get("round").and_then(Value::as_f64).unwrap_or(1.0) > 1.0 { format!(" after {rounds} of review") } else { String::new() };
            let by_person = p.get("byPerson").and_then(Value::as_bool) == Some(true);
            let mut draft = match source.kind.as_str() {
                REVIEW_APPROVED if by_person => Draft::new(
                    PmReportKind::Completed,
                    format!("{name} is approved by a person{changed}.{review}"),
                    "A person read the change and approved it. Nothing is merged until they do it.",
                    None,
                    &[Op::Report, Op::UpdatePlan, Op::Merge],
                ),
                REVIEW_APPROVED => Draft::new(
                    PmReportKind::Completed,
                    format!("{name} is approved after {rounds} of review{changed}.{review}"),
                    "The review agent approved the change. Nothing is merged until you do it.",
                    None,
                    &[Op::Report, Op::UpdatePlan, Op::Merge],
                ),
                REVIEW_OUT_OF_ROUNDS => Draft::new(
                    PmReportKind::Blocked,
                    format!("{name} is not approved after {rounds} of review{changed}.{review}"),
                    "The review agent still asks for changes, and the engineer is not sent back again.",
                    Some("Read the last review, then merge the change, send the worker a message or drop the work."),
                    &[Op::Report, Op::UpdatePlan, Op::ReviewChange, Op::Merge],
                ),
                _ => Draft::new(
                    PmReportKind::NeedsDecision,
                    format!("{name} needs your review{after}{changed}.{review}"),
                    "The decision on this change is yours, not the review agent's. Nothing is merged until you do it.",
                    Some("Review the change, then merge it or send the worker a message."),
                    &[Op::Report, Op::UpdatePlan, Op::ReviewChange, Op::Merge],
                ),
            };
            draft.images = shots;
            draft.visual_evidence = parse_visual_evidence(p.get("visualEvidence").unwrap_or(&Value::Null));
            Some(draft)
        }
        WORK_NOT_STARTED => {
            let reason = first_line(p, "reason");
            Some(Draft::new(
                PmReportKind::Blocked,
                format!("{name} is not being worked on: {}.", if reason.is_empty() { "the work could not start" } else { reason.trim_end_matches('.') }),
                "No worker is running for it.",
                Some("Settle what is missing, then start it again."),
                &[Op::Report, Op::UpdatePlan, Op::StartWork],
            ))
        }
        WORK_UPDATE => Some(Draft::new(
            PmReportKind::Update,
            format!("{name}: {}", text(p, "text")),
            "The work has not ended with this.",
            None,
            &[Op::Report, Op::UpdatePlan],
        )),
        PM_NOT_WOKEN => {
            let reason = first_line(p, "reason");
            Some(Draft::new(
                PmReportKind::Blocked,
                format!("I could not take in what came back from delegated work: {}.", if reason.is_empty() { "my turns fail" } else { reason.trim_end_matches('.') }),
                "The work itself is not affected. I keep trying, at most an hour apart.",
                Some("Check this project's planning agent and its account, or send me a message."),
                &[Op::Report],
            ))
        }
        "change.failed" => {
            let error = first_line(p, "error");
            Some(Draft::new(
                PmReportKind::Failed,
                format!(
                    "{name} finished, but its review request could not be opened: {}.",
                    if error.is_empty() { "unknown error" } else { &error }
                ),
                "The work exists on its branch but has no review request yet.",
                Some("Open the review request yourself, or retry the run."),
                &[Op::Report, Op::PublishChange, Op::RetryRun],
            ))
        }
        "approval.requested" => {
            let approval_id = text(p, "approvalId");
            let detail = first_line(p, "detail");
            let title = first_line(p, "title");
            let (happened, waits, action, operation) = if text(p, "action") == AGENT_QUESTION_ACTION {
                (format!("{name} asks: {title}"), "The work waits for your answer.", "Answer the question.", Op::AnswerQuestion)
            } else {
                let asked = if title.is_empty() { "a gated action" } else { &title };
                (format!("{name} is waiting for approval: {asked}."), "The worker is paused until you decide.", "Approve or deny the request.", Op::ApproveRequest)
            };
            let means = [detail.as_str(), waits].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
            let mut draft = Draft::new(PmReportKind::NeedsDecision, happened, &means, Some(action), &[Op::Report, operation]);
            draft.attention_key = (!approval_id.is_empty()).then(|| format!("approval:{approval_id}"));
            Some(draft)
        }
        _ => None,
    }
}

fn step(operation: PmOperation) -> PmReportStep {
    PmReportStep { operation, label: operation.label().to_string() }
}

pub fn pm_report_title(kind: PmReportKind, disposition: PmReportDisposition) -> String {
    format!("{} · {}", disposition.label(), kind.label())
}

pub fn pm_report_text(report: &PmReport) -> String {
    if report.terse {
        return format!("{}: {}", report.title, report.happened);
    }
    let mut lines = vec![report.title.clone(), report.happened.clone(), report.means.clone()];
    if let Some(evidence) = &report.visual_evidence {
        lines.push(evidence.text.clone());
    }
    if let Some(action) = report.user_action.as_deref().filter(|action| !action.is_empty()) {
        lines.push(format!("Your action: {action}"));
    }
    let can: Vec<&str> =
        report.pm_handles.iter().filter(|item| item.operation != PmOperation::Report).map(|item| item.label.as_str()).collect();
    if !can.is_empty() {
        lines.push(format!("I can: {}.", can.join("; ")));
    }
    if !report.escalated.is_empty() {
        let only: Vec<&str> = report.escalated.iter().map(|item| item.label.as_str()).collect();
        lines.push(format!("Only you can: {}.", only.join("; ")));
    }
    lines.join("\n")
}

pub fn pm_report_for_event(source: &PmReportSource, subject: &PmReportSubject) -> Option<PmReport> {
    if !PM_REPORTABLE_EVENT_TYPES.contains(&source.kind.as_str()) {
        return None;
    }
    let dedupe_key = pm_report_dedupe_key(&source.kind, &source.payload)?;
    let draft = draft_for(source, subject)?;
    let acts = subject.pm_acts && matches!(source.kind.as_str(), "run.failed" | "run.stalled" | "run.cancelled" | WORK_NOT_STARTED);
    let (handles, escalated) = apply_escalation_boundary(&draft.operations, acts);
    let user_action = draft.user_action.filter(|_| !acts);
    let disposition =
        if user_action.is_some() { PmReportDisposition::DecisionRequired } else { PmReportDisposition::Informational };
    let run_id = text(&source.payload, "runId");
    let mut report = PmReport {
        dedupe_key,
        kind: draft.kind,
        disposition,
        terse: draft.terse,
        title: pm_report_title(draft.kind, disposition),
        happened: draft.happened,
        means: draft.means,
        user_action,
        pm_handles: handles.into_iter().map(step).collect(),
        escalated: escalated.into_iter().map(step).collect(),
        workstream_id: subject.workstream_id.clone(),
        workstream_title: subject.workstream_title.clone(),
        project_task_id: subject.project_task_id.clone(),
        run_id: (!run_id.is_empty()).then_some(run_id),
        attention_key: draft.attention_key,
        source_seq: source.seq,
        occurred_at: source.created_at.clone(),
        images: draft.images,
        visual_evidence: draft.visual_evidence,
        text: String::new(),
    };
    report.text = pm_report_text(&report);
    Some(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn source(kind: &str, payload: Value) -> PmReportSource {
        PmReportSource { seq: 7.0, kind: kind.into(), payload: payload.as_object().unwrap().clone(), created_at: "now".into() }
    }

    fn subject() -> PmReportSubject {
        PmReportSubject { workstream_id: "ws".into(), workstream_title: "Fix login".into(), ..Default::default() }
    }

    #[test]
    fn a_completed_run_with_nothing_is_terse() {
        let report = pm_report_for_event(&source("run.completed", json!({ "runId": "r1" })), &subject()).unwrap();
        assert!(report.terse);
        assert_eq!(report.text, "For your information · Completed: “Fix login” finished with no changes.");
    }

    #[test]
    fn a_failure_escalates_retries() {
        let report = pm_report_for_event(&source("run.failed", json!({ "runId": "r1", "error": "\n boom \nstack" })), &subject()).unwrap();
        assert_eq!(report.disposition, PmReportDisposition::DecisionRequired);
        assert_eq!(report.happened, "“Fix login” failed: boom.");
        assert_eq!(report.attention_key.as_deref(), Some("run-failed:r1"));
        assert!(report.text.ends_with("Only you can: Retry the run."));
        assert!(pm_report_for_event(&source("run.failed", json!({})), &subject()).is_none());
    }

    #[test]
    fn completed_runs_name_the_change() {
        let report = pm_report_for_event(
            &source("run.completed", json!({ "runId": "r1", "diffstat": { "files": 2, "additions": 10, "deletions": 1 }, "summary": "Done." })),
            &subject(),
        )
        .unwrap();
        assert_eq!(report.happened, "“Fix login” finished: 2 files changed (+10 −1). Done.");
        assert!(pm_report_rules().starts_with("Status reports:"));
    }

    fn ops(steps: &[PmReportStep]) -> Vec<PmOperation> {
        steps.iter().map(|step| step.operation).collect()
    }

    #[test]
    fn a_completed_run_with_changes_is_informational_and_leaves_merging_with_the_user() {
        let report = pm_report_for_event(
            &source(
                "run.completed",
                json!({ "runId": "r1", "summary": "Added the step.\nMore detail that stays out.", "diffstat": { "files": 3, "additions": 40, "deletions": 2 } }),
            ),
            &subject(),
        )
        .unwrap();
        assert_eq!(report.kind, PmReportKind::Completed);
        assert_eq!(report.disposition, PmReportDisposition::Informational);
        assert_eq!(report.user_action, None);
        assert!(!report.terse);
        assert_eq!(report.dedupe_key, "run:r1");
        assert!(report.happened.ends_with("finished: 3 files changed (+40 −2). Added the step."));
        assert!(!report.text.contains("More detail"));
        assert_eq!(ops(&report.escalated), vec![PmOperation::ReviewChange, PmOperation::Merge]);
        assert!(report.title.starts_with("For your information"));
        let terse = pm_report_for_event(&source("run.completed", json!({ "runId": "r2", "summary": "Looked around." })), &subject()).unwrap();
        assert_eq!(terse.text.lines().count(), 1);
        assert!(terse.text.ends_with("finished with no changes. Looked around."), "{}", terse.text);
        assert!(terse.escalated.is_empty());
        assert_eq!(ops(&terse.pm_handles), vec![PmOperation::Report]);
    }

    #[test]
    fn changed_files_from_the_run_make_a_completion_non_terse() {
        let subject = PmReportSubject { changed_files: Some(2.0), ..subject() };
        let report = pm_report_for_event(&source("run.completed", json!({ "runId": "r3" })), &subject).unwrap();
        assert!(!report.terse);
        assert!(report.happened.contains("2 files changed"));
    }

    #[test]
    fn failures_stalls_and_approvals_are_decisions_for_the_user() {
        let failed = pm_report_for_event(&source("run.failed", json!({ "runId": "r1", "error": "tests failed\nstack" })), &subject()).unwrap();
        assert_eq!(failed.kind, PmReportKind::Failed);
        assert!(failed.title.starts_with("Needs your decision"));
        assert!(failed.text.contains("Your action: "));
        let stalled = pm_report_for_event(&source("run.stalled", json!({ "runId": "r1", "reason": "lease expired" })), &subject()).unwrap();
        assert_eq!(stalled.kind, PmReportKind::Blocked);
        assert_eq!(stalled.disposition, PmReportDisposition::DecisionRequired);
        assert_eq!(stalled.dedupe_key, failed.dedupe_key, "one terminal outcome per run");
        let change = pm_report_for_event(&source("change.failed", json!({ "runId": "r1", "error": "no token" })), &subject()).unwrap();
        assert_eq!(change.kind, PmReportKind::Failed);
        assert_eq!(change.dedupe_key, "change-failed:r1");
        let approval = pm_report_for_event(
            &source("approval.requested", json!({ "approvalId": "a1", "runId": "r1", "action": "push", "title": "Push to main", "detail": "Force push" })),
            &subject(),
        )
        .unwrap();
        assert_eq!(approval.kind, PmReportKind::NeedsDecision);
        assert_eq!(approval.attention_key.as_deref(), Some("approval:a1"));
        assert_eq!(ops(&approval.escalated), vec![PmOperation::ApproveRequest]);
        let asked = json!({ "approvalId": "a2", "runId": "r1", "action": AGENT_QUESTION_ACTION, "title": "Test on what?", "detail": "It has no camera." });
        let question = pm_report_for_event(&source("approval.requested", asked), &subject()).unwrap();
        assert_eq!(question.happened, "“Fix login” asks: Test on what?");
        assert!(question.text.contains("It has no camera. The work waits for your answer.") && !question.text.contains("Approve"), "{}", question.text);
        assert_eq!(ops(&question.escalated), vec![PmOperation::AnswerQuestion]);
    }

    #[test]
    fn a_stop_is_information_and_a_pause_or_a_start_that_never_was_blocks() {
        let stopped = pm_report_for_event(&source("run.cancelled", json!({ "runId": "r1", "reason": "Stopped by the user." })), &subject()).unwrap();
        assert_eq!((stopped.kind, stopped.disposition), (PmReportKind::Cancelled, PmReportDisposition::Informational));
        assert_eq!(stopped.happened, "“Fix login” was stopped: Stopped by the user.");
        let paused = pm_report_for_event(&source("run.paused", json!({ "runId": "r1", "reason": "Usage limit reached" })), &subject()).unwrap();
        assert_eq!((paused.kind, paused.disposition), (PmReportKind::Blocked, PmReportDisposition::DecisionRequired));
        let unstarted = pm_report_for_event(&source(WORK_NOT_STARTED, json!({ "delegationId": "d1", "reason": "Which login?" })), &subject()).unwrap();
        assert_eq!((unstarted.kind, unstarted.run_id.as_deref()), (PmReportKind::Blocked, None));
        assert!(unstarted.happened.contains("Which login?"));
    }

    #[test]
    fn an_update_is_passed_on_in_full_and_asks_nothing() {
        let said = "Restarted the replica.\n\nIt lags 40 s behind, so I wait before I verify.";
        let update = pm_report_for_event(&source(WORK_UPDATE, json!({ "updateId": "u1", "runId": "r1", "text": said })), &subject()).unwrap();
        assert_eq!((update.kind, update.disposition), (PmReportKind::Update, PmReportDisposition::Informational));
        assert_eq!(update.happened, format!("“Fix login”: {said}"));
        assert_eq!((update.dedupe_key.as_str(), update.run_id.as_deref()), ("update:u1", Some("r1")));
    }

    #[test]
    fn events_that_are_not_reportable_or_lack_an_identity_give_no_report() {
        assert!(pm_report_for_event(&source("run.queued", json!({ "runId": "r1" })), &subject()).is_none());
        assert!(pm_report_for_event(&source("agent.message", json!({ "runId": "r1", "text": "hi" })), &subject()).is_none());
        assert_eq!(pm_report_dedupe_key("approval.requested", &Map::new()), None);
    }

    #[test]
    fn the_pm_only_reports_files_notes_updates_the_plan_and_proposes() {
        let mut handled = PM_HANDLED_OPERATIONS.iter().map(|op| op.label()).collect::<Vec<_>>();
        handled.sort_unstable();
        assert_eq!(handled.len(), 4);
        for op in [PmOperation::Merge, PmOperation::Deploy, PmOperation::ApproveDesign, PmOperation::ApproveRequest, PmOperation::AnswerQuestion, PmOperation::RetryRun, PmOperation::StartWork, PmOperation::ChangeProjectState] {
            assert!(!pm_may_handle(op, false), "{op:?}");
            assert_eq!(pm_may_handle(op, true), matches!(op, PmOperation::RetryRun | PmOperation::StartWork), "{op:?}");
        }
        use PmOperation::*;
        assert_eq!(apply_escalation_boundary(&[Report, Merge, FileNote, Merge, Deploy], false), (vec![Report, FileNote], vec![Merge, Deploy]));
        let events = [
            ("run.completed", json!({ "runId": "r", "diffstat": { "files": 1, "additions": 1, "deletions": 0 } })),
            ("run.completed", json!({ "runId": "r" })),
            ("run.failed", json!({ "runId": "r", "error": "x" })),
            ("run.stalled", json!({ "runId": "r" })),
            ("run.paused", json!({ "runId": "r" })),
            ("run.cancelled", json!({ "runId": "r" })),
            (REVIEW_APPROVED, json!({ "runId": "r", "round": 1 })),
            (REVIEW_OUT_OF_ROUNDS, json!({ "runId": "r", "round": 3 })),
            (REVIEW_NEEDS_PERSON, json!({ "runId": "r" })),
            (WORK_NOT_STARTED, json!({ "delegationId": "d" })),
            (PM_NOT_WOKEN, json!({ "wakeId": "w" })),
            (WORK_UPDATE, json!({ "updateId": "u", "text": "Half done." })),
            ("change.failed", json!({ "runId": "r", "error": "x" })),
            ("approval.requested", json!({ "approvalId": "a", "action": "x", "title": "x" })),
        ];
        for (kind, payload) in events {
            let report = pm_report_for_event(&source(kind, payload), &subject()).unwrap();
            assert!(report.pm_handles.iter().all(|step| pm_may_handle(step.operation, false)), "{kind}");
            assert!(report.escalated.iter().all(|step| !pm_may_handle(step.operation, false)), "{kind}");
            assert_eq!(report.disposition == PmReportDisposition::DecisionRequired, report.user_action.is_some(), "{kind}");
        }
    }

    #[test]
    fn a_manager_that_starts_workers_itself_does_not_ask_for_a_retry() {
        let subject = PmReportSubject { pm_acts: true, ..subject() };
        let failed = pm_report_for_event(&source("run.failed", json!({ "runId": "r", "error": "x" })), &subject).unwrap();
        assert_eq!((failed.disposition, failed.user_action.as_deref()), (PmReportDisposition::Informational, None));
        assert!(ops(&failed.pm_handles).contains(&PmOperation::RetryRun) && failed.escalated.is_empty(), "{}", failed.text);
        let paused = pm_report_for_event(&source("run.paused", json!({ "runId": "r" })), &subject).unwrap();
        assert_eq!(paused.disposition, PmReportDisposition::DecisionRequired, "an account's limit is the user's to lift");
        let done = json!({ "runId": "r", "diffstat": { "files": 1, "additions": 1, "deletions": 0 } });
        let done = pm_report_for_event(&source("run.completed", done), &subject).unwrap();
        assert!(ops(&done.escalated).contains(&PmOperation::Merge));
    }

    #[test]
    fn a_review_says_how_it_ended_and_leaves_merging_with_the_user() {
        let of = |kind: &str| {
            let payload = json!({ "runId": "r", "round": 2, "review": "The totals add up.\nMore.", "diffstat": { "files": 1, "additions": 4, "deletions": 1 } });
            pm_report_for_event(&source(kind, payload), &PmReportSubject { pm_acts: true, ..subject() }).unwrap()
        };
        let approved = of(REVIEW_APPROVED);
        assert_eq!(approved.happened, "“Fix login” is approved after 2 rounds of review: 1 file changed (+4 −1). The totals add up.");
        assert_eq!((approved.disposition, ops(&approved.escalated)), (PmReportDisposition::Informational, vec![PmOperation::Merge]));
        let by_person = json!({ "runId": "r", "round": 2, "review": "Reads well.", "byPerson": true });
        let by_person = pm_report_for_event(&source(REVIEW_APPROVED, by_person), &subject()).unwrap();
        assert!(by_person.happened.starts_with("“Fix login” is approved by a person"), "{}", by_person.happened);
        assert!(!by_person.text.contains("review agent"), "{}", by_person.text);
        for (kind, reported) in [(REVIEW_OUT_OF_ROUNDS, PmReportKind::Blocked), (REVIEW_NEEDS_PERSON, PmReportKind::NeedsDecision)] {
            let report = of(kind);
            assert_eq!((report.kind, report.disposition), (reported, PmReportDisposition::DecisionRequired), "{kind}");
            assert!(ops(&report.escalated).contains(&PmOperation::Merge), "{kind}");
            assert!(report.happened.contains("after 2 rounds of review"), "{}", report.happened);
        }
    }

    #[test]
    fn the_pm_prompt_states_the_report_contract() {
        use crate::prompt_parts::{compose_prompt, PromptContext, PromptPartId};
        assert!(compose_prompt(&[PromptPartId::RolePm], &PromptContext::default()).system.contains(pm_report_rules()));
        assert!(pm_report_rules().contains("never do it silently"));
    }

    #[test]
    fn a_visual_completion_carries_its_screenshots_or_says_they_are_missing() {
        use crate::visual_evidence::{visual_evidence_for, VisualEvidenceStatus};
        let shot = json!({ "id": "att_1", "name": "after.png", "mimeType": "image/png", "size": 10, "caption": "After" });
        let attached = visual_evidence_for(&["src/components/Checkout.tsx".into()], 1.0, None);
        let report = pm_report_for_event(
            &source(
                "run.completed",
                json!({ "runId": "r9", "diffstat": { "files": 1, "additions": 4, "deletions": 1 }, "images": [shot, shot, { "id": "" }], "visualEvidence": attached }),
            ),
            &subject(),
        )
        .unwrap();
        assert_eq!(serde_json::to_value(&report.images).unwrap(), json!([shot]));
        assert_eq!(report.visual_evidence.as_ref().map(|v| v.status), Some(VisualEvidenceStatus::Attached));
        assert!(report.happened.contains("1 screenshot"));
        assert!(report.text.contains("Visual change: 1 screenshot of the result attached."));

        let missing = visual_evidence_for(&["src/styles/app.css".into()], 0.0, Some("no display in the sandbox"));
        let report = pm_report_for_event(
            &source("run.completed", json!({ "runId": "r10", "diffstat": { "files": 1, "additions": 2, "deletions": 0 }, "visualEvidence": missing })),
            &subject(),
        )
        .unwrap();
        assert!(report.images.is_empty());
        assert_eq!(report.visual_evidence.as_ref().map(|v| v.status), Some(VisualEvidenceStatus::Missing));
        assert!(report.text.contains("no screenshot was captured (no display in the sandbox)."));

        let plain = pm_report_for_event(&source("run.completed", json!({ "runId": "r11", "diffstat": { "files": 1, "additions": 1, "deletions": 0 } })), &subject()).unwrap();
        assert_eq!(plain.visual_evidence, None);
        assert!(!plain.text.contains("screenshot") && !plain.text.contains("Visual"));
    }

    #[test]
    fn a_stored_pm_report_row_renders_as_one_report_widget_in_the_pm_transcript() {
        let report = pm_report_for_event(&source("run.failed", json!({ "runId": "r1", "error": "boom" })), &subject()).unwrap();
        let event: crate::planning::PlanningEvent = serde_json::from_value(json!({
            "seq": 5, "turnId": null, "type": PM_REPORT_EVENT, "payload": report, "createdAt": "2026-11-13T10:00:00.000Z",
        }))
        .unwrap();
        let entries = crate::chat::chat_entries_from_planning(&[event], &[], &[], None, &[], &[], None, false);
        assert_eq!(entries.len(), 1);
        let widget = entries[0].widget.as_ref().unwrap();
        assert_eq!(widget.kind, crate::chat::WidgetKind::PmReport);
        assert_eq!(widget.data["report"]["dedupeKey"], "run:r1");
    }
}
