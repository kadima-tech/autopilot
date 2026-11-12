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
use crate::de;
use crate::present::Tone;
use serde::Deserialize;
use serde_json::{json, Value};

/// The model sentinel a concrete harness choice carries (`HARNESS_DEFAULT_MODEL`).
pub const HARNESS_DEFAULT_MODEL: &str = "default";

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

/// A project task, the fields the design list reads (`ProjectTaskSummary`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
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
    #[serde(deserialize_with = "de::opt")]
    pub design: Option<DesignTicket>,
    #[serde(deserialize_with = "de::number")]
    pub sort_order: i64,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    pub progress: TaskProgress,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskProgress {
    #[serde(deserialize_with = "de::number")]
    pub needs_action: i64,
}

impl ProjectTask {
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
        if task.awaiting().is_some() {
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
        if task.awaiting().is_some() {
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
        None => task.status.replace('_', " "),
    };
    let stage = task
        .design
        .as_ref()
        .map(|design| stage_label(&design.stage))
        .unwrap_or("Not started");
    format!("{status} · {stage}")
}

/// Port of the web's row `statusTone`.
pub fn row_tone(task: &ProjectTask) -> Tone {
    if task.awaiting().is_some() {
        Tone::Amber
    } else {
        match task.status.as_str() {
            "done" => Tone::Green,
            "cancelled" => Tone::Faint,
            "in_review" => Tone::Accent,
            _ => Tone::Normal,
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
    #[serde(deserialize_with = "de::string")]
    pub mode_label: String,
    /// `in_progress`, `approved`, `handed_off` or `blocked`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub stage: String,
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
}

/// The web's `DESIGN_COMPOSER`: a harness picker, no queue, interrupt or stop.
pub fn design_composer() -> ComposerSpec {
    ComposerSpec {
        attachments: false,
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
pub const OPEN_IN_WEB: &str = "open-in-web";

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
    if review.handed_off() || review.active().is_some() {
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
            label: "Open the options in web".to_owned(),
            target: "canvas".to_owned(),
            decision: OPEN_IN_WEB,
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

/// The `/api/commands` call a next step makes, as `(type, payload)`.
pub fn step_command(review: &DesignReview, target: &str) -> Option<(&'static str, Value)> {
    if target == "stage" {
        let stage = review.next_stage.as_deref().unwrap_or("brief");
        return Some((
            "design.stage.run",
            json!({ "reviewId": review.id, "stage": stage, "notes": "" }),
        ));
    }
    let mut parts = target.strip_prefix("gate:")?.splitn(2, ':');
    let gate = parts.next()?;
    let version = parts.next().filter(|id| !id.is_empty())?;
    let note = match gate {
        "g1" => "Brief approved so discovery can continue to the designs.",
        _ => "Approved in the workspace.",
    };
    Some((
        "design.gate.decide",
        json!({
            "reviewId": review.id, "gate": gate, "decision": "approved",
            "versionId": version, "note": note,
        }),
    ))
}

/// `design.message.send`'s payload; a chosen harness carries the default
/// model sentinel, as the web's `picks()` does.
pub fn message_payload(review_id: &str, text: &str, harness: Option<&str>) -> Value {
    let mut payload = json!({ "reviewId": review_id, "text": text.trim() });
    if let Some(harness) = harness.map(str::trim).filter(|h| !h.is_empty()) {
        payload["harness"] = json!(harness);
        payload["model"] = json!(HARNESS_DEFAULT_MODEL);
    }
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
    }

    #[test]
    fn rows_say_what_the_web_says() {
        let gate = task("a", "backlog", Some("g2"), "");
        assert_eq!(row_meta(&gate), "Pick a design · Directions");
        assert_eq!(row_tone(&gate), Tone::Amber);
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
                },
                DesignVersion {
                    id: "b2".into(),
                    stage: "brief".into(),
                    version: 2,
                    created_at: "2".into(),
                },
                DesignVersion {
                    id: "s1".into(),
                    stage: "spec".into(),
                    version: 3,
                    created_at: "3".into(),
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn the_next_step_follows_the_pending_gate() {
        let g1 = next_step(&review(Some("g1"))).unwrap();
        assert_eq!(g1.target, "gate:g1:b2");
        let (kind, payload) = step_command(&review(Some("g1")), &g1.target).unwrap();
        assert_eq!(kind, "design.gate.decide");
        assert_eq!(payload["versionId"], "b2");
        assert_eq!(payload["gate"], "g1");
        assert_eq!(
            next_step(&review(Some("g2"))).unwrap().decision,
            OPEN_IN_WEB
        );
        assert_eq!(
            next_step(&review(Some("g3"))).unwrap().label,
            "Approve & hand off v3"
        );
        assert_eq!(next_step(&review(None)), None);

        let mut fresh = review(None);
        fresh.versions.clear();
        let start = next_step(&fresh).unwrap();
        let (kind, payload) = step_command(&fresh, &start.target).unwrap();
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
        assert_eq!(step_command(&done, "gate:g1:"), None);
    }

    #[test]
    fn a_message_carries_the_chosen_harness_with_the_default_model() {
        assert_eq!(
            message_payload("r1", " hi ", None),
            json!({ "reviewId": "r1", "text": "hi" })
        );
        assert_eq!(
            message_payload("r1", "hi", Some("claude")),
            json!({ "reviewId": "r1", "text": "hi", "harness": "claude", "model": "default" })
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
}
