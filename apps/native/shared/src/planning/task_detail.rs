//! The task details view's model: one reading of a [`ProjectTask`] as
//! identity, live state, what waits on the user, evidence, the actions on
//! offer and the run history. It only reads the task the board already has;
//! it starts, merges and approves nothing, and every refusal stays the
//! server's.

use crate::design::{ProjectTask, TaskWorkstream};
use crate::planning::discovery::{discovery_of, headline};
use crate::planning::investigation;
use crate::planning::board::{
    blocked_label, is_running, move_status, neighbour_column, tracker_label,
};
use crate::present::{plural, workstream_tone, Tone};

/// Which designed state the view is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailState {
    Backlog,
    Queued,
    Running,
    NeedsAction,
    Failed,
    InReview,
    Done,
    Cancelled,
}

impl DetailState {
    pub fn label(self) -> &'static str {
        match self {
            DetailState::Backlog => "Backlog",
            DetailState::Queued => "Planned",
            DetailState::Running => "Running",
            DetailState::NeedsAction => "Needs action",
            DetailState::Failed => "Failed",
            DetailState::InReview => "In review",
            DetailState::Done => "Done",
            DetailState::Cancelled => "Cancelled",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            DetailState::Running | DetailState::Done => Tone::Green,
            DetailState::NeedsAction | DetailState::Failed => Tone::Red,
            DetailState::InReview => Tone::Accent,
            DetailState::Queued => Tone::Amber,
            DetailState::Backlog | DetailState::Cancelled => Tone::Faint,
        }
    }
}

/// One thing waiting on the user: what it is and exactly what is needed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    pub title: String,
    pub needed: String,
    pub tone: Tone,
}

/// Something the view can offer. A disabled one carries its reason.
#[derive(Debug, Clone, PartialEq)]
pub struct DetailAction {
    pub key: &'static str,
    pub label: String,
    /// `Some` when the action cannot run, and why.
    pub unavailable: Option<String>,
    pub direction: isize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceLine {
    pub label: &'static str,
    /// `None` is shown as "none recorded": never as success.
    pub value: Option<String>,
    pub tone: Tone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunLine {
    pub title: String,
    pub status: String,
    pub tone: Tone,
    /// The harness and model the latest run on this workstream recorded.
    pub harness: Option<String>,
}

/// The ticket's brief split the way the page shows it: the description, then
/// the acceptance criteria as separate lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Brief {
    pub description: String,
    pub criteria: Vec<String>,
}

/// Split an objective at its "Acceptance criteria" heading. Without one the
/// whole text is the description and there are no criteria to list.
pub fn parse_brief(objective: &str) -> Brief {
    let mut description = Vec::new();
    let mut criteria = Vec::new();
    let mut in_criteria = false;
    for line in objective.lines() {
        let bare = line.trim().trim_start_matches('#').trim().trim_end_matches(':').trim();
        let bare = bare.trim_matches('*').trim();
        if bare.eq_ignore_ascii_case("acceptance criteria") {
            in_criteria = true;
            continue;
        }
        if in_criteria {
            let item = line
                .trim()
                .trim_start_matches(|c: char| matches!(c, '-' | '*' | '•' | '☐' | '☑'))
                .trim()
                .trim_start_matches("[ ]")
                .trim_start_matches("[x]")
                .trim();
            if !item.is_empty() {
                criteria.push(item.to_owned());
            }
        } else {
            description.push(line);
        }
    }
    Brief {
        description: description.join("\n").trim().to_owned(),
        criteria,
    }
}

/// A piece of work tied to the ticket: a run's pull request, or the design.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedWork {
    pub title: String,
    pub status: String,
    pub tone: Tone,
    /// `PR #312`, when the run opened one.
    pub pull_request: Option<String>,
    pub pr_url: Option<String>,
    pub workstream_id: String,
}

/// One dated line of the ticket's history, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityLine {
    pub at: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskDetail {
    pub title: String,
    pub state: DetailState,
    /// The state in words: discovery's own wording while it has one, else the state's.
    pub headline: String,

    pub kind: &'static str,
    pub source: String,
    pub owner: Option<String>,
    pub design: Option<String>,
    /// What is happening now, honestly: only what the task data records.
    pub now: String,
    pub blockers: Vec<Blocker>,
    pub evidence: Vec<EvidenceLine>,
    pub actions: Vec<DetailAction>,
    /// Newest first; the view folds all but the first few.
    pub runs: Vec<RunLine>,
    pub brief: Brief,
    /// What the newest finished run said it did.
    pub result_summary: Option<String>,
    pub linked: Vec<LinkedWork>,
    pub activity: Vec<ActivityLine>,
}

