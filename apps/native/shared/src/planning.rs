//! Planning (project-manager and breakout) conversations: the reads the
//! native Planning screen needs beside `/api/chat`, the writes the web's
//! `PlanningWorkspace` makes, and the wording of its cards.
//!
//! The transcript itself is `/api/chat/{planning|breakout}/:id`, already
//! projected by the server; nothing here projects events.

use crate::api::Workstream;
use crate::api::{encode, ApiClient, ApiError, ApiResult};
use crate::chat::{
    ChatEntry, ChatSurface, ComposerPlaceholder, ComposerSpec, DeliveryMode, WidgetKind,
};
use crate::de::{self, text_at};
use crate::present::{contains_needle, search_needle};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};

pub mod board;
pub mod discovery;
pub mod investigation;
pub mod task_detail;
pub mod task_worker;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningConversation {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
    /// `pm`, `breakout`, `mcp` or `canvas` (the design canvas's agent); absent means `pm`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
}

impl PlanningConversation {
    pub fn is_breakout(&self) -> bool {
        self.kind == "breakout"
    }

    /// External MCP proposals: an approval surface, not a chat.
    pub fn is_external(&self) -> bool {
        self.kind == "mcp"
    }

    /// The `/api/chat` surface this conversation is stored under.
    pub fn surface(&self) -> ChatSurface {
        match self.kind.as_str() {
            "breakout" => ChatSurface::Breakout,
            "canvas" => ChatSurface::Canvas,
            _ => ChatSurface::Planning,
        }
    }

    /// The history list's wording.
    pub fn label(&self) -> String {
        if self.is_breakout() {
            format!("Breakout · {}", self.title)
        } else {
            self.title.clone()
        }
    }

    pub fn composer(&self) -> ComposerSpec {
        match self.kind.as_str() {
            "breakout" => breakout_composer(),
            "canvas" => canvas_composer(),
            "mcp" => external_composer(),
            _ => planning_composer(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningBreakout {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub conversation_id: String,
    #[serde(deserialize_with = "de::string")]
    pub parent_conversation_id: String,
    #[serde(deserialize_with = "de::string")]
    pub parent_conversation_title: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub problem: String,
    /// `open`, `closed` or `returned`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub summary: Option<String>,
}

/// What a closed refinement session says: its refinement is complete, and a
/// reply reopens it.
pub const REFINEMENT_CLOSED: &str =
    "Refinement complete, so this session closed. Reply in it to reopen it.";

/// A refinement session's pill: tint and label.
pub fn refinement_pill(completed: bool) -> (&'static str, &'static str) {
    if completed {
        ("done", "Closed")
    } else {
        ("running", "In refinement")
    }
}

/// Where a breakout stands, as its cards and header show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakoutState {
    Open,
    /// Its refinement is complete; a reply reopens it.
    Closed,
    Returned,
}

impl BreakoutState {
    /// An unknown status reads as open, so the conversation stays reachable.
    pub fn parse(status: &str) -> Self {
        match status {
            "closed" => Self::Closed,
            "returned" => Self::Returned,
            _ => Self::Open,
        }
    }

    /// The pill's tint and label.
    pub fn pill(self) -> (&'static str, &'static str) {
        match self {
            Self::Open => ("running", "Open"),
            Self::Closed => refinement_pill(true),
            Self::Returned => ("done", "Returned to PM"),
        }
    }

    /// The line under an open or closed breakout (a returned one shows its
    /// findings instead).
    pub fn note(self) -> &'static str {
        match self {
            Self::Closed => REFINEMENT_CLOSED,
            _ => {
                "Focused conversation still open. Findings have not returned to this PM thread yet."
            }
        }
    }
}

/// Which breakouts the Breakouts tab lists, by where they stand. Open work
/// shows first, as the Notes tab starts on open notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakoutFilter {
    All,
    Only(BreakoutState),
}

impl Default for BreakoutFilter {
    fn default() -> Self {
        Self::Only(BreakoutState::Open)
    }
}

impl BreakoutFilter {
    /// The switch's choices, in order.
    pub const CHIPS: [BreakoutFilter; 4] = [
        Self::Only(BreakoutState::Open),
        Self::Only(BreakoutState::Closed),
        Self::Only(BreakoutState::Returned),
        Self::All,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Only(BreakoutState::Open) => "Open",
            Self::Only(BreakoutState::Closed) => "Closed",
            Self::Only(BreakoutState::Returned) => "Returned",
        }
    }

    pub fn admits(self, breakout: &PlanningBreakout) -> bool {
        match self {
            Self::All => true,
            Self::Only(state) => BreakoutState::parse(&breakout.status) == state,
        }
    }
}

/// Whether a breakout matches the search: its title, problem, returned
/// summary or the PM thread it came from.
pub fn breakout_matches(breakout: &PlanningBreakout, query: &str) -> bool {
    contains_needle(
        &[
            &breakout.title,
            &breakout.problem,
            breakout.summary.as_deref().unwrap_or(""),
            &breakout.parent_conversation_title,
        ],
        &query.trim().to_lowercase(),
    )
}

/// The breakouts the tab lists for `query` and `filter`, in server order.
pub fn filter_breakouts<'a>(
    breakouts: &'a [PlanningBreakout],
    query: &str,
    filter: BreakoutFilter,
) -> Vec<&'a PlanningBreakout> {
    breakouts
        .iter()
        .filter(|b| filter.admits(b) && breakout_matches(b, query))
        .collect()
}

/// How many breakouts matching `query` each chip would list.
pub fn breakout_filter_count(
    breakouts: &[PlanningBreakout],
    query: &str,
    filter: BreakoutFilter,
) -> usize {
    filter_breakouts(breakouts, query, filter).len()
}

/// `GET /api/projects/:id/planning`, the fields the screen lists.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningOverview {
    /// Newest first, as the server orders them.
    #[serde(deserialize_with = "de::vec")]
    pub conversations: Vec<PlanningConversation>,
    #[serde(deserialize_with = "de::vec")]
    pub breakouts: Vec<PlanningBreakout>,
    pub settings: Value,
    #[serde(deserialize_with = "de::opt")]
    pub plan: Option<PlanningPlan>,
    /// The PM's initiatives, for the In flight panel: open ones first.
    #[serde(deserialize_with = "de::vec")]
    pub initiatives: Vec<crate::initiatives::Initiative>,
}

/// The project's current plan (`PlanningPlan`), kept up to date by the PM.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningPlan {
    #[serde(deserialize_with = "de::string")]
    pub body: String,
    #[serde(deserialize_with = "de::number")]
    pub revision: i64,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
}

impl PlanningOverview {
    pub fn autonomy(&self) -> Option<&str> {
        self.settings.get("autonomy").and_then(Value::as_str)
    }
}

/// The autonomy policies in the web's order, with its `policyLabels`.
pub const AUTONOMY: [(&str, &str); 3] = [
    ("review", "Review changes"),
    ("board", "Manage board"),
    ("delegate", "Delegate within limits"),
];

pub const AUTONOMY_HINT: &str = "What the project manager may do without asking";

/// The settings `PUT` the web's settings dialog sends, with only the autonomy
/// changed; every other saved field goes back as it was.
pub fn autonomy_settings(settings: &Value, autonomy: &str) -> Value {
    let mut next = match settings {
        Value::Object(map) => Value::Object(map.clone()),
        _ => json!({ "maxWorkers": 2 }),
    };
    next["autonomy"] = json!(autonomy);
    next
}

/// The Planning screen's tabs.
///
/// [`PlanningTab::PRIMARY`] is the project tab row, left to right. The three
/// [`PlanningTab::HIDDEN`] tabs left that row but not the app: their records
/// and views stay, and their keys still round-trip so a state file written
/// before the change is recognised. A hidden key restores as Conversation
/// rather than a blank pane.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PlanningTab {
    #[default]
    Conversation,
    Decisions,
    History,
    Breakouts,
    Notes,
    Board,
    Plan,
    Memory,
    Mcps,
    /// Shells in each repository's main-branch checkout.
    Terminal,
}

impl PlanningTab {
    /// The project tab row, in the order the user reads it.
    pub const PRIMARY: [PlanningTab; 7] = [
        PlanningTab::Conversation,
        PlanningTab::Breakouts,
        PlanningTab::Board,
        PlanningTab::Notes,
        PlanningTab::Memory,
        PlanningTab::Mcps,
        PlanningTab::Terminal,
    ];

    /// Tabs that are no longer in the primary row. Their data and views are
    /// kept; a saved selection of one redirects to Conversation.
    pub const HIDDEN: [PlanningTab; 3] = [
        PlanningTab::Decisions,
        PlanningTab::History,
        PlanningTab::Plan,
    ];

