//! The task details view's model, in the design's order: who the ticket is
//! (title and meta line), where it stands (a status line, what happens next
//! and the one action that moves it on), what blocks it, the brief, the one
//! primary result for its phase, and the rail of follow-ups, linked work and
//! recent activity. It only reads what the board and the ticket's own read
//! carry; it starts, merges and approves nothing, and every refusal stays the
//! server's.

use crate::design::{ProjectTask, TaskWorkstream};
use crate::planning::discovery::{discovery_of, headline};
use crate::planning::investigation;
use crate::planning::board::{
    blocked_label, is_running, move_status, neighbour_column, tracker_label,
};
use crate::ci::observed_mark;
use crate::images::AttachmentRef;
use crate::present::{age_words, now_seconds, plural, workstream_tone, Tone};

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
            DetailState::Done => "Completed",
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
pub struct RunLine {
    pub title: String,
    pub status: String,
    pub tone: Tone,
    /// The harness and model the latest run on this workstream recorded.
    pub harness: Option<String>,
}

/// A pull request a workstream opened, with what is known of its checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestLine {
    /// "PR #312 · open".
    pub label: String,
    pub url: Option<String>,
    /// "Checks · Passed"; "Checks unavailable" when CI was never read.
    pub checks: String,
    pub checks_tone: Tone,
    /// The observed CI in words ("passed", "in progress"), when it was read.
    pub checks_word: Option<String>,
    /// Whether the observed CI is still running or pending.
    pub checks_running: bool,
}

/// Where a linked reference opens: its owning surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    Task(String),
    Workstream(String),
}

/// One piece of work the ticket links to: its design, or one of its workstreams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedWork {
    pub title: String,
    /// "Approved · pinned v1", or the workstream's status in words.
    pub status: String,
    pub tone: Tone,
    /// `None` is shown as "No PR yet": a workstream with no pull request.
    pub pull_request: Option<PullRequestLine>,
    /// Whether this is a workstream (and so says "No PR yet" without one).
    pub is_workstream: bool,
    pub open: Option<LinkTarget>,
}

/// A recent change on the ticket's work, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityLine {
    pub age: String,
    pub text: String,
}

/// The status line's one action: what moves the ticket on from here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrimaryAction {
    /// Open a URL the ticket's work produced ("Review PR #312").
    Open { label: String, url: String },
    /// The handoff: review the first follow-up for project memory.
    SaveFollowUp,
}

/// The ticket's phase decides its one primary result; the title never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultKind {
    Discovery,
    Implementation,
}

impl ResultKind {
    pub fn title(self) -> &'static str {
        match self {
            ResultKind::Discovery => "Discovery recommendation",
            ResultKind::Implementation => "Implementation results",
        }
    }
}

/// The primary result section. Nothing delivered yet says so and shows no
/// empty gallery.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultSection {
    pub kind: ResultKind,
    /// The result in a sentence: the run's summary, or discovery's.
    pub summary: Option<String>,
    /// Discovery's state ("Needs you · Decide how to proceed").
    pub status: Option<(String, Tone)>,
    /// "2 files · +5 −0"; for a finished ticket with none, says so.
    pub changes: Option<(String, Tone)>,
    pub pull_request: Option<PullRequestLine>,
    pub screenshots: Vec<AttachmentRef>,
    /// The run's visual-evidence decision when it attached no screenshots.
    pub visual_note: Option<(String, Tone)>,
    /// Shown instead of a result when nothing has been delivered.
    pub empty: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskDetail {
    pub title: String,
    /// The meta line under the title: kind, tracker, owner, design link.
    pub meta: Vec<String>,
    pub state: DetailState,
    /// Discovery's wording or the state's, with the observed checks of the
    /// work under review.
    pub status_line: String,
    /// What happens next, in a sentence; `None` once the ticket is closed.
    pub next: Option<String>,
    /// A discovery or investigation state the status line cannot hold.
    pub note: Option<String>,
    pub primary: Option<PrimaryAction>,
    pub blockers: Vec<Blocker>,
    pub result: ResultSection,
    /// Recommendations the engineering streams left at sign-off, newest first,
    /// without repeats. Optional: empty means none were left, never a blocker.
    pub follow_ups: Vec<String>,
    /// The design and the workstreams, each with its pull request and checks.
    pub linked: Vec<LinkedWork>,
    /// The newest workstream updates.
    pub activity: Vec<ActivityLine>,
    /// Whether to point at the project's saved memory: a finished ticket's
    /// lessons are kept there, so it is the place to review what to remember.
    pub memory_link: bool,
    pub actions: Vec<DetailAction>,
    /// Newest first; the view folds all but the first few.
    pub runs: Vec<RunLine>,
}

