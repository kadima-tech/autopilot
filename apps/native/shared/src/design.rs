//! Design reviews: the review list (design tickets, grouped as the web's
//! `DesignWorkspace` groups them), the review record the chat reads its
//! next step from, and the commands `DesignReview` sends.
//!
//! The transcript is `/api/chat/design/:reviewId`, already projected by the
//! server.

use crate::api::{encode, ApiClient, ApiResult};
use crate::chat::{
    ChatEntry, ChatEntryKind, ChatRole, ChatWidgetData, ComposerPlaceholder, ComposerSpec,
    WidgetKind,
};
use crate::chat::choice::ChoiceOption;
use crate::de;
use crate::harness::RequestFields;
use crate::images::AttachmentRef;
use crate::present::{plural, Tone};
use crate::visual_evidence::{self, RunVisuals, VisualEvidenceView};
use serde::Deserialize;
use serde_json::{json, Value};

pub mod preview;
pub mod questions;

pub use crate::harness::HARNESS_DEFAULT_MODEL;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignTicket {
    #[serde(deserialize_with = "de::string")]
    pub review_id: String,
    #[serde(deserialize_with = "de::string")]
    pub stage: String,
    /// `g1`, `g2` or `g3` while a gate waits for the user.
    #[serde(deserialize_with = "de::opt_string")]
    pub awaiting_gate: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
}

/// A project task (`ProjectTaskSummary`), the fields the design list and the
/// planning board read.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectTask {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    /// `feature` or `design`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub design_for_task_title: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub design_for_task_id: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub design: Option<DesignTicket>,
    #[serde(deserialize_with = "de::float")]
    pub sort_order: f64,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub external_source: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub external_identifier: Option<String>,
    #[serde(deserialize_with = "de::opt_number")]
    pub external_number: Option<i64>,
    #[serde(deserialize_with = "de::opt")]
    pub delivery: Option<TaskDelivery>,
    #[serde(deserialize_with = "de::opt")]
    pub assignee: Option<TaskAssignee>,
    /// Present while a feature's linked design is not approved yet.
    #[serde(deserialize_with = "de::opt")]
    pub design_block: Option<TaskDesignBlock>,
    /// Present while a human has skipped this ticket's design gate.
    #[serde(deserialize_with = "de::opt")]
    pub design_skip: Option<TaskDesignSkip>,
    /// The engineering agent's discovery result and the decision on it.
    #[serde(deserialize_with = "de::opt")]
    pub discovery: Option<TaskDiscovery>,
    /// A repeat report's investigation: why the earlier fixes didn't hold.
    #[serde(deserialize_with = "de::opt")]
    pub investigation: Option<TaskInvestigation>,
    /// An imported ticket the viewer has ignored (display state only).
    #[serde(deserialize_with = "de::flag")]
    pub ignored: bool,
    #[serde(deserialize_with = "de::opt")]
    pub sync: Option<TaskSync>,
    pub progress: TaskProgress,
    pub stats: TaskStats,
    #[serde(deserialize_with = "de::vec")]
    pub workstreams: Vec<TaskWorkstream>,
    /// The worker harness/account/model this ticket starts on.
    #[serde(deserialize_with = "de::opt")]
    pub worker: Option<TaskWorkerChoice>,
    /// The approved design spec pinned to this ticket, without its body.
    #[serde(deserialize_with = "de::opt")]
    pub design_spec_summary: Option<TaskDesignSpecSummary>,
}

/// A pinned design spec as the board carries it (`ProjectTaskDesignSpecSummary`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskDesignSpecSummary {
    #[serde(deserialize_with = "de::string")]
    pub review_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::opt_number")]
    pub version: Option<i64>,
}

/// The worker harness/account/model a ticket starts on (`ProjectTaskWorkerChoice`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskWorkerChoice {
    /// True only when the ticket itself carries a choice.
    #[serde(deserialize_with = "de::flag")]
    pub explicit: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub adapter: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub profile_id: Option<String>,
    /// The resolved choice in words.
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    /// Null when usable; otherwise what is missing and where to fix it.
    #[serde(deserialize_with = "de::opt_string")]
    pub blocking: Option<String>,
    pub project: TaskWorkerDefault,
}

/// The project worker default a ticket falls back to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskWorkerDefault {
    #[serde(deserialize_with = "de::opt_string")]
    pub adapter: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub profile_id: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskDelivery {
    /// `platform` when the Autopilot board is the source of truth.
    #[serde(deserialize_with = "de::string")]
    pub source: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskAssignee {
    /// The tracker's user id (Linear), when known.
    #[serde(deserialize_with = "de::opt_string")]
    pub id: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub email: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskDesignBlock {
    #[serde(deserialize_with = "de::string")]
    pub design_task_id: String,
    #[serde(deserialize_with = "de::string")]
    pub design_task_title: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub stage: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub awaiting_gate: Option<String>,
}

/// A recorded human skip of the design gate; never an approval.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskDesignSkip {
    #[serde(deserialize_with = "de::string")]
    pub reason: String,
    #[serde(deserialize_with = "de::string")]
    pub skipped_by: String,
    #[serde(deserialize_with = "de::string")]
    pub skipped_at: String,
}

/// One proposed work package and the risk it removes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiscoveryPackage {
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub risk: String,
}

/// What the user decided on a discovery: who, when, what was recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiscoveryDecision {
    /// `split` or `accept_risk`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub decided_by: String,
    #[serde(deserialize_with = "de::string")]
    pub decided_at: String,
    #[serde(deserialize_with = "de::vec")]
    pub accepted: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub packages: Vec<DiscoveryPackage>,
}

/// Discovery on an engineering ticket. The server owns the wording of its
/// state (`label`), so the board, the ticket and the conversation agree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskDiscovery {
    /// `discovering`, `blocked`, `proceed`, `split_proposed`, `risk_accepted`,
    /// `split_recorded`, `needs_human`, `options_proposed` or `option_chosen`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::vec")]
    pub inspected: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub could_not_inspect: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub risks: Vec<String>,
    #[serde(deserialize_with = "de::string")]
    pub summary: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub missing_access: Option<String>,
    /// The access the agent asked for before it said it had none, each with how it ended.
    #[serde(deserialize_with = "de::vec")]
    pub asked: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub packages: Vec<DiscoveryPackage>,
    #[serde(deserialize_with = "de::opt")]
    pub decision: Option<DiscoveryDecision>,
    /// The approaches to choose among, each in the words the workstream's
    /// choice card shows (`optionCards`).
    #[serde(deserialize_with = "de::vec")]
    pub option_cards: Vec<ChoiceOption>,
    /// The constraints the user stated, verbatim.
    #[serde(deserialize_with = "de::vec")]
    pub constraints: Vec<String>,
    /// The approach the user chose, in one line; `None` until they choose.
    #[serde(deserialize_with = "de::opt_string")]
    pub choice_line: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    /// The run waits on the user and nothing may be implemented.
    #[serde(deserialize_with = "de::flag")]
    pub open: bool,
    /// Discovery could not run (its turn failed), rather than asking a person something.
    #[serde(deserialize_with = "de::flag")]
    pub failed: bool,
}

