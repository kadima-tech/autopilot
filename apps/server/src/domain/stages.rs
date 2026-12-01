//! A workstream's stages: Discovery, its implementation and Review, read from
//! what each step already records. New in this server; the TypeScript API
//! has no twin (see `autopilot_contracts::stages`).
//!
//! - Discovery is the ticket's discovery record (`project_tasks.discovery`),
//!   written by an engineering run or by a discovery node, plus that node's
//!   agent turn (`node_turns.project_task_id`) while it is queued or running.
//!   A ticket a split created shows the discovery of the ticket it came from.
//! - Implementation is the workstream's runs.
//! - Review is the agent turns of a review node on the workstream.
//! - Technical debt is the agent turns of a post-merge debt node on the
//!   workstream; what it found is its `debt.json`.
//!
//! A node turn's step is its container's capability, never a plugin's name,
//! so another plugin providing `discovery` or `review` shows the same way. A
//! capability on the project's workflow that has not run yet is a pending
//! stage, which is how a node placed on the canvas is visible before it runs.

use autopilot_contracts::stages::{
    WorkStage, WorkStageEntry, WorkStageKind, WorkStageReport, WorkStageSection, WorkStageState, WorkStageTicket,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;

use crate::db::iso_opt;

pub const DISCOVERY: &str = "discovery";
pub const REVIEW: &str = "review";
pub const TECH_DEBT: &str = "debt.post_merge";

/* ------------------------------------------------------------------ */
/* What the stages are read from                                       */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Default)]
pub struct WorkstreamFacts {
    pub id: String,
    pub pr_number: Option<i64>,
}