/// Activity lines shown.
const ACTIVITY_SHOWN: usize = 5;

/// The narrowest window that keeps the rail beside the results; narrower
/// windows (the design's 900px frame) stack it below them.
pub const RAIL_BESIDE_MIN_WIDTH: f32 = 1100.;

pub fn rail_beside(window_width: f32) -> bool {
    window_width >= RAIL_BESIDE_MIN_WIDTH
}

/// How much of a long brief shows before "Show full brief".
pub const BRIEF_FOLD_CHARS: usize = 1600;

/// The brief as a person reads it: the objective without the comments the
/// platform keeps in it (a pinned spec's `<!-- design-spec:… -->`).
pub fn brief_text(objective: &str) -> Option<String> {
    let mut out = String::with_capacity(objective.len());
    let mut rest = objective;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        rest = match rest[start..].find("-->") {
            Some(end) => &rest[start + end + 3..],
            None => "",
        };
    }
    out.push_str(rest);
    let text = out.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The part of `brief` shown while folded, cut at a paragraph or line end,
/// and whether anything was left out.
pub fn folded_brief(brief: &str) -> (&str, bool) {
    if brief.len() <= BRIEF_FOLD_CHARS {
        return (brief, false);
    }
    let mut cut = BRIEF_FOLD_CHARS;
    while !brief.is_char_boundary(cut) {
        cut -= 1;
    }
    let head = &brief[..cut];
    let end = head
        .rfind("\n\n")
        .or_else(|| head.rfind('\n'))
        .filter(|i| *i > cut / 2)
        .unwrap_or(cut);
    (brief[..end].trim_end(), true)
}

/// The pull request a workstream opened, read from what the board carries.
fn pull_request_of(ws: &TaskWorkstream, now: i64) -> Option<PullRequestLine> {
    let number = ws
        .change_request
        .as_ref()
        .map(|cr| cr.number)
        .filter(|n| *n > 0)
        .or(ws.pr_number);
    if number.is_none() && ws.pr_url.is_none() {
        return None;
    }
    let state = match ws.change_request.as_ref() {
        Some(cr) if cr.merged => "merged",
        Some(cr) if cr.draft => "draft",
        _ => "open",
    };
    let label = match number {
        Some(n) => format!("PR #{n} · {state}"),
        None => format!("Pull request · {state}"),
    };
    let url = ws
        .pr_url
        .clone()
        .or_else(|| ws.change_request.as_ref().map(|cr| cr.url.clone()).filter(|u| !u.is_empty()));
    let (checks, checks_tone, checks_word) = match ws.ci.as_ref() {
        Some(ci) => {
            let mark = observed_mark(Some(ci), now);
            (format!("Checks · {}", mark.label), mark.tone, Some(mark.label.to_lowercase()))
        }
        None => ("Checks unavailable".to_owned(), Tone::Faint, None),
    };
    let checks_running = ws
        .ci
        .as_ref()
        .and_then(|ci| ci.status.as_deref())
        .is_some_and(|status| matches!(status, "running" | "pending"));
    Some(PullRequestLine { label, url, checks, checks_tone, checks_word, checks_running })
}

/// The newest pull request the ticket's work opened.
fn newest_pull_request(task: &ProjectTask, now: i64) -> Option<PullRequestLine> {
    task.workstreams.iter().find_map(|ws| pull_request_of(ws, now))
}

/// "PR #312", from its label.
fn pr_name(pr: &PullRequestLine) -> &str {
    pr.label.split(" · ").next().unwrap_or("the pull request")
}

fn follow_ups(task: &ProjectTask) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in task.workstreams.iter().flat_map(|ws| ws.result_follow_ups.iter()) {
        if !out.contains(item) {
            out.push(item.clone());
        }
    }
    out
}

