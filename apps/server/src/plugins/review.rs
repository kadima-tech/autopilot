use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::commands::WorkstreamReview;
use autopilot_contracts::delegations::{PersonDecision, ReviewStage};
use autopilot_contracts::events::ReviewAutomationAction as Automation;
use autopilot_contracts::js;
use autopilot_contracts::pending::NO_REVIEWED_HEAD;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::{json, Value};

use super::native::{plugin_log, project_node, NativeBinding, NativePlugin, NativeStorage, WorkflowCall};
use super::review_route::{
    clip_summary, parse_review_policy, person_decides, route_review, BoardStatus, CiScope, PackageCi, ReviewAction, ReviewDecisionRecord, ReviewPolicy, ReviewSignal, ReviewState, ReviewVerdict, Risk,
    VerdictOutcome, WorkPackage,
};
use crate::domain::change_sync::read_change;
use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::node_turns;
use crate::domain::review_handoffs::{self, Decided, Decision, Of};
use crate::domain::workflow_dispatch::{deliver_workflow_event_on, return_to_engineering, RETURN_TO, WorkflowEvent};
use crate::domain::workstream_lifecycle::{text as row_text, Row};
use crate::plugin_host::Provider;

pub const REVIEW_PLUGIN_ID: &str = "autopilot.review";
pub const REVIEW_AGENT: &str = "autopilot.review/agent";
pub const REVIEW_ACTOR: &str = "review";
const REVIEW_SUBSCRIBES: [&str; 3] = ["pr.opened", "pr.updated", "ci.status_changed"];

pub const AUTO_MERGE_OPTION: &str = "auto-merge";
pub const RETRIGGER_OPTION: &str = "retrigger";
pub const MAX_ROUNDS_OPTION: &str = "max-rounds";
pub const DEFAULT_MAX_ROUNDS: i64 = 3;

const POLICY: &str = "policies";
const LOG: &str = "log";
const PENDING: &str = "pending";
const PATHS: &str = "paths";
const LOG_LIMIT: usize = 100;
const DIFF_CHARS: usize = 12_000;
const READ_TIMEOUT: Duration = Duration::from_secs(15);

const REVIEW_VERDICT_INSTRUCTIONS: [&str; 5] = [
    "Judge the change against what the linked ticket asks for, not only against the diff: read the code in your checkout, run the project's tests and build, read git history, and check the pull request's CI with the forge's commands (`gh pr view`, `gh pr checks`, `gh run view`) when it is installed. Commands run without asking, including test suites, process and port inspection and starting the app or a preview stack. The objective's diff may be truncated; your checkout has all of it.",
    "Your checkout is your own branch, started from the pull request's head. You may change and commit code there: your commits are pushed to your branch and offered to the engineer as a suggestion, never added to the pull request. Do not push to the pull request's branch; the platform merges only the commit you reviewed.",
    r#"Write verdict.json (it is kept out of your commits). Its JSON is {"outcome":"approve"|"request_changes"|"blocked","summary":"one paragraph","comments":["..."],"appRunPassed":true|false}."#,
    "appRunPassed is true only if you ran the application and it passed. Run it whenever the change can be seen in it. Approve only a change that is ready; an approval with appRunPassed false goes to a person, so say in the summary why you did not run it.",
    r#"Use "blocked" only when access you need is missing, such as a computer, a credential or a service you could not reach (name each one in the summary). A refused command is not that: its refusal names the rule and another route, so take that route. Do not request changes for what you could not check; request changes only for what you verified is wrong."#,
];

/// How the engineer goes on with what a review asked for.
pub const ADDRESS_COMMENTS: &str = "Address every comment, push to the same branch so the pull request updates and is reviewed again, and do not merge.";

const BLOCKED_OUTCOME: &str = "blocked";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewSettings {
    pub auto_merge: bool,
    pub retrigger: bool,
    pub max_rounds: i64,
}

impl Default for ReviewSettings {
    fn default() -> Self {
        ReviewSettings { auto_merge: false, retrigger: false, max_rounds: DEFAULT_MAX_ROUNDS }
    }
}

impl ReviewSettings {
    pub fn from_config(config: Option<&indexmap::IndexMap<String, Value>>) -> ReviewSettings {
        let default = ReviewSettings::default();
        let flag = |id: &str, fallback: bool| config.and_then(|config| config.get(id)).and_then(Value::as_bool).unwrap_or(fallback);
        let max_rounds = config.and_then(|config| config.get(MAX_ROUNDS_OPTION)).and_then(Value::as_f64).filter(|rounds| *rounds >= 1.0).map_or(default.max_rounds, |rounds| rounds.floor() as i64);
        ReviewSettings { auto_merge: flag(AUTO_MERGE_OPTION, default.auto_merge), retrigger: flag(RETRIGGER_OPTION, default.retrigger), max_rounds }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChangeRef {
    pub slug: String,
    pub remote_url: String,
    pub number: i64,
    pub sha: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Emission {
    pub kind: &'static str,
    pub source_node_id: Option<String>,
    pub payload: Value,
    pub workstream_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PreparedTurn {
    pub title: String,
    pub objective: String,
    pub workstream_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerVerdict {
    pub outcome: VerdictOutcome,
    pub summary: String,
    pub comments: Vec<String>,
    pub verified: bool,
}

pub trait ReviewPorts: Sync {
    fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>>;
    fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>>;
    fn delete<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<()>>;
    fn read<'a>(&'a self, project_id: &'a str, payload: &'a Value) -> BoxFuture<'a, Result<(String, ChangeRef), String>>;
    fn comment<'a>(&'a self, change: &'a ChangeRef, body: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn merge<'a>(&'a self, change: &'a ChangeRef) -> BoxFuture<'a, Result<Option<String>, String>>;
    /// Queues the review with what is needed to go on from its answer.
    fn enqueue<'a>(&'a self, project_id: &'a str, turn: PreparedTurn, pending: Value, max_rounds: i64) -> BoxFuture<'a, Result<String, String>>;
    /// Queues a review that broke off once more. `None` when it had its tries.
    fn enqueue_again<'a>(&'a self, project_id: &'a str, turn_id: &'a str, pending: &'a Value, error: &'a str) -> BoxFuture<'a, Result<Option<String>>>;
    /// Which round of the most it gets this workstream's review is.
    fn round<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<Option<(i64, i64)>>>;
    /// Records the end of a review. False when it decides nothing any more, because other work took its place.
    fn decide<'a>(&'a self, of: Of<'a>, decided: &'a Decided) -> BoxFuture<'a, Result<bool>>;
    fn not_returned<'a>(&'a self, workstream_id: &'a str, why: &'a str) -> BoxFuture<'a, Result<()>>;
    fn cancelled<'a>(&'a self, turn_id: &'a str, reason: &'a str) -> BoxFuture<'a, Result<()>>;
    /// Whether this workstream's changes come to review by themselves.
    fn handed_over<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<bool>>;
    fn emit<'a>(&'a self, project_id: &'a str, emission: Emission) -> BoxFuture<'a, Result<Vec<Value>>>;
    fn returns_to_engineering<'a>(&'a self, project_id: &'a str, source_node_id: Option<&'a str>) -> BoxFuture<'a, Result<bool>>;
    fn board<'a>(&'a self, project_id: &'a str, payload: &'a Value, status: BoardStatus) -> BoxFuture<'a, Result<bool>>;
    fn ticket<'a>(&'a self, project_id: &'a str, payload: &'a Value) -> BoxFuture<'a, Result<Option<String>>>;
    fn settings<'a>(&'a self, project_id: &'a str) -> BoxFuture<'a, Result<ReviewSettings>>;
    fn ci<'a>(&'a self, payload: &'a Value) -> BoxFuture<'a, Option<PackageCi>>;
    fn integrate<'a>(&'a self, workstream_id: &'a str, reviewed_head: &'a str) -> BoxFuture<'a, Result<Option<String>, String>>;
    fn retrigger<'a>(&'a self, workstream_id: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>>;
    fn note<'a>(&'a self, workstream_id: &'a str, event: Value) -> BoxFuture<'a, Result<()>>;
    fn log(&self, message: &str);
}

fn automated(action: Automation, message: String, round: Option<(i64, i64)>) -> Value {
    let mut event = json!({ "action": action, "message": message });
    if let Some((round, max)) = round {
        event["round"] = json!(round);
        event["maxRounds"] = json!(max);
    }
    event
}

fn text(payload: &Value, name: &str) -> Option<String> {
    payload.get(name).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

fn workstream_of(payload: &Value) -> Option<String> {
    text(payload, "workstreamId").or_else(|| text(payload, "workstream_id"))
}

fn paths_of(payload: &Value) -> Vec<String> {
    payload.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(js::trim).filter(|path| !path.is_empty()).map(str::to_string).collect()
}

fn ci_of(payload: &Value) -> Option<PackageCi> {
    text(payload, "ci").or_else(|| text(payload, "status")).and_then(|value| PackageCi::parse(&value))
}

fn package_of(id: &str, payload: &Value) -> WorkPackage {
    WorkPackage { id: id.to_string(), title: text(payload, "title"), paths: paths_of(payload), ci: ci_of(payload), head: text(payload, "sha") }
}

pub fn signal_from_workflow_event(event: &str, payload: &Value) -> Result<ReviewSignal, String> {
    let id = text(payload, "id").or_else(|| text(payload, "packageId")).ok_or("A review event needs a package id.")?;
    let package = package_of(&id, payload);
    if event == "ci.status_changed" {
        let status = package.ci.filter(|ci| matches!(ci, PackageCi::Red | PackageCi::Green)).ok_or("ci.status_changed needs a red or green status.")?;
        let scope = if text(payload, "scope").as_deref() == Some("main") { CiScope::Main } else { CiScope::PullRequest };
        return Ok(ReviewSignal::Ci { status, scope, package });
    }
    Ok(match ReviewVerdict::parse(payload.get("verdict")) {
        Some(verdict) => ReviewSignal::Verdict { package, verdict },
        None => ReviewSignal::PackageReady { package },
    })
}

pub fn verdict_from_output(output: &Value) -> Result<WorkerVerdict, String> {
    let unreadable = || "The review finished without a readable verdict.".to_string();
    let bounded = |value: &Value, max: usize| value.as_str().map(js::trim).filter(|text| (1..=max).contains(&text.encode_utf16().count())).map(str::to_string);
    let outcome = match output.get("outcome").and_then(Value::as_str) {
        Some("approve") => VerdictOutcome::Approve,
        Some("request_changes") => VerdictOutcome::RequestChanges,
        _ => return Err(unreadable()),
    };
    let summary = output.get("summary").and_then(|summary| bounded(summary, 4000)).ok_or_else(unreadable)?;
    let comments = match output.get("comments") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(comments)) if comments.len() <= 50 => comments.iter().map(|comment| bounded(comment, 2000)).collect::<Option<_>>().ok_or_else(unreadable)?,
        Some(_) => return Err(unreadable()),
    };
    let verified = output.get("appRunPassed").and_then(Value::as_bool).ok_or_else(unreadable)?;
    Ok(WorkerVerdict { outcome, summary, comments, verified })
}

fn ticket_text(payload: &Value, linked: Option<String>) -> String {
    let mut parts: Vec<String> = [text(payload, "title"), text(payload, "objective"), linked].into_iter().flatten().collect();
    match payload.get("ticket") {
        Some(Value::String(ticket)) if !js::trim(ticket).is_empty() => parts.push(js::trim(ticket).to_string()),
        Some(ticket @ Value::Object(_)) => {
            for key in ["title", "description", "objective"] {
                if let Some(value) = text(ticket, key).filter(|value| !parts.contains(value)) {
                    parts.push(value);
                }
            }
        }
        _ => {}
    }
    let mut seen = Vec::new();
    for part in std::mem::take(&mut parts) {
        if seen.iter().any(|earlier: &String| earlier.contains(&part)) {
            continue;
        }
        seen.retain(|earlier| !part.contains(earlier.as_str()));
        seen.push(part);
    }
    parts = seen;
    if parts.is_empty() {
        "No linked ticket was on the event.".into()
    } else {
        parts.join("\n\n")
    }
}

