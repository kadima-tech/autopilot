//! How the work of an agent stands now: for the Workflow pane, an evidence tile and the card of an agent that was started.

use crate::api::{encode, ApiClient, ApiResult, Harness};
use crate::ci::{self, CheckStatus};
use crate::harness::harness_name;
use crate::open_work::{moved_line, WAITING_FOR_ROOM};
use crate::present::{clock, count_noun, Tone};
pub use autopilot_contracts::delegations::MAX_UPDATE_TEXT;
pub use autopilot_contracts::evidence::{EvidenceKind, EvidenceTile, EvidenceTileView, LiveWork};
use autopilot_contracts::run_steps::live_step;
pub use autopilot_contracts::run_steps::{RunStep, RunStepState};
pub use autopilot_contracts::views::{WorkstreamAgent, WorkstreamAgents};

pub const WORKFLOW: &str = "Workflow";
pub const RUN_DETAILS: &str = "Brief & run details";
pub const REVIEW_CHANGES: &str = "Review changes";
pub const NO_STEPS: &str = "This agent has not named its steps.";
pub const START_AGENT: &str = "Start an engineering agent?";
pub const STOP: &str = "stop";
pub const GONE: &str = "This work no longer exists.";
const CI_TAB: &str = "ci";

impl ApiClient {
    pub fn workstream_agents(&self, workstream_id: &str) -> ApiResult<WorkstreamAgents> {
        self.get_json(&format!("/api/workstreams/{}/agents", encode(workstream_id)))
    }
}

/// Whether it has a run or a turn that has not ended.
pub fn is_active(agent: &WorkstreamAgent) -> bool {
    matches!(agent.state.as_deref(), Some("queued" | "leased" | "running" | "recovering" | "paused"))
}

pub fn waits(agent: &WorkstreamAgent) -> bool {
    matches!(agent.state.as_deref(), Some("queued" | "recovering"))
}

pub fn standing(agent: &WorkstreamAgent, needs_action: bool) -> (&'static str, Tone) {
    if needs_action {
        return ("Needs you", Tone::Amber);
    }
    match agent.state.as_deref() {
        None => ("Not started", Tone::Faint),
        Some("queued" | "recovering") => ("Waiting", Tone::Amber),
        Some("paused") => ("Paused", Tone::Amber),
        Some("completed") => ("Done", Tone::Green),
        Some("failed" | "stalled") => ("Failed", Tone::Red),
        Some("cancelled") => ("Stopped", Tone::Faint),
        Some(_) => ("Running", Tone::Accent),
    }
}

/// What it waits for before a computer can run it. `None` when it does not wait.
pub fn waiting_line(agent: &WorkstreamAgent) -> Option<&str> {
    waits(agent).then(|| agent.waiting.as_deref().unwrap_or(WAITING_FOR_ROOM))
}

/// `Codex · Studio`, or the harness alone while it is on no computer.
pub fn harness_line(agent: &WorkstreamAgent, harnesses: &[Harness]) -> String {
    let harness = agent.adapter.as_deref().map(|adapter| harness_name(harnesses, adapter).to_owned());
    let computer = agent.computer.clone().filter(|_| !waits(agent));
    harness.into_iter().chain(computer).collect::<Vec<_>>().join(" · ")
}

/// Why it is not where one expects it: what it waits for, or where it moved from.
pub fn place_note(agent: &WorkstreamAgent) -> Option<(String, Tone)> {
    match (waiting_line(agent), &agent.moved) {
        (Some(waiting), _) => Some((waiting.to_owned(), Tone::Amber)),
        (None, Some(moved)) => Some((moved_line(moved), Tone::Faint)),
        (None, None) => None,
    }
}

pub fn step_tone(state: RunStepState) -> Tone {
    match state {
        RunStepState::Pending | RunStepState::Skipped => Tone::Faint,
        RunStepState::Running => Tone::Accent,
        RunStepState::Done => Tone::Green,
        RunStepState::Failed => Tone::Red,
    }
}

/// The time beside a step: when it ended, or when it started while it runs.
pub fn step_time(step: &RunStep) -> String {
    step.finished_at.as_deref().or(step.started_at.as_deref()).map(clock).unwrap_or_default()
}