fn design_link(task: &ProjectTask) -> Option<LinkedWork> {
    let (title, status, tone, open) = if let Some(spec) = task.design_spec_summary.as_ref() {
        let status = match spec.version {
            Some(v) => format!("Approved · pinned v{v}"),
            None => "Approved · pinned".to_owned(),
        };
        let open = task.design_block.as_ref().map(|b| LinkTarget::Task(b.design_task_id.clone()));
        (spec.title.clone(), status, Tone::Green, open)
    } else if let Some(block) = task.design_block.as_ref() {
        let status = match block.stage.as_deref().filter(|s| !s.is_empty()) {
            Some(stage) => format!("In design · {stage}"),
            None => "In design".to_owned(),
        };
        let open = Some(LinkTarget::Task(block.design_task_id.clone()));
        (block.design_task_title.clone(), status, Tone::Amber, open)
    } else {
        let title = task.design_for_task_title.clone()?;
        let open = task.design_for_task_id.clone().map(LinkTarget::Task);
        (title, "The feature this designs".to_owned(), Tone::Faint, open)
    };
    Some(LinkedWork { title, status, tone, pull_request: None, is_workstream: false, open })
}

fn linked_work(task: &ProjectTask, now: i64) -> Vec<LinkedWork> {
    let mut list: Vec<LinkedWork> = design_link(task).into_iter().collect();
    list.extend(task.workstreams.iter().map(|ws| LinkedWork {
        title: ws.title.clone(),
        status: ws.status.replace('_', " "),
        tone: workstream_tone(&ws.status),
        pull_request: pull_request_of(ws, now),
        is_workstream: true,
        open: Some(LinkTarget::Workstream(ws.id.clone())),
    }));
    list
}

fn activity(task: &ProjectTask, now: i64) -> Vec<ActivityLine> {
    let mut rows: Vec<&TaskWorkstream> = task.workstreams.iter().filter(|ws| !ws.updated_at.is_empty()).collect();
    // ISO-8601 timestamps order as text.
    rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    rows.into_iter()
        .take(ACTIVITY_SHOWN)
        .map(|ws| ActivityLine {
            age: format!("{} ago", age_words(&ws.updated_at, now)),
            text: format!("{} · {}", ws.title, ws.status.replace('_', " ")),
        })
        .collect()
}

fn next_line(task: &ProjectTask, state: DetailState, follow_ups: &[String], now: i64) -> Option<String> {
    Some(match state {
        DetailState::Backlog => "Next: you move it to Planned when it is ready.".to_owned(),
        DetailState::Queued => "Next: a worker picks it up.".to_owned(),
        DetailState::Running => "Next: the run finishes and reports back.".to_owned(),
        DetailState::NeedsAction => "Next: you act on what is flagged above.".to_owned(),
        DetailState::Failed => "Next: you retry the failed run, or ask the project manager.".to_owned(),
        DetailState::InReview => match newest_pull_request(task, now) {
            Some(pr) if pr.checks_running => {
                format!("Next: you review {} when CI finishes.", pr_name(&pr))
            }
            Some(pr) => format!("Next: you review {}.", pr_name(&pr)),
            None => "Next: you review the finished work.".to_owned(),
        },
        DetailState::Done if !follow_ups.is_empty() => {
            "Review what should be remembered and planned next.".to_owned()
        }
        DetailState::Done | DetailState::Cancelled => return None,
    })
}

fn status_line(task: &ProjectTask, state: DetailState, follow_ups: &[String], now: i64) -> String {
    let base = headline(task).unwrap_or_else(|| match state {
        DetailState::Done if !follow_ups.is_empty() => "Completed · Ready for handoff".to_owned(),
        _ => state.label().to_owned(),
    });
    let checks = matches!(state, DetailState::InReview | DetailState::Running)
        .then(|| newest_pull_request(task, now).and_then(|pr| pr.checks_word))
        .flatten();
    match checks {
        Some(word) => format!("{base} · Checks {word}"),
        None => base,
    }
}