async fn prepare_turn(ports: &impl ReviewPorts, record: &ReviewDecisionRecord, project_id: &str, payload: &Value) -> Result<PreparedTurn, String> {
    let (diff, _) = ports.read(project_id, payload).await?;
    let linked = ports.ticket(project_id, payload).await.map_err(|error| error.to_string())?;
    let diff = if diff.encode_utf16().count() > DIFF_CHARS { format!("{}\n…(diff truncated)", js::truncate(&diff, DIFF_CHARS)) } else { diff };
    let diff = if diff.is_empty() { "(empty diff)".to_string() } else { diff };
    let mut objective = vec!["Linked ticket:".to_string(), ticket_text(payload, linked), String::new()];
    if record.risk == Risk::High {
        let reasons: Vec<&str> = record.reasons.iter().filter(|reason| reason.risk == Risk::High).map(|reason| reason.reason.as_str()).collect();
        objective.push(format!(
            "This change is high risk, so a person decides after you approve it. Say in the summary what you checked and what they should look at. Why it is high risk: {}\n",
            reasons.join(" ")
        ));
    }
    objective.extend(["Diff:".into(), diff]);
    Ok(PreparedTurn {
        title: format!("Review {}", record.package_id),
        objective: objective.join("\n"),
        workstream_id: workstream_of(payload),
    })
}

fn blocked_on_access(record: ReviewDecisionRecord, why: &str) -> ReviewDecisionRecord {
    ReviewDecisionRecord {
        state: ReviewState::HumanReview,
        action: ReviewAction::RouteHuman,
        merge: false,
        verified: false,
        board_status: BoardStatus::InReview,
        summary: clip_summary(&format!("The review is blocked on access, not on the code, so a person has it. {why}")),
        ..record
    }
}

fn access_blocked(result: &Value) -> Option<String> {
    let output = result.get("output").unwrap_or(&Value::Null);
    if output.get("outcome").and_then(Value::as_str) != Some(BLOCKED_OUTCOME) {
        return None;
    }
    let refused: Vec<&str> = result.get("accessDenied").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let summary = output.get("summary").and_then(Value::as_str).map(js::trim).filter(|summary| !summary.is_empty()).unwrap_or("The review did not say what it lacked.");
    let denied = if refused.is_empty() { String::new() } else { format!(" Refused: {}.", refused.join("; ")) };
    Some(format!("{summary}{denied}"))
}