/// The investigation that runs first on a repeat report: why the earlier
/// fixes didn't hold, written on the ticket before any code. The server owns
/// the wording of its state (`label`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskInvestigation {
    /// `investigating`, `recorded` or `blocked`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    /// The earlier attempts it answers for ("#573 Capture fails").
    #[serde(deserialize_with = "de::vec")]
    pub earlier: Vec<String>,
    #[serde(deserialize_with = "de::string")]
    pub why_earlier_fixes_did_not_hold: String,
    #[serde(deserialize_with = "de::vec")]
    pub evidence: Vec<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub missing_access: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    /// Nothing may be implemented yet.
    #[serde(deserialize_with = "de::flag")]
    pub open: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskSync {
    /// Local values differ from the last agreed tracker snapshot.
    #[serde(deserialize_with = "de::flag")]
    pub pending: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskProgress {
    #[serde(deserialize_with = "de::number")]
    pub total: i64,
    #[serde(deserialize_with = "de::number")]
    pub needs_action: i64,
    #[serde(deserialize_with = "de::number")]
    pub running: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskStats {
    #[serde(deserialize_with = "de::number")]
    pub files_changed: i64,
    #[serde(deserialize_with = "de::number")]
    pub additions: i64,
    #[serde(deserialize_with = "de::number")]
    pub deletions: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskWorkstream {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    /// Bumped by every run and review event, so it is the ticket's agent and
    /// review activity.
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
    /// Screenshots the last completed run attached.
    #[serde(deserialize_with = "visual_evidence::de_image_outputs")]
    pub result_images: Vec<AttachmentRef>,
    /// That run's visual-evidence decision, when it recorded one.
    #[serde(deserialize_with = "visual_evidence::de_visual_evidence")]
    pub result_visual_evidence: Option<VisualEvidenceView>,
    /// The newest run on this workstream, for the harness/model it used.
    #[serde(deserialize_with = "de::opt")]
    pub latest_run: Option<TaskRun>,
    /// The pull request this workstream opened, when it has one.
    #[serde(deserialize_with = "de::opt_string")]
    pub pr_url: Option<String>,
    #[serde(deserialize_with = "de::opt_number")]
    pub pr_number: Option<i64>,
    /// The forge's reading of that pull request (merged, draft).
    #[serde(deserialize_with = "de::opt")]
    pub change_request: Option<crate::api::ChangeRequest>,
    /// The branch's CI as the control plane last observed it.
    #[serde(deserialize_with = "de::opt")]
    pub ci: Option<crate::ci::CiObservation>,
    /// Recommendations the engineer left at sign-off; never blockers.
    #[serde(deserialize_with = "de::vec")]
    pub result_follow_ups: Vec<String>,
    /// The last completed run's summary of what it delivered.
    #[serde(deserialize_with = "de::opt_string")]
    pub result_summary: Option<String>,
}

/// The newest run's harness/model, as the task page reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskRun {
    #[serde(deserialize_with = "de::string")]
    pub adapter: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
}

/// The planning board's columns, as the web's `COLUMNS` names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardColumn {
    pub status: &'static str,
    pub label: &'static str,
    pub empty: &'static str,
}

pub const BOARD_COLUMNS: [BoardColumn; 6] = [
    BoardColumn {
        status: "backlog",
        label: "Backlog",
        empty: "Ideas and unplanned work",
    },
    BoardColumn {
        status: "planned",
        label: "Planned",
        empty: "Ready to be picked up",
    },
    BoardColumn {
        status: "in_progress",
        label: "In Progress",
        empty: "Agents are working on it",
    },
    BoardColumn {
        status: "in_review",
        label: "In Review",
        empty: "Work waiting on a human",
    },
    BoardColumn {
        status: "done",
        label: "Done",
        empty: "Shipped or merged",
    },
    BoardColumn {
        status: "cancelled",
        label: "Cancelled",
        empty: "Work no longer needed",
    },
];

/// The board column key for a task status, or `""` when the board has no
/// column for it.
pub fn column_status(status: &str) -> &'static str {
    BOARD_COLUMNS
        .iter()
        .find(|c| c.status == status)
        .map(|c| c.status)
        .unwrap_or("")
}

/// Every board column with the project's tasks in it, ordered as the web
/// orders a column (`sortOrder`, then creation time). Tasks with a status
/// the board has no column for are left out, as on the web.
pub fn board_columns<'a>(
    tasks: &'a [ProjectTask],
    project_id: &str,
) -> Vec<(BoardColumn, Vec<&'a ProjectTask>)> {
    BOARD_COLUMNS
        .iter()
        .map(|column| {
            let mut list: Vec<&ProjectTask> = tasks
                .iter()
                .filter(|task| task.project_id == project_id && task.status == column.status)
                .collect();
            list.sort_by(|a, b| {
                a.sort_order
                    .total_cmp(&b.sort_order)
                    .then_with(|| a.created_at.cmp(&b.created_at))
            });
            (*column, list)
        })
        .collect()
}

impl ProjectTask {
    /// The newest workstream result with something to look at: its
    /// screenshots, or a warning that a visual change came without one.
    /// Workstreams arrive newest first.
    pub fn result_visuals(&self) -> RunVisuals {
        self.workstreams
            .iter()
            .map(|ws| RunVisuals {
                images: ws.result_images.clone(),
                evidence: ws.result_visual_evidence.clone(),
            })
            .find(|visuals| !visuals.is_quiet())
            .unwrap_or_default()
    }

    /// The row title: the ticket title without its `Design:` prefix.
    pub fn design_title(&self) -> &str {
        self.title
            .strip_prefix("Design:")
            .map(str::trim_start)
            .unwrap_or(&self.title)
    }

    fn awaiting(&self) -> Option<&str> {
        self.design.as_ref()?.awaiting_gate.as_deref()
    }

    /// The design run failed and stopped (`design.status == "blocked"`); it
    /// cannot continue until the user acts.
    pub fn is_blocked(&self) -> bool {
        self.awaiting().is_none() && self.design.as_ref().is_some_and(|d| d.status == "blocked")
    }

    /// Whether the design waits on the user: a gate to decide or a failed run.
    pub fn needs_you(&self) -> bool {
        self.awaiting().is_some() || self.is_blocked()
    }

    /// The card's source tag (`sourceLabel`, or `Platform`).
    pub fn source_label(&self) -> String {
        let platform = self
            .delivery
            .as_ref()
            .is_none_or(|delivery| delivery.source == "platform");
        let Some(source) = self.external_source.as_deref().filter(|_| !platform) else {
            return "Platform".to_owned();
        };
        let provider = match source {
            "linear" => "Linear",
            "github" => "GitHub",
            other => other,
        };
        let ticket = self
            .external_identifier
            .clone()
            .or_else(|| self.external_number.map(|n| format!("#{n}")));
        match ticket {
            Some(ticket) => format!("{provider} · {ticket}"),
            None => provider.to_owned(),
        }
    }

    /// The card's progress line: the design loop state for a design ticket
    /// (`designLabel`), merged sub-tasks for a feature.
    pub fn progress_label(&self) -> String {
        if self.kind == "design" {
            return match &self.design {
                None => "Design · not started".to_owned(),
                Some(design) => match &design.awaiting_gate {
                    Some(gate) => format!(
                        "Design · {} · {} pending",
                        design.stage,
                        gate.to_uppercase()
                    ),
                    None => format!("Design · {}", design.stage),
                },
            };
        }
        if self.progress.total > 0 {
            let done = self
                .workstreams
                .iter()
                .filter(|ws| ws.status == "done")
                .count();
            format!("{done}/{} sub-tasks", self.progress.total)
        } else {
            "not started".to_owned()
        }
    }

    /// The card's foot (`board-card-stats`).
    pub fn stats_label(&self) -> String {
        let stats = &self.stats;
        if stats.files_changed > 0 {
            format!(
                "{} file{} +{} −{}",
                stats.files_changed,
                plural(stats.files_changed),
                stats.additions,
                stats.deletions
            )
        } else if self.progress.needs_action > 0 {
            format!("{} need action", self.progress.needs_action)
        } else {
            "No changes yet".to_owned()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesignGroup {
    NeedsYou,
    Designing,
    InReview,
    Recent,
}

impl DesignGroup {
    pub const ALL: [DesignGroup; 4] = [
        DesignGroup::NeedsYou,
        DesignGroup::Designing,
        DesignGroup::InReview,
        DesignGroup::Recent,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DesignGroup::NeedsYou => "Needs you",
            DesignGroup::Designing => "Designing",
            DesignGroup::InReview => "In review",
            DesignGroup::Recent => "Recent",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            DesignGroup::NeedsYou => "design:needs_you",
            DesignGroup::Designing => "design:designing",
            DesignGroup::InReview => "design:in_review",
            DesignGroup::Recent => "design:recent",
        }
    }

    pub fn open_by_default(self) -> bool {
        self != DesignGroup::Recent
    }

    /// Port of `designWorkspaceGroup`.
    pub fn of(task: &ProjectTask) -> Self {
        if task.needs_you() {
            DesignGroup::NeedsYou
        } else if matches!(task.status.as_str(), "done" | "cancelled") {
            DesignGroup::Recent
        } else if task.status == "in_review" {
            DesignGroup::InReview
        } else {
            DesignGroup::Designing
        }
    }
}

/// Port of `designWorkspaceTasks`: the design tickets in `project` (or every
/// project), matching `query`, gates first, then in progress, then newest.
pub fn design_tasks<'a>(
    tasks: &'a [ProjectTask],
    project: Option<&str>,
    query: &str,
) -> Vec<&'a ProjectTask> {
    let needle = query.trim().to_lowercase();
    let priority = |task: &ProjectTask| {
        if task.needs_you() {
            0
        } else if task.status == "in_progress" {
            1
        } else if matches!(task.status.as_str(), "done" | "cancelled") {
            3
        } else {
            2
        }
    };
    let mut list: Vec<&ProjectTask> = tasks
        .iter()
        .filter(|task| task.kind == "design")
        .filter(|task| project.is_none_or(|id| task.project_id == id))
        .filter(|task| {
            format!(
                "{} {}",
                task.title,
                task.design_for_task_title.as_deref().unwrap_or("")
            )
            .to_lowercase()
            .contains(&needle)
        })
        .collect();
    list.sort_by(|a, b| {
        priority(a)
            .cmp(&priority(b))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    list
}

/// The list's empty sentence (`DesignWorkspace`), `None` while it has rows.
pub fn empty_note(loaded: bool, query: &str, empty: bool) -> Option<&'static str> {
    match (loaded, empty) {
        (false, _) => Some("Loading designs…"),
        (true, false) => None,
        (true, true) if query.trim().is_empty() => Some("No designs in this view yet."),
        (true, true) => Some("No matching designs."),
    }
}

/// The non-empty groups, in the web's order.
pub fn design_groups<'a>(tasks: &[&'a ProjectTask]) -> Vec<(DesignGroup, Vec<&'a ProjectTask>)> {
    DesignGroup::ALL
        .iter()
        .map(|group| {
            (
                *group,
                tasks
                    .iter()
                    .copied()
                    .filter(|task| DesignGroup::of(task) == *group)
                    .collect::<Vec<_>>(),
            )
        })
        .filter(|(_, tasks)| !tasks.is_empty())
        .collect()
}

