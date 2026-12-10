//! The review plugin (`autopilot.review`), native in the server.
//!
//! A project opts in by listing `autopilot.review/agent` and linking
//! `pr.opened`, `pr.updated` or `ci.status_changed` to it. Each event is
//! classified and routed (`review_route`); a step for the review agent reads
//! the diff and queues a worker turn, and the turn's verdict is routed again.
//! A request for changes is posted on the change request; when the project
//! links the review's `work.state_changed` to Engineering, the comments go
//! back along that link to the engineering workstream that opened the pull
//! request (`returnTo`), which fixes them and pushes, and the push
//! (`pr.updated`) brings the change to review again. The node's
//! `max-rounds` bounds how often that happens before a person is asked. An
//! approval is posted on the change request, moves the ticket to the board
//! status the review decided, and is merged through the forge when it may.
//! Any forge or harness failure leaves the package with a person.

use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde_json::{json, Value};

use super::native::{plugin_log, project_node, NativeBinding, NativePlugin, NativeStorage, WorkflowCall};
use super::review_route::{
    clip_summary, parse_review_policy, route_review, BoardStatus, CiScope, PackageCi, ReviewAction, ReviewDecisionRecord, ReviewPolicy, ReviewSignal, ReviewState, ReviewVerdict, VerdictOutcome,
    WorkPackage,
};
use crate::domain::hosted_commands::Reach;
use crate::domain::workflow_dispatch::{deliver_workflow_event_on, return_to_engineering, RETURN_TO, WorkflowEvent};
use crate::plugin_host::Provider;

pub const REVIEW_PLUGIN_ID: &str = "autopilot.review";
/// The container a project opts into. Installing the plugin does not add it.
pub const REVIEW_AGENT: &str = "autopilot.review/agent";
const REVIEW_SUBSCRIBES: [&str; 3] = ["pr.opened", "pr.updated", "ci.status_changed"];

/// The review node's options (`plugins/review/plugin.json`). All start off, so a project
/// that has not opted in keeps merging and re-running engineering as a person's step.
pub const AUTO_MERGE_OPTION: &str = "auto-merge";
pub const RETRIGGER_OPTION: &str = "retrigger";
pub const MAX_ROUNDS_OPTION: &str = "max-rounds";
/// Automatic rounds a changes-requested review may start when the node does not say.
pub const DEFAULT_MAX_ROUNDS: i64 = 3;

const POLICY: &str = "policies";
/// Automatic engineering rounds a workstream has used, by `<project>:<package>`.
const ROUNDS: &str = "rounds";
const LOG: &str = "log";
const PENDING: &str = "pending";
/// The files a package's last pull request event named, by `<project>:<package>`: a CI status
/// carries none, and the package is classified again from these.
const PATHS: &str = "paths";
const LOG_LIMIT: usize = 100;
const DIFF_CHARS: usize = 12_000;

/// What the worker must write to `verdict.json`.
const REVIEW_VERDICT_INSTRUCTIONS: [&str; 4] = [
    "Judge the change against what the linked ticket asks for, not only against the diff: read the code in your checkout (it is the pull request's head), run the project's tests and build, read git history, and check the pull request's CI with the forge's read-only commands (`gh pr view`, `gh pr checks`, `gh run view`) when it is installed. Run these without asking; they are allowed. The objective's diff may be truncated; your checkout has all of it.",
    r#"Write verdict.json and no other file. Its JSON is {"outcome":"approve"|"request_changes"|"blocked","summary":"one paragraph","comments":["..."],"appRunPassed":true|false}."#,
    "appRunPassed is true only if you ran the application and it passed. Approve only when that is true and the change is ready.",
    r#"Use "blocked" when you could not verify something because a command or access was refused or missing (name each one in the summary). That is not a verdict on the code: do not request changes for it. Request changes only for what you verified is wrong."#,
];

/// What a review that could not verify something for want of access is told apart by.
const BLOCKED_OUTCOME: &str = "blocked";

/// What the project's review node asks the workflow to do on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewSettings {
    /// Merge an approved change when CI is green and it is mergeable.
    pub auto_merge: bool,
    /// Start another engineering run when a review requests changes.
    pub retrigger: bool,
    /// The most automatic engineering rounds before a person is asked.
    pub max_rounds: i64,
}

impl Default for ReviewSettings {
    fn default() -> Self {
        ReviewSettings { auto_merge: false, retrigger: false, max_rounds: DEFAULT_MAX_ROUNDS }
    }
}

impl ReviewSettings {
    /// The node's saved options; anything missing or out of range is the default.
    pub fn from_config(config: Option<&indexmap::IndexMap<String, Value>>) -> ReviewSettings {
        let default = ReviewSettings::default();
        let flag = |id: &str, fallback: bool| config.and_then(|config| config.get(id)).and_then(Value::as_bool).unwrap_or(fallback);
        let max_rounds = config.and_then(|config| config.get(MAX_ROUNDS_OPTION)).and_then(Value::as_f64).filter(|rounds| *rounds >= 1.0).map_or(default.max_rounds, |rounds| rounds.floor() as i64);
        ReviewSettings { auto_merge: flag(AUTO_MERGE_OPTION, default.auto_merge), retrigger: flag(RETRIGGER_OPTION, default.retrigger), max_rounds }
    }
}