fn person_has_it(record: ReviewDecisionRecord, error: &str) -> ReviewDecisionRecord {
    ReviewDecisionRecord {
        state: ReviewState::HumanReview,
        action: ReviewAction::RouteHuman,
        merge: false,
        verified: false,
        board_status: BoardStatus::InReview,
        summary: clip_summary(&format!("The review could not finish, so a person has it. {error}")),
        ..record
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewRound {
    pub workstream: String,
    pub round: i64,
    pub max: i64,
    pub findings: String,
    pub message: String,
}

async fn plan_round(ports: &impl ReviewPorts, workstream: Option<&str>, settings: &ReviewSettings, record: &mut ReviewDecisionRecord, body: &str) -> Result<Option<ReviewRound>, String> {
    let Some(workstream) = workstream else { return Err("The review names no workstream, so engineering cannot be re-run automatically.".into()) };
    let (round, max) = ports.round(workstream).await.map_err(|error| error.to_string())?.unwrap_or((1, settings.max_rounds));
    if round >= max {
        let message = format!("The review still requests changes in round {round} of {max}, the last one. Engineering is not re-run; it is waiting for you.");
        ports.note(workstream, automated(Automation::RoundLimit, message.clone(), Some((round, max)))).await.map_err(|error| error.to_string())?;
        record.state = ReviewState::HumanReview;
        record.action = ReviewAction::RouteHuman;
        record.summary = clip_summary(&format!("{} {message}", record.summary));
        return Ok(None);
    }
    let message = crate::domain::ci_responder::clip(
        &format!(
            "Review round {round} of {max}: the reviewer requested changes on this branch's pull request.\n\n{body}\n\n{ADDRESS_COMMENTS}"
        ),
        crate::domain::ci_responder::OBJECTIVE_CHARS,
    );
    Ok(Some(ReviewRound { workstream: workstream.to_string(), round, max, findings: body.to_string(), message }))
}

async fn note_round(ports: &impl ReviewPorts, round: &ReviewRound, action: Automation, message: String) -> Result<()> {
    ports.note(&round.workstream, automated(action, message, Some((round.round, round.max)))).await
}

async fn not_returned(ports: &impl ReviewPorts, round: &ReviewRound, why: &str) -> Result<()> {
    ports.not_returned(&round.workstream, why).await?;
    note_round(ports, round, Automation::ReturnFailed, format!("The review requested changes, but its comments did not reach this workstream: {why}. Engineering is waiting for you.")).await
}

async fn retrigger_round(ports: &impl ReviewPorts, round: &ReviewRound) -> Result<()> {
    if let Err(why) = ports.retrigger(&round.workstream, &round.message).await {
        return not_returned(ports, round, &why).await;
    }
    let message = format!("The review requested changes, so engineering runs again on this workstream with the review's comments (review round {} of {}).", round.round, round.max);
    note_round(ports, round, Automation::Retrigger, message).await
}

async fn settle_returned(ports: &impl ReviewPorts, round: &ReviewRound, answers: &[Value]) -> Result<()> {
    let answer = answers.iter().find(|answer| answer.get("returned").is_some());
    if answer.is_some_and(|answer| answer["returned"] == Value::Bool(true)) {
        let message = format!(
            "The review requested changes and sent its comments back to this workstream along the workflow's link to Engineering (review round {} of {}). The next push is reviewed again.",
            round.round, round.max
        );
        return note_round(ports, round, Automation::Returned, message).await;
    }
    let why = answer.and_then(|answer| text(answer, "error")).unwrap_or_else(|| "no Engineering node took them".into());
    not_returned(ports, round, &why).await
}

fn findings_of(verdict: &WorkerVerdict) -> String {
    std::iter::once(verdict.summary.as_str()).chain(verdict.comments.iter().map(String::as_str)).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// Why a person decides a change that this review approved, if one does.
fn left_to_a_person(record: &ReviewDecisionRecord) -> Option<&'static str> {
    person_decides(record.risk, record.verified).filter(|_| record.verdict == Some(VerdictOutcome::Approve))
}

async fn merge_change(ports: &impl ReviewPorts, project_id: &str, payload: &Value, workstream: Option<&str>, reviewed_head: Option<&str>) -> Result<Option<String>, String> {
    let Some(head) = reviewed_head else { return Err(format!("{NO_REVIEWED_HEAD} Nothing was merged.")) };
    match workstream {
        Some(workstream) => ports.integrate(workstream, head).await,
        None => {
            let (_, change) = ports.read(project_id, payload).await?;
            ports.merge(&ChangeRef { sha: Some(head.to_string()), ..change }).await
        }
    }
}

fn suggested_commits(result: &Value) -> Option<String> {
    let checkout = result.get("checkout")?;
    let (branch, head) = (text(checkout, "branch")?, text(checkout, "headSha")?);
    (text(checkout, "baseSha").as_deref() != Some(head.as_str())).then(|| {
        format!("The reviewer committed suggested changes to branch `{branch}` (head {head}). They are not on this pull request and are not merged with it; merge or cherry-pick that branch to take them.")
    })
}

#[derive(Default)]
struct Settled {
    extra: Vec<Emission>,
    returning: Option<Returning>,
    findings: Option<String>,
    comment: Option<String>,
    out_of_rounds: bool,
}

struct Returning {
    round: ReviewRound,
    /// The workflow carries it back; otherwise engineering is messaged directly.
    linked: bool,
}

#[expect(clippy::too_many_arguments, reason = "each argument is a distinct input to settling the review decision")]
async fn settle(
    ports: &impl ReviewPorts,
    record: ReviewDecisionRecord,
    project_id: &str,
    payload: &Value,
    (policy, settings): (&ReviewPolicy, &ReviewSettings),
    now: &str,
    verdict: Option<&WorkerVerdict>,
    source_node_id: Option<&str>,
) -> (ReviewDecisionRecord, Settled) {
    let mut record = record;
    let mut settled = Settled::default();
    let workstream = workstream_of(payload);
    let outcome: Result<(), String> = async {
        if let Some(verdict) = verdict {
            let mut package = package_of(&record.package_id, payload);
            if verdict.outcome == VerdictOutcome::Approve && policy.auto_merge {
                if let Some(ci) = ports.ci(payload).await {
                    package.ci = Some(ci);
                }
            }
            let signal = ReviewSignal::Verdict { package, verdict: ReviewVerdict { outcome: verdict.outcome, summary: verdict.summary.clone(), verified: verdict.verified } };
            record = route_review(project_id, policy, &signal, Some(&record), now, &format!("{}:verdict", record.package_id));
            let body = findings_of(verdict);
            settled.findings = Some(body.clone());
            if record.state == ReviewState::ChangesRequested {
                settled.comment = Some(body.clone());
                settled.extra.push(Emission {
                    kind: "ticket.ready",
                    source_node_id: None,
                    workstream_id: None,
                    payload: json!({ "id": record.package_id, "paths": paths_of(payload), "title": format!("Address review on {}", record.package_id), "objective": body, "reason": "request_changes" }),
                });
                let linked = ports.returns_to_engineering(project_id, source_node_id).await.map_err(|error| error.to_string())?;
                if linked || settings.retrigger {
                    settled.returning = plan_round(ports, workstream.as_deref(), settings, &mut record, &body).await?.map(|round| Returning { round, linked });
                    settled.out_of_rounds = settled.returning.is_none();
                }
            } else if verdict.outcome == VerdictOutcome::Approve {
                settled.comment = Some(match left_to_a_person(&record) {
                    Some(why) => format!("{why}\n\n{body}"),
                    None => format!("Review approved: {body}"),
                });
                if settings.auto_merge && !record.merge {
                    if let Some(workstream) = &workstream {
                        ports.note(workstream, automated(Automation::MergeBlocked, format!("The review approved the change, but it was not merged automatically. {}", record.summary), None)).await.map_err(|error| error.to_string())?;
                    }
                }
            }
        }
        if record.merge {
            match merge_change(ports, project_id, payload, workstream.as_deref(), record.reviewed_head.as_deref()).await {
                Ok(sha) => {
                    let merged = sha.map(|sha| format!(" as {sha}")).unwrap_or_default();
                    record.summary = clip_summary(&format!("{} Merged{merged}.", record.summary));
                    if let Some(workstream) = &workstream {
                        let message = format!("The review approved the change, CI passed and it had no conflicts, so it was merged automatically{merged}.");
                        ports.note(workstream, automated(Automation::Merge, message, None)).await.map_err(|error| error.to_string())?;
                    }
                }
                Err(error) => {
                    if let Some(workstream) = &workstream {
                        let message = format!("The review approved the change, but it was not merged: {error}");
                        ports.note(workstream, automated(Automation::MergeBlocked, message, None)).await.map_err(|error| error.to_string())?;
                    }
                    return Err(error);
                }
            }
        }
        if record.merge || verdict.is_some_and(|verdict| verdict.outcome == VerdictOutcome::Approve) {
            ports.board(project_id, payload, record.board_status).await.map_err(|error| error.to_string())?;
        }
        Ok(())
    }
    .await;
    match outcome {
        Ok(()) => (record, settled),
        Err(error) => (person_has_it(record, &error), Settled::default()),
    }
}

async fn read_policy(ports: &impl ReviewPorts, project_id: &str) -> Result<(ReviewPolicy, ReviewSettings)> {
    let policy = parse_review_policy(&ports.get(POLICY, project_id).await?).map_err(anyhow::Error::msg)?;
    let settings = ports.settings(project_id).await?;
    Ok((ReviewPolicy { auto_merge: policy.auto_merge && settings.auto_merge, ..policy }, settings))
}

async fn read_log(ports: &impl ReviewPorts, key: &str) -> Result<Vec<ReviewDecisionRecord>> {
    match ports.get(LOG, key).await? {
        Value::Null => Ok(Vec::new()),
        stored => serde_json::from_value(stored).map_err(|_| anyhow::anyhow!("The review audit log cannot be read.")),
    }
}

struct Sender {
    source_node_id: Option<String>,
    workstream_id: Option<String>,
}

impl Sender {
    fn of(source_node_id: Option<String>, payload: &Value) -> Sender {
        Sender { source_node_id, workstream_id: workstream_of(payload) }
    }
}

async fn record_step(ports: &impl ReviewPorts, project_id: &str, key: &str, mut log: Vec<ReviewDecisionRecord>, record: ReviewDecisionRecord, settled: Settled, sender: Sender) -> Result<Value> {
    let stored = json!(record);
    log.push(record);
    let keep = log.len().saturating_sub(LOG_LIMIT);
    ports.put(LOG, key, json!(log[keep..])).await?;
    let mut announced = stored.clone();
    let returning = settled.returning.as_ref();
    if let Some(Returning { round, .. }) = returning.filter(|returning| returning.linked) {
        announced[RETURN_TO] = return_to_engineering(&round.workstream, &round.message, REVIEW_ACTOR);
        announced["round"] = json!(round.round);
        announced["maxRounds"] = json!(round.max);
    }
    let from = |emission: Emission| Emission { source_node_id: sender.source_node_id.clone(), workstream_id: sender.workstream_id.clone(), ..emission };
    let answers = ports.emit(project_id, from(Emission { kind: "work.state_changed", source_node_id: None, payload: announced, workstream_id: None })).await?;
    match returning {
        Some(Returning { round, linked: true }) => settle_returned(ports, round, &answers).await?,
        Some(Returning { round, linked: false }) => retrigger_round(ports, round).await?,
        None => {}
    }
    for emission in settled.extra {
        ports.emit(project_id, from(emission)).await?;
    }
    Ok(stored)
}

pub async fn review_workflow_event(ports: &impl ReviewPorts, event: &str, project_id: &str, payload: &Value, source_node_id: Option<String>, now: &str) -> Result<Value> {
    let payload = &with_known_paths(ports, event, project_id, payload).await?;
    let signal = match signal_from_workflow_event(event, payload) {
        Ok(signal) => signal,
        Err(error) => return Ok(json!({ "ok": false, "error": error })),
    };
    let (policy, settings) = read_policy(ports, project_id).await?;
    let package_id = match &signal {
        ReviewSignal::PackageReady { package } | ReviewSignal::Ci { package, .. } | ReviewSignal::Verdict { package, .. } | ReviewSignal::Human { package, .. } => package.id.clone(),
    };
    let key = format!("{project_id}:{package_id}");
    let log = read_log(ports, &key).await?;
    let workstream = workstream_of(payload);
    let mut record = route_review(project_id, &policy, &signal, log.last(), now, &format!("{package_id}:{}", log.len() + 1));
    if matches!(signal, ReviewSignal::Ci { .. }) && record.state == ReviewState::AgentReview {
        let handed_over = match &workstream {
            Some(workstream) => ports.handed_over(workstream).await?,
            None => false,
        };
        if handed_over || log.last().is_some_and(|prior| prior.state != ReviewState::WaitingOnCi) {
            return Ok(json!({ "ok": true, "held": true, "packageId": package_id }));
        }
    }
    let mut settled = Settled::default();
    if record.state == ReviewState::AgentReview {
        let queued = async {
            let turn = prepare_turn(ports, &record, project_id, payload).await?;
            let pending = json!({ "packageId": record.package_id, "payload": payload, "sourceNodeId": source_node_id });
            ports.enqueue(project_id, turn, pending, settings.max_rounds).await
        }
        .await;
        if let Err(error) = queued {
            record = person_has_it(record, &error);
        }
    } else if record.merge {
        (record, settled) = settle(ports, record, project_id, payload, (&policy, &settings), now, None, source_node_id.as_deref()).await;
    }
    if let (ReviewState::HumanReview, ReviewSignal::PackageReady { .. }, Some(workstream)) = (record.state, &signal, &workstream) {
        let decided = Decided { decision: Decision::NeedsPerson, said: record.summary.clone(), message: None, reviewed_head: None };
        ports.decide(Of::At(workstream, ReviewStage::Opening), &decided).await?;
    }
    record.event = Some(event.to_string());
    let name = |value: Value| value.as_str().unwrap_or_default().to_string();
    let line = format!("{} {} -> {}{}", record.package_id, name(json!(record.risk)), name(json!(record.state)), if record.merge { " (merged)" } else { "" });
    let stored = record_step(ports, project_id, &key, log, record, settled, Sender::of(source_node_id, payload)).await?;
    ports.log(&line);
    Ok(stored)
}

/// Adds a person's decision to the log, which later signals from CI go by.
async fn record_person(ports: &impl ReviewPorts, project_id: &str, payload: &Value, outcome: VerdictOutcome, said: &str, source_node_id: Option<String>, now: &str) -> Result<Value> {
    let Some(package_id) = text(payload, "id") else { anyhow::bail!("a person's review names no change") };
    let key = format!("{project_id}:{package_id}");
    let mut package = package_of(&package_id, payload);
    if let Value::Array(paths) = ports.get(PATHS, &key).await? {
        package.paths = paths.iter().filter_map(Value::as_str).map(str::to_string).collect();
    }
    let (policy, _) = read_policy(ports, project_id).await?;
    let log = read_log(ports, &key).await?;
    let signal = ReviewSignal::Human { package, outcome, summary: said.to_string() };
    let mut record = route_review(project_id, &policy, &signal, log.last(), now, &format!("{package_id}:{}", log.len() + 1));
    record.event = Some("review.decided".into());
    record_step(ports, project_id, &key, log, record, Settled::default(), Sender::of(source_node_id, payload)).await
}

pub async fn person_decided(reach: &Reach<'_>, ws: &Row, input: &WorkstreamReview) -> Result<()> {
    let project_id = row_text(ws, "project_id");
    let node = project_node(reach.db, &project_id, REVIEW_AGENT).await?;
    let outcome = match input.decision {
        PersonDecision::Approve => VerdictOutcome::Approve,
        PersonDecision::RequestChanges => VerdictOutcome::RequestChanges,
    };
    let payload = json!({ "id": input.workstream_id, "workstreamId": input.workstream_id, "title": ws.get("title"), "sha": input.head });
    let source_node_id = node.as_ref().map(|node| node.id.clone());
    record_person(&Live { reach, node }, &project_id, &payload, outcome, input.comments.as_deref().unwrap_or_default(), source_node_id, &js::now_iso()).await.map(drop)
}

async fn with_known_paths(ports: &impl ReviewPorts, event: &str, project_id: &str, payload: &Value) -> Result<Value> {
    let Some(id) = text(payload, "id").or_else(|| text(payload, "packageId")) else { return Ok(payload.clone()) };
    let key = format!("{project_id}:{id}");
    let paths = paths_of(payload);
    if event != "ci.status_changed" {
        if !paths.is_empty() {
            ports.put(PATHS, &key, json!(paths)).await?;
        }
        return Ok(payload.clone());
    }
    if !paths.is_empty() {
        return Ok(payload.clone());
    }
    let mut known = payload.clone();
    let stored = ports.get(PATHS, &key).await?;
    if stored.is_array() {
        known["paths"] = stored;
    }
    Ok(known)
}

pub async fn complete_review_turn(ports: &impl ReviewPorts, result: &Value, now: &str) -> Result<Value> {
    let no_package = || json!({ "ok": false, "error": "This review turn has no package." });
    let project_id = text(result, "projectId").unwrap_or_default();
    let pending_key = format!("{project_id}:{}", text(result, "turnId").unwrap_or_default());
    let pending = ports.get(PENDING, &pending_key).await?;
    let Some(package_id) = text(&pending, "packageId") else { return Ok(no_package()) };
    let turn_id = text(result, "turnId").unwrap_or_default();
    let error = text(result, "error");
    if result.get("status").and_then(Value::as_str) == Some("cancelled") {
        ports.cancelled(&turn_id, error.as_deref().unwrap_or_default()).await?;
        ports.delete(PENDING, &pending_key).await?;
        return Ok(json!({ "ok": true, "cancelled": true, "packageId": package_id }));
    }
    if result.get("status").and_then(Value::as_str) == Some("failed") {
        if let Some(next) = ports.enqueue_again(&project_id, &turn_id, &pending, error.as_deref().unwrap_or_default()).await? {
            ports.delete(PENDING, &pending_key).await?;
            return Ok(json!({ "ok": true, "retried": true, "packageId": package_id, "turnId": next }));
        }
    }
    let mut payload = pending.get("payload").filter(|payload| payload.is_object()).cloned().unwrap_or_else(|| json!({}));
    if let Some(reviewed) = result.get("checkout").and_then(|checkout| text(checkout, "baseSha")) {
        payload["sha"] = json!(reviewed);
    }
    let source_node_id = text(&pending, "sourceNodeId");
    let (policy, settings) = read_policy(ports, &project_id).await?;
    let key = format!("{project_id}:{package_id}");
    let log = read_log(ports, &key).await?;
    let Some(prior) = log.last().cloned() else { return Ok(json!({ "ok": false, "error": "This review turn has no decision to continue." })) };
    let verdict = if result.get("status").and_then(Value::as_str) == Some("completed") {
        verdict_from_output(result.get("output").unwrap_or(&Value::Null))
    } else {
        Err(error.unwrap_or_else(|| "The review did not finish.".into()))
    };
    let suggestion = suggested_commits(result);
    let blocked = access_blocked(result).filter(|_| result.get("status").and_then(Value::as_str) == Some("completed"));
    let verdict = verdict.map(|mut verdict| {
        verdict.comments.extend(suggestion.clone());
        verdict
    });
    let (mut record, settled) = match (&blocked, verdict) {
        (Some(why), _) => (blocked_on_access(prior, why), Settled::default()),
        (None, Ok(verdict)) => settle(ports, prior, &project_id, &payload, (&policy, &settings), now, Some(&verdict), source_node_id.as_deref()).await,
        (None, Err(error)) => (person_has_it(prior, &error), Settled::default()),
    };
    let decided = decided(&record, &settled);
    if !ports.decide(Of::Turn(&turn_id), &decided).await? {
        ports.delete(PENDING, &pending_key).await?;
        return Ok(json!({ "ok": true, "replaced": true, "packageId": package_id }));
    }
    if let Some(workstream) = workstream_of(&payload) {
        if let Some(suggestion) = suggestion {
            ports.note(&workstream, automated(Automation::Suggestion, suggestion, None)).await?;
        }
        if let Some(why) = blocked {
            let message = format!("The review could not verify the change for want of access, so it is not a request for changes. {why}");
            ports.note(&workstream, automated(Automation::BlockedOnAccess, message, None)).await?;
        }
        if let (Decision::NeedsPerson, Some(why), false) = (decided.decision, left_to_a_person(&record), settings.auto_merge) {
            ports.note(&workstream, automated(Automation::NeedsPerson, format!("{why} It is waiting for you."), None)).await?;
        }
    }
    if let Some(body) = &settled.comment {
        let posted = match ports.read(&project_id, &payload).await {
            Ok((_, change)) => ports.comment(&change, body).await,
            Err(error) => Err(error),
        };
        if let Err(error) = posted {
            ports.log(&format!("{package_id}: the review could not be posted: {error}"));
        }
    }
    record.event = Some("review.completed".into());
    let stored = record_step(ports, &project_id, &key, log, record, settled, Sender::of(source_node_id, &payload)).await?;
    ports.delete(PENDING, &pending_key).await?;
    Ok(stored)
}

fn decided(record: &ReviewDecisionRecord, settled: &Settled) -> Decided {
    let reviewed_head = record.reviewed_head.clone();
    if let Some(Returning { round, .. }) = &settled.returning {
        return Decided { decision: Decision::Return, said: round.findings.clone(), message: Some(round.message.clone()), reviewed_head };
    }
    let decision = match (settled.out_of_rounds, record.state, record.verdict) {
        (true, ..) => Decision::OutOfRounds,
        (_, ReviewState::Approved | ReviewState::Merged | ReviewState::WaitingOnCi, Some(VerdictOutcome::Approve)) if left_to_a_person(record).is_none() => Decision::Approved,
        _ => Decision::NeedsPerson,
    };
    let said = match (decision, settled.findings.as_deref().filter(|findings| !findings.is_empty())) {
        (_, None) => record.summary.clone(),
        (Decision::Approved, Some(findings)) => format!("Review approved: {findings}"),
        (_, Some(findings)) => format!("{}\n\n{findings}", record.summary),
    };
    Decided { decision, said, message: None, reviewed_head }
}

fn number_of(value: Option<&Value>) -> Option<i64> {
    let number = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => js::trim(text).parse::<f64>().ok()?,
        _ => return None,
    };
    (number.fract() == 0.0 && number > 0.0).then_some(number as i64)
}

pub struct Live<'a> {
    pub reach: &'a Reach<'a>,
    pub node: Option<ProjectWorkflowNode>,
}