/// Port of `designRowMeta`.
pub fn row_meta(task: &ProjectTask) -> String {
    let status = match task.awaiting() {
        Some("g2") => "Pick a design".to_owned(),
        Some(_) => "Needs your feedback".to_owned(),
        None if task.is_blocked() => "Blocked".to_owned(),
        None => task.status.replace('_', " "),
    };
    let stage = task
        .design
        .as_ref()
        .map(|design| stage_label(&design.stage))
        .unwrap_or("Not started");
    format!("{status} · {stage}")
}

/// Port of the web's row `statusTone`. The web's default is blue (the
/// accent); its violet for `in_review` has no dot tone, so it shares the accent.
pub fn row_tone(task: &ProjectTask) -> Tone {
    if task.needs_you() {
        Tone::Amber
    } else {
        match task.status.as_str() {
            "done" => Tone::Green,
            "cancelled" => Tone::Faint,
            _ => Tone::Accent,
        }
    }
}

/// `DESIGN_STAGE_LABELS`.
pub fn stage_label(stage: &str) -> &'static str {
    match stage {
        "brief" => "Brief",
        "critique" => "Critique",
        "directions" => "Directions",
        "spec" => "Spec",
        "handoff" => "Handoff",
        _ => "",
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignVersion {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub stage: String,
    #[serde(deserialize_with = "de::number")]
    pub version: i64,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    /// `draft` or `approved`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub harness: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub approved_at: Option<String>,
    pub artifact: DesignArtifact,
}

/// `DesignArtifact`, the fields the canvas tabs render.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignArtifact {
    /// `markdown` or `html`.
    #[serde(deserialize_with = "de::string")]
    pub format: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub body: String,
    #[serde(deserialize_with = "de::vec")]
    pub options: Vec<DesignOption>,
    #[serde(deserialize_with = "de::vec")]
    pub directions: Vec<DesignDirection>,
    #[serde(deserialize_with = "de::vec")]
    pub annotations: Vec<DesignAnnotation>,
    #[serde(deserialize_with = "de::opt")]
    pub image: Option<DesignImage>,
    #[serde(deserialize_with = "de::opt")]
    pub current_state: Option<DesignCurrentState>,
    /// Present when this spec artifact is a clickable prototype for a direction.
    #[serde(deserialize_with = "de::opt")]
    pub prototype: Option<PrototypeLink>,
}

/// The immutable source recorded on a clickable prototype artifact.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PrototypeLink {
    #[serde(deserialize_with = "de::string")]
    pub direction_id: String,
    #[serde(deserialize_with = "de::string")]
    pub direction_name: String,
    #[serde(deserialize_with = "de::string")]
    pub source_version_id: String,
    #[serde(deserialize_with = "de::number")]
    pub source_version: i64,
    #[serde(deserialize_with = "de::number")]
    pub iteration: i64,
}

/// One visual design option (`DesignVisualOption`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignOption {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub summary: String,
    /// A self-contained HTML preview.
    #[serde(deserialize_with = "de::opt_string")]
    pub html: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub body: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignDirection {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub summary: String,
    #[serde(deserialize_with = "de::vec")]
    pub tradeoffs: Vec<String>,
    #[serde(deserialize_with = "de::string")]
    pub best_for: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignAnnotation {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub target: String,
    #[serde(deserialize_with = "de::string")]
    pub note: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignImage {
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub available: bool,
    #[serde(deserialize_with = "de::string")]
    pub alt: String,
    #[serde(deserialize_with = "de::string")]
    pub prompt: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GroundingProvenance {
    pub repository: GroundingRepository,
    #[serde(rename = "ref", deserialize_with = "de::string")]
    pub git_ref: String,
    #[serde(deserialize_with = "de::string")]
    pub short_commit: String,
    #[serde(deserialize_with = "de::string")]
    pub captured_at: String,
    pub commit_matches_runtime: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GroundingRepository {
    #[serde(deserialize_with = "de::string")]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GroundingScreen {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub route: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub captured: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GroundingMissing {
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub detail: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub route: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GroundingPattern {
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub why_existing_insufficient: String,
}

/// `DesignGrounding`: the current-product evidence attached to a pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignGrounding {
    #[serde(deserialize_with = "de::opt")]
    pub provenance: Option<GroundingProvenance>,
    #[serde(deserialize_with = "de::vec")]
    pub screens: Vec<GroundingScreen>,
    #[serde(deserialize_with = "de::vec")]
    pub missing: Vec<GroundingMissing>,
    #[serde(deserialize_with = "de::flag")]
    pub provisional: bool,
    #[serde(deserialize_with = "de::vec")]
    pub components: Vec<serde_json::Map<String, Value>>,
    #[serde(deserialize_with = "de::vec")]
    pub tokens: Vec<serde_json::Map<String, Value>>,
    #[serde(deserialize_with = "de::vec")]
    pub conventions: Vec<serde_json::Map<String, Value>>,
}

/// `DesignCurrentState`, a pass's account of the product it starts from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignCurrentState {
    #[serde(deserialize_with = "de::opt")]
    pub provenance: Option<GroundingProvenance>,
    #[serde(deserialize_with = "de::vec")]
    pub screenshots: Vec<GroundingScreen>,
    #[serde(deserialize_with = "de::vec")]
    pub reuse: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub change: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub add: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub new_patterns: Vec<GroundingPattern>,
    #[serde(deserialize_with = "de::vec")]
    pub missing: Vec<GroundingMissing>,
    pub provisional: Option<bool>,
}

/// What the Current state tab shows: the pass's own account where there is
/// one, else the grounding pack, merged as the web's `DesignGroundingPanel`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CurrentStateView {
    pub provenance: Option<GroundingProvenance>,
    pub screenshots: Vec<GroundingScreen>,
    pub missing: Vec<GroundingMissing>,
    pub reuse: Vec<String>,
    pub change: Vec<String>,
    pub add: Vec<String>,
    pub new_patterns: Vec<GroundingPattern>,
    pub provisional: bool,
    /// `(components, tokens, conventions)` in the pack's inventory.
    pub inventory: Option<(usize, usize, usize)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignGateDecision {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub gate: String,
    #[serde(deserialize_with = "de::string")]
    pub decision: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub direction_id: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub note: String,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

/// The Design screen's tabs: the web's Conversation and History, then the
/// canvas rail's Options, Brief, Current state and Spec in one strip.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DesignTab {
    #[default]
    Conversation,
    History,
    Options,
    Brief,
    CurrentState,
    Spec,
}

impl DesignTab {
    pub const ALL: [DesignTab; 6] = [
        DesignTab::Conversation,
        DesignTab::History,
        DesignTab::Options,
        DesignTab::Brief,
        DesignTab::CurrentState,
        DesignTab::Spec,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DesignTab::Conversation => "Conversation",
            DesignTab::History => "History",
            DesignTab::Options => "Options",
            DesignTab::Brief => "Brief",
            DesignTab::CurrentState => "Current state",
            DesignTab::Spec => "Spec",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            DesignTab::Conversation => "conversation",
            DesignTab::History => "history",
            DesignTab::Options => "options",
            DesignTab::Brief => "brief",
            DesignTab::CurrentState => "current",
            DesignTab::Spec => "spec",
        }
    }

    pub fn parse(key: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|tab| Some(tab.key()) == key)
            .unwrap_or_default()
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0)
    }

    /// Where a History row opens, as the web's history row does.
    pub fn for_stage(stage: &str) -> Self {
        match stage {
            "directions" => DesignTab::Options,
            "spec" => DesignTab::Spec,
            _ => DesignTab::Brief,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignExecution {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub stage: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub progress: String,
    /// Set when the turn stopped to ask the reviewer instead of producing its stage.
    #[serde(deserialize_with = "de::vec")]
    pub questions: Vec<questions::DesignQuestion>,
}

/// One explicit keep/discard decision in a directions iteration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DirectionSelection {
    #[serde(deserialize_with = "de::string")]
    pub direction_id: String,
    #[serde(deserialize_with = "de::string")]
    pub direction_name: String,
    /// `keep` or `discard`.
    #[serde(deserialize_with = "de::string")]
    pub decision: String,
    #[serde(deserialize_with = "de::string")]
    pub note: String,
    #[serde(deserialize_with = "de::string")]
    pub version_id: String,
    #[serde(deserialize_with = "de::number")]
    pub version: i64,
    #[serde(deserialize_with = "de::string")]
    pub decided_at: String,
}

/// What the review can honestly say about its clickable prototype.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prototype {
    /// `none`, `available`, `unavailable` or `broken`.
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub version_id: Option<String>,
    #[serde(deserialize_with = "de::opt_number")]
    pub version: Option<i64>,
    #[serde(deserialize_with = "de::opt_string")]
    pub title: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub format: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub clickable: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub direction_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub direction_name: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub source_version_id: Option<String>,
    #[serde(deserialize_with = "de::opt_number")]
    pub source_version: Option<i64>,
    #[serde(deserialize_with = "de::opt_number")]
    pub iteration: Option<i64>,
    #[serde(deserialize_with = "de::opt_string")]
    pub reason: Option<String>,
}

/// The session funnel and requested/produced count shown above the tabs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignSession {
    /// `explore`, `select` or `prototype`.
    #[serde(deserialize_with = "de::string")]
    pub stage: String,
    #[serde(deserialize_with = "de::number")]
    pub requested_count: i64,
    #[serde(deserialize_with = "de::number")]
    pub produced_count: i64,
    #[serde(deserialize_with = "de::number")]
    pub iteration: i64,
    #[serde(deserialize_with = "de::vec")]
    pub selections: Vec<DirectionSelection>,
    #[serde(deserialize_with = "de::vec")]
    pub carried_forward: Vec<DirectionSelection>,
    #[serde(deserialize_with = "de::opt")]
    pub prototype: Option<Prototype>,
}