fn linked_work(task: &ProjectTask) -> Vec<LinkedWork> {
    task.workstreams
        .iter()
        .map(|ws| LinkedWork {
            title: ws.title.clone(),
            status: ws.status.replace('_', " "),
            tone: workstream_tone(&ws.status),
            pull_request: ws.pr_number.map(|n| format!("PR #{n}")),
            pr_url: ws.pr_url.clone(),
            workstream_id: ws.id.clone(),
        })
        .collect()
}

/// The runs' last updates, newest first, capped at a handful.
fn activity(task: &ProjectTask) -> Vec<ActivityLine> {
    let mut lines: Vec<&TaskWorkstream> = task
        .workstreams
        .iter()
        .filter(|ws| !ws.updated_at.is_empty())
        .collect();
    lines.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    lines
        .into_iter()
        .take(3)
        .map(|ws| ActivityLine {
            at: ws.updated_at.clone(),
            text: format!("{} · {}", ws.title, ws.status.replace('_', " ")),
        })
        .collect()
}

/// The newest workstream in `status`, if any (workstreams arrive newest first).
fn any_ws<'a>(task: &'a ProjectTask, status: &str) -> Option<&'a TaskWorkstream> {
    task.workstreams.iter().find(|ws| ws.status == status)
}

pub fn detail_state(task: &ProjectTask) -> DetailState {
    if discovery_of(task).is_some_and(|d| d.open) || investigation::needs_you(task) {
        return DetailState::NeedsAction;
    }
    match task.status.as_str() {
        "done" => DetailState::Done,
        "cancelled" => DetailState::Cancelled,
        "in_review" => DetailState::InReview,
        _ if any_ws(task, "failed").is_some() => DetailState::Failed,
        _ if task.progress.needs_action > 0 => DetailState::NeedsAction,
        _ if is_running(task) => DetailState::Running,
        "planned" => DetailState::Queued,
        _ => DetailState::Backlog,
    }
}

fn blockers(task: &ProjectTask) -> Vec<Blocker> {
    let mut list = Vec::new();
    if let Some((title, detail)) = blocked_label(task) {
        let needed = match task
            .design_block
            .as_ref()
            .and_then(|b| b.awaiting_gate.as_deref())
        {
            Some(gate) => format!(
                "Review the design and decide {}. Work cannot start until it is approved.",
                gate.to_uppercase()
            ),
            None => "The design is not finished. Work cannot start until it is approved.".into(),
        };
        list.push(Blocker {
            title: format!("{title} · {detail}"),
            needed,
            tone: Tone::Amber,
        });
    }
    if let Some(gate) = task
        .design
        .as_ref()
        .and_then(|d| d.awaiting_gate.as_deref())
    {
        list.push(Blocker {
            title: format!("Design waiting on {}", gate.to_uppercase()),
            needed: "Approve or reject this gate in the Design tab.".into(),
            tone: Tone::Red,
        });
    }
    let failed = task.workstreams.iter().filter(|ws| ws.status == "failed");
    for ws in failed {
        list.push(Blocker {
            title: format!("Run failed: {}", ws.title),
            needed: "Open the run to see why, then retry it or ask the project manager.".into(),
            tone: Tone::Red,
        });
    }
    if let Some(discovery) = discovery_of(task).filter(|d| d.open) {
        list.push(Blocker {
            title: discovery.label.clone(),
            needed: if discovery.status == "blocked" {
                "The run waits for the access named below. Answer its request in the run: give the access, or tell the agent what to do instead. Nothing is implemented until discovery can inspect."
            } else {
                "Decide how to proceed in the ticket's Now section. Nothing is implemented until you do."
            }
            .to_owned(),
            tone: Tone::Amber,
        });
    }
    if let Some(blocked) = investigation::investigation_of(task).filter(|_| investigation::needs_you(task)) {
        list.push(Blocker {
            title: blocked.label.clone(),
            needed: investigation::BLOCKED_NEEDED.to_owned(),
            tone: Tone::Amber,
        });
    }
    if task.progress.needs_action > 0 {
        let n = task.progress.needs_action;
        list.push(Blocker {
            title: format!(
                "{n} sub-task{} need{} you",
                plural(n),
                if n == 1 { "s" } else { "" }
            ),
            needed: "A worker is waiting for an answer, an approval or configuration.".into(),
            tone: Tone::Red,
        });
    }
    if task.sync.as_ref().is_some_and(|s| s.pending) {
        list.push(Blocker {
            title: "Tracker sync pending".into(),
            needed: "Local changes have not reached the tracker yet.".into(),
            tone: Tone::Amber,
        });
    }
    list
}