impl Live<'_> {
    fn storage(&self) -> NativeStorage<'_> {
        NativeStorage { db: self.reach.db, plugin_id: REVIEW_PLUGIN_ID }
    }

    fn forge_label(&self, remote_url: &str) -> (Provider, String) {
        let provider = self.reach.host.provider_for_remote(Some(remote_url), None);
        let label = provider.label().to_string();
        (provider, label)
    }

    /// Reads the change again before it is called approved: the last reading can be from before the commit under review.
    async fn read_reviewed_change(&self, turn_id: &str) -> Result<()> {
        let Some(workstream) = review_handoffs::reviewed_by(self.reach.db, turn_id).await? else { return Ok(()) };
        match tokio::time::timeout(READ_TIMEOUT, read_change(self.reach.db, self.reach.host, &workstream)).await {
            Ok(read) => read?.map(drop).map_err(|failure| anyhow::anyhow!(failure.error)),
            Err(_) => anyhow::bail!("the forge did not answer in time"),
        }
    }
}

type TicketRow = (Option<String>, Option<String>, Option<String>, Option<String>);

impl ReviewPorts for Live<'_> {
    fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>> {
        async move { self.storage().get(collection, key).await }.boxed()
    }

    fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>> {
        async move { self.storage().put(collection, key, value).await }.boxed()
    }

    fn delete<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<()>> {
        async move { self.storage().delete(collection, key).await }.boxed()
    }

    fn read<'a>(&'a self, project_id: &'a str, payload: &'a Value) -> BoxFuture<'a, Result<(String, ChangeRef), String>> {
        async move {
            let number = number_of(payload.get("number").filter(|number| !number.is_null()).or_else(|| payload.get("pullRequest")));
            let remote_url = match text(payload, "remoteUrl") {
                Some(remote) => Some(remote),
                None => sqlx::query_scalar::<_, Option<String>>("select remote_url from repos where project_id = $1 order by sort_order, id limit 1")
                    .bind(project_id)
                    .fetch_optional(self.reach.db)
                    .await
                    .map_err(|error| error.to_string())?
                    .flatten(),
            };
            let (Some(remote_url), Some(number)) = (remote_url, number) else { return Err("The review needs the pull request number and repository.".into()) };
            let (base, head) = (text(payload, "base"), text(payload, "head"));
            let diff = crate::domain::diffs::read_change_diff(self.reach.host, &remote_url, Some(number), base.as_deref(), head.as_deref()).await?;
            let slug = crate::domain::providers::parse_repo_slug(Some(&remote_url)).unwrap_or_else(|| remote_url.clone());
            let change = ChangeRef { slug, remote_url, number, sha: text(payload, "sha") };
            Ok((diff.get("patch").and_then(Value::as_str).unwrap_or_default().to_string(), change))
        }
        .boxed()
    }

    fn comment<'a>(&'a self, change: &'a ChangeRef, body: &'a str) -> BoxFuture<'a, Result<(), String>> {
        async move {
            let (provider, label) = self.forge_label(&change.remote_url);
            let cannot = format!("{label} cannot comment on a change request.");
            let Provider::Forge(forge) = provider else { return Err(cannot) };
            let request = json!({ "repo": { "slug": change.slug, "remoteUrl": change.remote_url }, "number": change.number, "body": body });
            match self.reach.host.forge_call(&forge.id, "commentOnChangeRequest", json!([request])).await {
                Ok(_) => Ok(()),
                Err(error) if error.message == "It has no commentOnChangeRequest" => Err(cannot),
                Err(error) => Err(error.message),
            }
        }
        .boxed()
    }

    fn merge<'a>(&'a self, change: &'a ChangeRef) -> BoxFuture<'a, Result<Option<String>, String>> {
        async move {
            let (provider, label) = self.forge_label(&change.remote_url);
            let Provider::Forge(forge) = provider else { return Err(format!("{label} did not merge the change request.")) };
            let request = json!({ "repo": { "slug": change.slug, "remoteUrl": change.remote_url }, "number": change.number, "sha": change.sha });
            let merged = self.reach.host.forge_call(&forge.id, "mergeChangeRequest", json!([request])).await.map_err(|error| error.message)?;
            if !js::truthy(merged.get("merged")) {
                return Err(text(&merged, "message").unwrap_or_else(|| format!("{label} did not merge the change request.")));
            }
            Ok(merged.get("sha").and_then(Value::as_str).map(str::to_string))
        }
        .boxed()
    }

    fn enqueue<'a>(&'a self, project_id: &'a str, turn: PreparedTurn, pending: Value, max_rounds: i64) -> BoxFuture<'a, Result<String, String>> {
        async move {
            let harness = crate::domain::task_worker::node_turn_harness(self.reach.db, project_id, self.node.as_ref(), "Review").await.map_err(|error| error.to_string())??;
            let id = new_id(node_turns::TURN_ID);
            let request = json!({
                "id": id,
                "agent": REVIEW_AGENT,
                "projectId": project_id,
                "workstreamId": turn.workstream_id,
                "title": turn.title,
                "objective": turn.objective,
                "instructions": REVIEW_VERDICT_INSTRUCTIONS,
            });
            let request = node_turns::on_harness(request, harness);
            self.put(PENDING, &format!("{project_id}:{id}"), pending).await.map_err(|error| error.to_string())?;
            match &turn.workstream_id {
                Some(workstream) => review_handoffs::queue_review(self.reach.db, &request, workstream, max_rounds).await,
                None => node_turns::enqueue_node_turn(self.reach.db, &request).await.map(|_| id),
            }
        }
        .boxed()
    }

    fn enqueue_again<'a>(&'a self, project_id: &'a str, turn_id: &'a str, pending: &'a Value, error: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        async move {
            let next = new_id(node_turns::TURN_ID);
            self.put(PENDING, &format!("{project_id}:{next}"), pending.clone()).await?;
            let queued = review_handoffs::try_again(self.reach.db, turn_id, &next, error).await?;
            if queued.is_none() {
                self.delete(PENDING, &format!("{project_id}:{next}")).await?;
            }
            Ok(queued)
        }
        .boxed()
    }

    fn round<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<Option<(i64, i64)>>> {
        async move { Ok(review_handoffs::round_of(self.reach.db, workstream_id).await?) }.boxed()
    }

    fn decide<'a>(&'a self, of: Of<'a>, decided: &'a Decided) -> BoxFuture<'a, Result<bool>> {
        async move {
            if let (Decision::Approved, Of::Turn(turn_id)) = (decided.decision, of) {
                if let Err(err) = self.read_reviewed_change(turn_id).await {
                    self.log(&format!("could not read the approved change of {turn_id}: {err:#}"));
                }
            }
            review_handoffs::decide(self.reach.db, of, decided).await
        }
        .boxed()
    }

    fn not_returned<'a>(&'a self, workstream_id: &'a str, why: &'a str) -> BoxFuture<'a, Result<()>> {
        review_handoffs::not_returned(self.reach.db, workstream_id, why).boxed()
    }

    fn cancelled<'a>(&'a self, turn_id: &'a str, reason: &'a str) -> BoxFuture<'a, Result<()>> {
        review_handoffs::cancelled(self.reach.db, turn_id, reason).boxed()
    }

    fn handed_over<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<bool>> {
        async move { Ok(review_handoffs::knows(self.reach.db, workstream_id).await?) }.boxed()
    }

    fn emit<'a>(&'a self, project_id: &'a str, emission: Emission) -> BoxFuture<'a, Result<Vec<Value>>> {
        async move {
            let event = WorkflowEvent { project_id: project_id.to_string(), kind: emission.kind.to_string(), source_node_id: emission.source_node_id, payload: emission.payload };
            deliver_workflow_event_on(self.reach, &event, emission.workstream_id.as_deref()).await.map(|delivered| delivered.results)
        }
        .boxed()
    }

    fn returns_to_engineering<'a>(&'a self, project_id: &'a str, source_node_id: Option<&'a str>) -> BoxFuture<'a, Result<bool>> {
        async move {
            let Some(source) = source_node_id else { return Ok(false) };
            crate::domain::workflow_dispatch::links_to_capability(self.reach.db, project_id, "work.state_changed", source, "engineering").await
        }
        .boxed()
    }

    fn board<'a>(&'a self, project_id: &'a str, payload: &'a Value, status: BoardStatus) -> BoxFuture<'a, Result<bool>> {
        async move {
            let workstream = workstream_of(payload);
            let task: Option<String> = match text(payload, "taskId") {
                Some(task) => Some(task),
                None => sqlx::query_scalar::<_, Option<String>>("select project_task_id from workstreams where id = $1 and project_id = $2")
                    .bind(workstream)
                    .bind(project_id)
                    .fetch_optional(self.reach.db)
                    .await?
                    .flatten(),
            };
            let next = match status {
                BoardStatus::InReview => "in_review",
                BoardStatus::Done => "done",
            };
            let moved = crate::domain::change_request::advance_project_task_for_delivery(self.reach.db, task.as_deref(), next).await?;
            if moved {
                crate::domain::board_start::board_changed(self.reach).await?;
            }
            Ok(moved)
        }
        .boxed()
    }

    fn ticket<'a>(&'a self, project_id: &'a str, payload: &'a Value) -> BoxFuture<'a, Result<Option<String>>> {
        async move {
            let workstream = workstream_of(payload);
            let task = text(payload, "taskId");
            let row: Option<TicketRow> = sqlx::query_as(
                "select t.title, t.objective, w.title, w.objective
                   from (select 1) one
                   left join workstreams w on w.id = $2 and w.project_id = $1
                   left join project_tasks t on t.id = coalesce($3, w.project_task_id) and t.project_id = $1",
            )
            .bind(project_id)
            .bind(workstream)
            .bind(task)
            .fetch_optional(self.reach.db)
            .await?;
            let Some((task_title, task_objective, ws_title, ws_objective)) = row else { return Ok(None) };
            let (title, objective) = if task_title.is_some() { (task_title, task_objective) } else { (ws_title, ws_objective) };
            let parts: Vec<String> = [title, objective].into_iter().flatten().map(|part| js::trim(&part).to_string()).filter(|part| !part.is_empty()).collect();
            Ok((!parts.is_empty()).then(|| parts.join("\n\n")))
        }
        .boxed()
    }

    fn settings<'a>(&'a self, project_id: &'a str) -> BoxFuture<'a, Result<ReviewSettings>> {
        async move {
            let node = project_node(self.reach.db, project_id, REVIEW_AGENT).await?;
            Ok(ReviewSettings::from_config(node.as_ref().and_then(|node| node.config.as_ref())))
        }
        .boxed()
    }

    fn ci<'a>(&'a self, payload: &'a Value) -> BoxFuture<'a, Option<PackageCi>> {
        async move {
            let workstream = workstream_of(payload)?;
            let status = crate::domain::repository_ci::RepositoryCi::new(self.reach.db, self.reach.host).latest_status(&workstream).await.ok().flatten()?;
            match status {
                "passed" => Some(PackageCi::Green),
                "failed" => Some(PackageCi::Red),
                "running" | "pending" => Some(PackageCi::Pending),
                _ => None,
            }
        }
        .boxed()
    }

    fn integrate<'a>(&'a self, workstream_id: &'a str, reviewed_head: &'a str) -> BoxFuture<'a, Result<Option<String>, String>> {
        async move {
            let waiting: i64 = sqlx::query_scalar("select count(*) from approvals where workstream_id = $1 and status = 'pending'")
                .bind(workstream_id)
                .fetch_one(self.reach.db)
                .await
                .map_err(|error| error.to_string())?;
            if waiting > 0 {
                return Err(format!("{waiting} approval{} on this workstream {} still waiting for a person.", if waiting == 1 { "" } else { "s" }, if waiting == 1 { "is" } else { "are" }));
            }
            let merged = crate::domain::integration::integrate(self.reach, workstream_id, "review", Some(reviewed_head)).await.map_err(|error| format!("{error:#}"))??;
            Ok(merged.get("mergedSha").and_then(Value::as_str).map(str::to_string))
        }
        .boxed()
    }

    fn retrigger<'a>(&'a self, workstream_id: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        async move {
            review_handoffs::send_back(self.reach, workstream_id, text).await.map_err(|error| format!("{error:#}"))?
        }
        .boxed()
    }

    fn note<'a>(&'a self, workstream_id: &'a str, event: Value) -> BoxFuture<'a, Result<()>> {
        async move { crate::domain::discovery_decisions::append(self.reach, workstream_id, &[("review.automated", event)], "review").await }.boxed()
    }

    fn log(&self, message: &str) {
        plugin_log(REVIEW_PLUGIN_ID, message);
    }
}