fn primary_action(task: &ProjectTask, state: DetailState, follow_ups: &[String], now: i64) -> Option<PrimaryAction> {
    match state {
        DetailState::InReview => newest_pull_request(task, now).and_then(|pr| {
            let url = pr.url.clone().filter(|u| u.starts_with("https://") || u.starts_with("http://"))?;
            Some(PrimaryAction::Open { label: format!("Review {}", pr_name(&pr)), url })
        }),
        DetailState::Done if !follow_ups.is_empty() => Some(PrimaryAction::SaveFollowUp),
        _ => None,
    }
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
            needed: match discovery.status.as_str() {
                "blocked" => "The run waits for the access named below. Answer its request in the run: give the access, or tell the agent what to do instead. Nothing is implemented until discovery can inspect.".to_owned(),
                "needs_human" => "Proceed anyway, or start the ticket again to re-run discovery, under Discovery recommendation. Nothing is implemented until you do.".to_owned(),
                _ => "Decide how to proceed under Discovery recommendation. Nothing is implemented until you do.".to_owned(),
            },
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

/// The discovery or investigation state in a sentence, when it has one.
fn note_line(task: &ProjectTask) -> Option<String> {
    // A repeat report investigates before anything else runs on it.
    if let Some(line) = investigation::now_line(task) {
        return Some(line.to_owned());
    }
    let line = match discovery_of(task)?.status.as_str() {
        "discovering" => "Discovering · Inspecting the code and the access available. Implementation has not begun.",
        "blocked" => "Discovery stopped: it cannot inspect what it needs. No recommendation is recorded and nothing is implemented.",
        "split_proposed" => "Discovery recommends splitting this ticket. Implementation is paused until you decide.",
        _ => return None,
    };
    Some(line.to_owned())
}

/// Whether any workstream delivered something to show as a result.
fn delivered(task: &ProjectTask) -> bool {
    task.stats.files_changed > 0
        || task.workstreams.iter().any(|ws| {
            ws.result_summary.as_deref().is_some_and(|s| !s.trim().is_empty())
                || !ws.result_images.is_empty()
                || ws.pr_number.is_some()
                || ws.pr_url.is_some()
        })
}

fn result_section(task: &ProjectTask, state: DetailState, now: i64) -> ResultSection {
    // Discovery's recommendation is the result until implementation
    // delivers; after that it stays reachable through its run.
    if let Some(d) = discovery_of(task).filter(|d| d.open || !delivered(task)) {
        let summary = d.summary.trim();
        return ResultSection {
            kind: ResultKind::Discovery,
            summary: (!summary.is_empty()).then(|| summary.to_owned()),
            status: Some((d.label.clone(), if d.open { Tone::Amber } else { Tone::Faint })),
            changes: None,
            pull_request: None,
            screenshots: Vec::new(),
            visual_note: None,
            empty: summary.is_empty().then_some("Discovery has not recorded a recommendation yet."),
        };
    }
    let stats = &task.stats;
    let visuals = task.result_visuals();
    let changes = if stats.files_changed > 0 {
        Some((
            format!(
                "{} file{} · +{} −{}",
                stats.files_changed,
                plural(stats.files_changed),
                stats.additions,
                stats.deletions
            ),
            Tone::Green,
        ))
    } else if state == DetailState::Done {
        Some(("Marked done with no recorded changes.".to_owned(), Tone::Amber))
    } else {
        None
    };
    let visual_note = if visuals.images.is_empty() {
        visuals.evidence.as_ref().map(|e| (e.text.clone(), e.tone()))
    } else {
        None
    };
    let empty = (!delivered(task) && state != DetailState::Done).then_some(match state {
        DetailState::Running => "No results yet: the run has not reported back.",
        _ => "No results yet: nothing has been delivered on this ticket.",
    });
    ResultSection {
        kind: ResultKind::Implementation,
        summary: task
            .workstreams
            .iter()
            .find_map(|ws| ws.result_summary.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .map(str::to_owned),
        status: None,
        changes,
        pull_request: newest_pull_request(task, now),
        screenshots: visuals.images,
        visual_note,
        empty,
    }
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

fn meta(task: &ProjectTask) -> Vec<String> {
    let mut out = vec![if task.kind == "design" { "Design" } else { "Feature" }.to_owned()];
    if task.external_source.is_some() {
        out.push(tracker_label(task));
    }
    out.push(match task.assignee.as_ref() {
        Some(a) => format!("Owner: {}", a.name),
        None => "Unassigned".to_owned(),
    });
    out
}

/// What a follow-up's review sheet is for. Both go to the project manager
/// only when the user sends them: saving uses project memory as it is, and
/// planning never schedules work silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowUpKind {
    Save,
    Plan,
}

impl FollowUpKind {
    /// The rail's link and the sheet's title.
    pub fn title(self) -> &'static str {
        match self {
            FollowUpKind::Save => "Save to project memory",
            FollowUpKind::Plan => "Plan follow-up",
        }
    }

    pub fn heading(self) -> &'static str {
        match self {
            FollowUpKind::Save => "Note to remember",
            FollowUpKind::Plan => "Suggested follow-up",
        }
    }

    pub fn submit(self) -> &'static str {
        match self {
            FollowUpKind::Save => "Save note",
            FollowUpKind::Plan => "Send to project manager",
        }
    }

    /// What the rail says once it was sent; never "saved" before memory says so.
    pub fn sent(self) -> &'static str {
        match self {
            FollowUpKind::Save => "Sent to the project manager to save in project memory",
            FollowUpKind::Plan => "Sent to the project manager to plan",
        }
    }
}