    /// Every tab, primary row first. This is not the row; use
    /// [`PlanningTab::PRIMARY`] for that.
    pub const ALL: [PlanningTab; 10] = [
        PlanningTab::Conversation,
        PlanningTab::Breakouts,
        PlanningTab::Board,
        PlanningTab::Notes,
        PlanningTab::Memory,
        PlanningTab::Mcps,
        PlanningTab::Terminal,
        PlanningTab::Decisions,
        PlanningTab::History,
        PlanningTab::Plan,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PlanningTab::Conversation => "Conversation",
            PlanningTab::Decisions => "Decisions",
            PlanningTab::History => "History",
            PlanningTab::Breakouts => "Breakouts",
            PlanningTab::Notes => "Notes",
            PlanningTab::Memory => "Memory",
            PlanningTab::Mcps => "MCPs",
            PlanningTab::Terminal => "Terminal",
            PlanningTab::Board => "Board",
            PlanningTab::Plan => "Plan",
        }
    }

    /// The value kept in the `--state` file (the web's `planningTab`).
    pub fn key(self) -> &'static str {
        match self {
            PlanningTab::Conversation => "conversation",
            PlanningTab::Decisions => "decisions",
            PlanningTab::History => "history",
            PlanningTab::Breakouts => "breakouts",
            PlanningTab::Notes => "notes",
            PlanningTab::Memory => "memory",
            PlanningTab::Mcps => "mcps",
            PlanningTab::Terminal => "terminal",
            PlanningTab::Board => "board",
            PlanningTab::Plan => "plan",
        }
    }

    /// The saved selection from the `--state` file. Only the primary row is
    /// selectable; an old hidden key redirects to Conversation so restoring a
    /// removed tab opens a real page instead of a blank one.
    pub fn parse(key: Option<&str>) -> Self {
        Self::PRIMARY
            .into_iter()
            .find(|tab| Some(tab.key()) == key)
            .unwrap_or_default()
    }

    /// This tab's position in the primary row, or `None` for a hidden tab.
    pub fn row_index(self) -> Option<usize> {
        Self::PRIMARY.iter().position(|tab| *tab == self)
    }

    /// Whether the conversation's composer stays under this tab. Notes and
    /// Memory replace the chat, as on the web; the other tabs keep the draft.
    pub fn keeps_composer(self) -> bool {
        !matches!(
            self,
            PlanningTab::Notes
                | PlanningTab::Memory
                | PlanningTab::Mcps
                | PlanningTab::Terminal
        )
    }
}

/// The workstream statuses the right-hand panel lists: work an agent is on
/// now, or work waiting for a review or a merge.
pub const ACTIVE_WORK: [&str; 4] = [
    "running",
    "in_progress",
    "ready_for_review",
    "ready_to_merge",
];

/// The project's active work for the right-hand panel: running and
/// in-progress work first, then work ready for review or merge, each group
/// in the order given.
pub fn active_work<'a>(workstreams: &'a [Workstream], project_id: &str) -> Vec<&'a Workstream> {
    let mut list: Vec<&Workstream> = workstreams
        .iter()
        .filter(|ws| {
            !ws.archived && ws.project_id == project_id && ACTIVE_WORK.contains(&ws.status.as_str())
        })
        .collect();
    list.sort_by_key(|ws| !matches!(ws.status.as_str(), "running" | "in_progress"));
    list
}

/// One `PlanningEvent` of a conversation, for the History tab.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningEvent {
    #[serde(deserialize_with = "de::number")]
    pub seq: i64,
    #[serde(rename = "type", deserialize_with = "de::string")]
    pub event_type: String,
    pub payload: Value,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

/// A proposed project change (`PlanningAction`); `action` is its input.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningAction {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    pub action: Value,
    #[serde(deserialize_with = "de::string")]
    pub reason: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
}

/// `GET /api/planning/conversations/:id`, the fields the History tab reads.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningDetail {
    #[serde(deserialize_with = "de::vec")]
    pub events: Vec<PlanningEvent>,
    #[serde(deserialize_with = "de::flag")]
    pub has_more_events: bool,
    #[serde(deserialize_with = "de::vec")]
    pub actions: Vec<PlanningAction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub title: String,
    pub description: String,
}

/// A port of the web's `planningHistoryEntry`: the History tab's line for an
/// event, or `None` for events it leaves out. `tasks` are `(id, title)`.
pub fn history_entry(
    event: &PlanningEvent,
    actions: &[PlanningAction],
    tasks: &[(String, String)],
) -> Option<HistoryEntry> {
    let payload = &event.payload;
    let action_id = text_at(payload, "actionId");
    let recorded = actions
        .iter()
        .find(|a| !action_id.is_empty() && a.id == action_id);
    let (input, reason) = match recorded {
        Some(action) => (Some(&action.action), action.reason.clone()),
        None => match payload.get("action") {
            Some(input) if input.is_object() => (Some(input), text_at(payload, "reason")),
            _ => (None, String::new()),
        },
    };
    let operation = match input {
        Some(input) => action_operation(input, tasks),
        None => "Project change".to_owned(),
    };
    let or = |key: &str, fallback: &str| match text_at(payload, key) {
        value if value.is_empty() => fallback.to_owned(),
        value => value,
    };
    let entry = |title: String, description: String| Some(HistoryEntry { title, description });
    match event.event_type.as_str() {
        "action.proposed" => entry(format!("Proposed · {operation}"), or("reason", &reason)),
        "action.superseded" => entry(format!("Superseded · {operation}"), or("message", &reason)),
        "action.result" => entry(
            format!(
                "{} · {operation}",
                if payload.get("ok") == Some(&Value::Bool(true)) {
                    "Applied"
                } else {
                    "Could not apply"
                }
            ),
            or("error", &reason),
        ),
        "action.dismissed" => entry(format!("Dismissed · {operation}"), reason),
        "refinement.started" => entry(
            "Started a note refinement session".to_owned(),
            or(
                "reason",
                "Read scoped note context before proposing tickets.",
            ),
        ),
        "refinement.note_dismissed" => entry(
            "Dismissed a note from refinement".to_owned(),
            or(
                "reason",
                "No ticket was created; the note remains recoverable.",
            ),
        ),
        "refinement.proposal_rejected" => entry(
            "Rejected a refinement proposal".to_owned(),
            "The note was left untouched and no ticket was created.".to_owned(),
        ),
        "refinement.decided" => entry(
            format!(
                "{} refinement proposals",
                if text_at(payload, "decision") == "approve" {
                    "Approved"
                } else {
                    "Rejected"
                }
            ),
            format!(
                "{} applied, {} could not be applied.",
                or("applied", "0"),
                or("failed", "0")
            ),
        ),
        "plan.updated" => entry(
            "Updated the project plan".to_owned(),
            text_at(payload, "summary"),
        ),
        "breakout.opened" => entry(
            format!("Opened breakout: {}", or("title", "focused problem")),
            text_at(payload, "problem"),
        ),
        "breakout.returned" => entry(
            format!("Returned breakout findings: {}", or("title", "breakout")),
            text_at(payload, "summary"),
        ),
        "breakout.linked" => entry(
            "Linked to a PM thread".to_owned(),
            or("parentConversationTitle", "Breakout"),
        ),
        "panel.focus" => entry("Highlighted context".to_owned(), text_at(payload, "reason")),
        "pm.report" => {
            let report = crate::pm_report::pm_report(payload);
            entry(report.title, report.happened)
        }
        "turn.status" => entry(
            match text_at(payload, "status").as_str() {
                "queued" => "Waiting for a PM runtime",
                "running" => "Reviewing your request",
                "completed" => "Finished responding",
                "cancelled" => "Stopped at your request",
                "failed" => "Could not finish responding",
                _ => "PM status changed",
            }
            .to_owned(),
            // Why the failure, else why the configured harness was skipped: never a silent switch.
            Some(text_at(payload, "error"))
                .filter(|error| !error.is_empty())
                .unwrap_or_else(|| text_at(payload, "harnessFallback")),
        ),
        "agent.progress" => {
            let message = text_at(payload, "message").trim().to_owned();
            let noise = ["bash", "shell", "working", "agent progress", "tool"];
            if message.is_empty() || noise.contains(&message.to_lowercase().as_str()) {
                None
            } else {
                entry(message, String::new())
            }
        }
        _ => None,
    }
}

/// A project note (`ProjectNoteSummary`), the fields the Notes tab lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectNote {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub excerpt: String,
    /// `raw`, `shaping`, `promoted`, `archived` or `dismissed`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::vec")]
    pub produced_tickets: Vec<NoteTicket>,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
}

/// One note with its whole body (`ProjectNoteView`), as the note editor opens it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectNoteBody {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub body: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    /// The optimistic-concurrency token an edit sends back.
    pub revision: i64,
}

/// The `projectNote.update` payload: the edited title and body, guarded by the
/// revision the editor opened.
pub fn note_update_payload(
    project_id: &str,
    note_id: &str,
    title: &str,
    body: &str,
    revision: i64,
) -> serde_json::Value {
    serde_json::json!({
        "projectId": project_id,
        "noteId": note_id,
        "title": title,
        "body": body,
        "expectedRevision": revision,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NoteTicket {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
}

impl ProjectNote {
    /// The list title: the note's title, else its first excerpt line.
    pub fn heading(&self) -> String {
        match self.title.trim() {
            "" => self
                .excerpt
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("Untitled note")
                .to_owned(),
            title => title.to_owned(),
        }
    }

    /// Archived and dismissed notes stay out of the count and the default list.
    pub fn is_open(&self) -> bool {
        !matches!(self.status.as_str(), "archived" | "dismissed")
    }

    /// Whether the note can still go into a refinement session.
    pub fn is_refinable(&self) -> bool {
        matches!(self.status.as_str(), "raw" | "shaping")
    }

    /// The status tag a list row shows.
    pub fn status_label(&self) -> &str {
        note_status_label(&self.status)
    }

    /// The search: title, excerpt, status and the tickets it produced.
    pub fn matches(&self, needle: &str) -> bool {
        let heading = self.heading();
        let mut fields = vec![heading.as_str(), self.excerpt.as_str(), self.status_label()];
        fields.extend(self.produced_tickets.iter().map(|t| t.title.as_str()));
        contains_needle(&fields, needle)
    }
}

/// A note status as the Notes tab words it.
pub fn note_status_label(status: &str) -> &str {
    match status {
        "raw" => "Raw",
        "shaping" => "Shaping",
        "promoted" => "Ticketed",
        "archived" => "Archived",
        "dismissed" => "Dismissed",
        other => other,
    }
}

/// The Notes tab's status filter. Open notes are the default; archived and
/// dismissed ones are a click away rather than gone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NoteFilter {
    #[default]
    Open,
    Archived,
    Dismissed,
    All,
}

impl NoteFilter {
    pub const ALL: [NoteFilter; 4] = [
        NoteFilter::Open,
        NoteFilter::Archived,
        NoteFilter::Dismissed,
        NoteFilter::All,
    ];

    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or_default()
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|f| *f == self).unwrap_or(0)
    }

    pub fn label(self) -> &'static str {
        match self {
            NoteFilter::Open => "Open",
            NoteFilter::Archived => "Archived",
            NoteFilter::Dismissed => "Dismissed",
            NoteFilter::All => "All",
        }
    }

    pub fn admits(self, note: &ProjectNote) -> bool {
        match self {
            NoteFilter::Open => note.is_open(),
            NoteFilter::Archived => note.status == "archived",
            NoteFilter::Dismissed => note.status == "dismissed",
            NoteFilter::All => true,
        }
    }
}