/// `DesignReviewView`, the fields the chat's header and next step read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignReview {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    /// `annotated-spec`, `html-prototype` or `generated-image`.
    #[serde(deserialize_with = "de::string")]
    pub mode: String,
    #[serde(deserialize_with = "de::string")]
    pub mode_label: String,
    /// `in_progress`, `approved`, `handed_off` or `blocked`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub stage: String,
    #[serde(deserialize_with = "de::number")]
    pub design_count: i64,
    #[serde(deserialize_with = "de::opt")]
    pub session: Option<DesignSession>,
    #[serde(deserialize_with = "de::opt_string")]
    pub awaiting_gate: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub next_stage: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_error: Option<String>,
    #[serde(deserialize_with = "de::vec")]
    pub versions: Vec<DesignVersion>,
    #[serde(deserialize_with = "de::vec")]
    pub executions: Vec<DesignExecution>,
    #[serde(deserialize_with = "de::string")]
    pub brief: String,
    #[serde(deserialize_with = "de::opt")]
    pub grounding: Option<DesignGrounding>,
    #[serde(deserialize_with = "de::vec")]
    pub gates: Vec<DesignGateDecision>,
    #[serde(deserialize_with = "de::opt")]
    pub pinned_spec: Option<DesignVersion>,
    #[serde(deserialize_with = "de::opt_string")]
    pub chosen_direction_id: Option<String>,
}

impl DesignReview {
    pub fn handed_off(&self) -> bool {
        self.status == "handed_off"
    }

    pub fn active(&self) -> Option<&DesignExecution> {
        self.executions
            .iter()
            .find(|job| matches!(job.status.as_str(), "queued" | "running"))
    }

    /// The newest turn, when it stopped on questions nobody has answered yet.
    pub fn open_questions(&self) -> Option<&DesignExecution> {
        self.executions
            .last()
            .filter(|job| job.status == "completed" && !job.questions.is_empty())
            .filter(|_| !self.handed_off())
    }

    /// The options set the canvas shows: the newest directions version.
    pub fn directions(&self) -> Option<&DesignVersion> {
        self.latest("directions")
    }

    /// The pinned spec, else the newest draft.
    pub fn shown_spec(&self) -> Option<&DesignVersion> {
        self.pinned_spec.as_ref().or_else(|| self.latest("spec"))
    }

    /// Whether an option of the current set can still be chosen (`canPick`,
    /// before the screen's own pending write).
    pub fn can_pick(&self) -> bool {
        self.directions().is_some()
            && self.chosen_direction_id.is_none()
            && !self.handed_off()
            && self.active().is_none()
    }

    /// The Current state tab's content.
    pub fn current_state(&self) -> CurrentStateView {
        let from_versions = self
            .shown_spec()
            .and_then(|v| v.artifact.current_state.clone())
            .or_else(|| {
                self.directions()
                    .and_then(|v| v.artifact.current_state.clone())
            })
            .or_else(|| {
                self.versions
                    .iter()
                    .rev()
                    .find_map(|v| v.artifact.current_state.clone())
            });
        let pack = self.grounding.as_ref();
        let state = from_versions.as_ref();
        CurrentStateView {
            provenance: state
                .and_then(|s| s.provenance.clone())
                .or_else(|| pack.and_then(|p| p.provenance.clone())),
            screenshots: match state {
                Some(state) => state.screenshots.clone(),
                None => pack
                    .map(|p| p.screens.iter().filter(|s| s.captured).cloned().collect())
                    .unwrap_or_default(),
            },
            missing: match state {
                Some(state) => state.missing.clone(),
                None => pack.map(|p| p.missing.clone()).unwrap_or_default(),
            },
            reuse: state.map(|s| s.reuse.clone()).unwrap_or_default(),
            change: state.map(|s| s.change.clone()).unwrap_or_default(),
            add: state.map(|s| s.add.clone()).unwrap_or_default(),
            new_patterns: state.map(|s| s.new_patterns.clone()).unwrap_or_default(),
            provisional: state
                .and_then(|s| s.provisional)
                .or_else(|| pack.map(|p| p.provisional))
                .unwrap_or(true),
            inventory: pack.map(|p| (p.components.len(), p.tokens.len(), p.conventions.len())),
        }
    }

    /// The canvas's grounding tag (`Grounded · abc1234`, `Provisional`,
    /// `No grounding`) and whether it is a warning.
    pub fn grounding_tag(&self) -> (String, bool) {
        match &self.grounding {
            Some(pack) => {
                let word = if pack.provisional {
                    "Provisional"
                } else {
                    "Grounded"
                };
                let label = match &pack.provenance {
                    Some(p) if !p.short_commit.is_empty() => format!("{word} · {}", p.short_commit),
                    _ => word.to_owned(),
                };
                (label, pack.provisional)
            }
            None => ("No grounding".to_owned(), true),
        }
    }

    /// The web's canvas warning, shown while grounding is missing or
    /// provisional.
    pub fn grounding_warning(&self) -> Option<String> {
        match &self.grounding {
            Some(pack) if !pack.provisional => None,
            Some(pack) => {
                let n = pack.missing.len();
                Some(format!(
                    "Grounding is provisional — {n} current-product item{} missing.",
                    plural(n)
                ))
            }
            None => Some(
                "This pass has no current-product grounding. The proposal is provisional."
                    .to_owned(),
            ),
        }
    }

    /// The newest version of `stage`.
    pub fn latest(&self, stage: &str) -> Option<&DesignVersion> {
        self.versions
            .iter()
            .filter(|version| version.stage == stage)
            .max_by(|a, b| {
                a.version
                    .cmp(&b.version)
                    .then_with(|| a.created_at.cmp(&b.created_at))
            })
    }

    /// The brief the Brief tab shows: the newest brief version the agent
    /// wrote (a revision after requested changes supersedes the earlier one),
    /// falling back to the original request until a version exists. Returns
    /// the text and a key that changes with every new version.
    pub fn current_brief(&self) -> (String, String) {
        match self
            .latest("brief")
            .filter(|version| !version.artifact.body.trim().is_empty())
        {
            Some(version) => (version.artifact.body.clone(), version.id.clone()),
            None => (self.brief.clone(), "request".to_owned()),
        }
    }

    /// The funnel strip's model. A record from an older control plane has no
    /// session and reads as an unfilled exploration rather than an error.
    pub fn session(&self) -> DesignSession {
        self.session.clone().unwrap_or_default()
    }

    /// The prototype the review can honestly show, if any.
    pub fn prototype(&self) -> Prototype {
        self.session().prototype.unwrap_or_default()
    }

    pub fn selection(&self, direction_id: &str) -> Option<DirectionSelection> {
        self.session()
            .selections
            .into_iter()
            .find(|selection| selection.direction_id == direction_id)
    }

    /// Count edits apply to unstarted work only.
    pub fn can_change_count(&self) -> bool {
        !self.handed_off() && self.active().is_none()
    }

    /// Carry-forward decisions are frozen by G2 and by a run in flight.
    pub fn can_select(&self) -> bool {
        self.directions().is_some()
            && self.chosen_direction_id.is_none()
            && !self.handed_off()
            && self.active().is_none()
    }