fn now_line(task: &ProjectTask, state: DetailState) -> String {
    // A repeat report investigates before anything else runs on it.
    if let Some(line) = investigation::now_line(task) {
        return line.to_owned();
    }
    // Discovery first: the run is inspecting, or stopped on the user.
    if let Some(discovery) = discovery_of(task) {
        match discovery.status.as_str() {
            "discovering" => {
                return "Discovering · Inspecting the code and the access available. Implementation has not begun."
                    .into()
            }
            "blocked" => {
                return "Discovery stopped: it cannot inspect what it needs. No recommendation is recorded and nothing is implemented."
                    .into()
            }
            "split_proposed" => {
                return "Discovery recommends splitting this ticket. Implementation is paused until you decide."
                    .into()
            }
            _ => {}
        }
    }
    match state {
        DetailState::Running => {
            let live: Vec<&str> = task
                .workstreams
                .iter()
                .filter(|ws| matches!(ws.status.as_str(), "running" | "in_progress"))
                .map(|ws| ws.title.as_str())
                .collect();
            match live.as_slice() {
                [] => "In progress. No run has reported activity yet.".into(),
                [one] => format!("Working on “{one}”."),
                many => format!("{} runs are working: {}.", many.len(), many.join(", ")),
            }
        }
        DetailState::Queued => "Planned and ready to be picked up. Nothing has started.".into(),
        DetailState::Backlog => "Not started. Nothing has run on this task.".into(),
        DetailState::NeedsAction => "Paused until you act on what is flagged above.".into(),
        DetailState::Failed => "A run failed. Nothing is running.".into(),
        DetailState::InReview => "Work is finished and waiting on a human to review it.".into(),
        DetailState::Done => "Finished.".into(),
        DetailState::Cancelled => "Cancelled. No further work is planned.".into(),
    }
}

fn evidence(task: &ProjectTask, state: DetailState) -> Vec<EvidenceLine> {
    let stats = &task.stats;
    let visuals = task.result_visuals();
    let changed = stats.files_changed > 0;
    let mut lines = vec![
        EvidenceLine {
            label: "Changes",
            value: changed.then(|| {
                format!(
                    "{} file{} · +{} −{}",
                    stats.files_changed,
                    plural(stats.files_changed),
                    stats.additions,
                    stats.deletions
                )
            }),
            tone: if changed { Tone::Green } else { Tone::Faint },
        },
        EvidenceLine {
            label: "Screenshots",
            value: match (visuals.images.len(), &visuals.evidence) {
                (0, Some(e)) => Some(e.text.clone()),
                (0, None) => None,
                (n, _) => Some(format!("{n} attached")),
            },
            tone: if visuals.images.is_empty() {
                visuals.evidence.as_ref().map_or(Tone::Faint, |e| e.tone())
            } else {
                Tone::Green
            },
        },
        // The board's task summary carries no test results or pull request, so
        // say so rather than imply either.
        EvidenceLine {
            label: "Tests",
            value: None,
            tone: Tone::Faint,
        },
        EvidenceLine {
            label: "Pull request",
            value: None,
            tone: Tone::Faint,
        },
    ];
    if state == DetailState::Done && !changed {
        lines[0].value = Some("Marked done with no recorded changes.".into());
        lines[0].tone = Tone::Amber;
    }
    lines
}

