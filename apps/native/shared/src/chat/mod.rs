//! The unified chat model, mirroring `packages/contracts/src/chat.ts`.
//!
//! Every chat surface (a workstream, a PM conversation, a breakout, a design
//! review) is described by a [`ChatSpec`] and rendered from [`ChatEntry`]
//! rows. Field names follow the contract (camelCase on the wire) and every
//! reader is lenient: an unknown widget kind or role still parses, so a newer
//! server never blanks an older native client.
//!
//! The control plane projects every chat's entries (`/api/chat/:surface/:id`),
//! so there is no projector here.

pub mod a2ui;
pub mod activity;
pub mod choice;
pub mod config;
pub mod drafts;
pub mod labels;
pub mod pending;
pub mod status;
pub mod tool;
pub mod workstream;

use crate::de;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::HashSet;
use std::fmt;

pub use config::{
    revoke_payload, save_payload, ConfigurationRequestView, ConfigurationScope, CONFIGURATION_MASK,
    MAX_CONFIGURATION_VALUE,
};
pub use pending::{held_line, Delivery, DeliveryMode, PendingAction, PendingMessage};
pub use autopilot_contracts::chat::latest_thinking_line;
pub use activity::{activity_failed, activity_ticking, group_title, running_calls};
pub use drafts::Drafts;
pub use labels::RoleLabels;
pub use status::{
    transcript_shows_error, turn_status, StatusFacts, StatusKind, StatusLine, TurnPhase, TurnStatus,
};
pub use tool::{ToolBody, ToolCall, ToolContent, ToolMeta};
pub use workstream::workstream_composer;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatSurface {
    #[default]
    Workstream,
    Planning,
    Breakout,
    Design,
    Supervisor,
    Canvas,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatRef {
    pub surface: ChatSurface,
    #[serde(deserialize_with = "de::string")]
    pub id: String,
}

/// `WidgetKind`. Kinds this client does not know yet keep their name in
/// [`WidgetKind::Other`], so a registry can still dispatch (or fall back).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WidgetKind {
    Approval,
    RunStatus,
    RunProgress,
    ToolCall,
    Diff,
    FileChanged,
    GitCommit,
    TestResult,
    Image,
    Change,
    PlanningAction,
    PlanningRefinement,
    PlanningBreakout,
    PlanningFocus,
    ConfigRequest,
    PlanningMemory,
    PmReport,
    AgentThread,
    DesignBrief,
    DesignStage,
    DesignQuestion,
    DesignGate,
    DesignOptions,
    Error,
    Other(String),
}

impl WidgetKind {
    const KNOWN: [WidgetKind; 24] = [
        WidgetKind::Approval,
        WidgetKind::RunStatus,
        WidgetKind::RunProgress,
        WidgetKind::ToolCall,
        WidgetKind::Diff,
        WidgetKind::FileChanged,
        WidgetKind::GitCommit,
        WidgetKind::TestResult,
        WidgetKind::Image,
        WidgetKind::Change,
        WidgetKind::PlanningAction,
        WidgetKind::PlanningRefinement,
        WidgetKind::PlanningBreakout,
        WidgetKind::PlanningFocus,
        WidgetKind::ConfigRequest,
        WidgetKind::PlanningMemory,
        WidgetKind::PmReport,
        WidgetKind::AgentThread,
        WidgetKind::DesignBrief,
        WidgetKind::DesignStage,
        WidgetKind::DesignQuestion,
        WidgetKind::DesignGate,
        WidgetKind::DesignOptions,
        WidgetKind::Error,
    ];

    pub fn as_str(&self) -> &str {
        match self {
            WidgetKind::Approval => "approval",
            WidgetKind::RunStatus => "run.status",
            WidgetKind::RunProgress => "run.progress",
            WidgetKind::ToolCall => "tool.call",
            WidgetKind::Diff => "diff",
            WidgetKind::FileChanged => "file.changed",
            WidgetKind::GitCommit => "git.commit",
            WidgetKind::TestResult => "test.result",
            WidgetKind::Image => "image",
            WidgetKind::Change => "change",
            WidgetKind::PlanningAction => "planning.action",
            WidgetKind::PlanningRefinement => "planning.refinement",
            WidgetKind::PlanningBreakout => "planning.breakout",
            WidgetKind::PlanningFocus => "planning.focus",
            WidgetKind::ConfigRequest => "config.request",
            WidgetKind::PlanningMemory => "planning.memory",
            WidgetKind::PmReport => "pm.report",
            WidgetKind::AgentThread => "agent.thread",
            WidgetKind::DesignBrief => "design.brief",
            WidgetKind::DesignStage => "design.stage",
            WidgetKind::DesignQuestion => "design.question",
            WidgetKind::DesignGate => "design.gate",
            WidgetKind::DesignOptions => "design.options",
            WidgetKind::Error => "error",
            WidgetKind::Other(kind) => kind,
        }
    }