/// The change request a review reads, comments on and merges.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeRef {
    pub slug: String,
    pub remote_url: String,
    pub number: i64,
    pub sha: Option<String>,
}

/// One workflow event the review emits from its node.
#[derive(Debug, Clone, PartialEq)]
pub struct Emission {
    pub kind: &'static str,
    pub source_node_id: Option<String>,
    pub payload: Value,
    /// The reviewed workstream, whose timeline records the delivery: the
    /// decision record and a request for changes name none themselves.
    pub workstream_id: Option<String>,
}

/// The worker turn a step for the review agent queues.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedTurn {
    pub title: String,
    pub objective: String,
    pub workstream_id: Option<String>,
}

/// The worker's verdict (`verdict.json`).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerVerdict {
    pub outcome: VerdictOutcome,
    pub summary: String,
    pub comments: Vec<String>,
    pub verified: bool,
}

/// Where the review reads and acts; [`Live`] in the server, a fake in tests.
pub trait ReviewPorts: Sync {
    fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>>;
    fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>>;
    fn delete<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<()>>;
    /// The change request's diff and reference, from the event's payload.
    fn read<'a>(&'a self, project_id: &'a str, payload: &'a Value) -> BoxFuture<'a, Result<(String, ChangeRef), String>>;
    fn comment<'a>(&'a self, change: &'a ChangeRef, body: &'a str) -> BoxFuture<'a, Result<(), String>>;
    /// Merge it; the answer is the merged commit, when the forge says.
    fn merge<'a>(&'a self, change: &'a ChangeRef) -> BoxFuture<'a, Result<Option<String>, String>>;
    /// Queue the worker turn on the node's harness; the answer is its id.
    fn enqueue<'a>(&'a self, project_id: &'a str, turn: PreparedTurn) -> BoxFuture<'a, Result<String, String>>;
    /// Deliver an event from the node; the answer is what each handler answered.
    fn emit<'a>(&'a self, project_id: &'a str, emission: Emission) -> BoxFuture<'a, Result<Vec<Value>>>;
    /// Whether the project links the review node's `work.state_changed` to an Engineering node.
    fn returns_to_engineering<'a>(&'a self, project_id: &'a str, source_node_id: Option<&'a str>) -> BoxFuture<'a, Result<bool>>;
    /// Move the ticket behind the change to the board status the review decided. True when it moved.
    fn board<'a>(&'a self, project_id: &'a str, payload: &'a Value, status: BoardStatus) -> BoxFuture<'a, Result<bool>>;
    /// What the ticket behind the change asks for: the board ticket's title and objective, else the workstream's.
    fn ticket<'a>(&'a self, project_id: &'a str, payload: &'a Value) -> BoxFuture<'a, Result<Option<String>>>;
    /// The review node's options.
    fn settings<'a>(&'a self, project_id: &'a str) -> BoxFuture<'a, Result<ReviewSettings>>;
    /// The change's CI as the forge reads it now, when it can be read.
    fn ci<'a>(&'a self, payload: &'a Value) -> BoxFuture<'a, Option<PackageCi>>;
    /// Merge the workstream's change the way its Merge button does: only when it is mergeable
    /// and nothing the project asked for is still waiting. The answer is the merged commit.
    fn integrate<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<Option<String>, String>>;
    /// Continue the workstream's engineering with this text.
    fn retrigger<'a>(&'a self, workstream_id: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>>;
    /// Record an automatic action in the workstream's timeline (a `review.automated` event payload).
    fn note<'a>(&'a self, workstream_id: &'a str, event: Value) -> BoxFuture<'a, Result<()>>;
    fn log(&self, message: &str);
}

/// The `review.automated` payload.
fn automated(action: &str, message: String, round: Option<(i64, i64)>) -> Value {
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

/// The workstream an event names.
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
    WorkPackage { id: id.to_string(), title: text(payload, "title"), paths: paths_of(payload), ci: ci_of(payload) }
}

/// `signalFromWorkflowEvent`: `pr.opened` and `pr.updated` start from the
/// files, or carry the agent's verdict about them; `ci.status_changed`
/// carries red or green, and the router keeps the previous verdict.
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

/// `verdictFromOutput`: the worker's JSON, or why it cannot be used as a verdict.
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
        // The ticket repeats the title the event carried.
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

/// Read the diff and build the turn the worker runs; this does not wait for a verdict.
async fn prepare_turn(ports: &impl ReviewPorts, record: &ReviewDecisionRecord, project_id: &str, payload: &Value) -> Result<PreparedTurn, String> {
    let (diff, _) = ports.read(project_id, payload).await?;
    let linked = ports.ticket(project_id, payload).await.map_err(|error| error.to_string())?;
    let diff = if diff.encode_utf16().count() > DIFF_CHARS { format!("{}\n…(diff truncated)", js::truncate(&diff, DIFF_CHARS)) } else { diff };
    let diff = if diff.is_empty() { "(empty diff)".to_string() } else { diff };
    Ok(PreparedTurn {
        title: format!("Review {}", record.package_id),
        objective: ["Linked ticket:".to_string(), ticket_text(payload, linked), String::new(), "Diff:".into(), diff].join("\n"),
        workstream_id: workstream_of(payload),
    })
}

/// A review that lacked access to verify leaves the package with a person, not with engineering.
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