/// What the Notes tab's bulk buttons act on. With nothing selected, Refine
/// takes every note that can still be refined; with a selection, Refine and
/// Archive take the selected notes that can still be refined or archived
/// (raw or shaping: an archived, ticketed or dismissed note is past both).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteBulk {
    pub refine: Vec<String>,
    /// `None` when there is nothing worth a bulk Refine button.
    pub refine_label: Option<String>,
    pub archive: Vec<String>,
    /// `None` when nothing selected can be archived.
    pub archive_label: Option<String>,
    /// How many listed notes are ticked.
    pub selected: usize,
}

pub fn note_bulk(notes: &[ProjectNote], selected: &BTreeSet<String>) -> NoteBulk {
    let ids = |notes: &[&ProjectNote]| -> Vec<String> {
        notes
            .iter()
            .filter(|n| n.is_refinable())
            .map(|n| n.id.clone())
            .collect()
    };
    if selected.is_empty() {
        let refine = ids(&notes.iter().collect::<Vec<_>>());
        let refine_label = (refine.len() > 1).then(|| format!("Refine all {}", refine.len()));
        return NoteBulk {
            refine,
            refine_label,
            archive: Vec::new(),
            archive_label: None,
            selected: 0,
        };
    }
    let chosen: Vec<&ProjectNote> = notes.iter().filter(|n| selected.contains(&n.id)).collect();
    let refine = ids(&chosen);
    let refine_label = (!refine.is_empty()).then(|| format!("Refine {} selected", refine.len()));
    let archive = refine.clone();
    let archive_label =
        (!archive.is_empty()).then(|| format!("Archive {} selected", archive.len()));
    NoteBulk {
        refine,
        refine_label,
        archive,
        archive_label,
        selected: chosen.len(),
    }
}

/// The editor's one field: the title is its first line, the body the rest.
pub fn note_editor_text(title: &str, body: &str) -> String {
    if body.is_empty() {
        title.to_owned()
    } else {
        format!("{title}\n{body}")
    }
}

/// [`note_editor_text`] read back: the first line is the title (an empty one
/// is generated from the body when saved), everything after it the body.
pub fn split_note_text(text: &str) -> (String, String) {
    match text.split_once('\n') {
        Some((title, body)) => (title.to_owned(), body.to_owned()),
        None => (text.to_owned(), String::new()),
    }
}

/// What the Notes tab lists for a filter and a search query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteListing<'a> {
    pub notes: Vec<&'a ProjectNote>,
    /// Per filter, in [`NoteFilter::ALL`] order: how many notes match the search.
    pub counts: [usize; 4],
    /// Shown instead of rows when `notes` is empty.
    pub empty: &'static str,
}

pub fn note_listing<'a>(
    notes: &'a [ProjectNote],
    filter: NoteFilter,
    query: &str,
) -> NoteListing<'a> {
    let needle = search_needle(query);
    let found: Vec<&ProjectNote> = notes.iter().filter(|n| n.matches(&needle)).collect();
    let counts = NoteFilter::ALL.map(|f| found.iter().filter(|n| f.admits(n)).count());
    let listed: Vec<&ProjectNote> = found.into_iter().filter(|n| filter.admits(n)).collect();
    let empty = if notes.is_empty() {
        "No notes yet. Capture rough ideas here before they become tickets."
    } else if !needle.is_empty() {
        "No notes match this search."
    } else {
        match filter {
            NoteFilter::Open => {
                "No open notes. Archived and dismissed notes are under their filters."
            }
            NoteFilter::Archived => "No archived notes.",
            NoteFilter::Dismissed => "No dismissed notes.",
            NoteFilter::All => "No notes yet. Capture rough ideas here before they become tickets.",
        }
    };
    NoteListing {
        notes: listed,
        counts,
        empty,
    }
}

/// Whether a project tab's list (Notes, MCPs) is read again. Opening the
/// tab always reads, since a held list may predate a write made elsewhere
/// (a PM action, a promotion). A change hint for the list reads it while the
/// tab shows or while a list for this project is held, so returning to the
/// tab already shows the change.
pub fn list_should_reload(
    showing: bool,
    has_project: bool,
    list_for_project: bool,
    hint: bool,
) -> bool {
    if !has_project {
        return false;
    }
    if hint {
        return showing || list_for_project;
    }
    showing
}

/// `CHAT_SPECS.planning.composer`: Stop and a harness picker; a message sent
/// while the PM works queues, and ⌘↵ steers the running turn.
pub fn planning_composer() -> ComposerSpec {
    ComposerSpec {
        attachments: true,
        queue_while_running: true,
        interrupt: true,
        stop: true,
        harness_picker: true,
        placeholder: running_placeholder(
            "Message the project manager…",
            "Queued for when the PM finishes — ⌘↵ steers it now",
        ),
    }
}

/// The web's `BREAKOUT_COMPOSER`.
pub fn breakout_composer() -> ComposerSpec {
    ComposerSpec {
        placeholder: running_placeholder(
            "Message the breakout agent…",
            "Queued for when the breakout finishes — ⌘↵ steers it now",
        ),
        ..planning_composer()
    }
}

/// `CHAT_SPECS.canvas.composer`: the planning composer, worded for the design agent.
pub fn canvas_composer() -> ComposerSpec {
    ComposerSpec {
        placeholder: running_placeholder(
            "Ask the design agent…",
            "Queued for when the design agent finishes — ⌘↵ steers it now",
        ),
        ..planning_composer()
    }
}

/// An MCP conversation takes no messages; the web says so in the composer.
pub fn external_composer() -> ComposerSpec {
    ComposerSpec {
        stop: false,
        harness_picker: false,
        placeholder: same_placeholder(
            "External MCP proposals appear here for approval. Use a project-manager conversation to chat.",
        ),
        ..planning_composer()
    }
}

/// Idle and locked say `text`; a running turn says how a message is delivered.
fn running_placeholder(text: &str, running: &str) -> ComposerPlaceholder {
    ComposerPlaceholder {
        running: running.to_owned(),
        ..same_placeholder(text)
    }
}

fn same_placeholder(text: &str) -> ComposerPlaceholder {
    ComposerPlaceholder {
        idle: text.to_owned(),
        running: text.to_owned(),
        locked: text.to_owned(),
    }
}

pub const APPLY: &str = "apply";
pub const DISMISS: &str = "dismiss";
pub const OPEN: &str = "open";

/// What a planning card decides on, as the `target` string the chat module
/// passes to `ChatSource::decide`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanningTarget {
    /// A proposed board change, decided on the conversation that owns it.
    Action {
        conversation_id: String,
        action_id: String,
    },
    /// A refinement session: every pending proposal, or one.
    Refinement {
        session_id: String,
        action_id: Option<String>,
    },
    /// Switch the screen to a breakout conversation.
    Breakout { conversation_id: String },
    /// Open an inline refinement session as a working breakout.
    WorkingSession { session_id: String },
    /// Open a memory's plain page and correction form.
    Memory { memory_id: String },
}

impl PlanningTarget {
    pub fn key(&self) -> String {
        match self {
            Self::Action {
                conversation_id,
                action_id,
            } => format!("action:{conversation_id}:{action_id}"),
            Self::Refinement {
                session_id,
                action_id: None,
            } => format!("refinement:{session_id}"),
            Self::Refinement {
                session_id,
                action_id: Some(action),
            } => format!("refinement:{session_id}:{action}"),
            Self::Breakout { conversation_id } => format!("breakout:{conversation_id}"),
            Self::WorkingSession { session_id } => format!("refinement-working:{session_id}"),
            Self::Memory { memory_id } => format!("memory:{memory_id}"),
        }
    }

    pub fn parse(target: &str) -> Option<Self> {
        let (kind, rest) = target.split_once(':')?;
        let mut parts = rest.splitn(2, ':');
        let first = parts.next().filter(|part| !part.is_empty())?.to_owned();
        let second = parts
            .next()
            .filter(|part| !part.is_empty())
            .map(str::to_owned);
        Some(match kind {
            "action" => Self::Action {
                conversation_id: first,
                action_id: second?,
            },
            "refinement" => Self::Refinement {
                session_id: first,
                action_id: second,
            },
            "breakout" if second.is_none() => Self::Breakout {
                conversation_id: first,
            },
            "refinement-working" if second.is_none() => Self::WorkingSession { session_id: first },
            "memory" if second.is_none() => Self::Memory { memory_id: first },
            _ => return None,
        })
    }
}