pub struct ReviewPlugin;

impl NativePlugin for ReviewPlugin {
    fn id(&self) -> &'static str {
        REVIEW_PLUGIN_ID
    }

    fn workflow(&self) -> Vec<NativeBinding> {
        REVIEW_SUBSCRIBES.iter().map(|event| NativeBinding { agent: REVIEW_AGENT.to_string(), event }).collect()
    }

    fn workflow_event<'a>(&'a self, reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>> {
        async move {
            let delivered = call.delivery.get("to").and_then(|node| serde_json::from_value::<ProjectWorkflowNode>(node.clone()).ok());
            let source_node_id = project_node(reach.db, call.project_id, REVIEW_AGENT).await?.map(|node| node.id);
            let live = Live { reach, node: delivered };
            review_workflow_event(&live, call.event, call.project_id, call.payload, source_node_id, &js::now_iso()).await
        }
        .boxed()
    }

    fn turns(&self) -> Vec<String> {
        vec![REVIEW_AGENT.to_string()]
    }

    fn turn_result<'a>(&'a self, reach: &'a Reach<'a>, result: &'a Value) -> BoxFuture<'a, Result<Value>> {
        async move { complete_review_turn(&Live { reach, node: None }, result, &js::now_iso()).await }.boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    const NOW: &str = "2026-11-24T00:00:00.000Z";

    #[derive(Default)]
    struct State {
        data: HashMap<(String, String), Value>,
        diff: Option<String>,
        ticket: Option<String>,
        merge_error: Option<String>,
        comments: Vec<String>,
        merges: Vec<ChangeRef>,
        queued: Vec<PreparedTurn>,
        emitted: Vec<Emission>,
        settings: Option<ReviewSettings>,
        ci: Option<PackageCi>,
        integrate_error: Option<String>,
        integrated: Vec<(String, String)>,
        retriggered: Vec<(String, String)>,
        notes: Vec<Value>,
        linked: bool,
        returned: Option<Value>,
        boards: Vec<BoardStatus>,
        rounds: HashMap<String, i64>,
        decided: Vec<Decided>,
        not_returned: Vec<String>,
        replaced: bool,
        tries_left: usize,
    }

    #[derive(Default)]
    struct Fake(Mutex<State>);

    impl Fake {
        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0.lock().unwrap()
        }
    }

    fn change() -> ChangeRef {
        ChangeRef { slug: "acme/app".into(), remote_url: "git@github.com:acme/app.git".into(), number: 7, sha: Some("abc".into()) }
    }

    impl ReviewPorts for Fake {
        fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>> {
            let value = self.state().data.get(&(collection.to_string(), key.to_string())).cloned().unwrap_or(Value::Null);
            async move { Ok(value) }.boxed()
        }
        fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>> {
            self.state().data.insert((collection.to_string(), key.to_string()), value);
            async { Ok(()) }.boxed()
        }
        fn delete<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<()>> {
            self.state().data.remove(&(collection.to_string(), key.to_string()));
            async { Ok(()) }.boxed()
        }
        fn read<'a>(&'a self, _project_id: &'a str, payload: &'a Value) -> BoxFuture<'a, Result<(String, ChangeRef), String>> {
            let diff = self.state().diff.clone().unwrap_or_else(|| "diff --git a/README.md b/README.md\n+hello\n".into());
            let readable = number_of(payload.get("number")).is_some();
            async move { if readable { Ok((diff, change())) } else { Err("The review needs the pull request number and repository.".into()) } }.boxed()
        }
        fn comment<'a>(&'a self, _change: &'a ChangeRef, body: &'a str) -> BoxFuture<'a, Result<(), String>> {
            self.state().comments.push(body.to_string());
            async { Ok(()) }.boxed()
        }
        fn merge<'a>(&'a self, change: &'a ChangeRef) -> BoxFuture<'a, Result<Option<String>, String>> {
            let mut state = self.state();
            let answer = match state.merge_error.clone() {
                Some(error) => Err(error),
                None => {
                    state.merges.push(change.clone());
                    Ok(Some("mergedsha".into()))
                }
            };
            async move { answer }.boxed()
        }
        fn enqueue<'a>(&'a self, project_id: &'a str, turn: PreparedTurn, pending: Value, _max_rounds: i64) -> BoxFuture<'a, Result<String, String>> {
            let mut state = self.state();
            if let Some(workstream) = &turn.workstream_id {
                *state.rounds.entry(workstream.clone()).or_default() += 1;
            }
            state.queued.push(turn);
            let id = format!("nturn_{}", state.queued.len());
            state.data.insert((PENDING.to_string(), format!("{project_id}:{id}")), pending);
            async move { Ok(id) }.boxed()
        }
        fn enqueue_again<'a>(&'a self, project_id: &'a str, _turn_id: &'a str, pending: &'a Value, _error: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
            let mut state = self.state();
            let next = (state.tries_left > 0).then(|| "nturn_again".to_string());
            if let Some(next) = &next {
                state.tries_left -= 1;
                state.data.insert((PENDING.to_string(), format!("{project_id}:{next}")), pending.clone());
            }
            async move { Ok(next) }.boxed()
        }
        fn round<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<Option<(i64, i64)>>> {
            let state = self.state();
            let max = state.settings.unwrap_or_default().max_rounds;
            let round = state.rounds.get(workstream_id).map(|round| (*round, max));
            async move { Ok(round) }.boxed()
        }
        fn decide<'a>(&'a self, _of: Of<'a>, decided: &'a Decided) -> BoxFuture<'a, Result<bool>> {
            let mut state = self.state();
            state.decided.push(decided.clone());
            let counts = !state.replaced;
            async move { Ok(counts) }.boxed()
        }
        fn not_returned<'a>(&'a self, _workstream_id: &'a str, why: &'a str) -> BoxFuture<'a, Result<()>> {
            self.state().not_returned.push(why.to_string());
            async { Ok(()) }.boxed()
        }
        fn cancelled<'a>(&'a self, _turn_id: &'a str, _reason: &'a str) -> BoxFuture<'a, Result<()>> {
            async { Ok(()) }.boxed()
        }
        fn handed_over<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<bool>> {
            let known = self.state().rounds.contains_key(workstream_id);
            async move { Ok(known) }.boxed()
        }
        fn emit<'a>(&'a self, _project_id: &'a str, emission: Emission) -> BoxFuture<'a, Result<Vec<Value>>> {
            let mut state = self.state();
            let answers = match emission.payload.get(RETURN_TO) {
                Some(back) if state.linked => vec![state.returned.clone().unwrap_or_else(|| json!({ "returned": true, "workstreamId": back["workstreamId"] }))],
                _ => Vec::new(),
            };
            state.emitted.push(emission);
            async move { Ok(answers) }.boxed()
        }
        fn returns_to_engineering<'a>(&'a self, _project_id: &'a str, _source_node_id: Option<&'a str>) -> BoxFuture<'a, Result<bool>> {
            let linked = self.state().linked;
            async move { Ok(linked) }.boxed()
        }
        fn board<'a>(&'a self, _project_id: &'a str, _payload: &'a Value, status: BoardStatus) -> BoxFuture<'a, Result<bool>> {
            self.state().boards.push(status);
            async { Ok(true) }.boxed()
        }
        fn ticket<'a>(&'a self, _project_id: &'a str, _payload: &'a Value) -> BoxFuture<'a, Result<Option<String>>> {
            let ticket = self.state().ticket.clone();
            async move { Ok(ticket) }.boxed()
        }
        fn settings<'a>(&'a self, _project_id: &'a str) -> BoxFuture<'a, Result<ReviewSettings>> {
            let settings = self.state().settings.unwrap_or(ReviewSettings { auto_merge: true, ..ReviewSettings::default() });
            async move { Ok(settings) }.boxed()
        }
        fn ci<'a>(&'a self, _payload: &'a Value) -> BoxFuture<'a, Option<PackageCi>> {
            let ci = self.state().ci;
            async move { ci }.boxed()
        }
        fn integrate<'a>(&'a self, workstream_id: &'a str, reviewed_head: &'a str) -> BoxFuture<'a, Result<Option<String>, String>> {
            let mut state = self.state();
            let answer = match state.integrate_error.clone() {
                Some(error) => Err(error),
                None => {
                    state.integrated.push((workstream_id.to_string(), reviewed_head.to_string()));
                    Ok(Some("mergedsha".into()))
                }
            };
            async move { answer }.boxed()
        }
        fn retrigger<'a>(&'a self, workstream_id: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
            self.state().retriggered.push((workstream_id.to_string(), text.to_string()));
            async { Ok(()) }.boxed()
        }
        fn note<'a>(&'a self, _workstream_id: &'a str, event: Value) -> BoxFuture<'a, Result<()>> {
            self.state().notes.push(event);
            async { Ok(()) }.boxed()
        }
        fn log(&self, _message: &str) {}
    }

    async fn run(fake: &Fake, event: &str, payload: Value) -> Value {
        review_workflow_event(fake, event, "prj_1", &payload, Some("review".into()), NOW).await.unwrap()
    }

    async fn finish(fake: &Fake, output: Value, status: &str) -> Value {
        let opened = run(fake, "pr.opened", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7, "sha": "sha_pr" })).await;
        assert_eq!(opened["state"], "agent_review");
        let turn_id = format!("nturn_{}", fake.state().queued.len());
        let error = if status == "failed" { json!("the harness stopped") } else { Value::Null };
        let result = json!({ "turnId": turn_id, "projectId": "prj_1", "agent": REVIEW_AGENT, "workstreamId": null, "status": status, "summary": null, "error": error, "output": output });
        complete_review_turn(fake, &result, "2026-11-24T00:01:00.000Z").await.unwrap()
    }

    #[test]
    fn pull_request_events_become_a_package_and_ci_events_keep_red_or_green() {
        assert!(matches!(signal_from_workflow_event("pr.opened", &json!({ "id": "pr_1", "paths": ["README.md"] })), Ok(ReviewSignal::PackageReady { .. })));
        let updated = signal_from_workflow_event("pr.updated", &json!({ "packageId": "pr_1", "paths": ["src/app.ts"], "verdict": { "outcome": "approve", "summary": "Ran it.", "verified": true } }));
        assert!(matches!(updated, Ok(ReviewSignal::Verdict { .. })));
        let ci = signal_from_workflow_event("ci.status_changed", &json!({ "id": "pr_1", "paths": ["README.md"], "status": "red", "scope": "main" })).unwrap();
        assert_eq!(serde_json::to_value(ci).unwrap(), json!({ "kind": "ci", "status": "red", "scope": "main", "package": { "id": "pr_1", "paths": ["README.md"], "ci": "red" } }));
        assert!(signal_from_workflow_event("pr.opened", &json!({ "paths": ["README.md"] })).is_err());
        assert!(signal_from_workflow_event("ci.status_changed", &json!({ "id": "pr_1", "status": "pending" })).is_err());
    }

    #[tokio::test]
    async fn an_opened_low_risk_pull_request_is_queued_for_the_agent_and_announced() {
        let fake = Fake::default();
        fake.state().diff = Some("FIXME: later\n".into());
        let result = run(&fake, "pr.opened", json!({ "id": "pr_1", "paths": ["src/app.ts"], "title": "Say hello", "ci": "green", "number": 7, "sha": "sha_pr", "workstreamId": "ws_1" })).await;
        assert_eq!((result["state"].as_str(), result["merge"].as_bool()), (Some("agent_review"), Some(false)));
        let state = fake.state();
        assert_eq!(state.emitted.len(), 1);
        assert_eq!((state.emitted[0].kind, state.emitted[0].source_node_id.as_deref(), &state.emitted[0].payload["state"]), ("work.state_changed", Some("review"), &json!("agent_review")));
        assert!(state.queued[0].objective.contains("FIXME") && state.queued[0].objective.contains("Say hello"));
        assert_eq!(state.queued[0].workstream_id.as_deref(), Some("ws_1"));
        assert!(state.comments.is_empty() && state.merges.is_empty(), "queuing does not wait for the verdict");
    }

    #[tokio::test]
    async fn the_agent_is_told_what_the_ticket_asks_for_even_when_the_event_carries_only_a_title() {
        let fake = Fake::default();
        fake.state().ticket = Some("Reviews fail\n\nRun the review in the engineer's checkout.".into());
        run(&fake, "pr.opened", json!({ "id": "pr_1", "paths": ["src/app.ts"], "title": "Reviews fail", "ci": "green", "number": 7, "sha": "sha_pr", "workstreamId": "ws_1" })).await;
        let objective = fake.state().queued[0].objective.clone();
        assert!(objective.contains("Run the review in the engineer's checkout."), "{objective}");
        assert_eq!(objective.matches("Reviews fail").count(), 1, "a title the ticket repeats is not said twice: {objective}");
    }

    #[tokio::test]
    async fn a_package_whose_diff_cannot_be_read_goes_to_a_person() {
        let fake = Fake::default();
        let result = run(&fake, "pr.opened", json!({ "id": "pr_1", "paths": ["README.md"] })).await;
        assert_eq!((result["state"].as_str(), result["merge"].as_bool()), (Some("human_review"), Some(false)));
        assert!(result["summary"].as_str().unwrap().contains("person"));
    }

    #[tokio::test]
    async fn red_ci_or_an_unverified_approval_holds_the_merge() {
        let fake = Fake::default();
        assert_eq!(run(&fake, "ci.status_changed", json!({ "id": "pr_1", "paths": ["src/auth/login.ts"], "status": "red" })).await["state"], "waiting_on_ci");
        let unverified = run(&fake, "pr.updated", json!({ "id": "pr_2", "paths": ["README.md"], "ci": "green", "verdict": { "outcome": "approve", "summary": "Looks fine.", "verified": false } })).await;
        assert_eq!((unverified["state"].as_str(), unverified["merge"].as_bool()), (Some("human_review"), Some(false)));
    }

    #[tokio::test]
    async fn a_verified_approval_merges_and_a_later_push_is_classified_again() {
        let fake = Fake::default();
        let first = run(&fake, "pr.updated", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7, "sha": "sha_pr", "verdict": { "outcome": "approve", "summary": "Ran the app.", "verified": true } })).await;
        assert_eq!((first["state"].as_str(), first["merge"].as_bool()), (Some("merged"), Some(true)));
        assert_eq!(fake.state().merges.len(), 1);
        let again = run(&fake, "pr.updated", json!({ "id": "pr_1", "paths": ["src/auth/login.ts"], "ci": "green" })).await;
        assert_eq!((again["risk"].as_str(), again["merge"].as_bool()), (Some("high"), Some(false)));
        let log = fake.state().data.get(&(LOG.to_string(), "prj_1:pr_1".to_string())).cloned().unwrap();
        assert_eq!(log.as_array().unwrap().len(), 2, "every step is in the audit log");
        assert_eq!(log[1]["event"], "pr.updated");
    }

    #[tokio::test]
    async fn green_ci_releases_a_held_approval_and_auto_merge_can_be_turned_off() {
        let fake = Fake::default();
        let held = run(&fake, "pr.updated", json!({ "id": "pr_1", "paths": ["src/app.ts"], "ci": "pending", "number": 7, "sha": "sha_pr", "verdict": { "outcome": "approve", "summary": "Ran it.", "verified": true } })).await;
        assert_eq!(held["state"], "approved");
        assert_eq!(run(&fake, "ci.status_changed", json!({ "id": "pr_1", "paths": ["src/app.ts"], "status": "green", "number": 7, "sha": "sha_pr" })).await["state"], "merged");
        fake.state().data.insert((POLICY.into(), "prj_1".into()), json!({ "autoMerge": false }));
        let kept = run(&fake, "pr.updated", json!({ "id": "pr_2", "paths": ["README.md"], "verdict": { "outcome": "approve", "summary": "Ran it.", "verified": true } })).await;
        assert_eq!((kept["state"].as_str(), kept["merge"].as_bool()), (Some("approved"), Some(false)));
    }

    #[tokio::test]
    async fn a_payload_without_a_package_id_is_refused_and_emits_nothing() {
        let fake = Fake::default();
        assert_eq!(run(&fake, "pr.opened", json!({ "paths": ["README.md"] })).await, json!({ "ok": false, "error": "A review event needs a package id." }));
        assert!(fake.state().emitted.is_empty());
    }

    #[tokio::test]
    async fn a_request_changes_verdict_posts_feedback_and_sends_the_ticket_back() {
        let fake = Fake::default();
        let result = finish(&fake, json!({ "outcome": "request_changes", "summary": "Remove the FIXME.", "comments": ["The diff still contains FIXME."], "appRunPassed": false }), "completed").await;
        assert_eq!(result["state"], "changes_requested");
        let state = fake.state();
        assert!(state.comments[0].contains("FIXME"));
        let ticket = state.emitted.iter().find(|emission| emission.kind == "ticket.ready").expect("ticket.ready");
        assert_eq!(ticket.source_node_id.as_deref(), Some("review"));
        assert!(state.merges.is_empty());
        assert!(!state.data.contains_key(&(PENDING.to_string(), "prj_1:nturn_1".to_string())), "the pending note is gone");
    }

    async fn finish_denied(fake: &Fake, output: Value, denied: Value) -> Value {
        run(fake, "pr.opened", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7, "sha": "sha_pr", "workstreamId": "ws_1" })).await;
        let result = json!({ "turnId": format!("nturn_{}", fake.state().queued.len()), "projectId": "prj_1", "agent": REVIEW_AGENT, "status": "completed", "accessDenied": denied, "output": output });
        complete_review_turn(fake, &result, "2026-11-24T00:01:00.000Z").await.unwrap()
    }

    #[tokio::test]
    async fn a_review_that_says_it_is_blocked_on_access_goes_to_a_person_not_back_to_engineering() {
        let fake = Fake::default();
        let blocked = json!({ "outcome": "blocked", "summary": "cargo test and gh pr checks were refused.", "comments": [], "appRunPassed": false });
        let result = finish_denied(&fake, blocked, json!([])).await;
        assert_eq!((result["state"].as_str(), result["action"].as_str()), (Some("human_review"), Some("route_human")));
        assert!(result["summary"].as_str().unwrap().contains("blocked on access"));
        let state = fake.state();
        assert!(state.comments.is_empty() && state.merges.is_empty() && state.retriggered.is_empty());
        assert!(state.emitted.iter().all(|emission| emission.kind != "ticket.ready"), "nothing goes back to engineering");
    }

    #[tokio::test]
    async fn a_refused_command_alone_never_makes_a_review_blocked() {
        let fake = Fake::default();
        let denied = json!(["`sudo make install` (restricted operation elevated-privileges)"]);
        let result = finish_denied(&fake, json!({ "outcome": "request_changes", "summary": "The parser drops quoted separators.", "comments": ["Fix the parser."], "appRunPassed": true }), denied.clone()).await;
        assert_eq!(result["state"], "changes_requested");
        assert!(!result["summary"].as_str().unwrap().contains("blocked on access"));
        let fake = Fake::default();
        let blocked = json!({ "outcome": "blocked", "summary": "The staging database was unreachable.", "comments": [], "appRunPassed": false });
        let result = finish_denied(&fake, blocked, denied).await;
        assert_eq!(result["state"], "human_review");
        assert!(result["summary"].as_str().unwrap().contains("Refused: `sudo make install` (restricted operation elevated-privileges)"), "{}", result["summary"]);
    }

    #[tokio::test]
    async fn a_request_for_changes_with_nothing_refused_still_goes_back_to_engineering() {
        let fake = Fake::default();
        let result = finish_denied(&fake, changes(), json!([])).await;
        assert_eq!(result["state"], "changes_requested");
    }

    #[tokio::test]
    async fn a_verified_approval_with_green_ci_merges_through_the_forge() {
        let fake = Fake::default();
        let result = finish(&fake, json!({ "outcome": "approve", "summary": "Ran the app.", "comments": [], "appRunPassed": true }), "completed").await;
        assert_eq!((result["state"].as_str(), result["merge"].as_bool(), result["event"].as_str()), (Some("merged"), Some(true), Some("review.completed")));
        assert_eq!(fake.state().merges[0].number, 7);
        assert!(result["summary"].as_str().unwrap().contains("mergedsha"));
    }

    #[tokio::test]
    async fn a_missing_or_failed_review_output_goes_to_a_person() {
        let fake = Fake::default();
        assert_eq!(finish(&fake, Value::Null, "completed").await["state"], "human_review");
        let failed = finish(&fake, json!({ "outcome": "approve", "summary": "Ran the app.", "comments": [], "appRunPassed": true }), "failed").await;
        assert_eq!(failed["state"], "human_review");
        assert!(failed["summary"].as_str().unwrap().contains("harness stopped"));
        assert!(fake.state().merges.is_empty());
    }

    #[tokio::test]
    async fn a_review_cancelled_because_its_change_merged_goes_to_no_one() {
        let fake = Fake::default();
        let finished = finish(&fake, Value::Null, "cancelled").await;
        assert_eq!((finished["ok"].as_bool(), finished["cancelled"].as_bool()), (Some(true), Some(true)));
        let state = fake.state();
        assert_eq!(state.emitted.len(), 1, "only the opening was announced: {:?}", state.emitted.iter().map(|emission| &emission.payload["state"]).collect::<Vec<_>>());
        assert!(!state.data.contains_key(&(PENDING.to_string(), "prj_1:nturn_1".to_string())), "the pending turn is gone");
        assert!(state.merges.is_empty() && state.notes.is_empty());
    }

    #[tokio::test]
    async fn a_forge_error_on_merge_fails_closed_and_claims_no_merge() {
        let fake = Fake::default();
        fake.state().merge_error = Some("required check failed".into());
        let result = run(&fake, "pr.updated", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7, "sha": "sha_pr", "verdict": { "outcome": "approve", "summary": "Ran the app.", "verified": true } })).await;
        assert_eq!((result["state"].as_str(), result["merge"].as_bool()), (Some("human_review"), Some(false)));
        assert!(result["summary"].as_str().unwrap().contains("required check failed"));
    }

    #[tokio::test]
    async fn turning_auto_merge_off_leaves_an_approval_unmerged() {
        let fake = Fake::default();
        fake.state().data.insert((POLICY.into(), "prj_1".into()), json!({ "autoMerge": false }));
        let finished = finish(&fake, json!({ "outcome": "approve", "summary": "Ran the app.", "comments": [], "appRunPassed": true }), "completed").await;
        assert_eq!(finished["merge"], false);
        assert!(fake.state().merges.is_empty());
    }

    async fn finish_on_workstream(fake: &Fake, package: &str, output: Value) -> Value {
        finish_with_checkout(fake, package, output, Value::Null).await
    }

    async fn finish_with_checkout(fake: &Fake, package: &str, output: Value, checkout: Value) -> Value {
        finish_change(fake, package, "README.md", output, checkout).await
    }

    async fn finish_change(fake: &Fake, package: &str, path: &str, output: Value, checkout: Value) -> Value {
        let payload = json!({ "id": package, "paths": [path], "number": 7, "sha": "sha_pr", "workstreamId": "ws_1" });
        assert_eq!(run(fake, "pr.updated", payload).await["state"], "agent_review");
        let turn_id = format!("nturn_{}", fake.state().queued.len());
        let result = json!({ "turnId": turn_id, "projectId": "prj_1", "agent": REVIEW_AGENT, "status": "completed", "output": output, "checkout": checkout });
        complete_review_turn(fake, &result, "2026-11-24T00:01:00.000Z").await.unwrap()
    }

    fn changes() -> Value {
        json!({ "outcome": "request_changes", "summary": "Remove the FIXME.", "comments": ["It is still in the diff."], "appRunPassed": false })
    }

    fn approval() -> Value {
        json!({ "outcome": "approve", "summary": "Ran the app.", "comments": [], "appRunPassed": true })
    }

    fn node(auto_merge: bool, retrigger: bool, max_rounds: i64) -> Option<ReviewSettings> {
        Some(ReviewSettings { auto_merge, retrigger, max_rounds })
    }

    #[test]
    fn the_node_options_default_to_off_with_three_rounds() {
        assert_eq!(ReviewSettings::from_config(None), ReviewSettings { auto_merge: false, retrigger: false, max_rounds: 3 });
        let config: indexmap::IndexMap<String, Value> = [("auto-merge".to_string(), json!(true)), ("max-rounds".to_string(), json!(5)), ("retrigger".to_string(), json!("yes"))].into_iter().collect();
        assert_eq!(ReviewSettings::from_config(Some(&config)), ReviewSettings { auto_merge: true, retrigger: false, max_rounds: 5 });
        let bad: indexmap::IndexMap<String, Value> = [("max-rounds".to_string(), json!(0))].into_iter().collect();
        assert_eq!(ReviewSettings::from_config(Some(&bad)).max_rounds, 3);
    }

    #[tokio::test]
    async fn with_the_node_options_off_a_changes_requested_review_and_an_approval_change_nothing_on_their_own() {
        let fake = Fake::default();
        fake.state().settings = Some(ReviewSettings::default());
        assert_eq!(finish_on_workstream(&fake, "ws_1", changes()).await["state"], "changes_requested");
        let approved = finish_on_workstream(&fake, "ws_1", approval()).await;
        assert_eq!((approved["state"].as_str(), approved["merge"].as_bool()), (Some("approved"), Some(false)));
        let state = fake.state();
        assert!(state.retriggered.is_empty() && state.integrated.is_empty() && state.merges.is_empty());
        assert!(state.notes.is_empty(), "nothing automatic happened, so nothing is shown: {:?}", state.notes);
    }

    #[tokio::test]
    async fn a_changes_requested_review_reruns_engineering_with_its_comments_until_the_round_limit() {
        let fake = Fake::default();
        fake.state().settings = node(false, true, 3);
        for round in 1..=2 {
            let result = finish_on_workstream(&fake, "ws_1", changes()).await;
            assert_eq!(result["state"], "changes_requested");
            let state = fake.state();
            let (workstream, seed) = state.retriggered.last().unwrap();
            assert_eq!(workstream, "ws_1");
            assert!(seed.contains("It is still in the diff.") && seed.contains(&format!("round {round} of 3")), "{seed}");
            assert_eq!((&state.notes.last().unwrap()["action"], &state.notes.last().unwrap()["round"], &state.notes.last().unwrap()["maxRounds"]), (&json!("retrigger"), &json!(round), &json!(3)));
        }
        let stopped = finish_on_workstream(&fake, "ws_1", changes()).await;
        assert_eq!(stopped["state"], "human_review");
        let state = fake.state();
        assert_eq!(state.retriggered.len(), 2, "the third round is the last");
        let note = state.notes.last().unwrap();
        assert_eq!((&note["action"], &note["round"], &note["maxRounds"]), (&json!("round_limit"), &json!(3), &json!(3)));
        assert_eq!(state.decided.iter().map(|decided| decided.decision).collect::<Vec<_>>(), [Decision::Return, Decision::Return, Decision::OutOfRounds]);
        assert!(note["message"].as_str().unwrap().contains("waiting for you"));
    }

    #[tokio::test]
    async fn a_high_risk_change_gets_its_rounds_and_then_a_person_whatever_ci_says() {
        for ci in [None, Some(PackageCi::Green), Some(PackageCi::Red)] {
            let fake = Fake::default();
            fake.state().settings = node(ci.is_some(), true, 3);
            fake.state().ci = ci;
            let sent_back = finish_change(&fake, "ws_1", "src/auth/login.ts", changes(), Value::Null).await;
            assert_eq!((sent_back["state"].as_str(), sent_back["risk"].as_str()), (Some("changes_requested"), Some("high")));
            assert_eq!(fake.state().retriggered.len(), 1);
            finish_change(&fake, "ws_1", "src/auth/login.ts", approval(), Value::Null).await;
            let state = fake.state();
            assert!(state.queued[0].objective.contains("This change is high risk") && state.queued[0].objective.contains("what they should look at"), "{}", state.queued[0].objective);
            let last = state.decided.last().unwrap();
            assert_eq!(last.decision, Decision::NeedsPerson, "{ci:?}");
            assert!(last.said.contains("because it is high risk") && last.said.contains("Ran the app."), "{}", last.said);
            assert!(!state.comments.last().unwrap().contains("Review approved"), "{:?}", state.comments);
            assert!(state.integrated.is_empty() && state.merges.is_empty());
            assert_eq!(state.notes.last().unwrap()["action"], if ci.is_some() { "merge_blocked" } else { "needs_person" });
        }
    }

    #[tokio::test]
    async fn an_approval_without_running_the_app_leaves_the_change_to_a_person() {
        for ci in [None, Some(PackageCi::Red)] {
            let fake = Fake::default();
            fake.state().settings = node(ci.is_some(), false, 3);
            fake.state().ci = ci;
            finish_on_workstream(&fake, "ws_1", json!({ "outcome": "approve", "summary": "Reads well.", "comments": [], "appRunPassed": false })).await;
            let state = fake.state();
            let last = state.decided.last().unwrap();
            assert_eq!(last.decision, Decision::NeedsPerson, "{ci:?}");
            assert!(last.said.contains("without running the app") && last.said.contains("Reads well."), "{}", last.said);
        }
    }

    #[tokio::test]
    async fn a_review_that_broke_off_starts_again_until_its_tries_are_used() {
        let fake = Fake::default();
        fake.state().tries_left = 1;
        let retried = finish(&fake, Value::Null, "failed").await;
        assert_eq!((&retried["retried"], &retried["turnId"]), (&json!(true), &json!("nturn_again")));
        assert!(fake.state().decided.is_empty() && fake.state().emitted.len() == 1);
        let result = json!({ "turnId": "nturn_again", "projectId": "prj_1", "agent": REVIEW_AGENT, "status": "failed", "error": "the harness stopped" });
        assert_eq!(complete_review_turn(&fake, &result, NOW).await.unwrap()["state"], "human_review");
        assert_eq!(fake.state().decided[0].decision, Decision::NeedsPerson);
    }

    #[tokio::test]
    async fn a_verdict_on_replaced_work_says_and_does_nothing() {
        let fake = Fake::default();
        fake.state().settings = node(false, true, 3);
        fake.state().replaced = true;
        assert_eq!(finish_on_workstream(&fake, "ws_1", changes()).await["replaced"], true);
        let state = fake.state();
        assert!(state.comments.is_empty() && state.retriggered.is_empty() && state.notes.is_empty());
        assert_eq!(state.emitted.len(), 1, "only the opening was announced");
    }

    #[tokio::test]
    async fn ci_starts_no_review_of_work_that_is_or_was_in_review() {
        let fake = Fake::default();
        fake.state().settings = node(false, false, 3);
        let ci = |status: &str| json!({ "id": "ws_1", "workstreamId": "ws_1", "status": status, "number": 7, "sha": "sha_pr" });
        let opened = json!({ "id": "ws_1", "paths": ["README.md"], "number": 7, "sha": "sha_pr", "workstreamId": "ws_1" });
        run(&fake, "pr.opened", opened).await;
        assert_eq!(run(&fake, "ci.status_changed", ci("green")).await["held"], true, "a review is running");
        run(&fake, "ci.status_changed", ci("red")).await;
        assert_eq!(run(&fake, "ci.status_changed", ci("green")).await["held"], true, "and red CI in between does not change that");
        assert_eq!(fake.state().queued.len(), 1);
    }

    #[tokio::test]
    async fn an_approval_merges_the_workstream_only_when_the_forge_reads_ci_green() {
        let fake = Fake::default();
        fake.state().settings = node(true, false, 3);
        fake.state().ci = Some(PackageCi::Green);
        let merged = finish_on_workstream(&fake, "ws_1", approval()).await;
        assert_eq!((merged["state"].as_str(), merged["merge"].as_bool()), (Some("merged"), Some(true)));
        {
            let state = fake.state();
            assert_eq!(state.integrated, [("ws_1".to_string(), "sha_pr".to_string())]);
            assert!(state.merges.is_empty(), "the workstream's own merge is the one that runs");
            assert_eq!(state.notes.last().unwrap()["action"], "merge");
        }
        fake.state().ci = Some(PackageCi::Pending);
        let waiting = finish_on_workstream(&fake, "ws_2", approval()).await;
        assert_eq!((waiting["state"].as_str(), waiting["merge"].as_bool()), (Some("approved"), Some(false)));
        let state = fake.state();
        assert_eq!(state.integrated.len(), 1);
        let note = state.notes.last().unwrap();
        assert_eq!(note["action"], "merge_blocked");
        assert!(note["message"].as_str().unwrap().contains("CI is green"), "{note}");
    }

    fn checkout(head: Option<&str>) -> Value {
        json!({ "branch": "review/nturn_1", "baseSha": "sha_reviewed", "headSha": head })
    }

    #[tokio::test]
    async fn an_approval_merges_only_the_commit_the_review_checked_out() {
        let fake = Fake::default();
        fake.state().settings = node(true, false, 3);
        fake.state().ci = Some(PackageCi::Green);
        let merged = finish_with_checkout(&fake, "ws_1", approval(), checkout(None)).await;
        assert_eq!((merged["state"].as_str(), merged["reviewedHead"].as_str()), (Some("merged"), Some("sha_reviewed")));
        assert_eq!(fake.state().integrated, [("ws_1".to_string(), "sha_reviewed".to_string())]);

        let fake = Fake::default();
        run(&fake, "pr.opened", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7, "sha": "sha_pr" })).await;
        let result = json!({ "turnId": "nturn_1", "projectId": "prj_1", "agent": REVIEW_AGENT, "status": "completed", "output": approval(), "checkout": checkout(None) });
        assert_eq!(complete_review_turn(&fake, &result, NOW).await.unwrap()["state"], "merged");
        assert_eq!(fake.state().merges[0].sha.as_deref(), Some("sha_reviewed"), "the forge is asked to merge the reviewed commit, not the live head");
    }

    #[tokio::test]
    async fn an_approval_that_names_no_reviewed_commit_is_not_merged() {
        let fake = Fake::default();
        let result = run(&fake, "pr.updated", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7, "verdict": { "outcome": "approve", "summary": "Ran the app.", "verified": true } })).await;
        assert_eq!((result["state"].as_str(), result["merge"].as_bool()), (Some("human_review"), Some(false)));
        assert!(result["summary"].as_str().unwrap().contains("does not record which commit it approved"), "{}", result["summary"]);
        assert!(fake.state().merges.is_empty());
    }

    #[tokio::test]
    async fn a_reviewers_commits_are_offered_as_a_suggestion_and_never_merged() {
        let fake = Fake::default();
        fake.state().settings = node(true, true, 3);
        fake.state().ci = Some(PackageCi::Green);
        finish_with_checkout(&fake, "ws_1", approval(), checkout(Some("sha_suggested"))).await;
        {
            let state = fake.state();
            assert_eq!(state.integrated, [("ws_1".to_string(), "sha_reviewed".to_string())], "the suggestion is not merged with the pull request");
            let note = state.notes.iter().find(|note| note["action"] == "suggestion").expect("the workstream is told about the suggestion");
            assert!(note["message"].as_str().unwrap().contains("`review/nturn_1` (head sha_suggested)"), "{note}");
            assert!(state.comments.last().unwrap().contains("review/nturn_1"), "the approval comment names the branch");
        }
        finish_with_checkout(&fake, "ws_1", changes(), checkout(Some("sha_suggested"))).await;
        let state = fake.state();
        let (_, seed) = state.retriggered.last().unwrap();
        assert!(seed.contains("review/nturn_1") && seed.contains("cherry-pick"), "engineering gets the suggestion with the comments: {seed}");
    }

    #[tokio::test]
    async fn a_review_that_committed_nothing_suggests_nothing() {
        let fake = Fake::default();
        fake.state().settings = node(false, false, 3);
        finish_with_checkout(&fake, "ws_1", approval(), checkout(Some("sha_reviewed"))).await;
        finish_with_checkout(&fake, "ws_1", approval(), checkout(None)).await;
        let state = fake.state();
        assert!(state.notes.iter().all(|note| note["action"] != "suggestion"), "{:?}", state.notes);
        assert!(state.comments.iter().all(|comment| !comment.contains("review/")));
    }

    #[tokio::test]
    async fn a_conflict_or_refusal_reports_why_the_approved_change_was_not_merged() {
        let fake = Fake::default();
        fake.state().settings = node(true, false, 3);
        fake.state().ci = Some(PackageCi::Green);
        fake.state().integrate_error = Some("The change request is conflicting on the provider; resolve the conflict before merging.".into());
        let result = finish_on_workstream(&fake, "ws_1", approval()).await;
        assert_eq!((result["state"].as_str(), result["merge"].as_bool()), (Some("human_review"), Some(false)));
        assert!(result["summary"].as_str().unwrap().contains("conflicting"));
        let state = fake.state();
        assert_eq!(state.notes.last().unwrap()["action"], "merge_blocked");
        assert!(state.notes.last().unwrap()["message"].as_str().unwrap().contains("conflicting"));
    }

    #[tokio::test]
    async fn red_ci_read_from_the_forge_holds_an_approval() {
        let fake = Fake::default();
        fake.state().settings = node(true, false, 3);
        fake.state().ci = Some(PackageCi::Red);
        let result = finish_on_workstream(&fake, "ws_1", approval()).await;
        assert_eq!((result["state"].as_str(), result["merge"].as_bool()), (Some("waiting_on_ci"), Some(false)));
        assert!(fake.state().integrated.is_empty());
    }

    fn returned_work(fake: &Fake) -> Vec<Value> {
        fake.state().emitted.iter().filter(|emission| emission.kind == "work.state_changed").filter_map(|emission| emission.payload.get(RETURN_TO).cloned()).collect()
    }

    #[tokio::test]
    async fn changes_requested_go_back_along_the_link_to_the_same_workstream_and_the_next_push_is_reviewed_again() {
        let fake = Fake::default();
        fake.state().settings = node(false, false, 2);
        fake.state().linked = true;
        let first = finish_on_workstream(&fake, "ws_1", changes()).await;
        assert_eq!(first["state"], "changes_requested");
        let returned = returned_work(&fake);
        assert_eq!(returned.len(), 1);
        assert_eq!((returned[0]["workstreamId"].as_str(), returned[0]["actorId"].as_str()), (Some("ws_1"), Some("review")));
        let message = returned[0]["message"].as_str().unwrap();
        assert!(message.contains("It is still in the diff.") && message.contains("round 1 of 2"), "{message}");
        assert_eq!(fake.state().decided[0], Decided { decision: Decision::Return, said: "Remove the FIXME.\n\nIt is still in the diff.".into(), message: Some(message.to_string()), reviewed_head: Some("sha_pr".into()) });
        {
            let state = fake.state();
            assert!(state.retriggered.is_empty(), "the link carries it, not a direct message");
            assert_eq!((&state.notes.last().unwrap()["action"], &state.notes.last().unwrap()["round"]), (&json!("returned"), &json!(1)));
            let announced = state.emitted.iter().rev().find(|emission| emission.kind == "work.state_changed").unwrap();
            assert_eq!((announced.source_node_id.as_deref(), &announced.payload["state"]), (Some("review"), &json!("changes_requested")));
        }
        let again = run(&fake, "pr.updated", json!({ "id": "ws_1", "paths": ["README.md"], "number": 7, "sha": "sha_pr", "workstreamId": "ws_1" })).await;
        assert_eq!(again["state"], "agent_review");
        assert_eq!(fake.state().queued.len(), 2, "the second iteration queues a second review turn");
    }

    #[tokio::test]
    async fn the_round_limit_stops_returned_work_and_asks_a_person() {
        let fake = Fake::default();
        fake.state().settings = node(false, false, 2);
        fake.state().linked = true;
        assert_eq!(finish_on_workstream(&fake, "ws_1", changes()).await["state"], "changes_requested");
        let stopped = finish_on_workstream(&fake, "ws_1", changes()).await;
        assert_eq!(stopped["state"], "human_review");
        assert!(stopped["summary"].as_str().unwrap().contains("waiting for you"));
        assert_eq!(returned_work(&fake).len(), 1, "the last request for changes is not sent back");
        let note = fake.state().notes.last().cloned().unwrap();
        assert_eq!((&note["action"], &note["round"], &note["maxRounds"]), (&json!("round_limit"), &json!(2), &json!(2)));
    }

    #[tokio::test]
    async fn returned_work_engineering_did_not_take_goes_to_a_person() {
        let fake = Fake::default();
        fake.state().settings = node(false, true, 3);
        fake.state().linked = true;
        fake.state().returned = Some(json!({ "returned": false, "workstreamId": "ws_1", "error": "the workstream is archived" }));
        finish_on_workstream(&fake, "ws_1", changes()).await;
        let state = fake.state();
        assert!(state.retriggered.is_empty(), "the link was the way back, so the retrigger fallback does not also run");
        assert_eq!(state.not_returned, ["the workstream is archived"]);
        let note = state.notes.last().unwrap();
        assert_eq!(note["action"], "return_failed");
        assert!(note["message"].as_str().unwrap().contains("the workstream is archived"));
    }

    #[tokio::test]
    async fn without_the_link_the_retrigger_option_still_continues_the_workstream() {
        let fake = Fake::default();
        fake.state().settings = node(false, true, 3);
        finish_on_workstream(&fake, "ws_1", changes()).await;
        assert!(returned_work(&fake).is_empty());
        assert_eq!(fake.state().retriggered.len(), 1);
    }

    #[tokio::test]
    async fn an_approval_is_posted_on_the_change_and_moves_the_ticket_to_the_decided_status() {
        let fake = Fake::default();
        fake.state().settings = node(false, false, 3);
        let approved = finish_on_workstream(&fake, "ws_1", approval()).await;
        assert_eq!((approved["state"].as_str(), approved["boardStatus"].as_str()), (Some("approved"), Some("in_review")));
        {
            let state = fake.state();
            assert_eq!(state.comments.last().map(String::as_str), Some("Review approved: Ran the app."));
            assert_eq!(state.boards, [BoardStatus::InReview]);
        }
        fake.state().settings = node(true, false, 3);
        fake.state().ci = Some(PackageCi::Green);
        let merged = finish_on_workstream(&fake, "ws_2", approval()).await;
        assert_eq!(merged["state"], "merged");
        assert_eq!(fake.state().boards.last(), Some(&BoardStatus::Done));
    }

    #[tokio::test]
    async fn green_pull_request_ci_with_the_workstream_releases_a_held_approval() {
        let fake = Fake::default();
        fake.state().settings = node(true, false, 3);
        fake.state().ci = Some(PackageCi::Pending);
        assert_eq!(finish_on_workstream(&fake, "ws_1", approval()).await["state"], "approved");
        let green = run(&fake, "ci.status_changed", json!({ "id": "ws_1", "workstreamId": "ws_1", "status": "green", "scope": "pull_request", "number": 7, "sha": "sha_pr" })).await;
        assert_eq!((green["state"].as_str(), green["merge"].as_bool()), (Some("merged"), Some(true)));
        assert_eq!(fake.state().integrated, [("ws_1".to_string(), "sha_pr".to_string())]);
    }

    #[tokio::test]
    async fn a_returned_fix_pushed_on_a_workflow_with_only_the_pr_opened_line_is_reviewed_again() {
        use crate::domain::workflow_dispatch::change_update_event;
        use autopilot_contracts::workflow_events::route_workflow_event;
        let mut workflow = autopilot_contracts::project_workflow::default_project_workflow().clone();
        workflow.nodes.push(serde_json::from_value(json!({ "id": "review", "title": "Review", "plugin": REVIEW_PLUGIN_ID, "agent": REVIEW_AGENT, "order": 4, "lead": false })).unwrap());
        workflow.links.push(serde_json::from_value(json!({ "from": "engineering", "to": "review", "trigger": "pr.opened" })).unwrap());
        let reaches_review = |event: &str| route_workflow_event(&workflow, event, Some("engineering")).iter().any(|delivery| delivery.from.is_some() && delivery.to_id == "review");

        let fake = Fake::default();
        fake.state().settings = node(false, true, 3);
        let opened = json!({ "id": "ws_a6789536bc", "workstreamId": "ws_a6789536bc", "paths": ["apps/worker/src/turns.rs"], "number": 946 });
        assert!(reaches_review("pr.opened"));
        assert_eq!(run(&fake, "pr.opened", opened.clone()).await["state"], "agent_review");

        let result = json!({ "turnId": "nturn_1", "projectId": "prj_1", "agent": REVIEW_AGENT, "status": "completed", "output": changes() });
        assert_eq!(complete_review_turn(&fake, &result, NOW).await.unwrap()["state"], "changes_requested");
        assert_eq!(fake.state().retriggered.iter().map(|(workstream, _)| workstream.as_str()).collect::<Vec<_>>(), ["ws_a6789536bc"]);

        assert!(!reaches_review("pr.updated"), "the failure: a push announced as pr.updated goes nowhere");
        let pushed = change_update_event(&workflow, Some("engineering"));
        assert_eq!(pushed, "pr.opened");
        assert!(reaches_review(pushed));

        let mut push = opened.clone();
        push["sha"] = json!("d632d3a");
        let again = run(&fake, pushed, push).await;
        assert_eq!(again["state"], "agent_review", "{again}");
        let state = fake.state();
        assert_eq!(state.queued.len(), 2, "a second review turn is queued");
        assert_eq!(state.queued[1].workstream_id.as_deref(), Some("ws_a6789536bc"));
    }

    #[test]
    fn a_verdict_needs_an_outcome_a_summary_and_whether_the_app_ran() {
        assert!(verdict_from_output(&json!({ "outcome": "approve", "summary": "ok", "appRunPassed": true })).is_ok());
        assert!(verdict_from_output(&json!({ "outcome": "comment", "summary": "ok", "appRunPassed": true })).is_err());
        assert!(verdict_from_output(&json!({ "outcome": "approve", "summary": " ", "appRunPassed": true })).is_err());
        assert!(verdict_from_output(&json!({ "outcome": "approve", "summary": "ok" })).is_err());
        assert_eq!(number_of(Some(&json!("7"))), Some(7));
        assert_eq!(number_of(Some(&json!(0))), None);
        assert_eq!(number_of(Some(&json!(1.5))), None);
    }
}