    pub fn parse(kind: &str) -> Self {
        Self::KNOWN
            .iter()
            .find(|known| known.as_str() == kind)
            .cloned()
            .unwrap_or_else(|| WidgetKind::Other(kind.to_owned()))
    }
}

impl fmt::Display for WidgetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for WidgetKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for WidgetKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(WidgetKind::parse(&de::string(deserializer)?))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HarnessPolicySpec {
    pub allow_open_shell: bool,
    pub allow_per_turn_override: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qualify: Option<String>,
    pub inherit_from_previous_turn: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComposerPlaceholder {
    #[serde(deserialize_with = "de::string")]
    pub idle: String,
    #[serde(deserialize_with = "de::string")]
    pub running: String,
    #[serde(deserialize_with = "de::string")]
    pub locked: String,
}

/// Enter sends, Shift+Enter inserts a newline and Cmd+Enter sends now
/// (interrupting) on every surface.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ComposerSpec {
    pub attachments: bool,
    pub queue_while_running: bool,
    pub interrupt: bool,
    pub stop: bool,
    pub harness_picker: bool,
    pub placeholder: ComposerPlaceholder,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChatOutputSpec {
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub file: String,
    #[serde(deserialize_with = "de::number")]
    pub max_bytes: i64,
}

/// What a chat is: which harnesses may run it, the tools and system-prompt
/// parts it is granted (server-side; carried here for display), the widgets
/// it can render and how its composer behaves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChatSpec {
    pub surface: ChatSurface,
    pub harness: HarnessPolicySpec,
    #[serde(deserialize_with = "de::vec")]
    pub tools: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub prompt: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub widgets: Vec<WidgetKind>,
    pub composer: ComposerSpec,
    #[serde(deserialize_with = "de::string")]
    pub workspace: String,
    #[serde(deserialize_with = "de::string")]
    pub session: String,
    #[serde(deserialize_with = "de::opt", skip_serializing_if = "Option::is_none")]
    pub output: Option<ChatOutputSpec>,
    #[serde(deserialize_with = "de::string")]
    pub activity: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChatTurnState {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    /// `queued`, `running`, `completed`, `failed`, `cancelled` or
    /// `pending_approval`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub adapter: String,
    #[serde(deserialize_with = "de::string")]
    pub model: String,
    /// The imported account the turn ran under; `None` for the ambient config.
    #[serde(deserialize_with = "de::opt_string")]
    pub profile_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub error: Option<String>,
    /// Why a queued turn has not started, when the control plane knows.
    #[serde(deserialize_with = "de::opt_string")]
    pub waiting: Option<String>,
}

impl ChatTurnState {
    /// The turn still occupies the chat: a new message queues behind it.
    pub fn is_active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "queued" | "running" | "leased" | "pending_approval"
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    User,
    Agent,
    #[default]
    #[serde(other)]
    System,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatEntryKind {
    #[default]
    Text,
    Thinking,
    Activity,
    Widget,
    #[serde(other)]
    Unknown,
}

/// A folded burst of work: tool calls, thinking, progress, file changes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChatActivity {
    /// What the collapsed row shows: the latest action while live, the
    /// summary once finished.
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    /// Actions in the burst; a streamed reasoning chain counts once.
    #[serde(deserialize_with = "de::number")]
    pub events: i64,
    #[serde(deserialize_with = "de::string")]
    pub latest: String,
    #[serde(deserialize_with = "de::string")]
    pub summary: String,
    pub live: bool,
    #[serde(deserialize_with = "de::string")]
    pub duration: String,
    #[serde(deserialize_with = "de::vec")]
    pub entries: Vec<ChatEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatWidgetData {
    #[serde(rename = "type")]
    pub kind: WidgetKind,
    pub data: Value,
}

impl Default for ChatWidgetData {
    fn default() -> Self {
        Self {
            kind: WidgetKind::Other(String::new()),
            data: Value::Null,
        }
    }
}

/// The text of an approval's two buttons; `decline` is `None` when it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalLabels {
    pub approve: String,
    pub decline: Option<String>,
}

impl ChatWidgetData {
    /// A string field of the widget's data, `""` when absent.
    pub fn text(&self, key: &str) -> String {
        de::text(self.data.get(key))
    }