fn actions(task: &ProjectTask) -> Vec<DetailAction> {
    let blocked = task.design_block.is_some();
    [(-1isize, "back"), (1, "forward")]
        .into_iter()
        .map(|(direction, key)| {
            let column = neighbour_column(&task.status, direction);
            let label = match column {
                Some(c) => format!("Move to {}", c.label),
                None if direction < 0 => "Move back".to_owned(),
                None => "Move forward".to_owned(),
            };
            let unavailable = if move_status(task, direction).is_none() {
                Some(if direction < 0 {
                    "Already in the first column.".to_owned()
                } else {
                    "Already in the last column.".to_owned()
                })
            } else if blocked && direction > 0 {
                Some("Its design is not approved yet (design gate).".to_owned())
            } else {
                None
            };
            DetailAction {
                key,
                label,
                unavailable,
                direction,
            }
        })
        .collect()
}

pub fn task_detail(task: &ProjectTask) -> TaskDetail {
    let state = detail_state(task);
    TaskDetail {
        title: task.title.clone(),
        state,
        headline: headline(task).unwrap_or_else(|| state.label().to_owned()),
        kind: if task.kind == "design" {
            "Design"
        } else {
            "Feature"
        },
        source: tracker_label(task),
        owner: task.assignee.as_ref().map(|a| a.name.clone()),
        design: task
            .design_for_task_title
            .as_ref()
            .map(|t| format!("Design for “{t}”"))
            .or_else(|| {
                task.design_block
                    .as_ref()
                    .map(|b| format!("Design: {}", b.design_task_title))
            }),
        now: now_line(task, state),
        blockers: blockers(task),
        evidence: evidence(task, state),
        actions: actions(task),
        brief: parse_brief(&task.objective),
        result_summary: task
            .workstreams
            .iter()
            .find_map(|ws| ws.result_summary.clone().filter(|s| !s.trim().is_empty())),
        linked: linked_work(task),
        activity: activity(task),
        runs: task
            .workstreams
            .iter()
            .map(|ws| RunLine {
                title: ws.title.clone(),
                status: ws.status.replace('_', " "),
                tone: workstream_tone(&ws.status),
                harness: ws
                    .latest_run
                    .as_ref()
                    .filter(|run| !run.adapter.is_empty())
                    .map(|run| {
                        crate::usage::harness_model_label(&run.adapter, run.model.as_deref())
                    }),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::{TaskDesignBlock, TaskProgress, TaskWorkstream};

    fn task(status: &str) -> ProjectTask {
        ProjectTask {
            id: "t".into(),
            title: "Ship it".into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn ws(status: &str) -> TaskWorkstream {
        TaskWorkstream {
            id: "w".into(),
            title: "Run".into(),
            status: status.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_brief_splits_at_its_acceptance_criteria() {
        let b = parse_brief("Protect the API.\n\n## Acceptance criteria\n- Returns 429\n* [ ] Isolated by account\n");
        assert_eq!(b.description, "Protect the API.");
        assert_eq!(b.criteria, ["Returns 429", "Isolated by account"]);
        let plain = parse_brief("Just a sentence.");
        assert_eq!(plain.description, "Just a sentence.");
        assert!(plain.criteria.is_empty());
    }

    #[test]
    fn linked_work_and_activity_read_the_workstreams() {
        let mut t = task("in_review");
        let mut a = ws("in_review");
        a.pr_number = Some(312);
        a.updated_at = "2026-11-26T10:42:00Z".into();
        a.result_summary = Some("Limits added.".into());
        let mut b = ws("done");
        b.updated_at = "2026-11-25T10:00:00Z".into();
        t.workstreams = vec![b, a];
        let d = task_detail(&t);
        assert_eq!(d.linked[1].pull_request.as_deref(), Some("PR #312"));
        assert_eq!(d.activity[0].at, "2026-11-26T10:42:00Z");
        assert_eq!(d.result_summary.as_deref(), Some("Limits added."));
    }

    #[test]
    fn a_run_line_records_the_harness_and_model_it_used() {
        let mut t = task("planned");
        let mut run = ws("failed");
        run.latest_run = Some(crate::design::TaskRun {
            adapter: "claude".into(),
            model: Some("opus".into()),
        });
        t.workstreams = vec![run];
        let d = task_detail(&t);
        assert_eq!(d.runs[0].harness.as_deref(), Some("claude · opus"));
    }

    #[test]
    fn each_status_has_its_state() {
        assert_eq!(detail_state(&task("backlog")), DetailState::Backlog);
        assert_eq!(detail_state(&task("planned")), DetailState::Queued);
        assert_eq!(detail_state(&task("in_progress")), DetailState::Running);
        assert_eq!(detail_state(&task("in_review")), DetailState::InReview);
        assert_eq!(detail_state(&task("done")), DetailState::Done);
        assert_eq!(detail_state(&task("cancelled")), DetailState::Cancelled);
    }

    #[test]
    fn a_failed_run_or_needed_action_outranks_running() {
        let mut t = task("in_progress");
        t.progress = TaskProgress {
            total: 1,
            needs_action: 1,
            running: 1,
        };
        assert_eq!(detail_state(&t), DetailState::NeedsAction);
        t.workstreams = vec![ws("failed")];
        assert_eq!(detail_state(&t), DetailState::Failed);
        assert!(task_detail(&t)
            .blockers
            .iter()
            .any(|b| b.title.starts_with("Run failed")));
    }

    #[test]
    fn nothing_is_claimed_without_evidence() {
        let d = task_detail(&task("done"));
        assert!(d.evidence.iter().all(|e| e.tone != Tone::Green));
        assert_eq!(d.evidence[0].tone, Tone::Amber);
        assert!(d
            .evidence
            .iter()
            .find(|e| e.label == "Tests")
            .unwrap()
            .value
            .is_none());
        let mut t = task("in_review");
        t.stats.files_changed = 2;
        t.stats.additions = 5;
        let d = task_detail(&t);
        assert_eq!(d.evidence[0].value.as_deref(), Some("2 files · +5 −0"));
    }

    #[test]
    fn a_skipped_design_gate_no_longer_blocks_moving_forward() {
        let mut t = task("planned");
        t.design_skip = Some(crate::design::TaskDesignSkip {
            reason: "Copy only".into(),
            ..Default::default()
        });
        let d = task_detail(&t);
        assert!(d.blockers.is_empty());
        let forward = d.actions.iter().find(|a| a.key == "forward").unwrap();
        assert!(forward.unavailable.is_none());
    }

    #[test]
    fn a_design_block_names_the_gate_and_disables_moving_forward() {
        let mut t = task("planned");
        t.design_block = Some(TaskDesignBlock {
            design_task_title: "Design: X".into(),
            awaiting_gate: Some("g2".into()),
            ..Default::default()
        });
        let d = task_detail(&t);
        assert_eq!(d.blockers.len(), 1);
        assert!(d.blockers[0].needed.contains("G2"));
        let forward = d.actions.iter().find(|a| a.key == "forward").unwrap();
        assert!(forward
            .unavailable
            .as_deref()
            .unwrap()
            .contains("design gate"));
        assert!(d
            .actions
            .iter()
            .find(|a| a.key == "back")
            .unwrap()
            .unavailable
            .is_none());
    }

    #[test]
    fn an_open_discovery_outranks_running_and_names_what_is_needed() {
        use crate::design::TaskDiscovery;
        let mut t = task("in_progress");
        t.discovery = Some(TaskDiscovery {
            status: "split_proposed".into(),
            label: "Needs you · Decide how to proceed".into(),
            open: true,
            ..Default::default()
        });
        let d = task_detail(&t);
        assert_eq!(d.state, DetailState::NeedsAction);
        assert_eq!(d.headline, "Needs you · Decide how to proceed");
        assert!(d.now.contains("Implementation is paused"));
        assert_eq!(d.blockers[0].title, "Needs you · Decide how to proceed");

        t.discovery = Some(TaskDiscovery {
            status: "blocked".into(),
            label: "Needs you · Missing access".into(),
            open: true,
            ..Default::default()
        });
        let d = task_detail(&t);
        assert!(d.now.contains("No recommendation is recorded"));
        assert!(d.blockers[0].needed.contains("Answer its request in the run"));

        t.discovery = Some(TaskDiscovery {
            status: "discovering".into(),
            label: "Discovering".into(),
            ..Default::default()
        });
        let d = task_detail(&t);
        assert_eq!(d.state, DetailState::Running);
        assert_eq!(d.headline, "Discovering");
        assert!(d.now.starts_with("Discovering"));
        assert!(d.blockers.is_empty());
    }

    #[test]
    fn running_names_the_live_runs_only() {
        let mut t = task("in_progress");
        assert!(task_detail(&t).now.contains("No run has reported"));
        t.workstreams = vec![ws("running"), ws("done")];
        assert_eq!(task_detail(&t).now, "Working on “Run”.");
        assert_eq!(task_detail(&t).runs.len(), 2);
    }
}