    /// A direction can be prototyped only when it was explicitly kept (or G2
    /// already chose it), the mode can render one, and nothing is running.
    pub fn can_prototype(&self, direction_id: &str) -> bool {
        if self.handed_off() || self.active().is_some() || self.mode != "html-prototype" {
            return false;
        }
        if self.chosen_direction_id.as_deref() == Some(direction_id) {
            return true;
        }
        self.selection(direction_id)
            .is_some_and(|selection| selection.decision == "keep")
    }
}

/// The session stage label (`Explore`, `Select`, `Prototype`).
pub fn session_stage_label(stage: &str) -> &'static str {
    match stage {
        "explore" => "Explore",
        "select" => "Select",
        "prototype" => "Prototype",
        _ => "Explore",
    }
}

/// The requested/produced pair, as the persistent session strip says it.
pub fn count_label(review: &DesignReview) -> String {
    let session = review.session();
    let iteration = if session.iteration > 0 {
        format!("Iteration {}", session.iteration)
    } else {
        "First iteration".to_owned()
    };
    format!(
        "{iteration} · requested {} · produced {}",
        session.requested_count, session.produced_count
    )
}

/// The carry-forward sentence under the stage rail.
pub fn carried_forward_label(review: &DesignReview) -> String {
    let carried = review.session().carried_forward;
    if carried.is_empty() {
        return "Nothing carried forward yet.".to_owned();
    }
    let names = carried
        .iter()
        .map(|selection| selection.direction_name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Carried forward: {names} — {} direction{} kept.",
        carried.len(),
        plural(carried.len())
    )
}

/// One direction's explicit decision, for the option card's tag.
pub fn selection_label(selection: Option<&DirectionSelection>) -> &'static str {
    match selection.map(|entry| entry.decision.as_str()) {
        Some("keep") => "Kept",
        Some("discard") => "Discarded",
        _ => "Not decided",
    }
}

pub fn prototype_state_label(state: &str) -> &'static str {
    match state {
        "available" => "Prototype ready",
        "broken" => "Prototype broken",
        "unavailable" => "No clickable prototype",
        _ => "No prototype yet",
    }
}

pub fn prototype_tone(state: &str) -> Tone {
    match state {
        "available" => Tone::Green,
        "broken" => Tone::Red,
        "unavailable" => Tone::Amber,
        _ => Tone::Faint,
    }
}

/// `design.count.set` for the next-request dialog.
pub fn count_payload(review_id: &str, count: i64) -> Value {
    json!({ "reviewId": review_id, "count": count })
}

/// `design.direction.decide` for a keep/discard button.
pub fn selection_payload(review_id: &str, direction_id: &str, decision: &str) -> Value {
    json!({
        "reviewId": review_id,
        "directionId": direction_id,
        "decision": decision,
        "note": if decision == "keep" { "Kept for the next stage." } else { "Discarded in the session." },
    })
}

/// `design.prototype.run` for a kept direction.
pub fn prototype_payload(review_id: &str, direction_id: &str) -> Value {
    json!({
        "reviewId": review_id,
        "directionId": direction_id,
        "notes": "Clickable prototype for review.",
    })
}

/// A port of the canvas's `visualOptions`: a set's options, else its
/// directions as text options, else the version itself as one option.
pub fn visual_options(version: &DesignVersion) -> Vec<DesignOption> {
    let artifact = &version.artifact;
    if !artifact.options.is_empty() {
        return artifact.options.clone();
    }
    if !artifact.directions.is_empty() {
        return artifact
            .directions
            .iter()
            .map(|direction| {
                let mut body = vec![
                    format!("## {}", direction.name),
                    String::new(),
                    direction.summary.clone(),
                    String::new(),
                ];
                body.extend(direction.tradeoffs.iter().map(|t| format!("- {t}")));
                body.push(String::new());
                body.push(format!("**Best for:** {}", direction.best_for));
                DesignOption {
                    id: direction.id.clone(),
                    name: direction.name.clone(),
                    summary: direction.summary.clone(),
                    html: None,
                    body: Some(body.join("\n")),
                }
            })
            .collect();
    }
    vec![DesignOption {
        id: version.id.clone(),
        name: artifact.title.clone(),
        summary: "This is the latest reviewed output.".to_owned(),
        html: None,
        body: Some(artifact.body.clone()),
    }]
}

/// What an option's preview area says where no live HTML preview can show
/// (written directions, and HTML off macOS).
pub fn preview_note(option: &DesignOption) -> &'static str {
    if option
        .html
        .as_deref()
        .is_some_and(|html| !html.trim().is_empty())
    {
        "HTML preview"
    } else if option
        .body
        .as_deref()
        .is_some_and(|body| !body.trim().is_empty())
    {
        "Written direction · no visual"
    } else {
        "No visual"
    }
}

/// The Choose button's wording (`CanvasOption`).
pub fn choose_label(chosen: bool, handed_off: bool) -> &'static str {
    match (handed_off, chosen) {
        (true, true) | (false, true) => "Chosen",
        (true, false) => "Not chosen",
        (false, false) => "Choose",
    }
}

/// `design.design.pick`, as the web's `useDesignChat.decide` sends it.
pub fn pick_command(review_id: &str, option: &DesignOption) -> (&'static str, Value) {
    (
        "design.design.pick",
        json!({ "reviewId": review_id, "optionId": option.id, "note": format!("Picked {}.", option.name) }),
    )
}

/// The composer draft Reference starts (`referenceInChat`).
pub fn reference_draft(option: &DesignOption) -> String {
    format!("About {} ({}): ", option.name, option.id)
}

/// The web's `DESIGN_COMPOSER`: a harness picker, no queue, interrupt or stop.
pub fn design_composer() -> ComposerSpec {
    ComposerSpec {
        attachments: true,
        queue_while_running: false,
        interrupt: false,
        stop: false,
        harness_picker: true,
        placeholder: ComposerPlaceholder {
            idle: "Reply to the design agent — answer a question, add context or ask for another pass…".to_owned(),
            running: "The design agent is working — draft your reply and send it when the stage finishes…".to_owned(),
            locked: "This design is handed off. Start a new design to keep iterating.".to_owned(),
        },
    }
}

/// The widget kind of the review's next step, pinned above the composer.
pub const NEXT_STEP: &str = "design.next";

pub const START: &str = "start";
pub const APPROVE: &str = "approve";
/// Switch the screen to its Options tab.
pub const OPEN_OPTIONS: &str = "open-options";

/// What the user can do next, as the web's `design-next-action` blocks say
/// it. `target` is what `ChatSource::decide` receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStep {
    pub text: &'static str,
    pub label: String,
    pub target: String,
    pub decision: &'static str,
}

pub fn next_step(review: &DesignReview) -> Option<NextStep> {
    if review.handed_off() || review.active().is_some() || review.open_questions().is_some() {
        return None;
    }
    if review.versions.is_empty() {
        return Some(NextStep {
            text: "The design agent will work out the brief, challenge its own assumptions and come back with four visual designs.",
            label: "Start discovery".to_owned(),
            target: "stage".to_owned(),
            decision: START,
        });
    }
    match review.awaiting_gate.as_deref()? {
        "g1" => review.latest("brief").map(|brief| NextStep {
            text: "The brief is ready. Continue to the critique and the four designs when you are happy with it.",
            label: "Approve brief & continue".to_owned(),
            target: format!("gate:g1:{}", brief.id),
            decision: APPROVE,
        }),
        "g2" => Some(NextStep {
            text: "The four designs are ready in the canvas. Pick one to pin the spec, or describe what should change to redraw the set.",
            label: "Open the options".to_owned(),
            target: "canvas".to_owned(),
            decision: OPEN_OPTIONS,
        }),
        "g3" => review.latest("spec").map(|spec| NextStep {
            text: "This design is ready to hand off with the pinned spec.",
            label: format!("Approve & hand off v{}", spec.version),
            target: format!("gate:g3:{}", spec.id),
            decision: APPROVE,
        }),
        _ => None,
    }
}

impl NextStep {
    pub fn entry(&self) -> ChatEntry {
        ChatEntry {
            key: format!("design-next:{}", self.target),
            role: ChatRole::System,
            kind: ChatEntryKind::Widget,
            widget: Some(ChatWidgetData {
                kind: WidgetKind::Other(NEXT_STEP.to_owned()),
                data: json!({
                    "text": self.text, "label": self.label,
                    "target": self.target, "decision": self.decision,
                }),
            }),
            ..Default::default()
        }
    }
}

/// The `/api/commands` call a next step makes, as `(type, payload)`. The
/// harness the composer has selected runs the stage this step starts, as it
/// does for a reply.
pub fn step_command(
    review: &DesignReview,
    target: &str,
    harness: &RequestFields,
) -> Option<(&'static str, Value)> {
    if target == "stage" {
        let stage = review.next_stage.as_deref().unwrap_or("brief");
        let mut payload = json!({ "reviewId": review.id, "stage": stage, "notes": "" });
        apply_harness(&mut payload, harness);
        return Some(("design.stage.run", payload));
    }
    let mut parts = target.strip_prefix("gate:")?.splitn(2, ':');
    let gate = parts.next()?;
    let version = parts.next().filter(|id| !id.is_empty())?;
    let note = match gate {
        "g1" => "Brief approved so discovery can continue to the designs.",
        _ => "Approved in the workspace.",
    };
    let mut payload = json!({
        "reviewId": review.id, "gate": gate, "decision": "approved",
        "versionId": version, "note": note,
    });
    apply_harness(&mut payload, harness);
    Some(("design.gate.decide", payload))
}