/// The message the project manager receives for a reviewed follow-up;
/// `None` when the note is empty.
pub fn follow_up_message(kind: FollowUpKind, ticket: &str, note: &str) -> Option<String> {
    let note = note.trim();
    if note.is_empty() {
        return None;
    }
    let ask = match kind {
        FollowUpKind::Save => "Save this to project memory",
        FollowUpKind::Plan => "Plan a follow-up ticket for this; draft it for my review before it is scheduled",
    };
    Some(format!("{ask}. It is a follow-up from “{ticket}” (implementation handoff):\n\n{note}"))
}

pub fn task_detail(task: &ProjectTask) -> TaskDetail {
    task_detail_at(task, now_seconds())
}

/// [`task_detail`] with the current time given, so ages and CI reads are testable.
pub fn task_detail_at(task: &ProjectTask, now: i64) -> TaskDetail {
    let state = detail_state(task);
    let follow_ups = follow_ups(task);
    TaskDetail {
        title: task.title.clone(),
        meta: meta(task),
        state,
        status_line: status_line(task, state, &follow_ups, now),
        next: next_line(task, state, &follow_ups, now),
        note: note_line(task),
        primary: primary_action(task, state, &follow_ups, now),
        blockers: blockers(task),
        result: result_section(task, state, now),
        linked: linked_work(task, now),
        activity: activity(task, now),
        memory_link: state == DetailState::Done,
        actions: actions(task),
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
        follow_ups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ChangeRequest;
    use crate::ci::CiObservation;
    use crate::design::{TaskDesignBlock, TaskDesignSpecSummary, TaskProgress, TaskWorkstream};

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

    fn ci(status: &str) -> CiObservation {
        CiObservation {
            state: "ok".into(),
            status: Some(status.into()),
            conclusion: None,
            verified_at: None,
        }
    }

    fn with_pr(status: &str, number: i64) -> TaskWorkstream {
        let mut w = ws(status);
        w.title = "Add limits".into();
        w.pr_url = Some(format!("https://example.test/pull/{number}"));
        w.pr_number = Some(number);
        w.change_request = Some(ChangeRequest { number, ..Default::default() });
        w
    }

    #[test]
    fn the_rail_sits_beside_the_results_only_when_the_window_is_wide_enough() {
        assert!(!rail_beside(900.));
        assert!(rail_beside(1320.));
        assert!(rail_beside(1600.));
    }

    #[test]
    fn the_brief_drops_platform_markers_and_folds_a_long_one_at_a_paragraph() {
        assert_eq!(
            brief_text("Protect the API.\n\n<!-- design-spec:dreview_1:dver_1 -->\n").as_deref(),
            Some("Protect the API.")
        );
        assert_eq!(brief_text("<!-- only a marker -->"), None);
        let short = "One paragraph.";
        assert_eq!(folded_brief(short), (short, false));
        let long = format!("{}\n\n{}", "a".repeat(1200), "b".repeat(1200));
        let (shown, cut) = folded_brief(&long);
        assert!(cut);
        assert_eq!(shown, "a".repeat(1200));
    }

    #[test]
    fn in_review_reads_like_the_design_with_the_review_as_its_action() {
        let mut t = task("in_review");
        let mut w = with_pr("ready_for_review", 312);
        w.ci = Some(ci("running"));
        t.workstreams = vec![w];
        let d = task_detail(&t);
        assert_eq!(d.status_line, "In review · Checks in progress");
        assert_eq!(d.next.as_deref(), Some("Next: you review PR #312 when CI finishes."));
        assert_eq!(
            d.primary,
            Some(PrimaryAction::Open {
                label: "Review PR #312".into(),
                url: "https://example.test/pull/312".into()
            })
        );
    }

    #[test]
    fn a_finished_ticket_with_follow_ups_is_ready_for_handoff() {
        let mut t = task("done");
        let mut w = ws("done");
        w.result_follow_ups = vec!["Use shared storage before adding server instances.".into()];
        t.workstreams = vec![w];
        let d = task_detail(&t);
        assert_eq!(d.status_line, "Completed · Ready for handoff");
        assert_eq!(d.next.as_deref(), Some("Review what should be remembered and planned next."));
        assert_eq!(d.primary, Some(PrimaryAction::SaveFollowUp));
        assert!(d.memory_link);
    }

    #[test]
    fn a_reviewed_follow_up_reaches_the_project_manager_only_with_a_note() {
        assert_eq!(follow_up_message(FollowUpKind::Save, "Rate-limit", "  "), None);
        let save = follow_up_message(FollowUpKind::Save, "Rate-limit", "Use shared storage.").unwrap();
        assert!(save.starts_with("Save this to project memory."));
        assert!(save.contains("“Rate-limit”") && save.ends_with("Use shared storage."));
        let plan = follow_up_message(FollowUpKind::Plan, "Rate-limit", "Use shared storage.").unwrap();
        assert!(plan.contains("before it is scheduled"));
    }

    #[test]
    fn follow_ups_come_from_the_streams_newest_first_without_repeats() {
        let mut t = task("in_review");
        let mut newer = ws("ready_for_review");
        newer.result_follow_ups = vec!["Share counters".into(), "Document 429s".into()];
        let mut older = ws("done");
        older.result_follow_ups = vec!["Document 429s".into(), "Add a limit dashboard".into()];
        t.workstreams = vec![newer, older];
        assert_eq!(
            task_detail(&t).follow_ups,
            ["Share counters", "Document 429s", "Add a limit dashboard"]
        );
    }

    #[test]
    fn no_follow_ups_left_means_an_empty_list_not_a_blocker() {
        let mut t = task("in_review");
        t.workstreams = vec![ws("ready_for_review")];
        let d = task_detail(&t);
        assert!(d.follow_ups.is_empty());
        assert!(d.blockers.is_empty());
    }

    #[test]
    fn linked_work_shows_the_pinned_design_and_each_streams_pull_request_and_checks() {
        let mut t = task("in_review");
        t.design_spec_summary = Some(TaskDesignSpecSummary {
            review_id: "dreview_1".into(),
            title: "API limit feedback".into(),
            version: Some(1),
        });
        let mut first = with_pr("ready_for_review", 312);
        first.ci = Some(ci("passed"));
        let mut unread = ws("ready_for_review");
        unread.pr_number = Some(7);
        t.workstreams = vec![first, unread, ws("queued")];
        let d = task_detail(&t);
        assert_eq!(d.linked[0].title, "API limit feedback");
        assert_eq!(d.linked[0].status, "Approved · pinned v1");
        let pr = d.linked[1].pull_request.as_ref().unwrap();
        assert_eq!(pr.label, "PR #312 · open");
        assert_eq!(pr.url.as_deref(), Some("https://example.test/pull/312"));
        assert_eq!(pr.checks, "Checks · Passed");
        assert_eq!(d.linked[1].open, Some(LinkTarget::Workstream("w".into())));
        assert_eq!(d.linked[2].pull_request.as_ref().unwrap().checks, "Checks unavailable");
        assert!(d.linked[3].pull_request.is_none() && d.linked[3].is_workstream);
        assert_eq!(d.result.pull_request.as_ref().unwrap().label, "PR #312 · open");
        assert_eq!(d.next.as_deref(), Some("Next: you review PR #312."));
    }

    #[test]
    fn a_merged_or_draft_pull_request_says_so() {
        let mut merged = ws("done");
        merged.change_request = Some(ChangeRequest { number: 5, merged: true, ..Default::default() });
        let mut draft = ws("running");
        draft.change_request = Some(ChangeRequest { number: 6, draft: true, ..Default::default() });
        assert_eq!(pull_request_of(&merged, 0).unwrap().label, "PR #5 · merged");
        assert_eq!(pull_request_of(&draft, 0).unwrap().label, "PR #6 · draft");
    }

    #[test]
    fn implementation_results_carry_the_summary_screenshots_and_changes() {
        let mut t = task("in_review");
        t.stats.files_changed = 2;
        t.stats.additions = 5;
        let mut w = with_pr("ready_for_review", 9);
        w.result_summary = Some("Account limits return 429 with Retry-After.".into());
        w.result_images = vec![AttachmentRef::from_value(&serde_json::json!({"id": "a", "name": "a.png"})).unwrap()];
        t.workstreams = vec![w];
        let r = task_detail(&t).result;
        assert_eq!(r.kind, ResultKind::Implementation);
        assert_eq!(r.summary.as_deref(), Some("Account limits return 429 with Retry-After."));
        assert_eq!(r.screenshots.len(), 1);
        assert_eq!(r.changes, Some(("2 files · +5 −0".into(), Tone::Green)));
        assert_eq!(r.empty, None);
    }

    #[test]
    fn nothing_delivered_says_so_and_claims_nothing() {
        let r = task_detail(&task("planned")).result;
        assert_eq!(r.kind, ResultKind::Implementation);
        assert!(r.empty.is_some() && r.screenshots.is_empty() && r.changes.is_none());
        let done = task_detail(&task("done")).result;
        assert_eq!(done.changes, Some(("Marked done with no recorded changes.".into(), Tone::Amber)));
    }

    #[test]
    fn activity_lists_the_newest_updates_first() {
        let mut t = task("in_progress");
        let mut a = ws("done");
        a.title = "First".into();
        a.updated_at = "2026-11-20T10:00:00Z".into();
        let mut b = ws("running");
        b.title = "Second".into();
        b.updated_at = "2026-11-21T10:00:00Z".into();
        t.workstreams = vec![a, b];
        let d = task_detail(&t);
        assert!(d.activity[0].text.starts_with("Second"));
        assert!(d.activity[1].text.starts_with("First"));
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
    fn the_meta_line_names_kind_tracker_and_owner() {
        let mut t = task("planned");
        assert_eq!(task_detail(&t).meta, ["Feature", "Unassigned"]);
        t.external_source = Some("github".into());
        t.external_number = Some(117);
        assert_eq!(task_detail(&t).meta, ["Feature", "GitHub · #117", "Unassigned"]);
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
    fn a_design_block_names_the_gate_disables_moving_forward_and_links_the_design() {
        let mut t = task("planned");
        t.design_block = Some(TaskDesignBlock {
            design_task_id: "ptask_design".into(),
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
        assert_eq!(d.linked[0].open, Some(LinkTarget::Task("ptask_design".into())));
    }

    #[test]
    fn an_open_discovery_is_the_primary_result_and_names_what_is_needed() {
        use crate::design::TaskDiscovery;
        let mut t = task("in_progress");
        t.discovery = Some(TaskDiscovery {
            status: "split_proposed".into(),
            label: "Needs you · Decide how to proceed".into(),
            summary: "Use a fixed window for the first release.".into(),
            open: true,
            ..Default::default()
        });
        let d = task_detail(&t);
        assert_eq!(d.state, DetailState::NeedsAction);
        assert_eq!(d.status_line, "Needs you · Decide how to proceed");
        assert!(d.note.as_deref().unwrap().contains("Implementation is paused"));
        assert_eq!(d.blockers[0].title, "Needs you · Decide how to proceed");
        assert_eq!(d.result.kind, ResultKind::Discovery);
        assert_eq!(d.result.summary.as_deref(), Some("Use a fixed window for the first release."));

        t.discovery = Some(TaskDiscovery {
            status: "blocked".into(),
            label: "Needs you · Missing access".into(),
            open: true,
            ..Default::default()
        });
        let d = task_detail(&t);
        assert!(d.note.as_deref().unwrap().contains("No recommendation is recorded"));
        assert!(d.blockers[0].needed.contains("Answer its request in the run"));
        assert!(d.result.empty.is_some());

        t.discovery = Some(TaskDiscovery {
            status: "discovering".into(),
            label: "Discovering".into(),
            ..Default::default()
        });
        let d = task_detail(&t);
        assert_eq!(d.state, DetailState::Running);
        assert_eq!(d.status_line, "Discovering");
        assert!(d.note.as_deref().unwrap().starts_with("Discovering"));
        assert!(d.blockers.is_empty());
    }

    #[test]
    fn a_settled_discovery_gives_way_to_implementation_once_it_delivers() {
        use crate::design::TaskDiscovery;
        let mut t = task("in_review");
        t.discovery = Some(TaskDiscovery {
            status: "recommended".into(),
            label: "Discovery complete".into(),
            summary: "Fixed window.".into(),
            ..Default::default()
        });
        assert_eq!(task_detail(&t).result.kind, ResultKind::Discovery);
        t.workstreams = vec![with_pr("ready_for_review", 3)];
        assert_eq!(task_detail(&t).result.kind, ResultKind::Implementation);
    }
}