/// Why a finished turn could not verify the change, when it could not: the worker said it was
/// blocked, or it asked for changes after the control plane refused one of its commands.
fn access_blocked(result: &Value) -> Option<String> {
    let output = result.get("output").unwrap_or(&Value::Null);
    let said = output.get("outcome").and_then(Value::as_str) == Some(BLOCKED_OUTCOME);
    let refused: Vec<&str> = result.get("accessDenied").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let requested = output.get("outcome").and_then(Value::as_str) == Some("request_changes");
    if !said && !(requested && !refused.is_empty()) {
        return None;
    }
    let summary = output.get("summary").and_then(Value::as_str).map(js::trim).filter(|summary| !summary.is_empty()).unwrap_or("The review did not say what it lacked.");
    let denied = if refused.is_empty() { String::new() } else { format!(" Refused: {}.", refused.join("; ")) };
    Some(format!("{summary}{denied}"))
}

/// Any failure leaves the package with a person and claims no merge.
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

/// One more engineering round for a changes-requested review: the workstream that opened the
/// pull request, the round it would be, and what the engineer is told.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewRound {
    pub workstream: String,
    /// The `<project>:<package>` the rounds are counted under.
    pub key: String,
    pub round: i64,
    pub max: i64,
    pub message: String,
}

/// The next engineering round for a changes-requested review, or a stop at the round limit
/// (the review goes to a person and `None` is answered).
async fn plan_round(ports: &impl ReviewPorts, workstream: Option<&str>, key: &str, settings: &ReviewSettings, record: &mut ReviewDecisionRecord, body: &str) -> Result<Option<ReviewRound>, String> {
    let Some(workstream) = workstream else { return Err("The review names no workstream, so engineering cannot be re-run automatically.".into()) };
    let used = number_of(Some(&ports.get(ROUNDS, key).await.map_err(|error| error.to_string())?)).unwrap_or(0);
    let max = settings.max_rounds;
    if used >= max {
        let message = format!("The review requested changes again after {used} automatic engineering round{} (limit {max}). Engineering is not re-run; it is waiting for you.", if used == 1 { "" } else { "s" });
        ports.note(workstream, automated("round_limit", message.clone(), Some((used, max)))).await.map_err(|error| error.to_string())?;
        record.state = ReviewState::HumanReview;
        record.action = ReviewAction::RouteHuman;
        record.summary = clip_summary(&format!("{} {message}", record.summary));
        return Ok(None);
    }
    let round = used + 1;
    let message = crate::domain::ci_responder::clip(
        &format!(
            "Automatic review round {round} of {max}: the reviewer requested changes on this branch's pull request.\n\n{body}\n\nAddress every comment, push to the same branch so the pull request updates and is reviewed again, and do not merge."
        ),
        crate::domain::ci_responder::OBJECTIVE_CHARS,
    );
    Ok(Some(ReviewRound { workstream: workstream.to_string(), key: key.to_string(), round, max, message }))
}

/// Count a round that reached engineering and say so on its workstream.
async fn count_round(ports: &impl ReviewPorts, round: &ReviewRound, action: &str, message: String) -> Result<()> {
    ports.put(ROUNDS, &round.key, json!(round.round)).await?;
    ports.note(&round.workstream, automated(action, message, Some((round.round, round.max)))).await
}

/// The node's retrigger setting with no link to Engineering: continue the workstream directly.
async fn retrigger_round(ports: &impl ReviewPorts, round: &ReviewRound) -> Result<(), String> {
    ports.retrigger(&round.workstream, &round.message).await?;
    let message = format!("The review requested changes, so engineering runs again on this workstream with the review's comments (automatic round {} of {}).", round.round, round.max);
    count_round(ports, round, "retrigger", message).await.map_err(|error| error.to_string())
}

/// What the Engineering node answered for a round sent along the workflow link.
async fn settle_returned(ports: &impl ReviewPorts, round: &ReviewRound, answers: &[Value]) -> Result<()> {
    let answer = answers.iter().find(|answer| answer.get("returned").is_some());
    if answer.is_some_and(|answer| answer["returned"] == Value::Bool(true)) {
        let message = format!(
            "The review requested changes and sent its comments back to this workstream along the workflow's link to Engineering (automatic round {} of {}). The next push is reviewed again.",
            round.round, round.max
        );
        return count_round(ports, round, "returned", message).await;
    }
    let why = answer.and_then(|answer| text(answer, "error")).unwrap_or_else(|| "no Engineering node took them".into());
    let message = format!("The review requested changes, but its comments did not reach this workstream along the workflow link: {why}. Engineering is waiting for you.");
    ports.note(&round.workstream, automated("return_failed", message, Some((round.round, round.max)))).await
}