/// The step that is open by itself: the one it is on, or else the last that failed.
pub fn open_step(steps: &[RunStep]) -> Option<&str> {
    live_step(steps).or_else(|| steps.iter().rfind(|step| step.state == RunStepState::Failed)).map(|step| step.name.as_str())
}

fn steps_done(steps: &[RunStep]) -> Option<(usize, usize)> {
    (!steps.is_empty()).then(|| (steps.iter().filter(|step| step.state.over()).count(), steps.len()))
}

/// `Running · Restart replica · 2 of 5 steps`, or what it waits for.
pub fn run_line(work: &LiveWork) -> String {
    let agent = &work.agent;
    let (label, _) = standing(agent, work.needs_action);
    if let Some(waiting) = waiting_line(agent).filter(|_| !work.needs_action) {
        return waiting.to_owned();
    }
    let on = live_step(&agent.steps).map(|step| step.name.clone());
    let done = steps_done(&agent.steps).map(|(done, total)| format!("{done} of {}", count_noun(total, "step")));
    std::iter::once(label.to_owned()).chain(on).chain(done).collect::<Vec<_>>().join(" · ")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub title: String,
    pub line: String,
    pub tone: Tone,
    /// How much of it is over.
    pub progress: Option<(usize, usize)>,
    /// The page it opens; `None` when there is nothing to open.
    pub opens: Option<(String, Option<&'static str>)>,
    /// Its state is final.
    pub settled: bool,
}

pub fn tile(view: &EvidenceTileView, now: i64) -> Tile {
    let wanted = &view.tile;
    let title = |fallback: &str| wanted.label.as_deref().unwrap_or(fallback).to_owned();
    let Some(work) = &view.work else {
        return Tile { title: title("Work"), line: GONE.to_owned(), tone: Tone::Faint, progress: None, opens: None, settled: true };
    };
    let id = work.agent.workstream_id.clone();
    if wanted.kind == EvidenceKind::Run {
        return Tile {
            title: title(&work.agent.title),
            line: run_line(work),
            tone: standing(&work.agent, work.needs_action).1,
            progress: steps_done(&work.agent.steps),
            opens: Some((id, None)),
            settled: !is_active(&work.agent),
        };
    }
    let opens = Some((id, Some(CI_TAB)));
    if let Some(name) = &wanted.check {
        let found = work.ci.as_ref().and_then(|ci| ci.checks.iter().flatten().find(|check| check.name.eq_ignore_ascii_case(name)));
        let status = found.map(|check| CheckStatus::parse(&check.status));
        return Tile {
            title: title(name),
            line: status.map_or("Not on the newest commit yet", CheckStatus::label).to_owned(),
            tone: status.map_or(Tone::Faint, CheckStatus::tone),
            progress: None,
            opens,
            settled: status.is_some_and(CheckStatus::is_final),
        };
    }
    let (line, tone) = ci::observed_line(work.ci.as_ref(), now);
    let counts = ci::counts(work.ci.as_ref());
    Tile {
        title: title(&format!("CI · {}", work.agent.title)),
        line,
        tone,
        progress: counts.map(|counts| (counts.over(), counts.total())),
        opens,
        settled: counts.is_some_and(|counts| counts.pending == 0),
    }
}

/// The card where an agent was started.
#[derive(Debug, Clone, PartialEq)]
pub struct Started {
    pub heading: String,
    pub line: String,
    pub tone: Tone,
    pub workstream_id: String,
    pub link: String,
    pub can_stop: bool,
}

pub fn started(work: &LiveWork, ticket: Option<&str>) -> Started {
    let agent = &work.agent;
    Started {
        heading: format!("Agent started on {}", ticket.unwrap_or(&agent.title)),
        line: run_line(work),
        tone: standing(agent, work.needs_action).1,
        workstream_id: agent.workstream_id.clone(),
        link: agent.title.clone(),
        can_stop: is_active(agent),
    }
}

/// Whom a message in a workstream can go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipient {
    pub workstream_id: String,
    pub label: String,
}

pub fn sent_to(recipient: &Recipient) -> String {
    format!("Sent to {}. Its answer comes in its own conversation.", recipient.label)
}