    pub fn flag(&self, key: &str) -> bool {
        matches!(self.data.get(key), Some(Value::Bool(true)))
    }

    /// What "Always allow" on a tool approval would allow (`pnpm install`,
    /// `WebFetch`), or `None` when the request cannot be remembered. Port of
    /// `toolApprovalRuleLabel` in `packages/contracts/src/tool-approval.ts`.
    pub fn always_allow_label(&self) -> Option<String> {
        if !self.is_tool_approval() {
            return None;
        }
        let rule = self.data.get("scope")?.get("rule")?.as_str()?;
        let label = rule
            .strip_prefix("bash:")
            .or_else(|| rule.strip_prefix("tool:"))
            .unwrap_or(rule);
        (!label.is_empty()).then(|| label.to_owned())
    }

    /// The labels of an approval's two actions. An approval that names its own
    /// (`scope.approveLabel`, e.g. an environment identity or a single write)
    /// shows them; its decline is hidden when `scope.declineLabel` is null, as
    /// on a needs-you follow-up that has one action only.
    pub fn approval_labels(&self) -> ApprovalLabels {
        let scope = self.data.get("scope");
        let named = |key: &str| scope.and_then(|scope| scope.get(key));
        let approve = de::text(named("approveLabel"));
        let decline = match named("declineLabel") {
            Some(Value::Null) => None,
            other => Some(de::text(other)).filter(|label| !label.is_empty()),
        };
        ApprovalLabels {
            approve: if approve.is_empty() {
                "Approve".to_owned()
            } else {
                approve
            },
            decline: if self
                .data
                .get("scope")
                .is_some_and(|scope| scope.get("approveLabel").is_some())
            {
                decline
            } else {
                Some(decline.unwrap_or_else(|| "Deny".to_owned()))
            },
        }
    }

    /// The label of an approval's "answer" action (`scope.answerLabel`): the
    /// user replies in the composer and the agent reads it. `None` when the
    /// approval takes no answer.
    pub fn approval_answer_label(&self) -> Option<String> {
        Some(de::text(self.data.get("scope").and_then(|scope| scope.get("answerLabel")))).filter(|label| !label.is_empty())
    }

    /// An approval no auto-approve setting can decide (`scope.alwaysAsk`).
    pub fn always_asks(&self) -> bool {
        matches!(
            self.data
                .get("scope")
                .and_then(|scope| scope.get("alwaysAsk")),
            Some(Value::Bool(true))
        )
    }

    /// An approval whose every detail line must be read before deciding
    /// (`scope.fullDetail`), such as a credential written into a file: the
    /// card shows its detail in full instead of two clamped lines.
    pub fn shows_full_detail(&self) -> bool {
        matches!(self.data.get("scope").and_then(|scope| scope.get("fullDetail")), Some(Value::Bool(true)))
    }

    /// A harness asking before a tool call: the approval that "Always allow"
    /// and "Auto-approve all" apply to.
    pub fn is_tool_approval(&self) -> bool {
        self.text("action") == "tool"
    }