/// Adds the chosen harness, account and model to a design command's payload;
/// a chosen harness carries the default model sentinel, as the web's
/// `picks()` does. Nothing chosen leaves the payload to routing.
fn apply_harness(payload: &mut Value, fields: &RequestFields) {
    let harness = fields.adapter.as_deref().map(str::trim).filter(|h| !h.is_empty());
    let model = fields.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
    if let Some(harness) = harness {
        payload["harness"] = json!(harness);
        let profile = fields.profile_id.as_deref().map(str::trim);
        if let Some(profile) = profile.filter(|p| !p.is_empty()) {
            payload["profileId"] = json!(profile);
        }
    }
    if harness.is_some() || model.is_some() {
        payload["model"] = json!(model.unwrap_or(HARNESS_DEFAULT_MODEL));
    }
}

/// `design.message.send`'s payload.
pub fn message_payload(review_id: &str, text: &str, harness: &RequestFields) -> Value {
    let mut payload = json!({ "reviewId": review_id, "text": text.trim() });
    apply_harness(&mut payload, harness);
    payload
}

/// A design command's payload with what the composer has selected (see [`apply_harness`]).
pub fn with_selected_harness(mut payload: Value, fields: &RequestFields) -> Value {
    apply_harness(&mut payload, fields);
    payload
}