/// A ticket's discovery record, read leniently: the TypeScript side owns it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiscoveryRecord {
    pub status: String,
    pub summary: String,
    pub inspected: Vec<String>,
    pub could_not_inspect: Vec<String>,
    pub risks: Vec<String>,
    pub missing_access: Option<String>,
    pub unrequestable: Option<String>,
    pub packages: Vec<DiscoveryPackage>,
    pub decision: Option<DiscoveryDecision>,
    pub workstream_id: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiscoveryPackage {
    pub title: String,
    pub risk: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiscoveryDecision {
    pub kind: String,
    pub decided_at: String,
    pub accepted: Vec<String>,
    pub packages: Vec<DiscoveryPackage>,
    pub created_task_ids: Vec<String>,
}

impl DiscoveryRecord {
    /// The stored JSON, or `None` when it is absent or not a record.
    pub fn parse(value: Option<&Value>) -> Option<DiscoveryRecord> {
        let value = value?;
        let parsed = match value {
            Value::String(text) => serde_json::from_str::<DiscoveryRecord>(text).ok(),
            Value::Object(_) => serde_json::from_value::<DiscoveryRecord>(value.clone()).ok(),
            _ => None,
        }?;
        (!parsed.status.is_empty()).then_some(parsed)
    }
}

/// A ticket's discovery as the stage reads it.
#[derive(Debug, Clone, Default)]
pub struct TicketDiscovery {
    pub title: String,
    pub record: DiscoveryRecord,
    /// The titles of the tickets its split created, by id.
    pub created: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct RunFacts {
    pub status: String,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct TurnFacts {
    /// The container's capability (`discovery`, `review`).
    pub capability: String,
    pub status: String,
    pub error: Option<String>,
    pub output: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct StageFacts {
    pub workstream: WorkstreamFacts,
    /// This ticket's own discovery.
    pub discovery: Option<TicketDiscovery>,
    /// The discovery of the ticket whose split created this one.
    pub parent: Option<TicketDiscovery>,
    pub runs: Vec<RunFacts>,
    /// Node turns on this workstream or its ticket, oldest first.
    pub turns: Vec<TurnFacts>,
    /// The capabilities the project's workflow has nodes for.
    pub workflow: Vec<String>,
}

/* ------------------------------------------------------------------ */
/* Assembly                                                            */
/* ------------------------------------------------------------------ */

fn entry(at: Option<DateTime<Utc>>, text: impl Into<String>) -> WorkStageEntry {
    WorkStageEntry { at: iso_opt(at), text: text.into() }
}

fn entry_at(at: &str, text: impl Into<String>) -> WorkStageEntry {
    WorkStageEntry { at: (!at.is_empty()).then(|| at.to_owned()), text: text.into() }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn change_ref(number: Option<i64>) -> Option<String> {
    number.map(|number| format!("PR #{number}"))
}

#[allow(clippy::too_many_arguments)]
fn stage(
    kind: WorkStageKind,
    title: &str,
    state: WorkStageState,
    headline: impl Into<String>,
    detail: Option<String>,
    at: Option<String>,
    log: Vec<WorkStageEntry>,
    report: Option<WorkStageReport>,
) -> WorkStage {
    WorkStage {
        kind,
        title: title.to_owned(),
        state,
        state_label: state.label().to_owned(),
        headline: headline.into(),
        detail,
        at,
        log,
        report,
    }
}

fn turns_of<'a>(facts: &'a StageFacts, capability: &str) -> Vec<&'a TurnFacts> {
    facts.turns.iter().filter(|turn| turn.capability == capability).collect()
}

fn turn_active(turn: &TurnFacts) -> Option<WorkStageState> {
    match turn.status.as_str() {
        "queued" => Some(WorkStageState::Pending),
        "leased" | "running" => Some(WorkStageState::Running),
        _ => None,
    }
}

fn turn_changed(turn: &TurnFacts) -> DateTime<Utc> {
    turn.finished_at.or(turn.started_at).unwrap_or(turn.created_at)
}

/// The log lines of a node turn, with `done` as the line it finished with.
fn turn_log(turn: &TurnFacts, title: &str, done: Option<String>) -> Vec<WorkStageEntry> {
    let mut log = vec![entry(Some(turn.created_at), format!("{title} queued"))];
    if let Some(started) = turn.started_at {
        log.push(entry(Some(started), format!("{title} started automatically")));
    }
    if let Some(finished) = turn.finished_at {
        let text = match turn.status.as_str() {
            "completed" => done.unwrap_or_else(|| format!("{title} completed")),
            "cancelled" => format!("{title} stopped"),
            _ => match turn.error.as_deref().map(str::trim).filter(|error| !error.is_empty()) {
                Some(error) => format!("{title} failed: {error}"),
                None => format!("{title} failed"),
            },
        };
        log.push(entry(Some(finished), text));
    }
    log
}

/* Discovery --------------------------------------------------------- */

/// What a settled record concluded: its state, heading, list line and the
/// word the log ends with.
fn discovery_verdict(record: &DiscoveryRecord, created: usize) -> (WorkStageState, String, String, &'static str) {
    let packages = record.packages.len();
    match record.status.as_str() {
        "discovering" => (WorkStageState::Running, "Discovery is inspecting the ticket".into(), "Inspecting the ticket".into(), "Started"),
        "proceed" => (WorkStageState::Complete, "Discovery: proceed".into(), "Ready to implement".into(), "Proceed"),
        "risk_accepted" => (WorkStageState::Complete, "Discovery: proceed, risk accepted".into(), "Risk accepted".into(), "Risk accepted"),
        "split_recorded" => {
            let count = if created > 0 { created } else { record.decision.as_ref().map_or(packages, |d| d.packages.len()) };
            (WorkStageState::Complete, format!("Discovery: split into {}", plural(count, "ticket", "tickets")), plural(count, "resulting ticket", "resulting tickets"), "Split")
        }
        "split_proposed" => (
            WorkStageState::NeedsYou,
            "Discovery recommends a split".into(),
            format!("{} proposed", plural(packages, "package", "packages")),
            "Split proposed",
        ),
        "blocked" => (WorkStageState::NeedsYou, "Discovery is blocked".into(), "Missing access".into(), "Blocked"),
        "needs_human" => (WorkStageState::NeedsYou, "Discovery needs a person".into(), "A person decides".into(), "A person decides"),
        other => (WorkStageState::Complete, format!("Discovery: {other}"), other.replace('_', " "), "Recorded"),
    }
}

fn section(title: &str, items: &[String]) -> Option<WorkStageSection> {
    let items: Vec<String> = items.iter().map(|item| item.trim()).filter(|item| !item.is_empty()).map(str::to_owned).collect();
    (!items.is_empty()).then(|| WorkStageSection { title: title.to_owned(), items })
}

fn findings(discovery: &TicketDiscovery, own: bool) -> WorkStageReport {
    let record = &discovery.record;
    let mut sections: Vec<WorkStageSection> = Vec::new();
    sections.extend(section("Risks", &record.risks));
    let missing: Vec<String> = record.missing_access.iter().chain(record.unrequestable.iter()).cloned().collect();
    sections.extend(section("Missing access", &missing));
    sections.extend(section("Inspected", &record.inspected));
    sections.extend(section("Could not inspect", &record.could_not_inspect));
    if let Some(decision) = record.decision.as_ref().filter(|decision| decision.kind == "accept_risk") {
        sections.extend(section("Risks you accepted", &decision.accepted));
    }
    let tickets: Vec<WorkStageTicket> = if discovery.created.is_empty() && record.status == "split_proposed" {
        record.packages.iter().map(|package| WorkStageTicket { id: None, title: package.title.clone() }).collect()
    } else {
        discovery.created.iter().map(|(id, title)| WorkStageTicket { id: Some(id.clone()), title: title.clone() }).collect()
    };
    let tickets_title = (!tickets.is_empty()).then(|| {
        let what = if tickets.iter().all(|ticket| ticket.id.is_none()) { "Proposed packages" } else { "Resulting tickets" };
        format!("{what} · {}", tickets.len())
    });
    let summary = if record.summary.trim().is_empty() { "No findings were recorded.".to_owned() } else { record.summary.trim().to_owned() };
    WorkStageReport {
        title: "Findings".into(),
        summary,
        sections,
        tickets_title,
        tickets,
        footnote: (!own).then(|| format!("Discovery ran on {}; this ticket is one of the tickets it produced.", discovery.title)),
    }
}

fn discovery_log(discovery: &TicketDiscovery, word: &str, turn: Option<&TurnFacts>) -> Vec<WorkStageEntry> {
    let record = &discovery.record;
    let done = format!("Discovery completed · {word}");
    let mut log = match turn {
        Some(turn) => turn_log(turn, "Discovery", Some(done)),
        None if record.status == "discovering" => vec![entry_at(&record.updated_at, "Discovery started")],
        None => vec![entry_at(&record.updated_at, done)],
    };
    if let Some(decision) = &record.decision {
        let text = if decision.kind == "split" {
            format!("You split the ticket into {}", plural(decision.created_task_ids.len().max(decision.packages.len()), "ticket", "tickets"))
        } else {
            "You accepted the risk".to_owned()
        };
        log.push(entry_at(&decision.decided_at, text));
    }
    log
}

fn discovery_stage(facts: &StageFacts) -> Option<WorkStage> {
    let turns = turns_of(facts, DISCOVERY);
    let turn = turns.last().copied();
    let title = "Discovery";
    let own = facts.discovery.as_ref();
    let record_at = |discovery: &TicketDiscovery| DateTime::parse_from_rfc3339(&discovery.record.updated_at).ok().map(|at| at.with_timezone(&Utc));
    // A turn newer than the record is the discovery on show: a re-run.
    let turn_is_newer = turn.is_some_and(|turn| own.and_then(record_at).is_none_or(|at| turn_changed(turn) > at));

    if let Some(turn) = turn.filter(|turn| turn_is_newer && turn_active(turn).is_some()) {
        let state = turn_active(turn).unwrap_or(WorkStageState::Pending);
        let (headline, detail) = if state == WorkStageState::Running {
            ("Discovery is inspecting the ticket", "Inspecting the ticket")
        } else {
            ("Discovery is queued", "Queued")
        };
        return Some(stage(WorkStageKind::Discovery, title, state, headline, Some(detail.into()), iso_opt(Some(turn_changed(turn))), turn_log(turn, title, None), None));
    }
    if let Some(discovery) = own {
        let (state, headline, detail, word) = discovery_verdict(&discovery.record, discovery.created.len());
        let report = (state != WorkStageState::Running).then(|| findings(discovery, true));
        // The turn that wrote the record gives its times; an engineering run
        // that recorded it in passing has only the record's.
        let log = discovery_log(discovery, word, turn.filter(|turn| turn.status == "completed"));
        let at = (!discovery.record.updated_at.is_empty()).then(|| discovery.record.updated_at.clone());
        return Some(stage(WorkStageKind::Discovery, title, state, headline, Some(detail), at, log, report));
    }
    if let Some(turn) = turn.filter(|turn| turn.status == "failed" || turn.status == "cancelled") {
        let error = turn.error.as_deref().map(str::trim).filter(|error| !error.is_empty());
        let detail = if turn.status == "cancelled" { "Stopped".to_owned() } else { error.unwrap_or("Did not finish").to_owned() };
        return Some(stage(WorkStageKind::Discovery, title, WorkStageState::Failed, "Discovery did not finish", Some(detail), iso_opt(Some(turn_changed(turn))), turn_log(turn, title, None), None));
    }
    if let Some(parent) = facts.parent.as_ref() {
        let (state, headline, detail, word) = discovery_verdict(&parent.record, parent.created.len());
        let log = discovery_log(parent, word, None);
        let at = (!parent.record.updated_at.is_empty()).then(|| parent.record.updated_at.clone());
        return Some(stage(WorkStageKind::Discovery, title, state, headline, Some(detail), at, log, Some(findings(parent, false))));
    }
    facts.workflow.iter().any(|capability| capability == DISCOVERY).then(|| {
        stage(WorkStageKind::Discovery, title, WorkStageState::Pending, "Discovery has not run yet", Some("Runs before implementation".into()), None, Vec::new(), None)
    })
}

/* Implementation ---------------------------------------------------- */

fn implementation_stage(facts: &StageFacts) -> WorkStage {
    let title = "Implementation";
    let pr = change_ref(facts.workstream.pr_number);
    let Some(last) = facts.runs.last() else {
        return stage(WorkStageKind::Implementation, title, WorkStageState::Pending, "Implementation has not started", Some("Waits for a worker".into()), None, Vec::new(), None);
    };
    // An engineering run inspects first: while its discovery is open, nothing is implemented yet.
    let discovering = facts.discovery.as_ref().is_some_and(|discovery| {
        discovery.record.status == "discovering" && discovery.record.workstream_id.as_deref() == Some(facts.workstream.id.as_str())
    });
    let (state, headline, detail) = match last.status.as_str() {
        "completed" => (WorkStageState::Complete, "Implementation complete".to_owned(), pr.clone().or_else(|| Some(plural(facts.runs.len(), "run", "runs")))),
        "failed" => (WorkStageState::Failed, "Implementation failed".to_owned(), last.error.clone().or_else(|| Some("The run failed".into()))),
        "cancelled" => (WorkStageState::Failed, "Implementation stopped".to_owned(), Some("Stopped".into())),
        "pending_approval" => (WorkStageState::NeedsYou, "Implementation waits for approval".to_owned(), Some("Waits for approval".into())),
        "queued" => (WorkStageState::Pending, "Implementation is queued".to_owned(), Some("Queued".into())),
        _ if discovering => (WorkStageState::Pending, "Implementation starts after discovery".to_owned(), Some("Starts after discovery".into())),
        _ => (WorkStageState::Running, "Implementation is running".to_owned(), pr.clone().or_else(|| Some("Working".into()))),
    };
    let mut log = Vec::new();
    let count = facts.runs.len();
    for (index, run) in facts.runs.iter().enumerate() {
        let number = index + 1;
        if let Some(started) = run.started_at {
            log.push(entry(Some(started), if number == 1 { "Implementation started".to_owned() } else { format!("Run {number} started") }));
        }
        let Some(finished) = run.finished_at else { continue };
        let text = match run.status.as_str() {
            "completed" if number == count => match &pr {
                Some(pr) => format!("Implementation completed · {pr}"),
                None => "Implementation completed".to_owned(),
            },
            "completed" => format!("Run {number} completed"),
            "cancelled" => format!("Run {number} stopped"),
            _ => match run.error.as_deref().map(str::trim).filter(|error| !error.is_empty()) {
                Some(error) => format!("Run {number} failed: {error}"),
                None => format!("Run {number} failed"),
            },
        };
        log.push(entry(Some(finished), text));
    }
    let summary = last.summary.as_deref().map(str::trim).filter(|summary| !summary.is_empty());
    let report = summary.map(|summary| WorkStageReport {
        title: "Run summary".into(),
        summary: summary.to_owned(),
        sections: Vec::new(),
        tickets_title: None,
        tickets: Vec::new(),
        footnote: pr.clone().map(|pr| format!("Opened {pr}")),
    });
    let at = iso_opt(Some(last.finished_at.or(last.started_at).unwrap_or(last.created_at)));
    stage(WorkStageKind::Implementation, title, state, headline, detail, at, log, report)
}

/* Review ------------------------------------------------------------ */

/// The review agent's `verdict.json`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ReviewOutput {
    outcome: String,
    summary: String,
    comments: Vec<String>,
    app_run_passed: Option<bool>,
}

fn review_output(output: Option<&Value>) -> Option<ReviewOutput> {
    let value = match output? {
        Value::String(text) => serde_json::from_str::<Value>(text).ok()?,
        value => value.clone(),
    };
    let output = serde_json::from_value::<ReviewOutput>(value).ok()?;
    (!output.outcome.is_empty()).then_some(output)
}

fn review_stage(facts: &StageFacts) -> Option<WorkStage> {
    let title = "Review";
    let pr = change_ref(facts.workstream.pr_number);
    let turns = turns_of(facts, REVIEW);
    let Some(turn) = turns.last().copied() else {
        return facts.workflow.iter().any(|capability| capability == REVIEW).then(|| {
            stage(WorkStageKind::Review, title, WorkStageState::Pending, "Review has not run yet", Some("Starts when the pull request opens".into()), None, Vec::new(), None)
        });
    };
    let mut log: Vec<WorkStageEntry> = Vec::new();
    for earlier in &turns[..turns.len() - 1] {
        let word = review_output(earlier.output.as_ref()).map(|output| outcome_word(&output.outcome));
        log.extend(turn_log(earlier, title, word.map(|word| format!("Review completed · {word}"))));
    }
    let at = iso_opt(Some(turn_changed(turn)));
    if let Some(state) = turn_active(turn) {
        log.extend(turn_log(turn, title, None));
        let (headline, detail) = if state == WorkStageState::Running {
            ("Review is running", pr.clone().map_or_else(|| "Reviewing".to_owned(), |pr| format!("Reviewing {pr}")))
        } else {
            ("Review is queued", "Queued".to_owned())
        };
        return Some(stage(WorkStageKind::Review, title, state, headline, Some(detail), at, log, None));
    }
    let output = (turn.status == "completed").then(|| review_output(turn.output.as_ref())).flatten();
    let Some(output) = output else {
        log.extend(turn_log(turn, title, Some("Review completed without a readable verdict".into())));
        let detail = match turn.status.as_str() {
            "completed" => "The review finished without a readable verdict".to_owned(),
            "cancelled" => "Stopped".to_owned(),
            _ => turn.error.clone().filter(|error| !error.trim().is_empty()).unwrap_or_else(|| "Did not finish".into()),
        };
        return Some(stage(WorkStageKind::Review, title, WorkStageState::Failed, "Review did not finish", Some(detail), at, log, None));
    };
    let word = outcome_word(&output.outcome);
    log.extend(turn_log(turn, title, Some(format!("Review completed · {word}"))));
    let headline = match output.outcome.as_str() {
        "approve" => "Review passed".to_owned(),
        "request_changes" => "Review requested changes".to_owned(),
        _ => format!("Review: {word}"),
    };
    let ran = match output.app_run_passed {
        Some(true) => Some("ran the app"),
        Some(false) => Some("did not run the app"),
        None => None,
    };
    let footnote = match (&pr, ran) {
        (Some(pr), Some(ran)) => Some(format!("Reviewed {pr} · {ran}")),
        (Some(pr), None) => Some(format!("Reviewed {pr}")),
        (None, Some(ran)) => Some(format!("The reviewer {ran}")),
        (None, None) => None,
    };
    let report = WorkStageReport {
        title: "Review summary".into(),
        summary: if output.summary.trim().is_empty() { "No summary was written.".into() } else { output.summary.trim().to_owned() },
        sections: section("Comments", &output.comments).into_iter().collect(),
        tickets_title: None,
        tickets: Vec::new(),
        footnote,
    };
    Some(stage(WorkStageKind::Review, title, WorkStageState::Complete, headline, pr.clone().or(Some(word.to_owned())), at, log, Some(report)))
}

fn outcome_word(outcome: &str) -> &'static str {
    match outcome {
        "approve" => "Passed",
        "request_changes" => "Changes requested",
        "comment" => "Commented",
        _ => "Recorded",
    }
}

/* Technical debt --------------------------------------------------- */

/// The debt agent's `debt.json`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct DebtOutput {
    checked: bool,
    summary: String,
    findings: Vec<DebtFinding>,
    could_not_inspect: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct DebtFinding {
    title: String,
    description: String,
    location: String,
    why_it_matters: String,
    priority: String,
}

fn debt_output(output: Option<&Value>) -> Option<DebtOutput> {
    let value = match output? {
        Value::String(text) => serde_json::from_str::<Value>(text).ok()?,
        value => value.clone(),
    };
    let output = serde_json::from_value::<DebtOutput>(value).ok()?;
    (!output.summary.trim().is_empty()).then_some(output)
}

/// The priorities in the order they are listed, most urgent first.
const DEBT_PRIORITIES: [(&str, &str); 4] = [("critical", "Critical"), ("high", "High"), ("medium", "Medium"), ("low", "Low")];

fn debt_sections(output: &DebtOutput) -> Vec<WorkStageSection> {
    let mut sections = Vec::new();
    for (priority, title) in DEBT_PRIORITIES {
        let items: Vec<String> = output
            .findings
            .iter()
            .filter(|finding| finding.priority == priority)
            .map(|finding| format!("{} · {} · {}", finding.title.trim(), finding.location.trim(), finding.why_it_matters.trim()))
            .collect();
        sections.extend(section(title, &items));
    }
    sections.extend(section("Could not inspect", &output.could_not_inspect));
    sections
}

/// The technical debt check after the merge. A failure here is a stage's
/// state and nothing more: it never holds up the ticket or the merge.
fn tech_debt_stage(facts: &StageFacts) -> Option<WorkStage> {
    let title = "Technical debt";
    let pr = change_ref(facts.workstream.pr_number);
    let turns = turns_of(facts, TECH_DEBT);
    let Some(turn) = turns.last().copied() else {
        return facts.workflow.iter().any(|capability| capability == TECH_DEBT).then(|| {
            stage(WorkStageKind::TechDebt, title, WorkStageState::Pending, "The debt check has not run yet", Some("Runs after the pull request merges".into()), None, Vec::new(), None)
        });
    };
    let at = iso_opt(Some(turn_changed(turn)));
    if let Some(state) = turn_active(turn) {
        let (headline, detail) = if state == WorkStageState::Running {
            ("The debt check is reading the merged change", "Reading the transcript and the code")
        } else {
            ("The debt check is queued", "Queued")
        };
        return Some(stage(WorkStageKind::TechDebt, title, state, headline, Some(detail.into()), at, turn_log(turn, "Debt check", None), None));
    }
    let output = (turn.status == "completed").then(|| debt_output(turn.output.as_ref())).flatten();
    let Some(output) = output else {
        let detail = match turn.status.as_str() {
            "completed" => "The check finished without a readable result".to_owned(),
            "cancelled" => "Stopped".to_owned(),
            _ => turn.error.clone().filter(|error| !error.trim().is_empty()).unwrap_or_else(|| "Did not finish".into()),
        };
        let done = Some("Debt check completed without a readable result".to_owned());
        return Some(stage(WorkStageKind::TechDebt, title, WorkStageState::Failed, "The debt check did not finish", Some(detail), at, turn_log(turn, "Debt check", done), None));
    };
    let found = output.findings.len();
    let (headline, detail) = if !output.checked {
        ("The debt check could not read the change".to_owned(), "Nothing could be read".to_owned())
    } else if found == 0 {
        ("Checked: no technical debt found".to_owned(), "Nothing found".to_owned())
    } else {
        (format!("{} found", plural(found, "debt item", "debt items")), plural(found, "item", "items"))
    };
    let state = if output.checked { WorkStageState::Complete } else { WorkStageState::Failed };
    let report = WorkStageReport {
        title: "Debt found".into(),
        summary: output.summary.trim().to_owned(),
        sections: debt_sections(&output),
        tickets_title: None,
        tickets: Vec::new(),
        footnote: Some(pr.map_or_else(|| "Read the transcript and the merged change".to_owned(), |pr| format!("Read the transcript and {pr}"))),
    };
    let done = Some(format!("Debt check completed · {detail}"));
    Some(stage(WorkStageKind::TechDebt, title, state, headline, Some(detail), at, turn_log(turn, "Debt check", done), Some(report)))
}

/// Every stage, in the order the work passes them.
pub fn assemble(facts: &StageFacts) -> Vec<WorkStage> {
    let mut stages = Vec::new();
    stages.extend(discovery_stage(facts));
    stages.push(implementation_stage(facts));
    stages.extend(review_stage(facts));
    stages.extend(tech_debt_stage(facts));
    stages
}

/* ------------------------------------------------------------------ */
/* Reading                                                             */
/* ------------------------------------------------------------------ */

type TicketRow = (String, String, String, Option<Value>);
type When = DateTime<Utc>;
type RunRow = (String, Option<String>, Option<String>, When, Option<When>, Option<When>);
type TurnRow = (String, String, Option<String>, Option<Value>, When, Option<When>, Option<When>);

async fn ticket_discovery(db: &PgPool, row: TicketRow) -> sqlx::Result<Option<TicketDiscovery>> {
    let (_, title, kind, discovery) = row;
    if kind == "design" {
        return Ok(None);
    }
    let Some(record) = DiscoveryRecord::parse(discovery.as_ref()) else { return Ok(None) };
    let ids: Vec<String> = record.decision.as_ref().map(|decision| decision.created_task_ids.clone()).unwrap_or_default();
    let mut created: Vec<(String, String)> = Vec::new();
    if !ids.is_empty() {
        let rows: Vec<(String, String)> = sqlx::query_as("select id, title from project_tasks where id = any($1)").bind(&ids).fetch_all(db).await?;
        // In the split's order; a ticket deleted since is left out.
        created = ids.iter().filter_map(|id| rows.iter().find(|(found, _)| found == id).cloned()).collect();
    }
    Ok(Some(TicketDiscovery { title, record, created }))
}

/// What the stages of `workstream_id` are read from, or `None` when there is
/// no such workstream.
pub async fn load_stage_facts(db: &PgPool, workstream_id: &str) -> sqlx::Result<Option<StageFacts>> {
    let workstream: Option<(String, String, Option<String>, Option<i32>)> =
        sqlx::query_as("select id, project_id, project_task_id, pr_number from workstreams where id = $1")
            .bind(workstream_id)
            .fetch_optional(db)
            .await?;
    let Some((id, project_id, task_id, pr_number)) = workstream else { return Ok(None) };

    let mut discovery = None;
    let mut parent = None;
    if let Some(task_id) = task_id.as_deref() {
        let own: Option<TicketRow> = sqlx::query_as("select id, title, kind, discovery from project_tasks where id = $1")
            .bind(task_id)
            .fetch_optional(db)
            .await?;
        if let Some(row) = own {
            discovery = ticket_discovery(db, row).await?;
        }
        let split_from: Option<TicketRow> = sqlx::query_as(
            "select id, title, kind, discovery from project_tasks
              where project_id = $1 and id <> $2
                and jsonb_typeof(discovery) = 'object'
                and discovery->'decision'->'createdTaskIds' @> to_jsonb(array[$2::text])
              order by updated_at desc limit 1",
        )
        .bind(&project_id)
        .bind(task_id)
        .fetch_optional(db)
        .await?;
        if let Some(row) = split_from {
            parent = ticket_discovery(db, row).await?;
        }
    }

    let runs: Vec<RunRow> = sqlx::query_as(
        "select status, summary, error, created_at, started_at, finished_at from runs
          where workstream_id = $1 order by created_at asc, id asc",
    )
    .bind(&id)
    .fetch_all(db)
    .await?;
    let runs = runs
        .into_iter()
        .map(|(status, summary, error, created_at, started_at, finished_at)| RunFacts { status, summary, error, created_at, started_at, finished_at })
        .collect();

    crate::plugins::refresh_harness_registry(db).await.map_err(|err| sqlx::Error::Protocol(err.to_string()))?;
    let turns: Vec<TurnRow> = sqlx::query_as(
        "select agent, status, error, output, created_at, started_at, finished_at from node_turns
          where project_id = $1 and (workstream_id = $2 or ($3::text is not null and project_task_id = $3))
          order by created_at asc, id asc",
    )
    .bind(&project_id)
    .bind(&id)
    .bind(task_id.as_deref())
    .fetch_all(db)
    .await?;
    let turns = turns
        .into_iter()
        .filter_map(|(agent, status, error, output, created_at, started_at, finished_at)| {
            let capability = autopilot_contracts::workflow_events::container_capability(&agent)?;
            Some(TurnFacts { capability, status, error, output, created_at, started_at, finished_at })
        })
        .collect();

    let workflow = crate::domain::project_workflow::load_project_workflow(db, &project_id)
        .await?
        .map(|view| autopilot_contracts::workflow_events::workflow_capabilities(&view.workflow))
        .unwrap_or_default();

    Ok(Some(StageFacts {
        workstream: WorkstreamFacts { id, pr_number: pr_number.map(i64::from) },
        discovery,
        parent,
        runs,
        turns,
        workflow,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn at(minute: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 30, 10, minute, 0).unwrap()
    }

    fn run(status: &str, started: u32, finished: Option<u32>) -> RunFacts {
        RunFacts {
            status: status.into(),
            summary: Some("Gateway limiter and Retry-After added".into()),
            error: None,
            created_at: at(started),
            started_at: Some(at(started)),
            finished_at: finished.map(at),
        }
    }

    fn turn(capability: &str, status: &str, output: Option<Value>) -> TurnFacts {
        TurnFacts {
            capability: capability.into(),
            status: status.into(),
            error: None,
            output,
            created_at: at(6),
            started_at: (status != "queued").then(|| at(6)),
            finished_at: matches!(status, "completed" | "failed" | "cancelled").then(|| at(9)),
        }
    }

    fn record(value: Value) -> DiscoveryRecord {
        DiscoveryRecord::parse(Some(&value)).expect("a record")
    }

    fn facts() -> StageFacts {
        StageFacts {
            workstream: WorkstreamFacts { id: "ws_1".into(), pr_number: Some(214) },
            ..Default::default()
        }
    }

    #[test]
    fn a_workstream_with_no_discovery_or_review_shows_only_its_implementation() {
        let stages = assemble(&facts());
        assert_eq!(stages.len(), 1);
        assert_eq!(stages[0].kind, WorkStageKind::Implementation);
        assert_eq!(stages[0].state, WorkStageState::Pending);
        assert_eq!(stages[0].state_label, "Pending");
    }

    #[test]
    fn nodes_on_the_workflow_are_pending_stages_before_they_run() {
        let mut facts = facts();
        facts.workflow = vec!["planning".into(), DISCOVERY.into(), "engineering".into(), REVIEW.into()];
        let stages = assemble(&facts);
        let kinds: Vec<_> = stages.iter().map(|stage| (stage.kind, stage.state)).collect();
        assert_eq!(
            kinds,
            vec![
                (WorkStageKind::Discovery, WorkStageState::Pending),
                (WorkStageKind::Implementation, WorkStageState::Pending),
                (WorkStageKind::Review, WorkStageState::Pending),
            ]
        );
        assert_eq!(stages[2].detail.as_deref(), Some("Starts when the pull request opens"));
    }

    #[test]
    fn a_split_discovery_lists_its_resulting_tickets_apart_from_any_pull_request() {
        let mut facts = facts();
        facts.discovery = Some(TicketDiscovery {
            title: "Investigate public API traffic".into(),
            record: record(json!({
                "status": "split_recorded",
                "summary": "The public API shares a gateway. Burst traffic and missing client retry guidance are separate problems.",
                "risks": ["Bursts starve other routes"],
                "inspected": ["gateway config"],
                "packages": [{ "title": "Limit public API bursts", "risk": "bursts" }, { "title": "Document client retry behavior", "risk": "retries" }],
                "decision": { "kind": "split", "decidedAt": "2026-11-30T09:25:00.000Z", "createdTaskIds": ["pt_a", "pt_b"], "packages": [], "accepted": [] },
                "updatedAt": "2026-11-30T09:21:00.000Z"
            })),
            created: vec![("pt_a".into(), "Limit public API bursts".into()), ("pt_b".into(), "Document client retry behavior".into())],
        });
        let discovery = &assemble(&facts)[0];
        assert_eq!(discovery.state, WorkStageState::Complete);
        assert_eq!(discovery.detail.as_deref(), Some("2 resulting tickets"));
        let report = discovery.report.as_ref().unwrap();
        assert_eq!(report.title, "Findings");
        assert_eq!(report.tickets_title.as_deref(), Some("Resulting tickets · 2"));
        assert_eq!(report.tickets[1].id.as_deref(), Some("pt_b"));
        assert_eq!(report.sections[0].title, "Risks");
        let log: Vec<&str> = discovery.log.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(log, vec!["Discovery completed · Split", "You split the ticket into 2 tickets"]);
    }

    #[test]
    fn a_ticket_a_split_created_shows_the_discovery_it_came_from() {
        let mut facts = facts();
        facts.parent = Some(TicketDiscovery {
            title: "Investigate public API traffic".into(),
            record: record(json!({ "status": "split_recorded", "summary": "Two problems.", "updatedAt": "2026-11-30T09:21:00.000Z" })),
            created: vec![("pt_a".into(), "Limit public API bursts".into())],
        });
        let discovery = &assemble(&facts)[0];
        assert_eq!(discovery.kind, WorkStageKind::Discovery);
        assert_eq!(discovery.detail.as_deref(), Some("1 resulting ticket"));
        assert!(discovery.report.as_ref().unwrap().footnote.as_deref().unwrap().contains("Investigate public API traffic"));
    }

    #[test]
    fn a_discovery_turn_in_flight_shows_running_and_a_failed_one_says_why() {
        let mut facts = facts();
        facts.turns = vec![turn(DISCOVERY, "running", None)];
        let running = &assemble(&facts)[0];
        assert_eq!((running.kind, running.state), (WorkStageKind::Discovery, WorkStageState::Running));
        assert_eq!(running.log.len(), 2);

        let mut failed = turn(DISCOVERY, "failed", None);
        failed.error = Some("The lease ran out before the turn finished.".into());
        facts.turns = vec![failed];
        let stage = &assemble(&facts)[0];
        assert_eq!(stage.state, WorkStageState::Failed);
        assert_eq!(stage.detail.as_deref(), Some("The lease ran out before the turn finished."));
        assert_eq!(stage.log.last().unwrap().text, "Discovery failed: The lease ran out before the turn finished.");
    }

    #[test]
    fn a_discovery_that_waits_on_you_says_so_and_holds_implementation() {
        let mut facts = facts();
        facts.discovery = Some(TicketDiscovery {
            title: "T".into(),
            record: record(json!({ "status": "discovering", "workstreamId": "ws_1", "updatedAt": "2026-11-30T10:00:00.000Z" })),
            created: Vec::new(),
        });
        facts.runs = vec![run("running", 0, None)];
        let stages = assemble(&facts);
        assert_eq!(stages[0].state, WorkStageState::Running);
        assert!(stages[0].report.is_none());
        assert_eq!(stages[1].headline, "Implementation starts after discovery");

        facts.discovery.as_mut().unwrap().record = record(json!({
            "status": "split_proposed",
            "packages": [{ "title": "One", "risk": "a" }, { "title": "Two", "risk": "b" }],
            "updatedAt": "2026-11-30T10:01:00.000Z"
        }));
        let stage = &assemble(&facts)[0];
        assert_eq!(stage.state, WorkStageState::NeedsYou);
        assert_eq!(stage.detail.as_deref(), Some("2 packages proposed"));
        let report = stage.report.as_ref().unwrap();
        assert_eq!(report.tickets_title.as_deref(), Some("Proposed packages · 2"));
        assert!(report.tickets.iter().all(|ticket| ticket.id.is_none()));
    }

    #[test]
    fn a_finished_review_gives_its_verdict_summary_and_comments() {
        let mut facts = facts();
        facts.runs = vec![run("completed", 0, Some(6))];
        facts.turns = vec![turn(
            REVIEW,
            "completed",
            Some(json!({ "outcome": "approve", "summary": "Checked burst handling. All checks passed.", "comments": ["Looks right."], "appRunPassed": true })),
        )];
        let stages = assemble(&facts);
        assert_eq!(stages[0].log.last().unwrap().text, "Implementation completed · PR #214");
        let review = &stages[1];
        assert_eq!(review.headline, "Review passed");
        assert_eq!(review.state, WorkStageState::Complete);
        assert_eq!(review.detail.as_deref(), Some("PR #214"));
        let log: Vec<&str> = review.log.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(log, vec!["Review queued", "Review started automatically", "Review completed · Passed"]);
        let report = review.report.as_ref().unwrap();
        assert_eq!(report.summary, "Checked burst handling. All checks passed.");
        assert_eq!(report.sections[0].items, vec!["Looks right."]);
        assert_eq!(report.footnote.as_deref(), Some("Reviewed PR #214 · ran the app"));

        facts.turns[0].output = Some(json!({ "nonsense": true }));
        assert_eq!(assemble(&facts)[1].state, WorkStageState::Failed);
        facts.turns[0] = turn(REVIEW, "queued", None);
        let queued = &assemble(&facts)[1];
        assert_eq!((queued.state, queued.headline.as_str()), (WorkStageState::Pending, "Review is queued"));
    }

    #[test]
    fn the_debt_check_after_the_merge_lists_what_it_found_by_priority() {
        let mut facts = facts();
        facts.workflow = vec![TECH_DEBT.into()];
        let pending = assemble(&facts);
        assert_eq!((pending[1].kind, pending[1].state), (WorkStageKind::TechDebt, WorkStageState::Pending));
        assert_eq!(pending[1].detail.as_deref(), Some("Runs after the pull request merges"));

        facts.turns = vec![turn(
            TECH_DEBT,
            "completed",
            Some(json!({
                "checked": true,
                "summary": "The agent hard-coded the retry count.",
                "findings": [
                    { "title": "Magic retry count", "description": "d", "location": "src/queue.ts", "whyItMatters": "Cannot tune", "priority": "low" },
                    { "title": "No dead-letter queue", "description": "d", "location": "src/queue.ts", "whyItMatters": "Lost jobs", "priority": "high" }
                ],
                "couldNotInspect": ["CI logs"]
            })),
        )];
        let stage = &assemble(&facts)[1];
        assert_eq!((stage.state, stage.headline.as_str()), (WorkStageState::Complete, "2 debt items found"));
        let report = stage.report.as_ref().unwrap();
        let titles: Vec<&str> = report.sections.iter().map(|section| section.title.as_str()).collect();
        assert_eq!(titles, vec!["High", "Low", "Could not inspect"]);
        assert_eq!(report.sections[0].items, vec!["No dead-letter queue · src/queue.ts · Lost jobs"]);
        assert_eq!(report.footnote.as_deref(), Some("Read the transcript and PR #214"));
    }

    #[test]
    fn a_debt_check_that_found_nothing_says_it_checked_and_a_failed_one_is_only_a_state() {
        let mut facts = facts();
        facts.turns = vec![turn(TECH_DEBT, "completed", Some(json!({ "checked": true, "summary": "Read both; clean.", "findings": [] })))];
        let clean = &assemble(&facts)[1];
        assert_eq!((clean.state, clean.headline.as_str()), (WorkStageState::Complete, "Checked: no technical debt found"));

        let mut failed = turn(TECH_DEBT, "failed", None);
        failed.error = Some("The lease ran out before the turn finished.".into());
        facts.turns = vec![failed];
        let stage = &assemble(&facts)[1];
        assert_eq!((stage.state, stage.headline.as_str()), (WorkStageState::Failed, "The debt check did not finish"));
        assert_eq!(stage.log.last().unwrap().text, "Debt check failed: The lease ran out before the turn finished.");
    }

    #[test]
    fn every_run_is_in_the_implementation_log() {
        let mut facts = facts();
        let mut first = run("failed", 0, Some(3));
        first.error = Some("Tests failed".into());
        facts.runs = vec![first, run("completed", 4, Some(6))];
        let stage = &assemble(&facts)[0];
        let log: Vec<&str> = stage.log.iter().map(|entry| entry.text.as_str()).collect();
        assert_eq!(log, vec!["Implementation started", "Run 1 failed: Tests failed", "Run 2 started", "Implementation completed · PR #214"]);
        assert_eq!(stage.report.as_ref().unwrap().title, "Run summary");
    }

    #[test]
    fn a_discovery_record_is_read_leniently() {
        assert!(DiscoveryRecord::parse(None).is_none());
        assert!(DiscoveryRecord::parse(Some(&json!({}))).is_none());
        assert!(DiscoveryRecord::parse(Some(&json!("not json"))).is_none());
        let text = json!(r#"{"status":"proceed","summary":"Fine"}"#);
        assert_eq!(DiscoveryRecord::parse(Some(&text)).unwrap().summary, "Fine");
    }
}