    /// Whether the card offers "Auto-approve all": a tool approval that
    /// auto-approve could decide, so not an approval-gated GitHub operation.
    pub fn offers_auto_approve(&self) -> bool {
        self.is_tool_approval() && !self.always_asks()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChatEntry {
    #[serde(deserialize_with = "de::string")]
    pub key: String,
    #[serde(deserialize_with = "de::opt_number")]
    pub seq: Option<i64>,
    #[serde(deserialize_with = "de::opt_string")]
    pub turn_id: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    pub role: ChatRole,
    pub kind: ChatEntryKind,
    /// The stored event type this entry came from, when it came from one.
    #[serde(
        deserialize_with = "de::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub event_type: Option<String>,
    #[serde(
        deserialize_with = "de::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub text: Option<String>,
    #[serde(deserialize_with = "de::vec", skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Value>,
    #[serde(deserialize_with = "de::opt", skip_serializing_if = "Option::is_none")]
    pub activity: Option<Box<ChatActivity>>,
    #[serde(deserialize_with = "de::opt", skip_serializing_if = "Option::is_none")]
    pub widget: Option<ChatWidgetData>,
    /// A user message that waited behind a running turn: queued or steered.
    #[serde(deserialize_with = "de::opt", skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    /// The agent that wrote a user-role message (the Head of Product or a
    /// PM), by name; absent on the user's own messages.
    #[serde(
        deserialize_with = "de::opt_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub author: Option<String>,
}

impl ChatEntry {
    pub fn text(&self) -> &str {
        self.text.as_deref().unwrap_or("")
    }

    /// The widget payload, or an empty one for an entry without a widget.
    pub fn widget_data(&self) -> ChatWidgetData {
        self.widget.clone().unwrap_or_default()
    }

    /// The element id for this entry's rendered Markdown.
    pub fn markdown_id(&self) -> String {
        format!("md-{}", self.key)
    }
}

/// The composer's "answer" target while the user answers an approval in
/// their own words (`scope.answerLabel`).
pub fn approval_answer_question(approval_id: &str) -> String {
    format!("{ANSWER_QUESTION}{approval_id}")
}

/// The approval a composer answer goes to, when it is one.
pub fn answered_approval(question: &str) -> Option<&str> {
    question.strip_prefix(ANSWER_QUESTION)
}

/// The decision that answers an approval with the user's words.
pub fn approval_answer_decision(answer: &str) -> String {
    format!("{ANSWER_DECISION}{answer}")
}

/// The user's words, when `decision` answers an approval.
pub fn approval_answer(decision: &str) -> Option<&str> {
    decision.strip_prefix(ANSWER_DECISION).map(str::trim).filter(|answer| !answer.is_empty())
}

/// The composer's placeholder while it answers an approval.
pub const APPROVAL_ANSWER_PLACEHOLDER: &str = "Answer the agent: what you gave it, or what it should know or do instead";

const ANSWER_QUESTION: &str = "approval-answer:";
const ANSWER_DECISION: &str = "answer:";

/// The approval cards in a transcript still waiting for a decision: each
/// `approval.requested` whose `approval.resolved` is not in the transcript.
/// A tool approval only means something while its harness waits on it, so it
/// is open only while the turn that asked is `running` (as a workstream's
/// projection drops it when its run ends). A chat whose server sends no list
/// of open approvals (design, and the PM, breakout and canvas chats) pins these.
pub fn open_approvals(entries: &[ChatEntry], turn: Option<&ChatTurnState>) -> Vec<ChatEntry> {
    let waiting = |entry: &ChatEntry| {
        entry.widget_data().text("action") != "tool"
            || turn.is_some_and(|turn| turn.status == "running" && entry.turn_id.as_deref() == Some(turn.id.as_str()))
    };
    let id = |entry: &ChatEntry| entry.widget_data().text("approvalId");
    let is = |entry: &ChatEntry, kind: &str| {
        entry.event_type.as_deref() == Some(kind)
            && entry.widget.as_ref().is_some_and(|w| w.kind == WidgetKind::Approval)
    };
    let resolved: HashSet<String> = entries.iter().filter(|e| is(e, "approval.resolved")).map(id).collect();
    entries
        .iter()
        .filter(|entry| is(entry, "approval.requested"))
        .filter(|entry| {
            let id = id(entry);
            !id.is_empty() && !resolved.contains(&id) && waiting(entry)
        })
        .cloned()
        .collect()
}

/// The ids of approval cards, as the chat's open decisions name them.
pub fn approval_ids(approvals: &[ChatEntry]) -> HashSet<String> {
    approvals.iter().map(|entry| entry.widget_data().text("approvalId")).collect()
}

/// Pinned approvals are built from attention items, whose scope carries only
/// a tool approval's rule. Every card that reads more of its scope (an
/// investigation's command and parts, discovery's options to choose from, an
/// access request's own labels) takes it from the transcript's
/// `approval.requested` entry; what the pinned entry already set wins.
pub fn fill_pinned_scopes(pinned: &[ChatEntry], entries: &[ChatEntry]) -> Vec<ChatEntry> {
    pinned
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            let Some(widget) = entry.widget.as_mut().filter(|widget| widget.kind == WidgetKind::Approval) else {
                return entry;
            };
            let id = widget.text("approvalId");
            if id.is_empty() {
                return entry;
            }
            let requested = entries.iter().rev().find_map(|candidate| {
                let data = candidate.widget.as_ref()?;
                (candidate.event_type.as_deref() == Some("approval.requested") && data.text("approvalId") == id)
                    .then(|| data.data.get("scope"))
                    .flatten()
                    .and_then(Value::as_object)
            });
            let (Some(requested), Some(data)) = (requested, widget.data.as_object_mut()) else { return entry };
            let mut scope = requested.clone();
            if let Some(own) = data.get("scope").and_then(Value::as_object) {
                let set = own.iter().filter(|(_, value)| !value.is_null() && value.as_str() != Some(""));
                scope.extend(set.map(|(key, value)| (key.clone(), value.clone())));
            }
            data.insert("scope".into(), Value::Object(scope));
            entry
        })
        .collect()
}

/// Whether an entry is a PM report that asks the user to decide something.
/// These are the "decision logs" the transcript stacks.
pub fn is_decision_report(entry: &ChatEntry) -> bool {
    entry.widget.as_ref().is_some_and(|widget| {
        widget.kind == WidgetKind::PmReport
            && crate::pm_report::pm_report(&widget.data).decision_required
    })
}

/// One row of the transcript as rendered: a lone entry, or a run of at least
/// two consecutive decision reports folded into one stack.
#[derive(Debug, PartialEq)]
pub enum TranscriptItem<'a> {
    Entry(&'a ChatEntry),
    Decisions(Vec<&'a ChatEntry>),
}

/// Fold consecutive decision reports into stacks so they stay in the log
/// without taking a full card each. A lone report stays a card, and any
/// other entry breaks the run so the transcript keeps its order.
pub fn transcript_items(entries: &[ChatEntry]) -> Vec<TranscriptItem<'_>> {
    fn flush<'a>(items: &mut Vec<TranscriptItem<'a>>, stack: &mut Vec<&'a ChatEntry>) {
        match stack.len() {
            0 => {}
            1 => items.push(TranscriptItem::Entry(stack.pop().expect("one entry"))),
            _ => items.push(TranscriptItem::Decisions(std::mem::take(stack))),
        }
    }