impl ApiClient {
    pub fn project_tasks(&self) -> ApiResult<Vec<ProjectTask>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            tasks: Vec<ProjectTask>,
        }
        self.get_json::<Body>("/api/project-tasks")
            .map(|body| body.tasks)
    }

    /// One ticket's brief: the objective the board's summary leaves out.
    pub fn project_task_brief(&self, id: &str) -> ApiResult<String> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Task {
            #[serde(deserialize_with = "de::string")]
            objective: String,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            task: Task,
        }
        self.get_json::<Body>(&format!("/api/project-tasks/{}", encode(id)))
            .map(|body| body.task.objective)
    }

    pub fn design_review(&self, id: &str) -> ApiResult<DesignReview> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            review: DesignReview,
        }
        self.get_json::<Body>(&format!("/api/design/reviews/{}", encode(id)))
            .map(|body| body.review)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, status: &str, gate: Option<&str>, updated: &str) -> ProjectTask {
        ProjectTask {
            id: id.into(),
            project_id: "p1".into(),
            kind: "design".into(),
            title: format!("Design: {id}"),
            status: status.into(),
            updated_at: updated.into(),
            design_for_task_title: None,
            design: Some(DesignTicket {
                review_id: format!("r-{id}"),
                stage: "directions".into(),
                awaiting_gate: gate.map(str::to_owned),
                status: "in_progress".into(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn tasks_sort_and_group_like_the_design_workspace() {
        let mut feature = task("feature", "backlog", None, "9");
        feature.kind = "feature".into();
        let mut other = task("other", "backlog", None, "9");
        other.project_id = "p2".into();
        let tasks = vec![
            task("old", "backlog", None, "1"),
            task("new", "backlog", None, "5"),
            task("gate", "backlog", Some("g2"), "0"),
            task("running", "in_progress", None, "0"),
            task("done", "done", None, "9"),
            task("review", "in_review", None, "3"),
            feature,
            other,
        ];
        let list = design_tasks(&tasks, Some("p1"), "");
        let ids: Vec<_> = list.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["gate", "running", "new", "review", "old", "done"]);
        let groups: Vec<_> = design_groups(&list)
            .into_iter()
            .map(|(group, tasks)| (group.label(), tasks.len()))
            .collect();
        assert_eq!(
            groups,
            [
                ("Needs you", 1),
                ("Designing", 3),
                ("In review", 1),
                ("Recent", 1)
            ]
        );
        assert_eq!(design_tasks(&tasks, None, "").len(), 7);
        assert_eq!(design_tasks(&tasks, None, "GATE").len(), 1);
        assert_eq!(empty_note(false, "", true), Some("Loading designs…"));
        assert_eq!(
            empty_note(true, "  ", true),
            Some("No designs in this view yet.")
        );
        assert_eq!(empty_note(true, "zzz", true), Some("No matching designs."));
        assert_eq!(empty_note(true, "gate", false), None);
    }

    #[test]
    fn a_blocked_design_lands_in_needs_you() {
        let mut ticket = task("d", "in_progress", None, "");
        ticket.design.as_mut().unwrap().status = "blocked".into();
        assert_eq!(DesignGroup::of(&ticket), DesignGroup::NeedsYou);
        assert_eq!(row_meta(&ticket), "Blocked · Directions");
        assert_eq!(row_tone(&ticket), Tone::Amber);
        let running = task("r", "in_progress", None, "");
        assert_eq!(DesignGroup::of(&running), DesignGroup::Designing);
    }

    #[test]
    fn search_matches_the_feature_title_too() {
        let mut ticket = task("d", "backlog", None, "");
        ticket.design_for_task_title = Some("Checkout flow".to_owned());
        let tasks = vec![ticket];
        assert_eq!(design_tasks(&tasks, None, " checkout ").len(), 1);
        assert_eq!(design_tasks(&tasks, None, "invoice").len(), 0);
    }

    #[test]
    fn rows_say_what_the_web_says() {
        let gate = task("a", "backlog", Some("g2"), "");
        assert_eq!(row_meta(&gate), "Pick a design · Directions");
        assert_eq!(row_tone(&gate), Tone::Amber);
        assert_eq!(row_tone(&task("d", "done", None, "")), Tone::Green);
        assert_eq!(row_tone(&task("e", "cancelled", None, "")), Tone::Faint);
        assert_eq!(row_tone(&task("f", "backlog", None, "")), Tone::Accent);
        assert_eq!(
            row_meta(&task("b", "backlog", Some("g1"), "")),
            "Needs your feedback · Directions"
        );
        let mut idle = task("c", "in_progress", None, "");
        assert_eq!(row_meta(&idle), "in progress · Directions");
        idle.design = None;
        assert_eq!(row_meta(&idle), "in progress · Not started");
        assert_eq!(idle.design_title(), "c");
    }

    fn review(gate: Option<&str>) -> DesignReview {
        DesignReview {
            id: "r1".into(),
            status: "in_progress".into(),
            awaiting_gate: gate.map(str::to_owned),
            versions: vec![
                DesignVersion {
                    id: "b1".into(),
                    stage: "brief".into(),
                    version: 1,
                    created_at: "1".into(),
                    ..Default::default()
                },
                DesignVersion {
                    id: "b2".into(),
                    stage: "brief".into(),
                    version: 2,
                    created_at: "2".into(),
                    ..Default::default()
                },
                DesignVersion {
                    id: "s1".into(),
                    stage: "spec".into(),
                    version: 3,
                    created_at: "3".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn a_next_step_runs_on_the_selected_harness() {
        let harness = RequestFields {
            adapter: Some("claude".into()),
            profile_id: Some("prof_work".into()),
            model: Some("opus".into()),
        };
        let (_, stage) = step_command(&review(None), "stage", &harness).unwrap();
        assert_eq!(stage["harness"], "claude");
        assert_eq!(stage["profileId"], "prof_work");
        assert_eq!(stage["model"], "opus");
        let (_, gate) = step_command(&review(Some("g1")), "gate:g1:v1", &harness).unwrap();
        assert_eq!(gate["harness"], "claude");
        let (_, plain) = step_command(&review(None), "stage", &RequestFields::default()).unwrap();
        assert!(plain.get("harness").is_none() && plain.get("model").is_none());
    }

    #[test]
    fn a_prototype_runs_on_the_selected_harness() {
        let chosen = RequestFields {
            adapter: Some("codex".into()),
            profile_id: Some("prof_work".into()),
            model: None,
        };
        let payload = with_selected_harness(prototype_payload("r1", "d1"), &chosen);
        assert_eq!(payload["harness"], "codex");
        assert_eq!(payload["profileId"], "prof_work");
        assert_eq!(payload["model"], json!(HARNESS_DEFAULT_MODEL));
        assert_eq!(
            with_selected_harness(prototype_payload("r1", "d1"), &RequestFields::default()),
            prototype_payload("r1", "d1")
        );
    }

    #[test]
    fn the_next_step_follows_the_pending_gate() {
        let g1 = next_step(&review(Some("g1"))).unwrap();
        assert_eq!(g1.target, "gate:g1:b2");
        let (kind, payload) = step_command(&review(Some("g1")), &g1.target, &RequestFields::default()).unwrap();
        assert_eq!(kind, "design.gate.decide");
        assert_eq!(payload["versionId"], "b2");
        assert_eq!(payload["gate"], "g1");
        assert_eq!(
            next_step(&review(Some("g2"))).unwrap().decision,
            OPEN_OPTIONS
        );
        assert_eq!(
            next_step(&review(Some("g3"))).unwrap().label,
            "Approve & hand off v3"
        );
        assert_eq!(next_step(&review(None)), None);

        let mut fresh = review(None);
        fresh.versions.clear();
        let start = next_step(&fresh).unwrap();
        let (kind, payload) = step_command(&fresh, &start.target, &RequestFields::default()).unwrap();
        assert_eq!(
            (kind, payload["stage"].as_str()),
            ("design.stage.run", Some("brief"))
        );

        let mut busy = review(Some("g1"));
        busy.executions.push(DesignExecution {
            status: "running".into(),
            ..Default::default()
        });
        assert_eq!(next_step(&busy), None);
        let mut done = review(Some("g3"));
        done.status = "handed_off".into();
        assert_eq!(next_step(&done), None);
        assert_eq!(step_command(&done, "gate:g1:", &RequestFields::default()), None);
    }

    #[test]
    fn open_questions_replace_the_next_step_until_a_later_turn() {
        let asked = || DesignExecution {
            id: "t1".into(),
            status: "completed".into(),
            questions: vec![questions::DesignQuestion {
                id: "q1".into(),
                prompt: "Which tier?".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut fresh = review(None);
        fresh.versions.clear();
        fresh.executions.push(asked());
        assert_eq!(
            fresh.open_questions().map(|job| job.id.as_str()),
            Some("t1")
        );
        assert_eq!(next_step(&fresh), None);

        let mut answered = fresh.clone();
        answered.executions.push(DesignExecution {
            id: "t2".into(),
            status: "running".into(),
            ..Default::default()
        });
        assert_eq!(answered.open_questions(), None);

        let mut failed = review(Some("g1"));
        failed.executions.push(DesignExecution {
            status: "failed".into(),
            ..asked()
        });
        assert_eq!(failed.open_questions(), None);
        assert!(next_step(&failed).is_some());

        let parsed: DesignReview = serde_json::from_value(json!({
            "executions": [{ "id": "t1", "status": "completed",
                "questions": [{ "id": "q1", "prompt": "Which tier?", "options": ["Free", "Pro"] }] }],
        }))
        .unwrap();
        assert_eq!(
            parsed.open_questions().unwrap().questions[0].options,
            vec!["Free", "Pro"]
        );
    }

    #[test]
    fn a_message_carries_the_chosen_harness_with_the_default_model() {
        assert_eq!(
            message_payload(
                "r1",
                " hi ",
                &RequestFields::default(),
            ),
            json!({ "reviewId": "r1", "text": "hi" })
        );
        assert_eq!(
            message_payload(
                "r1",
                "hi",
                &RequestFields { adapter: Some("claude".into()), ..Default::default() },
            ),
            json!({ "reviewId": "r1", "text": "hi", "harness": "claude", "model": "default" })
        );
        assert_eq!(
            message_payload(
                "r1",
                "hi",
                &RequestFields { adapter: Some("claude".into()), model: Some("opus".into()), ..Default::default() },
            ),
            json!({ "reviewId": "r1", "text": "hi", "harness": "claude", "model": "opus" })
        );
        assert_eq!(
            message_payload(
                "r1",
                "hi",
                &RequestFields { model: Some("opus".into()), ..Default::default() },
            ),
            json!({ "reviewId": "r1", "text": "hi", "model": "opus" })
        );
        assert_eq!(
            message_payload(
                "r1",
                "hi",
                &RequestFields { adapter: Some("claude".into()), profile_id: Some("prof_work".into()), model: Some("opus".into()), ..Default::default() },
            ),
            json!({ "reviewId": "r1", "text": "hi", "harness": "claude", "profileId": "prof_work", "model": "opus" })
        );
    }

    #[test]
    fn reviews_parse_leniently() {
        let review: DesignReview = serde_json::from_value(json!({
            "id": "r1", "status": "in_progress", "awaitingGate": null, "nextStage": "critique",
            "versions": [{ "id": "v", "stage": "brief", "version": 1, "createdAt": "x", "artifact": {} }, 7],
            "executions": [{ "id": "e", "stage": "brief", "status": "queued", "progress": "" }]
        }))
        .unwrap();
        assert_eq!(review.versions.len(), 1);
        assert_eq!(review.active().map(|e| e.id.as_str()), Some("e"));
        assert_eq!(review.next_stage.as_deref(), Some("critique"));
    }

    #[test]
    fn the_board_groups_a_project_into_the_web_columns_in_order() {
        let tasks: Vec<ProjectTask> = serde_json::from_value(json!([
            { "id": "b2", "projectId": "p1", "status": "backlog", "sortOrder": 2, "createdAt": "1" },
            { "id": "b1", "projectId": "p1", "status": "backlog", "sortOrder": 1.5, "createdAt": "9" },
            { "id": "b0", "projectId": "p1", "status": "backlog", "sortOrder": 2, "createdAt": "0" },
            { "id": "r", "projectId": "p1", "status": "in_review", "sortOrder": null },
            { "id": "x", "projectId": "p2", "status": "backlog" },
            { "id": "odd", "projectId": "p1", "status": "someday" }
        ]))
        .unwrap();
        let columns = board_columns(&tasks, "p1");
        let labels: Vec<_> = columns.iter().map(|(c, _)| c.label).collect();
        assert_eq!(
            labels,
            [
                "Backlog",
                "Planned",
                "In Progress",
                "In Review",
                "Done",
                "Cancelled"
            ]
        );
        let ids = |ix: usize| {
            columns[ix]
                .1
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0), ["b1", "b0", "b2"]);
        assert_eq!(ids(3), ["r"]);
        assert!(ids(1).is_empty());
        assert_eq!(columns.iter().map(|(_, t)| t.len()).sum::<usize>(), 4);
    }

    #[test]
    fn a_task_shows_the_newest_run_screenshots_or_its_missing_evidence() {
        let shot = |id: &str| json!({ "id": id, "name": "s.png", "mimeType": "image/png", "size": 1, "caption": "" });
        let task: ProjectTask = serde_json::from_value(json!({
            "id": "t", "kind": "feature",
            "workstreams": [
                { "id": "w3", "status": "done", "resultImages": [],
                  "resultVisualEvidence": { "status": "not_visual", "text": "Not a visual change." } },
                { "id": "w2", "status": "done", "resultImages": [shot("a"), { "id": "" }],
                  "resultVisualEvidence": { "status": "attached", "text": "Visual change." } },
                { "id": "w1", "status": "done", "resultImages": [shot("old")] }
            ]
        }))
        .unwrap();
        let visuals = task.result_visuals();
        assert_eq!(
            visuals
                .images
                .iter()
                .map(|i| i.id.as_str())
                .collect::<Vec<_>>(),
            ["a"]
        );
        assert_eq!(visuals.evidence.unwrap().status, "attached");

        let missing: ProjectTask = serde_json::from_value(json!({
            "id": "t", "kind": "feature",
            "workstreams": [{ "id": "w1", "status": "done", "resultImages": "junk",
              "resultVisualEvidence": { "status": "missing", "text": "Visual evidence missing." } }]
        }))
        .unwrap();
        let visuals = missing.result_visuals();
        assert!(visuals.images.is_empty());
        assert!(visuals.evidence.unwrap().missing());

        let legacy: ProjectTask = serde_json::from_value(
            json!({ "id": "t", "workstreams": [{ "id": "w1", "status": "done" }] }),
        )
        .unwrap();
        assert!(legacy.result_visuals().is_quiet());
    }

    #[test]
    fn board_cards_say_what_the_web_says() {
        let mut card: ProjectTask = serde_json::from_value(json!({
            "id": "t", "kind": "feature", "externalSource": "linear", "externalIdentifier": "KAD-7",
            "delivery": { "source": "linear" },
            "progress": { "total": 3, "needsAction": 1 },
            "workstreams": [{ "id": "w1", "status": "done" }, { "id": "w2", "status": "running" }],
            "stats": { "filesChanged": 0 }
        }))
        .unwrap();
        assert_eq!(card.source_label(), "Linear · KAD-7");
        assert_eq!(card.progress_label(), "1/3 sub-tasks");
        assert_eq!(card.stats_label(), "1 need action");
        card.stats.files_changed = 2;
        card.stats.additions = 5;
        assert_eq!(card.stats_label(), "2 files +5 −0");
        card.delivery = Some(TaskDelivery {
            source: "platform".into(),
        });
        assert_eq!(card.source_label(), "Platform");
        card.kind = "design".into();
        assert_eq!(card.progress_label(), "Design · not started");
        card.design = Some(DesignTicket {
            stage: "directions".into(),
            awaiting_gate: Some("g2".into()),
            ..Default::default()
        });
        assert_eq!(card.progress_label(), "Design · directions · G2 pending");
    }

    #[test]
    fn design_tabs_round_trip_and_open_from_history() {
        for tab in DesignTab::ALL {
            assert_eq!(DesignTab::parse(Some(tab.key())), tab);
            assert_eq!(DesignTab::ALL[tab.index()], tab);
        }
        assert_eq!(DesignTab::parse(None), DesignTab::Conversation);
        assert_eq!(DesignTab::for_stage("directions"), DesignTab::Options);
        assert_eq!(DesignTab::for_stage("spec"), DesignTab::Spec);
        assert_eq!(DesignTab::for_stage("critique"), DesignTab::Brief);
    }

    fn set(version: i64, artifact: Value) -> DesignVersion {
        DesignVersion {
            id: format!("d{version}"),
            stage: "directions".into(),
            version,
            artifact: serde_json::from_value(artifact).unwrap(),
            ..Default::default()
        }
    }

    #[test]
    fn brief_tab_shows_the_newest_brief_version() {
        let mut review = review(None);
        review.brief = "original request".into();
        assert_eq!(review.current_brief().0, "original request");
        for n in 1..=2 {
            let mut v = set(n, json!({ "body": format!("brief v{n}") }));
            v.stage = "brief".into();
            review.versions.push(v);
        }
        assert_eq!(review.current_brief(), ("brief v2".into(), "d2".into()));
    }

    #[test]
    fn options_come_from_the_newest_set_and_fall_back_like_the_canvas() {
        let mut review = review(None);
        review.versions.push(set(
            1,
            json!({ "options": [{ "id": "o1", "name": "Old", "summary": "s" }] }),
        ));
        review.versions.push(set(
            2,
            json!({ "title": "Set", "options": [
                { "id": "a", "name": "Alpha", "summary": "One", "html": "<p>x</p>" },
                { "id": "b", "name": "Beta", "summary": "Two", "body": "words" },
                { "id": "c", "name": "Gamma", "summary": "Three" }
            ] }),
        ));
        let shown = review.directions().unwrap();
        assert_eq!(shown.version, 2);
        let options = visual_options(shown);
        assert_eq!(
            options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(preview_note(&options[0]), "HTML preview");
        assert_eq!(preview_note(&options[1]), "Written direction · no visual");
        assert_eq!(preview_note(&options[2]), "No visual");
        assert!(review.can_pick());
        let (kind, payload) = pick_command("r1", &options[0]);
        assert_eq!(kind, "design.design.pick");
        assert_eq!(
            payload,
            json!({ "reviewId": "r1", "optionId": "a", "note": "Picked Alpha." })
        );
        assert_eq!(reference_draft(&options[1]), "About Beta (b): ");
        assert_eq!(choose_label(false, false), "Choose");
        assert_eq!(choose_label(true, false), "Chosen");
        assert_eq!(choose_label(false, true), "Not chosen");

        review.chosen_direction_id = Some("a".into());
        assert!(!review.can_pick());

        let directions = set(
            3,
            json!({ "directions": [{ "id": "d", "name": "Dense", "summary": "S", "tradeoffs": ["t1"], "bestFor": "pros" }] }),
        );
        let fallback = visual_options(&directions);
        assert_eq!(fallback[0].name, "Dense");
        assert_eq!(
            fallback[0].body.as_deref(),
            Some("## Dense\n\nS\n\n- t1\n\n**Best for:** pros")
        );
        let plain = set(4, json!({ "title": "Only", "body": "text" }));
        assert_eq!(
            visual_options(&plain)[0].summary,
            "This is the latest reviewed output."
        );
    }

    #[test]
    fn the_session_funnel_carries_counts_selections_and_a_prototype() {
        let review: DesignReview = serde_json::from_value(json!({
            "id": "r1",
            "mode": "html-prototype",
            "modeLabel": "Interactive HTML prototype",
            "status": "in_progress",
            "designCount": 2,
            "session": {
                "stage": "select",
                "requestedCount": 2,
                "producedCount": 2,
                "iteration": 2,
                "selections": [
                    { "directionId": "a", "directionName": "Alpha", "decision": "keep", "versionId": "d2", "version": 2, "decidedAt": "2" },
                    { "directionId": "b", "directionName": "Beta", "decision": "discard", "versionId": "d2", "version": 2, "decidedAt": "3" }
                ],
                "carriedForward": [
                    { "directionId": "a", "directionName": "Alpha", "decision": "keep", "versionId": "d2", "version": 2, "decidedAt": "2" }
                ],
                "prototype": {
                    "state": "unavailable",
                    "label": "Prototype",
                    "clickable": false,
                    "reason": "No prototype yet."
                }
            },
            "versions": [
                { "id": "d2", "stage": "directions", "version": 2, "createdAt": "1", "artifact": {
                    "directions": [{ "id": "a", "name": "Alpha" }, { "id": "b", "name": "Beta" }],
                    "options": [{ "id": "a", "name": "Alpha" }, { "id": "b", "name": "Beta" }]
                } }
            ]
        }))
        .unwrap();
        assert_eq!(review.session().stage, "select");
        assert_eq!(session_stage_label(&review.session().stage), "Select");
        assert_eq!(
            count_label(&review),
            "Iteration 2 · requested 2 · produced 2"
        );
        assert_eq!(
            carried_forward_label(&review),
            "Carried forward: Alpha — 1 direction kept."
        );
        assert_eq!(selection_label(review.selection("a").as_ref()), "Kept");
        assert_eq!(selection_label(review.selection("b").as_ref()), "Discarded");
        assert!(review.can_select());
        assert!(review.can_prototype("a"));
        assert!(!review.can_prototype("b"));
        assert_eq!(review.prototype().state, "unavailable");
        assert_eq!(prototype_state_label("available"), "Prototype ready");
        assert_eq!(prototype_tone("broken"), Tone::Red);
        assert!(review.can_change_count());
        assert_eq!(
            count_payload("r1", 3),
            json!({ "reviewId": "r1", "count": 3 })
        );
        assert_eq!(
            selection_payload("r1", "a", "keep")["decision"],
            json!("keep")
        );
        assert_eq!(prototype_payload("r1", "a")["directionId"], json!("a"));
    }

    #[test]
    fn a_prototype_link_is_parsed_from_the_artifact() {
        let version: DesignVersion = serde_json::from_value(json!({
            "id": "s1", "stage": "spec", "version": 1, "artifactId": "x",
            "artifact": {
                "format": "html", "title": "Interactive prototype", "body": "<html></html>",
                "prototype": {
                    "prototype": true, "label": "Prototype",
                    "directionId": "a", "directionName": "Alpha",
                    "sourceVersionId": "d2", "sourceVersion": 2, "iteration": 2
                }
            }
        }))
        .unwrap();
        let link = version.artifact.prototype.unwrap();
        assert_eq!(link.direction_id, "a");
        assert_eq!(link.source_version, 2);
        assert_eq!(link.iteration, 2);
    }

    #[test]
    fn grounding_is_provisional_until_a_pack_says_otherwise() {
        let mut review = review(None);
        assert_eq!(review.grounding_tag(), ("No grounding".to_owned(), true));
        assert!(review
            .grounding_warning()
            .unwrap()
            .contains("no current-product grounding"));
        assert!(review.current_state().provisional);
        review.grounding = Some(
            serde_json::from_value(json!({
                "provisional": true,
                "provenance": { "repository": { "name": "app" }, "ref": "main", "shortCommit": "abc1234", "capturedAt": "now" },
                "screens": [{ "id": "s", "name": "Home", "route": "/", "captured": true }, { "id": "t", "name": "Gone", "captured": false }],
                "missing": [{ "kind": "screen", "detail": "Settings" }, { "kind": "token", "detail": "x" }],
                "components": [{ "name": "Button", "path": "b.tsx" }]
            }))
            .unwrap(),
        );
        assert_eq!(
            review.grounding_tag(),
            ("Provisional · abc1234".to_owned(), true)
        );
        assert_eq!(
            review.grounding_warning().as_deref(),
            Some("Grounding is provisional — 2 current-product items missing.")
        );
        let state = review.current_state();
        assert_eq!(state.screenshots.len(), 1);
        assert_eq!(state.inventory, Some((1, 0, 0)));
        assert_eq!(state.provenance.unwrap().git_ref, "main");

        review.versions.push(set(
            5,
            json!({ "currentState": { "screenshots": [], "reuse": ["Button"], "provisional": false } }),
        ));
        let state = review.current_state();
        assert_eq!(state.reuse, ["Button"]);
        assert!(!state.provisional);
        assert!(state.screenshots.is_empty());
        assert_eq!(state.provenance.unwrap().short_commit, "abc1234");
        review.grounding.as_mut().unwrap().provisional = false;
        assert_eq!(review.grounding_warning(), None);
    }
}