/// The targets in `entries` still waiting for the user: pending proposals,
/// and refinement sessions (and their proposals) with something pending.
pub fn open_decisions(entries: &[ChatEntry]) -> HashSet<String> {
    let mut open = HashSet::new();
    for widget in entries.iter().filter_map(|entry| entry.widget.as_ref()) {
        match &widget.kind {
            WidgetKind::PlanningAction => {
                let action = &widget.data["action"];
                if widget.text("kind") == "proposal" && text_at(action, "status") == "pending" {
                    open.insert(
                        PlanningTarget::Action {
                            conversation_id: text_at(action, "conversationId"),
                            action_id: text_at(action, "id"),
                        }
                        .key(),
                    );
                }
            }
            WidgetKind::PlanningRefinement => {
                let session = &widget.data["session"];
                let session_id = text_at(session, "id");
                let pending = pending_proposals(session);
                if !pending.is_empty() {
                    open.insert(
                        PlanningTarget::Refinement {
                            session_id: session_id.clone(),
                            action_id: None,
                        }
                        .key(),
                    );
                }
                for action_id in pending {
                    open.insert(
                        PlanningTarget::Refinement {
                            session_id: session_id.clone(),
                            action_id: Some(action_id),
                        }
                        .key(),
                    );
                }
            }
            _ => {}
        }
    }
    open
}

/// The pending proposal ids of a refinement session, in note order.
pub fn pending_proposals(session: &Value) -> Vec<String> {
    array(session, "notes")
        .iter()
        .flat_map(|note| array(note, "proposals"))
        .filter(|proposal| text_at(proposal, "status") == "pending")
        .map(|proposal| text_at(proposal, "actionId"))
        .filter(|id| !id.is_empty())
        .collect()
}

/// A refinement draft's parts in reading order, as the session shows them:
/// (label, text), skipping empty parts. `action` is the proposal's ledger
/// action (`{ action: { kind: "refine_note", … } }`).
pub fn draft_parts(action: &Value) -> Vec<(&'static str, String)> {
    let input = &action["action"];
    let design = match text_at(input, "designDecision").as_str() {
        "required" => "Design required",
        "not_required" => "No design needed",
        _ => "",
    };
    let reason = text_at(input, "designReason");
    [
        ("Outcome", text_at(input, "outcome")),
        ("Boundaries", text_at(input, "boundaries")),
        ("Acceptance criteria", text_at(input, "acceptanceCriteria")),
        (
            "Design",
            match (design.is_empty(), reason.is_empty()) {
                (true, _) => String::new(),
                (false, true) => design.to_owned(),
                (false, false) => format!("{design}: {reason}"),
            },
        ),
    ]
    .into_iter()
    .filter(|(_, text)| !text.trim().is_empty())
    .collect()
}

/// One line saying what the discussion did to a draft and why.
pub fn revision_line(revision: &Value) -> String {
    let reason = text_at(revision, "reason");
    let fields: Vec<String> = array(revision, "fields")
        .iter()
        .filter_map(|field| field.as_str())
        .map(|field| {
            let mut spaced = String::new();
            for ch in field.chars() {
                if ch.is_uppercase() {
                    spaced.push(' ');
                }
                spaced.push(ch.to_ascii_lowercase());
            }
            spaced
        })
        .collect();
    let what = match text_at(revision, "kind").as_str() {
        "split" => "Split".to_owned(),
        "merged" => "Merged".to_owned(),
        "dropped" => "Dropped".to_owned(),
        _ if fields.is_empty() => "Revised".to_owned(),
        _ => format!("Revised {}", fields.join(", ")),
    };
    if reason.is_empty() {
        what
    } else {
        format!("{what} — {reason}")
    }
}

/// A proposal card's title, as the web's `ActionList` picks it.
pub fn action_title(action: &Value) -> String {
    action_target(&action["action"], &[], "Project change")
}

/// What an action input names: its own title, the workstream title the
/// control plane recorded on a workstream action, then its task (by title
/// when `tasks` knows it), else `fallback`.
pub fn action_target(input: &Value, tasks: &[(String, String)], fallback: &str) -> String {
    if let Some(subject) = action_subject(input) {
        return subject;
    }
    match text_at(input, "taskId") {
        task if task.is_empty() => fallback.to_owned(),
        task => tasks
            .iter()
            .find(|(id, _)| *id == task)
            .map(|(_, title)| title.clone())
            .unwrap_or(task),
    }
}

/// An action's own name, without falling back to a task id: its title, or
/// the workstream it acts on.
pub fn action_subject(input: &Value) -> Option<String> {
    [
        text_at(input, "title"),
        text_at(input, "taskTitle"),
        text_at(input, "workstreamTitle"),
        text_at(input, "workstreamId"),
    ]
    .into_iter()
    .find(|text| !text.is_empty())
}

/// One work package a `decide_discovery` proposal would create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryActionPackage {
    pub title: String,
    pub risk: String,
}

/// The packages a `decide_discovery` proposal carries, in order. Empty for an
/// accepted risk.
pub fn discovery_action_packages(input: &Value) -> Vec<DiscoveryActionPackage> {
    array(input, "packages")
        .iter()
        .map(|package| DiscoveryActionPackage {
            title: text_at(package, "title"),
            risk: text_at(package, "risk"),
        })
        .collect()
}

/// What a `decide_discovery` proposal does, in one line under the card title.
pub fn discovery_action_line(input: &Value) -> String {
    if text_at(input, "decision") == "split" {
        "Splits this ticket into the work packages below; they stay unstarted.".to_owned()
    } else {
        "Accepts the risks discovery named and continues this ticket through the normal start path."
            .to_owned()
    }
}

/// The kind tag (`create task`, `delegate`…).
pub fn action_kind(action: &Value) -> String {
    text_at(&action["action"], "kind").replace('_', " ")
}

/// The apply button's wording.
pub fn apply_label(action: &Value) -> &'static str {
    let input = &action["action"];
    match text_at(input, "kind").as_str() {
        "delegate" => "Approve worker start",
        "start_investigation" => "Approve investigation",
        "archive_workstream" => "Archive workstream",
        "unarchive_workstream" => "Unarchive workstream",
        "stop_workstream" => "Stop run",
        "retry_workstream" => "Retry run",
        "fork_workstream" => "Continue in new workstream",
        "fix_workstream_conflicts" => "Fix conflicts",
        "message_workstream" => "Send reply",
        "decide_discovery" if text_at(input, "decision") == "split" => "Split ticket",
        "decide_discovery" => "Accept risk & continue",
        "refine_note" if text_at(input, "intent") == "update" => "Update ticket",
        "refine_note" => "Create ticket",
        _ => "Apply change",
    }
}

/// A transcript line for a recorded action outcome, a port of the web's
/// What an approval card calls a proposed action. A repository action names
/// the exact repository (or the creation details) the user is approving.
fn action_label(input: &Value, target: &str) -> String {
    match text_at(input, "kind").as_str() {
        "create_task" => format!("Create task: {target}"),
        "update_task" if text_at(input, "status") == "cancelled" => format!("Cancel task: {target}"),
        "update_task" => format!("Update task: {target}"),
        "delegate" => format!("Start worker for {target}"),
        "start_investigation" => format!("Investigate (read-only, no PR): {target}"),
        "archive_workstream" => format!("Archive workstream: {target}"),
        "unarchive_workstream" => format!("Unarchive workstream: {target}"),
        "stop_workstream" => format!("Stop the run in workstream: {target}"),
        "retry_workstream" => format!("Retry the run in workstream: {target}"),
        "fork_workstream" => format!("Continue in a new workstream: {target}"),
        "fix_workstream_conflicts" => format!("Fix conflicts in workstream: {target}"),
        "message_workstream" => format!("Reply in workstream: {target}"),
        "decide_discovery" if text_at(input, "decision") == "split" => {
            format!("Split ticket: {target}")
        }
        "decide_discovery" => format!("Accept discovery risk: {target}"),
        "refine_note" if text_at(input, "intent") == "update" => {
            format!("Update ticket from note: {target}")
        }
        "refine_note" => format!("Create ticket from note: {target}"),
        "add_repository" => format!("Link repository {}", text_at(input, "fullName")),
        "save_application" => application_label(input),
        "create_repository" => {
            let owner = text_at(input, "owner");
            let name = text_at(input, "name");
            let full = if owner.is_empty() { name } else { format!("{owner}/{name}") };
            format!("Create {} repository {full}", text_at(input, "visibility"))
        }
        _ => "Project change".to_owned(),
    }
}

/// A `save_application` proposal as its card names it: what happens to which
/// application, and the repository it is linked to.
fn application_label(input: &Value) -> String {
    let name = text_at(input, "applicationName");
    let name = if name.is_empty() { text_at(input, "name") } else { name };
    if input.get("remove").and_then(Value::as_bool) == Some(true) {
        return format!("Remove application {name}");
    }
    let verb = if text_at(input, "applicationId").is_empty() {
        "Add application"
    } else {
        "Update application"
    };
    let repo = match input.get("repoId") {
        Some(Value::Null) => " · unlink its repository".to_owned(),
        Some(Value::String(id)) => {
            let repo = text_at(input, "repoName");
            format!(" in repository {}", if repo.is_empty() { id.clone() } else { repo })
        }
        _ => String::new(),
    };
    format!("{verb} {name}{repo}")
}