    let mut items = Vec::new();
    let mut stack = Vec::new();
    for entry in entries {
        if is_decision_report(entry) {
            stack.push(entry);
        } else {
            flush(&mut items, &mut stack);
            items.push(TranscriptItem::Entry(entry));
        }
    }
    flush(&mut items, &mut stack);
    items
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChatView {
    #[serde(rename = "ref")]
    pub chat: ChatRef,
    pub spec: ChatSpec,
    #[serde(deserialize_with = "de::opt")]
    pub turn: Option<ChatTurnState>,
    #[serde(deserialize_with = "de::vec")]
    pub entries: Vec<ChatEntry>,
    pub has_older: bool,
    /// Messages accepted but not yet delivered, in delivery order.
    #[serde(deserialize_with = "de::vec")]
    pub pending: Vec<PendingMessage>,
    /// The harness the user chose for this chat, kept by the control plane
    /// for every client; `None` is the surface's default routing.
    #[serde(deserialize_with = "de::opt")]
    pub harness: Option<ChatHarnessChoice>,
    /// A workstream chat: the workstream version the page holds at least.
    #[serde(deserialize_with = "de::opt")]
    pub version: Option<i64>,
}

/// `ChatHarnessChoice`: an explicit harness, account and model for a chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChatHarnessChoice {
    #[serde(deserialize_with = "de::string")]
    pub adapter: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub profile_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
}