/// The comment an approval posts on the change request.
fn approval_comment(verdict: &WorkerVerdict) -> String {
    std::iter::once(format!("Review approved: {}", verdict.summary)).chain(verdict.comments.iter().cloned()).filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// Merge the approved change: through the workstream's own merge when the event names one, else the forge.
async fn merge_change(ports: &impl ReviewPorts, project_id: &str, payload: &Value, workstream: Option<&str>) -> Result<Option<String>, String> {
    match workstream {
        Some(workstream) => ports.integrate(workstream).await,
        None => {
            let (_, change) = ports.read(project_id, payload).await?;
            ports.merge(&change).await
        }
    }
}

/// What settling a step decided besides the record: extra events, and the
/// engineering round to send along the workflow link with the record.
#[derive(Default)]
struct Settled {
    extra: Vec<Emission>,
    returning: Option<ReviewRound>,
}

/// Feed a verdict through the router, post the review on the change request,
/// send a request for changes back to engineering, apply the board status and
/// merge when the router says so. Any forge error leaves the package with a person.
#[allow(clippy::too_many_arguments)]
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
    let mut extra = Vec::new();
    let mut returning = None;
    let workstream = workstream_of(payload);
    let key = format!("{project_id}:{}", record.package_id);
    let outcome: Result<(), String> = async {
        if let Some(verdict) = verdict {
            let mut package = package_of(&record.package_id, payload);
            if verdict.outcome == VerdictOutcome::Approve && policy.auto_merge {
                // The event carries no CI; the merge waits on what the forge says now.
                if let Some(ci) = ports.ci(payload).await {
                    package.ci = Some(ci);
                }
            }
            let signal = ReviewSignal::Verdict { package, verdict: ReviewVerdict { outcome: verdict.outcome, summary: verdict.summary.clone(), verified: verdict.verified } };
            record = route_review(project_id, policy, &signal, Some(&record), now, &format!("{}:verdict", record.package_id));
            if record.state == ReviewState::ChangesRequested {
                let (_, change) = ports.read(project_id, payload).await?;
                let body = std::iter::once(&verdict.summary).chain(&verdict.comments).filter(|part| !part.is_empty()).cloned().collect::<Vec<_>>().join("\n\n");
                ports.comment(&change, &body).await?;
                extra.push(Emission {
                    kind: "ticket.ready",
                    source_node_id: None,
                    workstream_id: None,
                    payload: json!({ "id": record.package_id, "paths": paths_of(payload), "title": format!("Address review on {}", record.package_id), "objective": body, "reason": "request_changes" }),
                });
                // The link the user drew from Review to Engineering carries the comments back; the
                // node's retrigger setting is the way back for a project without that link.
                let linked = ports.returns_to_engineering(project_id, source_node_id).await.map_err(|error| error.to_string())?;
                if linked || settings.retrigger {
                    if let Some(round) = plan_round(ports, workstream.as_deref(), &key, settings, &mut record, &body).await? {
                        if linked {
                            returning = Some(round);
                        } else {
                            retrigger_round(ports, &round).await?;
                        }
                    }
                }
            } else if verdict.outcome == VerdictOutcome::Approve {
                ports.delete(ROUNDS, &key).await.map_err(|error| error.to_string())?;
                // The approval is said on the change request; a forge that cannot comment does not hold the merge.
                if let Ok((_, change)) = ports.read(project_id, payload).await {
                    if let Err(error) = ports.comment(&change, &approval_comment(verdict)).await {
                        ports.log(&format!("{}: the approval could not be posted: {error}", record.package_id));
                    }
                }
                if settings.auto_merge && !record.merge {
                    if let Some(workstream) = &workstream {
                        ports.note(workstream, automated("merge_blocked", format!("The review approved the change, but it was not merged automatically. {}", record.summary), None)).await.map_err(|error| error.to_string())?;
                    }
                }
            }
        }
        if record.merge {
            match merge_change(ports, project_id, payload, workstream.as_deref()).await {
                Ok(sha) => {
                    let merged = sha.map(|sha| format!(" as {sha}")).unwrap_or_default();
                    record.summary = clip_summary(&format!("{} Merged{merged}.", record.summary));
                    if let Some(workstream) = &workstream {
                        let message = format!("The review approved the change, CI passed and it had no conflicts, so it was merged automatically{merged}.");
                        ports.note(workstream, automated("merge", message, None)).await.map_err(|error| error.to_string())?;
                    }
                }
                Err(error) => {
                    if let Some(workstream) = &workstream {
                        let message = format!("The review approved the change, but it was not merged: {error}");
                        ports.note(workstream, automated("merge_blocked", message, None)).await.map_err(|error| error.to_string())?;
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
        Ok(()) => (record, Settled { extra, returning }),
        Err(error) => (person_has_it(record, &error), Settled::default()),
    }
}

/// The project's review policy and its node's settings. A project merges on its own only when
/// both allow it: the node's `auto-merge` is off until someone turns it on.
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

/// Where the review's events leave from: its node, and the reviewed
/// workstream the event it handles names.
struct Sender {
    source_node_id: Option<String>,
    workstream_id: Option<String>,
}

impl Sender {
    fn of(source_node_id: Option<String>, payload: &Value) -> Sender {
        Sender { source_node_id, workstream_id: workstream_of(payload) }
    }
}

/// Append a step to the package's audit log and announce it, with any extra events, from the review
/// node. A round going back to engineering rides on the announcement (`returnTo`); what the
/// Engineering node answered for it is settled here.
async fn record_step(ports: &impl ReviewPorts, project_id: &str, key: &str, mut log: Vec<ReviewDecisionRecord>, record: ReviewDecisionRecord, settled: Settled, sender: Sender) -> Result<Value> {
    let stored = json!(record);
    log.push(record);
    let keep = log.len().saturating_sub(LOG_LIMIT);
    ports.put(LOG, key, json!(log[keep..])).await?;
    let mut announced = stored.clone();
    if let Some(round) = &settled.returning {
        announced[RETURN_TO] = return_to_engineering(&round.workstream, &round.message, "review");
        announced["round"] = json!(round.round);
        announced["maxRounds"] = json!(round.max);
    }
    let from = |emission: Emission| Emission { source_node_id: sender.source_node_id.clone(), workstream_id: sender.workstream_id.clone(), ..emission };
    let answers = ports.emit(project_id, from(Emission { kind: "work.state_changed", source_node_id: None, payload: announced, workstream_id: None })).await?;
    if let Some(round) = &settled.returning {
        settle_returned(ports, round, &answers).await?;
    }
    for emission in settled.extra {
        ports.emit(project_id, from(emission)).await?;
    }
    Ok(stored)
}

/// `reviewWorkflowEvent`: route one event. A step for the review agent queues
/// its turn; a step that merges is carried out. The answer is the stored step.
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
    let mut record = route_review(project_id, &policy, &signal, log.last(), now, &format!("{package_id}:{}", log.len() + 1));
    let mut settled = Settled::default();
    if record.state == ReviewState::AgentReview {
        let queued = async {
            let turn = prepare_turn(ports, &record, project_id, payload).await?;
            let turn_id = ports.enqueue(project_id, turn).await?;
            let pending = json!({ "packageId": record.package_id, "payload": payload, "sourceNodeId": source_node_id });
            ports.put(PENDING, &format!("{project_id}:{turn_id}"), pending).await.map_err(|error| error.to_string())
        }
        .await;
        if let Err(error) = queued {
            record = person_has_it(record, &error);
        }
    } else if record.merge {
        (record, settled) = settle(ports, record, project_id, payload, (&policy, &settings), now, None, source_node_id.as_deref()).await;
    }
    record.event = Some(event.to_string());
    let name = |value: Value| value.as_str().unwrap_or_default().to_string();
    let line = format!("{} {} -> {}{}", record.package_id, name(json!(record.risk)), name(json!(record.state)), if record.merge { " (merged)" } else { "" });
    let stored = record_step(ports, project_id, &key, log, record, settled, Sender::of(source_node_id, payload)).await?;
    ports.log(&line);
    Ok(stored)
}

/// Remember the files a pull request event names; give a CI status that names none the files
/// its package's last pull request event named.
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

/// `completeReviewTurn`: the worker finished. A missing or failed output goes
/// to a person; a verdict is routed, with `verified` from `appRunPassed`.
pub async fn complete_review_turn(ports: &impl ReviewPorts, result: &Value, now: &str) -> Result<Value> {
    let no_package = || json!({ "ok": false, "error": "This review turn has no package." });
    let project_id = text(result, "projectId").unwrap_or_default();
    let pending_key = format!("{project_id}:{}", text(result, "turnId").unwrap_or_default());
    let pending = ports.get(PENDING, &pending_key).await?;
    let Some(package_id) = text(&pending, "packageId") else { return Ok(no_package()) };
    // A cancelled turn was stopped on purpose (its change request merged or
    // closed): nothing is left to review, so nothing goes to a person.
    if result.get("status").and_then(Value::as_str) == Some("cancelled") {
        ports.delete(PENDING, &pending_key).await?;
        return Ok(json!({ "ok": true, "cancelled": true, "packageId": package_id }));
    }
    let payload = pending.get("payload").filter(|payload| payload.is_object()).cloned().unwrap_or_else(|| json!({}));
    let source_node_id = text(&pending, "sourceNodeId");
    let (policy, settings) = read_policy(ports, &project_id).await?;
    let key = format!("{project_id}:{package_id}");
    let log = read_log(ports, &key).await?;
    let Some(prior) = log.last().cloned() else { return Ok(json!({ "ok": false, "error": "This review turn has no decision to continue." })) };
    let verdict = if result.get("status").and_then(Value::as_str) == Some("completed") {
        verdict_from_output(result.get("output").unwrap_or(&Value::Null))
    } else {
        Err(text(result, "error").unwrap_or_else(|| "The review did not finish.".into()))
    };
    if let Some(why) = result.get("status").and_then(Value::as_str).filter(|status| *status == "completed").and_then(|_| access_blocked(result)) {
        if let Some(workstream) = workstream_of(&payload) {
            ports.note(&workstream, automated("blocked_on_access", format!("The review could not verify the change for want of access, so it is not a request for changes. {why}"), None)).await?;
        }
        let mut record = blocked_on_access(prior, &why);
        record.event = Some("review.completed".into());
        let stored = record_step(ports, &project_id, &key, log, record, Settled::default(), Sender::of(source_node_id, &payload)).await?;
        ports.delete(PENDING, &pending_key).await?;
        return Ok(stored);
    }
    let (mut record, settled) = match verdict {
        Ok(verdict) => settle(ports, prior, &project_id, &payload, (&policy, &settings), now, Some(&verdict), source_node_id.as_deref()).await,
        Err(error) => (person_has_it(prior, &error), Settled::default()),
    };
    record.event = Some("review.completed".into());
    let stored = record_step(ports, &project_id, &key, log, record, settled, Sender::of(source_node_id, &payload)).await?;
    ports.delete(PENDING, &pending_key).await?;
    Ok(stored)
}

/// A positive whole number, from a number or a numeric string.
fn number_of(value: Option<&Value>) -> Option<i64> {
    let number = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => js::trim(text).parse::<f64>().ok()?,
        _ => return None,
    };
    (number.fract() == 0.0 && number > 0.0).then_some(number as i64)
}

/// The server's ports: the plugin's storage, the project's forge, the node's harness and the workflow.
pub struct Live<'a> {
    pub reach: &'a Reach<'a>,
    /// The review node the event was delivered to, for its harness.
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
}

/// A ticket's title and objective, then its workstream's.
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

    fn enqueue<'a>(&'a self, project_id: &'a str, turn: PreparedTurn) -> BoxFuture<'a, Result<String, String>> {
        async move {
            // The node's own harness, else the project worker default. One that cannot run is the reason a person gets the review.
            let harness = crate::domain::task_worker::node_turn_harness(self.reach.db, project_id, self.node.as_ref(), "Review").await.map_err(|error| error.to_string())??;
            let request = json!({
                "agent": REVIEW_AGENT,
                "projectId": project_id,
                "workstreamId": turn.workstream_id,
                "title": turn.title,
                "objective": turn.objective,
                "instructions": REVIEW_VERDICT_INSTRUCTIONS,
            });
            crate::domain::node_turns::enqueue_on_harness(self.reach.db, request, harness).await
        }
        .boxed()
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

    fn integrate<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<Option<String>, String>> {
        async move {
            // A choice the project still waits on (a design or pull request checkpoint) is not the review's to skip.
            let waiting: i64 = sqlx::query_scalar("select count(*) from approvals where workstream_id = $1 and status = 'pending'")
                .bind(workstream_id)
                .fetch_one(self.reach.db)
                .await
                .map_err(|error| error.to_string())?;
            if waiting > 0 {
                return Err(format!("{waiting} approval{} on this workstream {} still waiting for a person.", if waiting == 1 { "" } else { "s" }, if waiting == 1 { "is" } else { "are" }));
            }
            let merged = crate::domain::integration::integrate(self.reach, workstream_id, "review").await.map_err(|error| format!("{error:#}"))??;
            Ok(merged.get("mergedSha").and_then(Value::as_str).map(str::to_string))
        }
        .boxed()
    }

    fn retrigger<'a>(&'a self, workstream_id: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        async move {
            crate::domain::discovery_decisions::message_workstream(self.reach, workstream_id, text, "review").await.map_err(|error| format!("{error:#}"))??;
            // Control goes back from the review to the engineering it judged.
            crate::domain::workstream_steps::link_review_return(self.reach.db, workstream_id).await.map_err(|error| format!("{error:#}"))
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

/// `autopilot.review` in the native registry.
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
        integrated: Vec<String>,
        retriggered: Vec<(String, String)>,
        notes: Vec<Value>,
        /// The project links the review's `work.state_changed` to Engineering.
        linked: bool,
        /// What Engineering answers for returned work; taken when unset.
        returned: Option<Value>,
        boards: Vec<BoardStatus>,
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
        fn enqueue<'a>(&'a self, _project_id: &'a str, turn: PreparedTurn) -> BoxFuture<'a, Result<String, String>> {
            let mut state = self.state();
            state.queued.push(turn);
            let id = format!("nturn_{}", state.queued.len());
            async move { Ok(id) }.boxed()
        }
        fn emit<'a>(&'a self, _project_id: &'a str, emission: Emission) -> BoxFuture<'a, Result<Vec<Value>>> {
            let mut state = self.state();
            // Engineering takes returned work along the link, as the dispatcher's handler would.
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
            // The settings these tests are about are the node's; the older ones assume a node with merging on.
            let settings = self.state().settings.unwrap_or(ReviewSettings { auto_merge: true, ..ReviewSettings::default() });
            async move { Ok(settings) }.boxed()
        }
        fn ci<'a>(&'a self, _payload: &'a Value) -> BoxFuture<'a, Option<PackageCi>> {
            let ci = self.state().ci;
            async move { ci }.boxed()
        }
        fn integrate<'a>(&'a self, workstream_id: &'a str) -> BoxFuture<'a, Result<Option<String>, String>> {
            let mut state = self.state();
            let answer = match state.integrate_error.clone() {
                Some(error) => Err(error),
                None => {
                    state.integrated.push(workstream_id.to_string());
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
        let opened = run(fake, "pr.opened", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7 })).await;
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
        let result = run(&fake, "pr.opened", json!({ "id": "pr_1", "paths": ["src/app.ts"], "title": "Say hello", "ci": "green", "number": 7, "workstreamId": "ws_1" })).await;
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
        run(&fake, "pr.opened", json!({ "id": "pr_1", "paths": ["src/app.ts"], "title": "Reviews fail", "ci": "green", "number": 7, "workstreamId": "ws_1" })).await;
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
        let first = run(&fake, "pr.updated", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7, "verdict": { "outcome": "approve", "summary": "Ran the app.", "verified": true } })).await;
        assert_eq!((first["state"].as_str(), first["merge"].as_bool()), (Some("merged"), Some(true)));
        assert_eq!(fake.state().merges.len(), 1);
        let again = run(&fake, "pr.updated", json!({ "id": "pr_1", "paths": ["src/auth/login.ts"], "ci": "green" })).await;
        assert_eq!((again["state"].as_str(), again["risk"].as_str(), again["merge"].as_bool()), (Some("human_review"), Some("high"), Some(false)));
        let log = fake.state().data.get(&(LOG.to_string(), "prj_1:pr_1".to_string())).cloned().unwrap();
        assert_eq!(log.as_array().unwrap().len(), 2, "every step is in the audit log");
        assert_eq!(log[1]["event"], "pr.updated");
    }

    #[tokio::test]
    async fn green_ci_releases_a_held_approval_and_auto_merge_can_be_turned_off() {
        let fake = Fake::default();
        let held = run(&fake, "pr.updated", json!({ "id": "pr_1", "paths": ["src/app.ts"], "ci": "pending", "number": 7, "verdict": { "outcome": "approve", "summary": "Ran it.", "verified": true } })).await;
        assert_eq!(held["state"], "approved");
        assert_eq!(run(&fake, "ci.status_changed", json!({ "id": "pr_1", "paths": ["src/app.ts"], "status": "green", "number": 7 })).await["state"], "merged");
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
        run(fake, "pr.opened", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7, "workstreamId": "ws_1" })).await;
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
    async fn a_request_for_changes_after_a_refused_command_is_blocked_on_access_instead() {
        let fake = Fake::default();
        let denied = json!(["Run `cargo test`"]);
        let result = finish_denied(&fake, json!({ "outcome": "request_changes", "summary": "Tests unverified.", "comments": ["Run the tests."], "appRunPassed": false }), denied).await;
        assert_eq!(result["state"], "human_review");
        assert!(result["summary"].as_str().unwrap().contains("Refused: Run `cargo test`"));
        let state = fake.state();
        assert!(state.emitted.iter().all(|emission| emission.kind != "ticket.ready") && state.comments.is_empty());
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
        let result = run(&fake, "pr.updated", json!({ "id": "pr_1", "paths": ["README.md"], "ci": "green", "number": 7, "verdict": { "outcome": "approve", "summary": "Ran the app.", "verified": true } })).await;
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

    /// A review of a pull request that belongs to workstream `ws_1`, finished with `output`.
    async fn finish_on_workstream(fake: &Fake, package: &str, output: Value) -> Value {
        let payload = json!({ "id": package, "paths": ["README.md"], "number": 7, "workstreamId": "ws_1" });
        assert_eq!(run(fake, "pr.updated", payload).await["state"], "agent_review");
        let turn_id = format!("nturn_{}", fake.state().queued.len());
        let result = json!({ "turnId": turn_id, "projectId": "prj_1", "agent": REVIEW_AGENT, "status": "completed", "output": output });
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
        fake.state().settings = node(false, true, 2);
        for round in 1..=2 {
            let result = finish_on_workstream(&fake, "ws_1", changes()).await;
            assert_eq!(result["state"], "changes_requested");
            let state = fake.state();
            let (workstream, seed) = state.retriggered.last().unwrap();
            assert_eq!(workstream, "ws_1");
            assert!(seed.contains("It is still in the diff.") && seed.contains(&format!("round {round} of 2")), "{seed}");
            assert_eq!((&state.notes.last().unwrap()["action"], &state.notes.last().unwrap()["round"], &state.notes.last().unwrap()["maxRounds"]), (&json!("retrigger"), &json!(round), &json!(2)));
        }
        let stopped = finish_on_workstream(&fake, "ws_1", changes()).await;
        assert_eq!(stopped["state"], "human_review");
        let state = fake.state();
        assert_eq!(state.retriggered.len(), 2, "the limit stops the third round");
        let note = state.notes.last().unwrap();
        assert_eq!((&note["action"], &note["round"], &note["maxRounds"]), (&json!("round_limit"), &json!(2), &json!(2)));
        assert!(note["message"].as_str().unwrap().contains("waiting for you"));
    }

    #[tokio::test]
    async fn an_approval_clears_the_rounds_a_workstream_used() {
        let fake = Fake::default();
        fake.state().settings = node(false, true, 1);
        finish_on_workstream(&fake, "ws_1", changes()).await;
        finish_on_workstream(&fake, "ws_1", approval()).await;
        finish_on_workstream(&fake, "ws_1", changes()).await;
        assert_eq!(fake.state().retriggered.len(), 2);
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
            assert_eq!(state.integrated, ["ws_1"]);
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

    /// The `work.state_changed` that carried returned work, if any.
    fn returned_work(fake: &Fake) -> Vec<Value> {
        fake.state().emitted.iter().filter(|emission| emission.kind == "work.state_changed").filter_map(|emission| emission.payload.get(RETURN_TO).cloned()).collect()
    }

    #[tokio::test]
    async fn changes_requested_go_back_along_the_link_to_the_same_workstream_and_the_next_push_is_reviewed_again() {
        let fake = Fake::default();
        // The link is what the user drew: the retrigger option is not needed and not used.
        fake.state().settings = node(false, false, 2);
        fake.state().linked = true;
        let first = finish_on_workstream(&fake, "ws_1", changes()).await;
        assert_eq!(first["state"], "changes_requested");
        let returned = returned_work(&fake);
        assert_eq!(returned.len(), 1);
        assert_eq!((returned[0]["workstreamId"].as_str(), returned[0]["actorId"].as_str()), (Some("ws_1"), Some("review")));
        let message = returned[0]["message"].as_str().unwrap();
        assert!(message.contains("It is still in the diff.") && message.contains("round 1 of 2"), "{message}");
        {
            let state = fake.state();
            assert!(state.retriggered.is_empty(), "the link carries it, not a direct message");
            assert_eq!(state.data.get(&(ROUNDS.to_string(), "prj_1:ws_1".to_string())), Some(&json!(1)));
            assert_eq!((&state.notes.last().unwrap()["action"], &state.notes.last().unwrap()["round"]), (&json!("returned"), &json!(1)));
            let announced = state.emitted.iter().rev().find(|emission| emission.kind == "work.state_changed").unwrap();
            assert_eq!((announced.source_node_id.as_deref(), &announced.payload["state"]), (Some("review"), &json!("changes_requested")));
        }
        // The engineer pushes its fix: the pull request's update is reviewed again (second iteration).
        let again = run(&fake, "pr.updated", json!({ "id": "ws_1", "paths": ["README.md"], "number": 7, "workstreamId": "ws_1" })).await;
        assert_eq!(again["state"], "agent_review");
        assert_eq!(fake.state().queued.len(), 2, "the second iteration queues a second review turn");
    }

    #[tokio::test]
    async fn the_round_limit_stops_returned_work_and_asks_a_person() {
        let fake = Fake::default();
        fake.state().settings = node(false, false, 2);
        fake.state().linked = true;
        for _ in 0..2 {
            assert_eq!(finish_on_workstream(&fake, "ws_1", changes()).await["state"], "changes_requested");
        }
        let stopped = finish_on_workstream(&fake, "ws_1", changes()).await;
        assert_eq!(stopped["state"], "human_review");
        assert!(stopped["summary"].as_str().unwrap().contains("waiting for you"));
        assert_eq!(returned_work(&fake).len(), 2, "the third request for changes is not sent back");
        let note = fake.state().notes.last().cloned().unwrap();
        assert_eq!((&note["action"], &note["round"], &note["maxRounds"]), (&json!("round_limit"), &json!(2), &json!(2)));
    }

    #[tokio::test]
    async fn returned_work_engineering_did_not_take_is_said_and_not_counted() {
        let fake = Fake::default();
        fake.state().settings = node(false, true, 3);
        fake.state().linked = true;
        fake.state().returned = Some(json!({ "returned": false, "workstreamId": "ws_1", "error": "the workstream is archived" }));
        finish_on_workstream(&fake, "ws_1", changes()).await;
        let state = fake.state();
        assert!(state.retriggered.is_empty(), "the link was the way back, so the retrigger fallback does not also run");
        assert!(!state.data.contains_key(&(ROUNDS.to_string(), "prj_1:ws_1".to_string())));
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
        let green = run(&fake, "ci.status_changed", json!({ "id": "ws_1", "workstreamId": "ws_1", "status": "green", "scope": "pull_request", "number": 7 })).await;
        assert_eq!((green["state"].as_str(), green["merge"].as_bool()), (Some("merged"), Some(true)));
        assert_eq!(fake.state().integrated, ["ws_1"]);
    }

    /// ws_a6789536bc (PR #946): the workstream, continued from another, opened its pull request, so
    /// its first review came from `pr.opened` over the only line the user drew from Engineering to
    /// Review. The review requested changes and returned them; the engineer pushed; the push was
    /// published as `pr.updated`, which no line carried, so it went to the entry and the second
    /// review never ran. The push now travels the `pr.opened` line and the review runs again.
    #[tokio::test]
    async fn a_returned_fix_pushed_on_a_workflow_with_only_the_pr_opened_line_is_reviewed_again() {
        use crate::domain::workflow_dispatch::change_update_event;
        use autopilot_contracts::workflow_events::route_workflow_event;
        let mut workflow = autopilot_contracts::project_workflow::default_project_workflow().clone();
        workflow.nodes.push(serde_json::from_value(json!({ "id": "review", "title": "Review", "plugin": REVIEW_PLUGIN_ID, "agent": REVIEW_AGENT, "order": 4, "lead": false })).unwrap());
        workflow.links.push(serde_json::from_value(json!({ "from": "engineering", "to": "review", "trigger": "pr.opened" })).unwrap());
        // The event an Engineering push travels as, and whether a line takes it to the review node.
        let reaches_review = |event: &str| route_workflow_event(&workflow, event, Some("engineering")).iter().any(|delivery| delivery.from.is_some() && delivery.to_id == "review");

        let fake = Fake::default();
        fake.state().settings = node(false, true, 3);
        let opened = json!({ "id": "ws_a6789536bc", "workstreamId": "ws_a6789536bc", "paths": ["apps/worker/src/turns.rs"], "number": 946 });
        assert!(reaches_review("pr.opened"));
        assert_eq!(run(&fake, "pr.opened", opened.clone()).await["state"], "agent_review");

        // The review requests changes and returns them to the same workstream.
        let result = json!({ "turnId": "nturn_1", "projectId": "prj_1", "agent": REVIEW_AGENT, "status": "completed", "output": changes() });
        assert_eq!(complete_review_turn(&fake, &result, NOW).await.unwrap()["state"], "changes_requested");
        assert_eq!(fake.state().retriggered.iter().map(|(workstream, _)| workstream.as_str()).collect::<Vec<_>>(), ["ws_a6789536bc"]);

        // The engineer pushes d632d3a. As published before, pr.updated reaches no review on this workflow.
        assert!(!reaches_review("pr.updated"), "the failure: a push announced as pr.updated goes nowhere");
        let pushed = change_update_event(&workflow, Some("engineering"));
        assert_eq!(pushed, "pr.opened");
        assert!(reaches_review(pushed));

        // The second review fires.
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