/// What an action input does, naming its target ("Create task: Ship login").
/// `tasks` names the task when the input carries only its id.
pub fn action_operation(input: &Value, tasks: &[(String, String)]) -> String {
    action_label(input, &action_target(input, tasks, "task"))
}

/// `planningHistoryEntry` for the event types the projection keeps.
pub fn outcome_title(event_type: &str, payload: &Value) -> String {
    let operation = match payload.get("action") {
        Some(input) if input.is_object() => action_operation(input, &[]),
        _ => "Project change".to_owned(),
    };
    match event_type {
        "action.result" if payload.get("ok") == Some(&Value::Bool(true)) => {
            format!("Applied · {operation}")
        }
        "action.result" => format!("Could not apply · {operation}"),
        "action.dismissed" => format!("Dismissed · {operation}"),
        "action.superseded" => format!("Superseded · {operation}"),
        _ => operation,
    }
}

pub(crate) fn array<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// The `{ breakout }` body a breakout-opening endpoint answers with.
fn decode_breakout(value: Value) -> ApiResult<PlanningBreakout> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Body {
        breakout: PlanningBreakout,
    }
    serde_json::from_value::<Body>(value)
        .map(|body| body.breakout)
        .map_err(|error| crate::api::ApiError::Decode(error.to_string()))
}

fn conversation_path(id: &str) -> String {
    format!("/api/planning/conversations/{}", encode(id))
}

/// `POST /api/planning/conversations/:id/messages`. The request id makes a
/// retried send idempotent; `adapter`/`model` override this turn only.
pub fn message_body(
    text: &str,
    request_id: &str,
    adapter: Option<&str>,
    profile_id: Option<&str>,
    model: Option<&str>,
) -> Value {
    message_body_with_mode(
        text,
        request_id,
        adapter,
        profile_id,
        model,
        DeliveryMode::Queue,
    )
}

/// [`message_body`] for a message that steers the running turn; a queued
/// message (the default) carries no mode.
pub fn message_body_with_mode(
    text: &str,
    request_id: &str,
    adapter: Option<&str>,
    profile_id: Option<&str>,
    model: Option<&str>,
    mode: DeliveryMode,
) -> Value {
    let mut body = json!({ "text": text.trim(), "requestId": request_id });
    if mode == DeliveryMode::Steer {
        body["mode"] = json!(mode.as_str());
    }
    let adapter = adapter.map(str::trim).filter(|a| !a.is_empty());
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    if let Some(adapter) = adapter {
        body["adapter"] = json!(adapter);
        if let Some(profile) = profile_id.map(str::trim).filter(|p| !p.is_empty()) {
            body["profileId"] = json!(profile);
        }
    }
    if adapter.is_some() || model.is_some() {
        body["model"] = json!(model.unwrap_or(crate::design::HARNESS_DEFAULT_MODEL));
    }
    body
}

impl ApiClient {
    /// One page of a conversation's events and its actions; `before` pages
    /// back from a seq (the web's "Earlier history").
    pub fn planning_detail(
        &self,
        conversation_id: &str,
        before: Option<i64>,
    ) -> ApiResult<PlanningDetail> {
        let mut path = conversation_path(conversation_id);
        if let Some(before) = before {
            path.push_str(&format!("?before={before}"));
        }
        self.get_json(&path)
    }

    /// `PUT /api/projects/:id/planning/settings`, as the settings dialog saves.
    pub fn planning_settings(&self, project_id: &str, settings: Value) -> ApiResult<Value> {
        self.send_json(
            "PUT",
            &format!("/api/projects/{}/planning/settings", encode(project_id)),
            settings,
        )
    }

    /// Open a breakout from a PM thread (`POST …/:id/breakouts`).
    pub fn planning_breakout(
        &self,
        conversation_id: &str,
        title: &str,
        problem: &str,
    ) -> ApiResult<PlanningBreakout> {
        let value = self.send_json(
            "POST",
            &format!("{}/breakouts", conversation_path(conversation_id)),
            json!({ "title": title, "problem": problem }),
        )?;
        decode_breakout(value)
    }

    /// Start a refinement working session for `note_ids` (`POST …/:id/refinements`):
    /// a breakout holding the notes and their drafts. Creates no ticket.
    pub fn planning_start_refinement(
        &self,
        conversation_id: &str,
        note_ids: &[String],
    ) -> ApiResult<PlanningBreakout> {
        let value = self.send_json(
            "POST",
            &format!("{}/refinements", conversation_path(conversation_id)),
            json!({ "noteIds": note_ids }),
        )?;
        decode_breakout(value)
    }

    /// Open an existing refinement session on its working surface
    /// (`POST …/:id/refinements/:sessionId/open`). An inline session is moved,
    /// not duplicated.
    pub fn planning_open_refinement(
        &self,
        conversation_id: &str,
        session_id: &str,
    ) -> ApiResult<PlanningBreakout> {
        let value = self.send_json(
            "POST",
            &format!(
                "{}/refinements/{}/open",
                conversation_path(conversation_id),
                encode(session_id)
            ),
            json!({}),
        )?;
        decode_breakout(value)
    }