/// Add referenced context without discarding an unfinished user message.
pub fn append_draft_context(draft: &str, context: &str) -> String {
    if draft.trim().is_empty() {
        context.to_owned()
    } else if context.trim().is_empty() || draft.ends_with(context) {
        draft.to_owned()
    } else {
        format!("{draft}\n\n{context}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn entry_widget_data_and_markdown_id() {
        let mut entry = ChatEntry {
            key: "e1".into(),
            ..Default::default()
        };
        assert_eq!(entry.markdown_id(), "md-e1");
        assert_eq!(entry.widget_data(), ChatWidgetData::default());
        entry.widget = Some(ChatWidgetData {
            kind: WidgetKind::Other("x".into()),
            data: json!({ "a": 1 }),
        });
        assert_eq!(entry.widget_data().text("a"), "1");
    }

    #[test]
    fn an_approval_stays_open_until_its_decision_is_in_the_transcript() {
        let approval = |key: &str, event: &str, id: &str| ChatEntry {
            key: key.into(),
            event_type: Some(event.into()),
            turn_id: Some("t1".into()),
            widget: Some(ChatWidgetData {
                kind: WidgetKind::Approval,
                data: json!({ "approvalId": id, "action": "tool" }),
            }),
            ..Default::default()
        };
        let turn = |status: &str| ChatTurnState {
            id: "t1".into(),
            status: status.into(),
            ..Default::default()
        };
        let entries = vec![
            approval("1", "approval.requested", "apv_a"),
            approval("2", "approval.requested", "apv_b"),
            approval("3", "approval.resolved", "apv_a"),
        ];
        let running = turn("running");
        let open: Vec<String> = open_approvals(&entries, Some(&running))
            .iter()
            .map(|e| e.key.clone())
            .collect();
        assert_eq!(open, vec!["2".to_owned()]);
        assert_eq!(approval_ids(&open_approvals(&entries, Some(&running))), HashSet::from(["apv_b".to_owned()]));
        assert!(open_approvals(&entries[2..], Some(&running)).is_empty());
        // The turn that asked has ended: nothing waits on its tool approval any more.
        assert!(open_approvals(&entries, Some(&turn("failed"))).is_empty());
        assert!(open_approvals(&entries, None).is_empty());
    }

    #[test]
    fn only_tool_approvals_with_a_rule_can_be_always_allowed() {
        let data = |value| ChatWidgetData {
            kind: WidgetKind::Approval,
            data: value,
        };
        let tool = |rule: Value| data(json!({ "action": "tool", "scope": { "rule": rule } }));
        assert_eq!(
            tool(json!("bash:pnpm install")).always_allow_label(),
            Some("pnpm install".into())
        );
        assert_eq!(
            tool(json!("tool:WebFetch")).always_allow_label(),
            Some("WebFetch".into())
        );
        assert_eq!(tool(Value::Null).always_allow_label(), None);
        assert!(tool(Value::Null).is_tool_approval());
        assert!(!data(json!({ "action": "execute" })).is_tool_approval());
        assert_eq!(
            data(json!({ "action": "execute", "scope": { "rule": "bash:ls" } }))
                .always_allow_label(),
            None
        );
    }

    #[test]
    fn an_approval_names_its_own_actions_and_says_when_it_always_asks() {
        let data = |value| ChatWidgetData {
            kind: WidgetKind::Approval,
            data: value,
        };
        let plain = data(json!({ "action": "execute" }));
        assert_eq!(
            plain.approval_labels(),
            ApprovalLabels {
                approve: "Approve".into(),
                decline: Some("Deny".into())
            }
        );
        assert!(!plain.always_asks());

        let write = data(json!({ "scope": {
            "approveLabel": "Approve one write", "declineLabel": "Decline write", "alwaysAsk": true
        } }));
        assert_eq!(
            write.approval_labels(),
            ApprovalLabels {
                approve: "Approve one write".into(),
                decline: Some("Decline write".into())
            }
        );
        assert!(write.always_asks());
        assert!(!write.shows_full_detail(), "a card is clamped unless its scope asks otherwise");

        let tool = data(json!({ "action": "tool", "scope": { "rule": "bash:docker ps" } }));
        assert!(tool.offers_auto_approve());
        let gated = data(json!({ "action": "tool", "scope": { "rule": null, "alwaysAsk": true } }));
        assert!(!gated.offers_auto_approve(), "an always-ask GitHub operation is the user's call");
        assert_eq!(gated.always_allow_label(), None);
        assert!(!write.offers_auto_approve());

        let followup =
            data(json!({ "scope": { "approveLabel": "Verify setup", "declineLabel": null } }));
        assert_eq!(
            followup.approval_labels(),
            ApprovalLabels {
                approve: "Verify setup".into(),
                decline: None
            }
        );
    }

    #[test]
    fn an_access_request_takes_an_answer_in_the_users_words() {
        let data = |value| ChatWidgetData { kind: WidgetKind::Approval, data: value };
        let access = data(json!({ "action": "discovery_access", "scope": {
            "approveLabel": "I've given the access, continue", "answerLabel": "Answer", "declineLabel": "Decline"
        } }));
        assert_eq!(access.approval_answer_label().as_deref(), Some("Answer"));
        assert_eq!(access.approval_labels().decline.as_deref(), Some("Decline"));
        assert_eq!(data(json!({ "action": "execute" })).approval_answer_label(), None);

        let question = approval_answer_question("apv_1");
        assert_eq!(answered_approval(&question), Some("apv_1"));
        assert_eq!(answered_approval("Discovery blocked"), None);
        assert_eq!(approval_answer(&approval_answer_decision(" The MacBook is online ")), Some("The MacBook is online"));
        assert_eq!(approval_answer(&approval_answer_decision("  ")), None);
        assert_eq!(approval_answer("approve"), None);
    }

    fn report(key: &str, disposition: &str) -> ChatEntry {
        ChatEntry {
            key: key.to_owned(),
            kind: ChatEntryKind::Widget,
            widget: Some(ChatWidgetData {
                kind: WidgetKind::PmReport,
                data: json!({ "report": { "disposition": disposition } }),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn consecutive_decision_reports_fold_into_one_stack() {
        let entries = [
            report("event-1", "decision_required"),
            report("event-2", "decision_required"),
            report("event-3", "decision_required"),
        ];
        let items = transcript_items(&entries);
        assert_eq!(items.len(), 1);
        let TranscriptItem::Decisions(entries) = &items[0] else {
            panic!("expected a decision stack");
        };
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.key.as_str())
                .collect::<Vec<_>>(),
            ["event-1", "event-2", "event-3"]
        );
    }

    #[test]
    fn a_lone_decision_and_informational_reports_stay_cards() {
        let entries = [
            report("event-1", "decision_required"),
            report("event-2", "informational"),
            report("event-3", "decision_required"),
        ];
        let items = transcript_items(&entries);
        assert_eq!(items.len(), 3);
        assert_eq!(
            items
                .iter()
                .map(|item| match item {
                    TranscriptItem::Entry(entry) => entry.key.as_str(),
                    TranscriptItem::Decisions(_) => "stack",
                })
                .collect::<Vec<_>>(),
            ["event-1", "event-2", "event-3"]
        );
    }

    #[test]
    fn an_unrelated_entry_breaks_a_decision_stack() {
        let mut prompt = ChatEntry {
            key: "event-2".into(),
            kind: ChatEntryKind::Text,
            text: Some("hi".into()),
            ..Default::default()
        };
        prompt.role = ChatRole::User;
        let entries = [
            report("event-1", "decision_required"),
            prompt,
            report("event-3", "decision_required"),
        ];
        let items = transcript_items(&entries);
        assert_eq!(items.len(), 3);
        assert_eq!(
            items
                .iter()
                .map(|item| match item {
                    TranscriptItem::Entry(entry) => entry.key.as_str(),
                    TranscriptItem::Decisions(_) => "stack",
                })
                .collect::<Vec<_>>(),
            ["event-1", "event-2", "event-3"]
        );
    }

    #[test]
    fn different_card_kinds_keep_their_arrival_order() {
        let widget = |key: &str, role: ChatRole, kind: WidgetKind| ChatEntry {
            key: key.into(),
            role,
            kind: ChatEntryKind::Widget,
            widget: Some(ChatWidgetData {
                kind,
                data: Value::Null,
            }),
            ..Default::default()
        };
        let entries = [
            ChatEntry {
                key: "prompt".into(),
                role: ChatRole::User,
                kind: ChatEntryKind::Text,
                text: Some("Plan this".into()),
                ..Default::default()
            },
            widget("tool", ChatRole::Agent, WidgetKind::ToolCall),
            widget("approval", ChatRole::System, WidgetKind::Approval),
            widget("report", ChatRole::System, WidgetKind::PmReport),
            widget("change", ChatRole::System, WidgetKind::Change),
            ChatEntry {
                key: "answer".into(),
                role: ChatRole::Agent,
                kind: ChatEntryKind::Text,
                text: Some("Done".into()),
                ..Default::default()
            },
        ];
        let keys: Vec<_> = transcript_items(&entries)
            .iter()
            .map(|item| match item {
                TranscriptItem::Entry(entry) => entry.key.as_str(),
                TranscriptItem::Decisions(_) => "stack",
            })
            .collect();
        assert_eq!(
            keys,
            ["prompt", "tool", "approval", "report", "change", "answer"]
        );
    }

    #[test]
    fn widget_kinds_round_trip_and_keep_unknown_names() {
        assert_eq!(WidgetKind::parse("run.status"), WidgetKind::RunStatus);
        assert_eq!(WidgetKind::parse("design.gate").as_str(), "design.gate");
        let future: WidgetKind = serde_json::from_value(json!("board.card")).unwrap();
        assert_eq!(future, WidgetKind::Other("board.card".into()));
        assert_eq!(serde_json::to_value(&future).unwrap(), json!("board.card"));
        assert_eq!(
            serde_json::to_value(WidgetKind::ToolCall).unwrap(),
            json!("tool.call")
        );
    }

    #[test]
    fn a_chat_view_parses_leniently_with_the_contract_field_names() {
        let view: ChatView = serde_json::from_value(json!({
            "ref": { "surface": "planning", "id": "conv_1" },
            "spec": {
                "surface": "planning",
                "harness": { "allowOpenShell": false, "allowPerTurnOverride": true, "inheritFromPreviousTurn": true },
                "tools": ["planning.action"],
                "prompt": ["role.pm"],
                "widgets": ["planning.action", "something.new"],
                "composer": {
                    "attachments": false, "queueWhileRunning": true, "interrupt": false, "stop": true,
                    "harnessPicker": true,
                    "placeholder": { "idle": "Ask", "running": "Queued", "locked": "Closed" }
                },
                "workspace": "scratch", "session": "transcript-replay", "activity": "intent-only"
            },
            "turn": { "id": "t1", "status": "running", "adapter": "codex", "model": "gpt", "error": null },
            "entries": [
                { "key": "event-1", "seq": 1, "turnId": null, "createdAt": "2026-01-01T00:00:00Z",
                  "role": "user", "kind": "text", "text": "Hi" },
                { "key": "event-2", "seq": "bad", "createdAt": "2026-01-01T00:00:01Z",
                  "role": "narrator", "kind": "hologram" },
                { "key": "activity:t1:3", "seq": 3, "turnId": "t1", "createdAt": "2026-01-01T00:00:02Z",
                  "role": "agent", "kind": "activity",
                  "activity": { "label": "bash", "events": 2, "latest": "bash", "summary": "2 actions",
                                "live": true, "duration": "4s", "entries": [] } },
                { "key": "event-4", "seq": 4, "createdAt": "2026-01-01T00:00:03Z", "role": "system",
                  "kind": "widget", "widget": { "type": "approval", "data": { "approvalId": "apv_1" } } }
            ],
            "hasOlder": true
        }))
        .unwrap();
        assert_eq!(view.chat.surface, ChatSurface::Planning);
        assert!(view.spec.composer.queue_while_running && view.spec.composer.stop);
        assert_eq!(view.spec.composer.placeholder.running, "Queued");
        assert_eq!(
            view.spec.widgets[1],
            WidgetKind::Other("something.new".into())
        );
        assert!(view.turn.as_ref().unwrap().is_active());
        assert_eq!(view.entries.len(), 4);
        assert_eq!(view.entries[1].seq, None);
        assert_eq!(view.entries[1].role, ChatRole::System);
        assert_eq!(view.entries[1].kind, ChatEntryKind::Unknown);
        assert_eq!(view.entries[2].activity.as_ref().unwrap().events, 2);
        let widget = view.entries[3].widget.as_ref().unwrap();
        assert_eq!(
            (widget.kind.clone(), widget.text("approvalId")),
            (WidgetKind::Approval, "apv_1".into())
        );
        assert!(view.has_older);
    }
}

#[cfg(test)]
mod draft_context_tests {
    use super::append_draft_context;
    #[test]
    fn a_source_reference_preserves_the_draft_and_is_not_duplicated() {
        let combined = append_draft_context(
            "Please explain the options",
            "PM source: credentials are missing",
        );
        assert_eq!(
            combined,
            "Please explain the options\n\nPM source: credentials are missing"
        );
        assert_eq!(
            append_draft_context(&combined, "PM source: credentials are missing"),
            combined
        );
        assert_eq!(append_draft_context("", "PM source"), "PM source");
    }
}