/// The agents that take a message, the open workstream's own first. Two of one role go by their titles.
pub fn recipients(group: &WorkstreamAgents) -> Vec<Recipient> {
    let own = |agent: &&WorkstreamAgent| agent.workstream_id == group.workstream_id;
    let takes: Vec<&WorkstreamAgent> = group.agents.iter().filter(|agent| own(agent) || agent.refuses_messages.is_none()).collect();
    let label = |agent: &WorkstreamAgent| {
        let alone = takes.iter().filter(|other| other.role == agent.role).count() == 1;
        if alone { agent.role.clone() } else { format!("{} · {}", agent.role, agent.title) }
    };
    let (first, rest): (Vec<&WorkstreamAgent>, Vec<&WorkstreamAgent>) = takes.iter().partition(|agent| own(agent));
    first.into_iter().chain(rest).map(|agent| Recipient { workstream_id: agent.workstream_id.clone(), label: label(agent) }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const AT: &str = "2026-12-26T09:00:00.000Z";

    fn work(over: Value) -> LiveWork {
        let mut agent = json!({
            "workstreamId": "ws_1", "kind": "work", "role": "Engineering", "title": "Build routing", "status": "in_progress",
            "runId": "run_1", "turnId": null, "state": "running", "adapter": "codex", "model": null, "runtimeId": "rt_a", "computer": "Studio",
            "startedAt": AT, "finishedAt": null, "previous": [], "next": [], "refusesMessages": null,
            "steps": [
                { "name": "Edit", "state": "done", "detail": null, "startedAt": AT, "finishedAt": AT, "computer": null },
                { "name": "Restart replica", "state": "running", "detail": "Rolling", "startedAt": AT, "finishedAt": null, "computer": "Studio" },
                { "name": "Verify", "state": "pending", "detail": null, "startedAt": null, "finishedAt": null, "computer": null }
            ]
        });
        for (key, value) in over.as_object().unwrap() {
            agent[key] = value.clone();
        }
        LiveWork { agent: serde_json::from_value(agent).unwrap(), ci: None, needs_action: false }
    }

    fn with_ci(checks: Value) -> LiveWork {
        LiveWork { ci: serde_json::from_value(json!({ "state": "ok", "status": "pending", "conclusion": null, "verifiedAt": AT, "checks": checks })).unwrap(), ..work(json!({})) }
    }

    fn view(tile: Value, work: Option<LiveWork>) -> EvidenceTileView {
        let mut wanted = json!({ "workstreamId": "ws_1", "check": null, "label": null });
        for (key, value) in tile.as_object().unwrap() {
            wanted[key] = value.clone();
        }
        EvidenceTileView { tile: serde_json::from_value(wanted).unwrap(), work }
    }

    fn now() -> i64 {
        crate::present::parse_iso_seconds(AT).unwrap()
    }

    #[test]
    fn a_run_tile_says_the_step_it_is_on_and_opens_the_work() {
        let shown = tile(&view(json!({ "kind": "run" }), Some(work(json!({})))), now());
        assert_eq!((shown.title.as_str(), shown.line.as_str()), ("Build routing", "Running · Restart replica · 1 of 3 steps"));
        assert_eq!((shown.progress, shown.opens, shown.settled), (Some((1, 3)), Some(("ws_1".into(), None)), false));
        let done = tile(&view(json!({ "kind": "run", "label": "Routing" }), Some(work(json!({ "state": "completed", "steps": [] })))), now());
        assert_eq!((done.title.as_str(), done.line.as_str(), done.tone, done.settled), ("Routing", "Done", Tone::Green, true));
    }

    #[test]
    fn a_ci_tile_counts_the_checks_or_shows_the_one_it_names() {
        let ci = with_ci(json!([
            { "name": "Unit", "status": "passed", "url": null }, { "name": "Lint", "status": "passed", "url": null },
            { "name": "Staging tests", "status": "running", "url": null }
        ]));
        let all = tile(&view(json!({ "kind": "ci" }), Some(ci.clone())), now());
        assert_eq!((all.line.as_str(), all.progress, all.settled), ("2 passed · 1 pending", Some((2, 3)), false));
        assert_eq!(all.opens, Some(("ws_1".into(), Some("ci"))));
        let one = tile(&view(json!({ "kind": "ci", "check": "staging tests" }), Some(ci.clone())), now());
        assert_eq!((one.title.as_str(), one.line.as_str(), one.progress), ("staging tests", "In progress", None));
        let missing = tile(&view(json!({ "kind": "ci", "check": "Deploy" }), Some(ci)), now());
        assert_eq!((missing.line.as_str(), missing.settled), ("Not on the newest commit yet", false));
    }

    #[test]
    fn a_tile_whose_work_is_gone_says_so_and_opens_nothing() {
        let shown = tile(&view(json!({ "kind": "run", "label": "Routing" }), None), now());
        assert_eq!((shown.title.as_str(), shown.line.as_str(), shown.opens), ("Routing", GONE, None));
    }

    #[test]
    fn waiting_work_says_for_what_and_not_where_it_was() {
        let codex = [Harness { id: "codex".into(), name: "Codex".into(), ..Default::default() }];
        let queued = work(json!({ "state": "queued", "waiting": "Waiting for a computer with Xcode 16 or later: none of yours has that." }));
        assert_eq!(harness_line(&queued.agent, &codex), "Codex");
        assert_eq!(place_note(&queued.agent), Some(("Waiting for a computer with Xcode 16 or later: none of yours has that.".into(), Tone::Amber)));
        assert_eq!(run_line(&queued), "Waiting for a computer with Xcode 16 or later: none of yours has that.");
        assert_eq!(waiting_line(&work(json!({ "state": "queued" })).agent), Some(WAITING_FOR_ROOM));
        assert_eq!(harness_line(&work(json!({})).agent, &codex), "Codex · Studio");
        assert_eq!(place_note(&work(json!({})).agent), None);
    }

    #[test]
    fn moved_work_names_the_computer_it_came_from() {
        let moved = work(json!({ "moved": { "fromDeviceId": "rt_b", "fromDeviceName": "Laptop", "why": "it needs Xcode 16", "at": AT } }));
        assert_eq!(place_note(&moved.agent), Some((format!("Moved here from Laptop at {}: it needs Xcode 16.", clock(AT)), Tone::Faint)));
    }

    #[test]
    fn what_waits_for_the_user_comes_before_the_run() {
        let asks = LiveWork { needs_action: true, ..work(json!({ "state": "queued", "waiting": "Waiting for Studio." })) };
        assert_eq!(standing(&asks.agent, true), ("Needs you", Tone::Amber));
        assert!(run_line(&asks).starts_with("Needs you"));
    }

    #[test]
    fn the_started_card_names_the_ticket_links_the_work_and_stops_only_what_runs() {
        let card = started(&work(json!({})), Some("KAD-218"));
        assert_eq!((card.heading.as_str(), card.link.as_str(), card.can_stop), ("Agent started on KAD-218", "Build routing", true));
        let over = started(&work(json!({ "state": "completed" })), None);
        assert_eq!((over.heading.as_str(), over.can_stop), ("Agent started on Build routing", false));
    }

    #[test]
    fn the_step_that_runs_is_open_or_else_the_one_that_failed() {
        let steps = work(json!({})).agent.steps;
        assert_eq!(open_step(&steps), Some("Restart replica"));
        let failed: Vec<RunStep> = steps.iter().cloned().map(|step| RunStep { state: if step.state == RunStepState::Running { RunStepState::Failed } else { step.state }, ..step }).collect();
        assert_eq!(open_step(&failed), Some("Restart replica"));
        assert_eq!(open_step(&steps[..1]), None);
        assert_eq!((step_time(&steps[0]), step_time(&steps[2])), (clock(AT), String::new()));
    }

    #[test]
    fn a_message_can_go_to_the_open_work_and_to_each_agent_that_takes_one() {
        let agent = |id: &str, role: &str, refuses: Value| work(json!({ "workstreamId": id, "role": role, "title": id, "refusesMessages": refuses })).agent;
        let group = |agents| WorkstreamAgents { workstream_id: "ws_1".into(), agents };
        let labels = |group: &WorkstreamAgents| recipients(group).into_iter().map(|to| to.label).collect::<Vec<_>>();
        let asked = group(vec![agent("ws_0", "Discovery", json!("Its turn is over.")), agent("ws_2", "Review", Value::Null), agent("ws_1", "Engineering", Value::Null)]);
        assert_eq!(labels(&asked), ["Engineering", "Review"]);
        let twice = group(vec![agent("ws_1", "Engineering", Value::Null), agent("ws_3", "Engineering", Value::Null)]);
        assert_eq!(labels(&twice), ["Engineering · ws_1", "Engineering · ws_3"]);
    }
}