    /// Every note in the project, archived and dismissed included, as the
    /// web's Notes list reads them.
    pub fn project_notes(&self, project_id: &str) -> ApiResult<Vec<ProjectNote>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            notes: Vec<ProjectNote>,
        }
        self.get_json::<Body>(&format!(
            "/api/projects/{}/notes?includeArchived=1&includeDismissed=1",
            encode(project_id)
        ))
        .map(|body| body.notes)
    }

    /// One note with its whole body.
    pub fn project_note(&self, project_id: &str, note_id: &str) -> ApiResult<ProjectNoteBody> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            note: ProjectNoteBody,
        }
        self.get_json::<Body>(&format!(
            "/api/projects/{}/notes/{}",
            encode(project_id),
            encode(note_id)
        ))
        .map(|body| body.note)
    }

    /// Save an edited note (`projectNote.update`); a stale revision is a
    /// refusal with the server's wording, not a silent overwrite.
    pub fn update_project_note(
        &self,
        project_id: &str,
        note_id: &str,
        title: &str,
        body: &str,
        revision: i64,
    ) -> ApiResult<()> {
        self.note_command(
            "projectNote.update",
            note_update_payload(project_id, note_id, title, body, revision),
            "the note could not be saved",
        )
        .map(|_| ())
    }

    /// Create a note (`projectNote.create`); answers the new note's id.
    pub fn create_project_note(
        &self,
        project_id: &str,
        title: &str,
        body: &str,
    ) -> ApiResult<String> {
        let result = self.note_command(
            "projectNote.create",
            json!({ "projectId": project_id, "title": title, "body": body }),
            "the note could not be created",
        )?;
        Ok(result
            .as_ref()
            .map(|value| text_at(value, "noteId").to_owned())
            .unwrap_or_default())
    }

    /// Archive notes (`projectNote.archive`, one per note), stopping at the
    /// first refusal. An archived note stays listed under Archived and can
    /// be restored.
    pub fn archive_project_notes(&self, project_id: &str, note_ids: &[String]) -> ApiResult<()> {
        for note_id in note_ids {
            self.note_command(
                "projectNote.archive",
                json!({ "projectId": project_id, "noteId": note_id }),
                "the note could not be archived",
            )?;
        }
        Ok(())
    }

    /// A note command whose refusal is shown as the server worded it.
    fn note_command(&self, kind: &str, payload: Value, fallback: &str) -> ApiResult<Option<Value>> {
        crate::api::command_outcome(self.command(kind, payload), fallback).map_err(|message| {
            ApiError::Status {
                status: 200,
                message,
            }
        })
    }

    /// Sign off an initiative (`initiative.edit`); the server refuses one
    /// that is not ready, with what is still open.
    pub fn sign_off_initiative(&self, project_id: &str, initiative_id: &str) -> ApiResult<()> {
        self.note_command(
            "initiative.edit",
            crate::initiatives::sign_off_payload(project_id, initiative_id),
            "the initiative could not be signed off",
        )
        .map(|_| ())
    }

    pub fn planning(&self, project_id: &str) -> ApiResult<PlanningOverview> {
        self.get_json(&format!("/api/projects/{}/planning", encode(project_id)))
    }

    /// Start a PM conversation, as the web's first send or "+ New
    /// conversation" does.
    pub fn planning_create(
        &self,
        project_id: &str,
        title: &str,
    ) -> ApiResult<PlanningConversation> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            conversation: PlanningConversation,
        }
        let value = self.send_json(
            "POST",
            &format!("/api/projects/{}/planning", encode(project_id)),
            json!({ "title": title }),
        )?;
        serde_json::from_value::<Body>(value)
            .map(|body| body.conversation)
            .map_err(|error| crate::api::ApiError::Decode(error.to_string()))
    }

    pub fn planning_message(&self, conversation_id: &str, body: Value) -> ApiResult<Value> {
        self.send_json(
            "POST",
            &format!("{}/messages", conversation_path(conversation_id)),
            body,
        )
    }

    pub fn planning_stop(&self, conversation_id: &str) -> ApiResult<Value> {
        self.send_json(
            "POST",
            &format!("{}/stop", conversation_path(conversation_id)),
            json!({}),
        )
    }

    pub fn planning_action(
        &self,
        conversation_id: &str,
        action_id: &str,
        decision: &str,
    ) -> ApiResult<Value> {
        self.send_json(
            "POST",
            &format!(
                "{}/actions/{}",
                conversation_path(conversation_id),
                encode(action_id)
            ),
            json!({ "decision": decision }),
        )
    }

    pub fn planning_refinement(
        &self,
        conversation_id: &str,
        session_id: &str,
        decision: &str,
        action_id: Option<&str>,
    ) -> ApiResult<Value> {
        let mut body = json!({ "decision": decision });
        if let Some(action) = action_id {
            body["actionIds"] = json!([action]);
        }
        self.send_json(
            "POST",
            &format!(
                "{}/refinements/{}/decisions",
                conversation_path(conversation_id),
                encode(session_id)
            ),
            body,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatEntryKind, ChatWidgetData};

    #[test]
    fn an_application_proposal_names_the_application_and_its_repository() {
        let label = |input: Value| action_operation(&input, &[]);
        assert_eq!(
            label(json!({"kind": "save_application", "name": "Autopilot web", "applicationName": "Autopilot web", "repoId": "repo_2", "repoName": "autopilot-web"})),
            "Add application Autopilot web in repository autopilot-web"
        );
        assert_eq!(
            label(json!({"kind": "save_application", "applicationId": "web", "applicationName": "Web", "name": "Website"})),
            "Update application Web"
        );
        assert_eq!(
            label(json!({"kind": "save_application", "applicationId": "web", "applicationName": "Web", "repoId": null})),
            "Update application Web · unlink its repository"
        );
        assert_eq!(
            label(json!({"kind": "save_application", "applicationId": "web", "applicationName": "Web", "remove": true})),
            "Remove application Web"
        );
    }

    #[test]
    fn a_breakout_whose_refinement_completed_reads_as_closed() {
        assert_eq!(BreakoutState::parse("closed").pill(), ("done", "Closed"));
        assert!(BreakoutState::parse("closed")
            .note()
            .contains("Reply in it to reopen"));
        assert_eq!(BreakoutState::parse("returned"), BreakoutState::Returned);
        assert_eq!(BreakoutState::parse("open").pill(), ("running", "Open"));
        assert_eq!(BreakoutState::parse("someday"), BreakoutState::Open);
    }

    fn breakout(title: &str, status: &str, parent: &str) -> PlanningBreakout {
        PlanningBreakout {
            title: title.into(),
            status: status.into(),
            parent_conversation_title: parent.into(),
            problem: format!("Problem for {title}"),
            ..Default::default()
        }
    }

    #[test]
    fn breakouts_filter_by_status_and_search_their_text() {
        let list = [
            breakout("Refine: Invoice totals", "open", "Project manager"),
            breakout("Refine: Onboarding", "closed", "Project manager"),
            breakout("Pricing research", "returned", "Growth thread"),
        ];
        let titles = |query: &str, filter| -> Vec<String> {
            filter_breakouts(&list, query, filter)
                .into_iter()
                .map(|b| b.title.clone())
                .collect()
        };
        assert_eq!(titles("", BreakoutFilter::All).len(), 3);
        assert_eq!(
            titles("", BreakoutFilter::Only(BreakoutState::Closed)),
            ["Refine: Onboarding"]
        );
        assert_eq!(titles("  REFINE ", BreakoutFilter::All).len(), 2);
        assert_eq!(titles("growth", BreakoutFilter::All), ["Pricing research"]);
        assert_eq!(
            titles("problem for refine: invoice", BreakoutFilter::All),
            ["Refine: Invoice totals"]
        );
        assert!(titles("refine", BreakoutFilter::Only(BreakoutState::Returned)).is_empty());
        assert_eq!(
            breakout_filter_count(&list, "refine", BreakoutFilter::Only(BreakoutState::Open)),
            1
        );
        assert_eq!(
            BreakoutFilter::CHIPS.map(BreakoutFilter::label),
            ["Open", "Closed", "Returned", "All"]
        );
        assert_eq!(BreakoutFilter::default(), BreakoutFilter::Only(BreakoutState::Open));
    }

    fn widget(kind: WidgetKind, data: Value) -> ChatEntry {
        ChatEntry {
            kind: ChatEntryKind::Widget,
            widget: Some(ChatWidgetData { kind, data }),
            ..Default::default()
        }
    }

    #[test]
    fn a_note_edit_carries_the_revision_it_opened() {
        let payload = note_update_payload("p1", "n1", "T", "Body", 3);
        assert_eq!(payload["expectedRevision"], 3);
        assert_eq!(payload["body"], "Body");
        let note: ProjectNoteBody = serde_json::from_value(
            json!({ "id": "n1", "title": "T", "body": "Whole body", "status": "raw", "revision": 2 }),
        )
        .unwrap();
        assert_eq!((note.body.as_str(), note.revision), ("Whole body", 2));
    }

    #[test]
    fn conversations_pick_their_surface_label_and_composer() {
        let pm: PlanningConversation =
            serde_json::from_value(json!({ "id": "c1", "title": "Release", "updatedAt": "x" }))
                .unwrap();
        assert_eq!(pm.surface(), ChatSurface::Planning);
        assert_eq!(pm.label(), "Release");
        assert!(pm.composer().stop && pm.composer().harness_picker);
        assert!(
            pm.composer().queue_while_running && pm.composer().interrupt,
            "a PM message sent mid-turn queues, and ⌘↵ steers"
        );
        assert!(pm.composer().placeholder.running.contains("steers"));
        let breakout = PlanningConversation {
            kind: "breakout".into(),
            ..pm.clone()
        };
        assert_eq!(breakout.surface(), ChatSurface::Breakout);
        assert_eq!(breakout.label(), "Breakout · Release");
        assert_eq!(
            breakout.composer().placeholder.idle,
            "Message the breakout agent…"
        );
        let canvas = PlanningConversation {
            kind: "canvas".into(),
            ..pm.clone()
        };
        assert_eq!(canvas.surface(), ChatSurface::Canvas);
        assert!(canvas.composer().attachments, "the design agent takes images like any chat");
        assert_eq!(canvas.composer().placeholder.idle, "Ask the design agent…");
        let mcp = PlanningConversation {
            kind: "mcp".into(),
            ..pm
        };
        assert!(mcp.is_external() && !mcp.composer().harness_picker);
    }

    #[test]
    fn targets_round_trip() {
        for target in [
            PlanningTarget::Action {
                conversation_id: "c1".into(),
                action_id: "a1".into(),
            },
            PlanningTarget::Refinement {
                session_id: "s1".into(),
                action_id: None,
            },
            PlanningTarget::Refinement {
                session_id: "s1".into(),
                action_id: Some("a2".into()),
            },
            PlanningTarget::Breakout {
                conversation_id: "c2".into(),
            },
            PlanningTarget::WorkingSession {
                session_id: "s3".into(),
            },
        ] {
            assert_eq!(PlanningTarget::parse(&target.key()), Some(target));
        }
        assert_eq!(PlanningTarget::parse("action:c1"), None);
        assert_eq!(PlanningTarget::parse("approval:x"), None);
        assert_eq!(PlanningTarget::parse("nonsense"), None);
    }

    #[test]
    fn a_draft_reads_in_order_and_revisions_say_what_and_why() {
        let action = json!({ "action": {
            "kind": "refine_note", "outcome": "Users finish setup", "boundaries": "",
            "acceptanceCriteria": "Setup completes", "designDecision": "required",
            "designReason": "New first-run screens"
        } });
        assert_eq!(
            draft_parts(&action),
            vec![
                ("Outcome", "Users finish setup".to_owned()),
                ("Acceptance criteria", "Setup completes".to_owned()),
                ("Design", "Design required: New first-run screens".to_owned()),
            ]
        );
        let revision = json!({ "kind": "revised", "reason": "Tour is out of scope",
            "fields": ["acceptanceCriteria", "designDecision"] });
        assert_eq!(
            revision_line(&revision),
            "Revised acceptance criteria, design decision — Tour is out of scope"
        );
        assert_eq!(
            revision_line(&json!({ "kind": "split", "reason": "Ship apart", "fields": [] })),
            "Split — Ship apart"
        );
    }

    #[test]
    fn open_decisions_are_pending_proposals_and_refinements() {
        let entries = vec![
            widget(
                WidgetKind::PlanningAction,
                json!({ "kind": "proposal", "action": { "id": "a1", "conversationId": "c1", "status": "pending" } }),
            ),
            widget(
                WidgetKind::PlanningAction,
                json!({ "kind": "proposal", "action": { "id": "a2", "conversationId": "c1", "status": "applying" } }),
            ),
            widget(
                WidgetKind::PlanningAction,
                json!({ "kind": "outcome", "actionId": "a3", "payload": {} }),
            ),
            widget(
                WidgetKind::PlanningRefinement,
                json!({ "session": { "id": "s1", "notes": [
                    { "proposals": [ { "actionId": "r1", "status": "pending" }, { "actionId": "r2", "status": "applied" } ] },
                    { "proposals": [ { "actionId": "r3", "status": "pending" } ] }
                ] } }),
            ),
            widget(
                WidgetKind::PlanningRefinement,
                json!({ "session": { "id": "s2", "notes": [ { "proposals": [ { "actionId": "r4", "status": "applied" } ] } ] } }),
            ),
        ];
        let mut open: Vec<_> = open_decisions(&entries).into_iter().collect();
        open.sort();
        assert_eq!(
            open,
            [
                "action:c1:a1",
                "refinement:s1",
                "refinement:s1:r1",
                "refinement:s1:r3"
            ]
        );
    }

    #[test]
    fn card_wording_follows_the_web() {
        let delegate = json!({ "action": { "kind": "delegate", "taskId": "t1" } });
        assert_eq!(action_title(&delegate), "t1");
        assert_eq!(apply_label(&delegate), "Approve worker start");
        let investigate = json!({ "action": { "kind": "start_investigation", "title": "Render errors" } });
        assert_eq!(apply_label(&investigate), "Approve investigation");
        assert_eq!(action_title(&investigate), "Render errors");
        let create = json!({ "action": { "kind": "create_task", "title": "Ship it" } });
        assert_eq!(action_title(&create), "Ship it");
        assert_eq!(action_kind(&create), "create task");
        assert_eq!(apply_label(&create), "Apply change");
        let refine =
            json!({ "action": { "kind": "refine_note", "intent": "update", "title": "N" } });
        assert_eq!(apply_label(&refine), "Update ticket");
        assert_eq!(action_title(&json!({ "action": {} })), "Project change");

        let payload =
            json!({ "ok": true, "action": { "kind": "create_task", "title": "Ship it" } });
        assert_eq!(
            outcome_title("action.result", &payload),
            "Applied · Create task: Ship it"
        );
        assert_eq!(
            outcome_title("action.result", &json!({ "ok": false })),
            "Could not apply · Project change"
        );
        assert_eq!(
            outcome_title(
                "action.dismissed",
                &json!({ "action": { "kind": "update_task", "status": "cancelled", "taskId": "t" } })
            ),
            "Dismissed · Cancel task: t"
        );
    }

    #[test]
    fn workstream_actions_name_the_workstream() {
        let archive = json!({ "action": { "kind": "archive_workstream", "workstreamId": "ws_1", "workstreamTitle": "Empty discovery" } });
        assert_eq!(action_title(&archive), "Empty discovery");
        assert_eq!(apply_label(&archive), "Archive workstream");
        assert_eq!(action_kind(&archive), "archive workstream");
        let reply = json!({ "action": { "kind": "message_workstream", "workstreamId": "ws_2", "text": "Yes" } });
        assert_eq!(action_title(&reply), "ws_2", "an untitled proposal falls back to the id");
        assert_eq!(apply_label(&reply), "Send reply");
        assert_eq!(
            outcome_title("action.result", &json!({ "ok": true, "action": reply["action"] })),
            "Applied · Reply in workstream: ws_2"
        );
        assert_eq!(
            action_target(&archive["action"], &[], "task"),
            "Empty discovery"
        );
        let task = json!({ "kind": "update_task", "taskId": "t1" });
        let tasks = [("t1".to_owned(), "First task".to_owned())];
        assert_eq!(action_target(&task, &tasks, "task"), "First task");
        assert_eq!(action_target(&json!({}), &tasks, "task"), "task");
    }

    #[test]
    fn worker_controls_say_what_they_do_to_the_workstream() {
        let cases = [
            ("stop_workstream", "Stop run", "Stop the run in workstream: Export"),
            ("retry_workstream", "Retry run", "Retry the run in workstream: Export"),
            ("fork_workstream", "Continue in new workstream", "Continue in a new workstream: Export"),
            ("fix_workstream_conflicts", "Fix conflicts", "Fix conflicts in workstream: Export"),
            ("unarchive_workstream", "Unarchive workstream", "Unarchive workstream: Export"),
        ];
        for (kind, button, outcome) in cases {
            let action = json!({ "action": { "kind": kind, "workstreamId": "ws_1", "workstreamTitle": "Export" } });
            assert_eq!(apply_label(&action), button, "{kind}");
            assert_eq!(action_title(&action), "Export", "{kind}");
            assert_eq!(
                outcome_title("action.result", &json!({ "ok": true, "action": action["action"] })),
                format!("Applied · {outcome}"),
                "{kind}"
            );
        }
    }

    #[test]
    fn discovery_decisions_name_the_ticket_and_list_their_packages() {
        let accept = json!({
            "action": {
                "kind": "decide_discovery",
                "taskId": "t1",
                "taskTitle": "Move webhooks to the queue",
                "decision": "accept_risk"
            }
        });
        assert_eq!(action_title(&accept), "Move webhooks to the queue");
        assert_eq!(apply_label(&accept), "Accept risk & continue");
        assert_eq!(action_kind(&accept), "decide discovery");
        assert_eq!(
            outcome_title("action.result", &json!({ "ok": true, "action": accept["action"] })),
            "Applied · Accept discovery risk: Move webhooks to the queue"
        );
        assert!(discovery_action_packages(&accept["action"]).is_empty());
        assert!(discovery_action_line(&accept["action"]).contains("Accepts the risks"));

        let split = json!({
            "action": {
                "kind": "decide_discovery",
                "taskId": "t1",
                "taskTitle": "Move webhooks to the queue",
                "decision": "split",
                "packages": [
                    { "title": "Make delivery idempotent", "risk": "Prevents duplicates." },
                    { "title": "Route through the queue", "risk": "Gives a rollback path." }
                ]
            }
        });
        assert_eq!(apply_label(&split), "Split ticket");
        assert_eq!(
            action_title(&split),
            "Move webhooks to the queue",
            "the ticket title the control plane recorded wins over the id"
        );
        let packages = discovery_action_packages(&split["action"]);
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[1].title, "Route through the queue");
        assert_eq!(packages[1].risk, "Gives a rollback path.");
        assert!(discovery_action_line(&split["action"]).contains("stay unstarted"));
    }

    #[test]
    fn tabs_round_trip_through_the_state_file_and_default_to_the_conversation() {
        for tab in PlanningTab::PRIMARY {
            assert_eq!(PlanningTab::parse(Some(tab.key())), tab);
            assert_eq!(
                tab.row_index().map(|ix| PlanningTab::PRIMARY[ix]),
                Some(tab)
            );
        }
        for tab in PlanningTab::HIDDEN {
            // The key still round-trips as text, but restoring it opens the
            // default page instead of a removed tab with no row entry.
            assert!(PlanningTab::ALL.contains(&tab));
            assert_eq!(
                PlanningTab::parse(Some(tab.key())),
                PlanningTab::Conversation
            );
            assert_eq!(tab.row_index(), None);
        }
        assert_eq!(PlanningTab::parse(None), PlanningTab::Conversation);
        assert_eq!(PlanningTab::parse(Some("bogus")), PlanningTab::Conversation);
        assert_eq!(PlanningTab::Conversation.row_index(), Some(0));
        let labels: Vec<_> = PlanningTab::PRIMARY.iter().map(|t| t.label()).collect();
        assert_eq!(
            labels,
            [
                "Conversation",
                "Breakouts",
                "Board",
                "Notes",
                "Memory",
                "MCPs",
                "Terminal"
            ]
        );
        let hidden: Vec<_> = PlanningTab::HIDDEN.iter().map(|t| t.label()).collect();
        assert_eq!(hidden, ["Decisions", "History", "Plan"]);
        assert!(!PlanningTab::Notes.keeps_composer() && !PlanningTab::Memory.keeps_composer());
        assert!(!PlanningTab::Mcps.keeps_composer() && !PlanningTab::Terminal.keeps_composer());
        assert!(PlanningTab::Board.keeps_composer() && PlanningTab::Plan.keeps_composer());
    }

    #[test]
    fn active_work_is_running_or_awaiting_review_in_the_project() {
        let ws = |id: &str, project: &str, status: &str, archived: bool| Workstream {
            id: id.into(),
            project_id: project.into(),
            status: status.into(),
            archived,
            ..Default::default()
        };
        let list = vec![
            ws("review", "p1", "ready_for_review", false),
            ws("queued", "p1", "queued", false),
            ws("run", "p1", "running", false),
            ws("merge", "p1", "ready_to_merge", false),
            ws("needs", "p1", "needs_action", false),
            ws("done", "p1", "done", false),
            ws("other", "p2", "running", false),
            ws("gone", "p1", "running", true),
            ws("prog", "p1", "in_progress", false),
        ];
        let ids: Vec<_> = active_work(&list, "p1")
            .iter()
            .map(|w| w.id.as_str())
            .collect();
        assert_eq!(ids, ["run", "prog", "review", "merge"]);
    }

    #[test]
    fn autonomy_changes_only_the_policy() {
        let saved = json!({ "autonomy": "review", "maxWorkers": 3, "adapter": "codex" });
        assert_eq!(
            autonomy_settings(&saved, "delegate"),
            json!({ "autonomy": "delegate", "maxWorkers": 3, "adapter": "codex" })
        );
        assert_eq!(
            autonomy_settings(&Value::Null, "board"),
            json!({ "autonomy": "board", "maxWorkers": 2 })
        );
        let overview = PlanningOverview {
            settings: json!({ "autonomy": "board" }),
            ..Default::default()
        };
        assert_eq!(overview.autonomy(), Some("board"));
        assert_eq!(PlanningOverview::default().autonomy(), None);
    }

    #[test]
    fn history_lines_follow_the_web() {
        let event = |kind: &str, payload: Value| PlanningEvent {
            seq: 1,
            event_type: kind.into(),
            payload,
            created_at: String::new(),
        };
        let actions = vec![PlanningAction {
            id: "a1".into(),
            action: json!({ "kind": "update_task", "taskId": "t1", "status": "cancelled" }),
            reason: "Out of scope".into(),
            status: "applied".into(),
        }];
        let tasks = vec![("t1".to_owned(), "Ship search".to_owned())];
        let line = |kind: &str, payload: Value| {
            history_entry(&event(kind, payload), &actions, &tasks).map(|e| (e.title, e.description))
        };
        assert_eq!(
            line("action.result", json!({ "actionId": "a1", "ok": true })),
            Some((
                "Applied · Cancel task: Ship search".into(),
                "Out of scope".into()
            ))
        );
        assert_eq!(
            line(
                "action.proposed",
                json!({ "action": { "kind": "create_task", "title": "X" }, "reason": "Needed" })
            ),
            Some(("Proposed · Create task: X".into(), "Needed".into()))
        );
        assert_eq!(
            line(
                "turn.status",
                json!({ "status": "failed", "error": "boom" })
            ),
            Some(("Could not finish responding".into(), "boom".into()))
        );
        assert_eq!(
            line(
                "turn.status",
                json!({ "status": "queued", "harnessFallback": "Fell back to \"claude\": dsh is not online." })
            ),
            Some((
                "Waiting for a PM runtime".into(),
                "Fell back to \"claude\": dsh is not online.".into()
            ))
        );
        assert_eq!(line("agent.progress", json!({ "message": "Bash" })), None);
        assert_eq!(
            line("agent.progress", json!({ "message": "Reading the board" })),
            Some(("Reading the board".into(), String::new()))
        );
        assert_eq!(line("user.message", json!({})), None);
        assert_eq!(
            line(
                "refinement.decided",
                json!({ "decision": "approve", "applied": 2 })
            ),
            Some((
                "Approved refinement proposals".into(),
                "2 applied, 0 could not be applied.".into()
            ))
        );
    }

    #[test]
    fn notes_fall_back_to_their_first_line() {
        let note = ProjectNote {
            excerpt: "\n  First idea\nmore".into(),
            status: "raw".into(),
            ..Default::default()
        };
        assert_eq!(note.heading(), "First idea");
        assert!(note.is_open());
        assert!(!ProjectNote {
            status: "dismissed".into(),
            ..note.clone()
        }
        .is_open());
        assert_eq!(ProjectNote::default().heading(), "Untitled note");
    }

    fn listed_note(id: &str, title: &str, excerpt: &str, status: &str) -> ProjectNote {
        ProjectNote {
            id: id.into(),
            title: title.into(),
            excerpt: excerpt.into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn ids(listing: &NoteListing) -> Vec<String> {
        listing.notes.iter().map(|n| n.id.clone()).collect()
    }

    #[test]
    fn archived_and_dismissed_notes_are_hidden_until_their_filter_is_chosen() {
        let notes = vec![
            listed_note("n1", "Checkout retry", "Retry failed payments", "raw"),
            listed_note("n2", "Old onboarding", "Superseded", "archived"),
            listed_note("n3", "Dark mode", "Not now", "dismissed"),
            listed_note("n4", "Search", "Shipped as a ticket", "promoted"),
        ];
        let open = note_listing(&notes, NoteFilter::default(), "");
        assert_eq!(ids(&open), ["n1", "n4"]);
        assert_eq!(open.counts, [2, 1, 1, 4]);
        assert_eq!(ids(&note_listing(&notes, NoteFilter::Archived, "")), ["n2"]);
        assert_eq!(
            ids(&note_listing(&notes, NoteFilter::Dismissed, "")),
            ["n3"]
        );
        assert_eq!(note_listing(&notes, NoteFilter::All, "").notes.len(), 4);
        assert_eq!(NoteFilter::from_index(9), NoteFilter::Open);
        for filter in NoteFilter::ALL {
            assert_eq!(NoteFilter::from_index(filter.index()), filter);
        }
    }

    #[test]
    fn a_held_notes_list_is_reread_after_promotion_or_refinement() {
        assert!(
            list_should_reload(true, true, true, false),
            "reopening Notes must read again; a held list still shows archived notes as open"
        );
        assert!(
            list_should_reload(false, true, true, true),
            "a notes hint must refresh a held list even from another tab"
        );
        assert!(list_should_reload(true, true, false, false));
        assert!(list_should_reload(true, true, false, true));
        assert!(!list_should_reload(false, true, false, true));
        assert!(!list_should_reload(true, false, false, false));
        assert!(!list_should_reload(false, false, true, true));
    }

    #[test]
    fn a_held_mcp_list_shows_a_server_the_pm_saved() {
        // The list was read empty, then the PM's save_mcp (or remove_mcp)
        // announced `projects` while the Conversation tab was open.
        assert!(
            list_should_reload(false, true, true, true),
            "the hint must refresh the held list from another tab"
        );
        assert!(
            list_should_reload(true, true, true, false),
            "returning to the MCPs tab must read again rather than show the held list"
        );
        assert!(list_should_reload(true, true, true, true));
    }

    #[test]
    fn the_note_search_reads_titles_excerpts_and_produced_tickets() {
        let mut ticketed = listed_note("n2", "Search", "", "archived");
        ticketed.produced_tickets.push(NoteTicket {
            title: "Index the payments table".into(),
            ..Default::default()
        });
        let notes = vec![
            listed_note("n1", "Checkout retry", "Retry failed PAYMENTS", "raw"),
            ticketed,
        ];
        let open = note_listing(&notes, NoteFilter::Open, "  payments ");
        assert_eq!(ids(&open), ["n1"]);
        assert_eq!(open.counts, [1, 1, 0, 2]);
        assert_eq!(
            ids(&note_listing(&notes, NoteFilter::All, "payments")),
            ["n1", "n2"]
        );
        assert_eq!(ids(&note_listing(&notes, NoteFilter::All, "retry")), ["n1"]);
        let none = note_listing(&notes, NoteFilter::Open, "nothing like this");
        assert!(none.notes.is_empty());
        assert_eq!(none.empty, "No notes match this search.");
        assert!(note_listing(&[], NoteFilter::Open, "")
            .empty
            .starts_with("No notes yet"));
        assert!(note_listing(&notes[1..], NoteFilter::Open, "")
            .empty
            .starts_with("No open notes"));
    }

    #[test]
    fn bulk_actions_take_the_selection_or_every_refinable_note() {
        let notes = vec![
            listed_note("n1", "A", "", "raw"),
            listed_note("n2", "B", "", "shaping"),
            listed_note("n3", "C", "", "archived"),
        ];
        let none = note_bulk(&notes, &BTreeSet::new());
        assert_eq!(none.refine, ["n1", "n2"]);
        assert_eq!(none.refine_label.as_deref(), Some("Refine all 2"));
        assert!(none.archive.is_empty() && none.archive_label.is_none());
        let picked: BTreeSet<String> = ["n1", "n2", "n3", "gone"].map(String::from).into();
        let some = note_bulk(&notes, &picked);
        assert_eq!(some.refine, ["n1", "n2"]);
        assert_eq!(some.refine_label.as_deref(), Some("Refine 2 selected"));
        assert_eq!(
            some.archive,
            ["n1", "n2"],
            "an archived note is not archived again"
        );
        assert_eq!(some.archive_label.as_deref(), Some("Archive 2 selected"));
        assert_eq!(
            some.selected, 3,
            "a selected id that is gone is not counted"
        );
        let archived_only: BTreeSet<String> = ["n3".to_owned()].into();
        let past = note_bulk(&notes, &archived_only);
        assert_eq!((past.refine_label, past.archive_label), (None, None));
        assert_eq!(past.selected, 1);
    }

    #[test]
    fn the_editor_holds_the_title_as_its_first_line() {
        assert_eq!(note_editor_text("Title", ""), "Title");
        assert_eq!(note_editor_text("Title", "Body\nmore"), "Title\nBody\nmore");
        for (title, body) in [("Title", ""), ("Title", "Body\nmore"), ("", "Body")] {
            assert_eq!(
                split_note_text(&note_editor_text(title, body)),
                (title.into(), body.into())
            );
        }
        assert_eq!(
            split_note_text("Only a title"),
            ("Only a title".into(), String::new())
        );
    }

    #[test]
    fn only_raw_and_shaping_notes_can_be_refined() {
        let note = |status: &str| listed_note("n", "T", "", status);
        assert!(note("raw").is_refinable() && note("shaping").is_refinable());
        assert!(!note("promoted").is_refinable() && !note("archived").is_refinable());
        assert_eq!(note("promoted").status_label(), "Ticketed");
        assert_eq!(note("dismissed").status_label(), "Dismissed");
    }

    #[test]
    fn only_a_steer_names_its_mode_in_the_message_body() {
        assert_eq!(
            message_body_with_mode("hi", "r1", None, None, None, DeliveryMode::Steer),
            json!({ "text": "hi", "requestId": "r1", "mode": "steer" })
        );
        assert_eq!(
            message_body_with_mode("hi", "r1", None, None, None, DeliveryMode::Queue),
            message_body("hi", "r1", None, None, None)
        );
    }

    #[test]
    fn a_message_body_carries_the_request_id_and_an_optional_harness() {
        assert_eq!(
            message_body(" hi ", "r1", None, None, None),
            json!({ "text": "hi", "requestId": "r1" })
        );
        assert_eq!(
            message_body("hi", "r1", Some("codex"), None, None),
            json!({ "text": "hi", "requestId": "r1", "adapter": "codex", "model": "default" })
        );
        assert_eq!(
            message_body("hi", "r1", Some("codex"), None, Some("gpt-5")),
            json!({ "text": "hi", "requestId": "r1", "adapter": "codex", "model": "gpt-5" })
        );
        assert_eq!(
            message_body("hi", "r1", None, None, Some("gpt-5")),
            json!({ "text": "hi", "requestId": "r1", "model": "gpt-5" })
        );
        assert_eq!(
            message_body("hi", "r1", Some("codex"), Some("prof_a"), Some("gpt-5")),
            json!({ "text": "hi", "requestId": "r1", "adapter": "codex", "profileId": "prof_a", "model": "gpt-5" })
        );
        assert_eq!(
            message_body("hi", "r1", Some(" "), None, Some(" ")),
            json!({ "text": "hi", "requestId": "r1" })
        );
    }
}
