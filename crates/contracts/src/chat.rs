//! The unified chat model (`chat.ts`, docs/architecture/04-chat-module.md).
//!
//! Every chat surface is described by a [`ChatSpec`] and rendered from
//! [`ChatEntry`] rows. The projectors turn stored rows into entries; they are
//! pure and deterministic so the API and the native client agree on the
//! transcript.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::agent_threads::{agent_author, AGENT_THREAD_EVENT};
use crate::attachments::parse_image_output;
use crate::design_review::{design_gates, DesignConversationEntry, DesignConversationKind, DesignConversationRole, DesignReviewView, DesignStage, DesignVersionView, DesignVisualOption};
use crate::domain::ChatDeliveryMode;
use crate::planning::{NoteRefinementSession, PlanningAction, PlanningActionInput, PlanningActionStatus, PlanningBreakout, PlanningBreakoutStatus, PlanningEvent};
use crate::pm_reports::PM_REPORT_EVENT;
use crate::prompt_parts::PromptPartId;
use crate::{contract, view};

#[contract]
pub enum ChatSurface {
    Workstream,
    Planning,
    Breakout,
    Design,
    Supervisor,
    Canvas,
}

#[contract]
pub struct ChatRef {
    pub surface: ChatSurface,
    #[contract(id)]
    pub id: String,
}

/// The query of `GET /api/chat/:surface/:id`: the page of rows before `before` (a seq), at most `limit`.
#[contract]
pub struct ChatPageQuery {
    #[contract(coerce, positive)]
    pub before: Option<i64>,
    #[contract(coerce, min = 1, max = 1000, default = 200)]
    pub limit: i64,
}

#[contract]
pub enum ToolGrantId {
    #[contract(rename = "pr.open")]
    PrOpen,
    #[contract(rename = "image.add")]
    ImageAdd,
    #[contract(rename = "planning.context")]
    PlanningContext,
    #[contract(rename = "planning.focus")]
    PlanningFocus,
    #[contract(rename = "planning.action")]
    PlanningAction,
    #[contract(rename = "planning.plan")]
    PlanningPlan,
    #[contract(rename = "planning.refine")]
    PlanningRefine,
    #[contract(rename = "planning.note")]
    PlanningNote,
    #[contract(rename = "planning.config")]
    PlanningConfig,
    #[contract(rename = "planning.memory")]
    PlanningMemory,
    #[contract(rename = "planning.initiative")]
    PlanningInitiative,
    #[contract(rename = "planning.ask")]
    PlanningAsk,
    #[contract(rename = "memory.propose")]
    MemoryPropose,
}

#[contract]
pub enum WidgetKind {
    #[contract(rename = "approval")]
    Approval,
    #[contract(rename = "run.status")]
    RunStatus,
    #[contract(rename = "run.progress")]
    RunProgress,
    #[contract(rename = "tool.call")]
    ToolCall,
    #[contract(rename = "diff")]
    Diff,
    #[contract(rename = "file.changed")]
    FileChanged,
    #[contract(rename = "git.commit")]
    GitCommit,
    #[contract(rename = "test.result")]
    TestResult,
    #[contract(rename = "image")]
    Image,
    #[contract(rename = "change")]
    Change,
    #[contract(rename = "planning.action")]
    PlanningAction,
    #[contract(rename = "planning.memory")]
    PlanningMemory,
    #[contract(rename = "planning.refinement")]
    PlanningRefinement,
    #[contract(rename = "planning.breakout")]
    PlanningBreakout,
    #[contract(rename = "planning.focus")]
    PlanningFocus,
    #[contract(rename = "config.request")]
    ConfigRequest,
    #[contract(rename = "pm.report")]
    PmReport,
    #[contract(rename = "agent.thread")]
    AgentThread,
    #[contract(rename = "design.brief")]
    DesignBrief,
    #[contract(rename = "design.stage")]
    DesignStage,
    #[contract(rename = "design.question")]
    DesignQuestion,
    #[contract(rename = "design.gate")]
    DesignGate,
    #[contract(rename = "design.options")]
    DesignOptions,
    #[contract(rename = "error")]
    Error,
}

#[contract(rename_all = "kebab-case")]
pub enum HarnessQualify {
    DesignMode,
}

/// How a surface picks its harness.
#[view]
pub struct HarnessPolicySpec {
    pub allow_open_shell: bool,
    pub allow_per_turn_override: bool,
    #[contract(optional)]
    pub qualify: Option<HarnessQualify>,
    pub inherit_from_previous_turn: bool,
}

#[view]
pub struct ComposerPlaceholders {
    pub idle: String,
    pub running: String,
    pub locked: String,
}

#[view]
pub struct ComposerSpec {
    pub attachments: bool,
    pub queue_while_running: bool,
    pub interrupt: bool,
    pub stop: bool,
    pub harness_picker: bool,
    pub placeholder: ComposerPlaceholders,
}

#[contract(rename_all = "kebab-case")]
pub enum ChatWorkspace {
    GitWorktree,
    Scratch,
}

#[contract(rename_all = "kebab-case")]
pub enum ChatSession {
    HarnessResume,
    TranscriptReplay,
    None,
}

#[contract(rename_all = "kebab-case")]
pub enum ChatOutputKind {
    JsonFile,
}

/// A file the harness must write; its parsed contents are the turn's output.
#[view]
pub struct ChatOutputSpec {
    pub kind: ChatOutputKind,
    pub file: String,
    pub max_bytes: usize,
}

#[contract(rename_all = "kebab-case")]
pub enum ChatActivityMode {
    Full,
    IntentOnly,
    ProgressOnly,
}

#[view]
pub struct ChatSpec {
    pub surface: ChatSurface,
    pub harness: HarnessPolicySpec,
    pub tools: Vec<ToolGrantId>,
    pub prompt: Vec<PromptPartId>,
    pub widgets: Vec<WidgetKind>,
    pub composer: ComposerSpec,
    pub workspace: ChatWorkspace,
    pub session: ChatSession,
    #[contract(optional)]
    pub output: Option<ChatOutputSpec>,
    pub activity: ChatActivityMode,
}

#[contract]
pub enum ChatTurnStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    PendingApproval,
}

#[view]
pub struct ChatTurnState {
    pub id: String,
    pub status: ChatTurnStatus,
    pub adapter: String,
    pub model: String,
    #[contract(optional)]
    pub profile_id: Option<Option<String>>,
    pub error: Option<String>,
    /// Why a queued turn has not started, in a sentence, when the control plane knows.
    #[contract(optional)]
    pub waiting: Option<Option<String>>,
}

#[view]
pub struct ChatActivity {
    /// The latest action while live, the summary once finished.
    pub label: String,
    /// Actions in the burst; a streamed reasoning chain counts once.
    pub events: i64,
    pub latest: String,
    pub summary: String,
    pub live: bool,
    pub duration: String,
    pub entries: Vec<ChatEntry>,
}

#[contract]
pub enum ChatRole {
    User,
    Agent,
    System,
}

#[contract]
pub enum ChatEntryKind {
    Text,
    Thinking,
    Activity,
    Widget,
}

#[view]
pub struct ChatWidget {
    #[contract(rename = "type")]
    pub kind: WidgetKind,
    pub data: Value,
}

#[view]
pub struct ChatEntry {
    pub key: String,
    pub seq: Option<i64>,
    pub turn_id: Option<String>,
    pub created_at: String,
    pub role: ChatRole,
    pub kind: ChatEntryKind,
    /// The stored event type this entry came from, when it came from one.
    #[contract(optional)]
    pub event_type: Option<String>,
    #[contract(optional)]
    pub text: Option<String>,
    /// The attachment references as the event stored them.
    #[contract(optional)]
    pub attachments: Option<Vec<Value>>,
    #[contract(optional)]
    pub activity: Option<ChatActivity>,
    #[contract(optional)]
    pub widget: Option<ChatWidget>,
    /// A user message that waited behind a running turn.
    #[contract(optional)]
    pub delivery: Option<ChatDelivery>,
    /// The agent that wrote a user-role message (the Head of Product or a PM
    /// instructing another agent), by name. Absent on the user's own messages.
    #[contract(optional)]
    pub author: Option<String>,
}

impl ChatEntry {
    fn bare(key: String, seq: Option<i64>, turn_id: Option<String>, created_at: String, role: ChatRole, kind: ChatEntryKind) -> Self {
        ChatEntry {
            key,
            seq,
            turn_id,
            created_at,
            role,
            kind,
            event_type: None,
            text: None,
            attachments: None,
            activity: None,
            widget: None,
            delivery: None,
            author: None,
        }
    }
}

/* ------------------------------------------------------------------ */
/* Pending messages: queue and steer                                   */
/* ------------------------------------------------------------------ */

/// Recorded on a delivered `user.message` that waited as a pending message.
#[view]
pub struct ChatDelivery {
    pub mode: ChatDeliveryMode,
    /// When the user sent it; the event's own time is when it was delivered.
    pub sent_at: String,
}

#[contract]
pub enum ChatPendingStatus {
    Pending,
    Delivering,
    Failed,
}

/// A message accepted by the chat but not yet delivered to the agent.
#[view]
pub struct ChatPendingMessage {
    pub id: String,
    pub text: String,
    /// Images carried with this message while it waits.
    pub attachments: Vec<crate::attachments::AttachmentRef>,
    pub mode: ChatDeliveryMode,
    pub status: ChatPendingStatus,
    pub error: Option<String>,
    pub sent_at: String,
    pub updated_at: String,
}

/// The delivery a stored `user.message` payload records, if it waited.
pub fn chat_delivery(payload: Option<&Map<String, Value>>) -> Option<ChatDelivery> {
    let raw = payload?.get("delivery")?.as_object()?;
    let mode = ChatDeliveryMode::from_wire(raw.get("mode")?.as_str()?)?;
    let sent_at = raw.get("sentAt")?.as_str()?.to_string();
    Some(ChatDelivery { mode, sent_at })
}

/// What the agent is told about a message that waited.
pub fn delivery_note(delivery: Option<&ChatDelivery>) -> Option<&'static str> {
    Some(match delivery?.mode {
        ChatDeliveryMode::Steer => "The user interrupted your previous turn with this message to change course. Your previous turn was stopped, possibly mid-reply. Acknowledge the change of direction and follow this instruction instead of finishing the interrupted work.",
        ChatDeliveryMode::Queue => "The user sent this while you were still working on the previous turn; it was queued until that turn finished. Answer it as a follow-up.",
    })
}

/// The harness a user explicitly chose for a chat (`chat.harness.select`):
/// kept until changed, on every client, and used by turns sent without one.
#[view]
pub struct ChatHarnessChoice {
    pub adapter: String,
    /// `None` is the project's account for the harness.
    pub profile_id: Option<String>,
    pub model: Option<String>,
}

#[view]
pub struct ChatView {
    pub r#ref: ChatRef,
    pub spec: ChatSpec,
    pub turn: Option<ChatTurnState>,
    pub entries: Vec<ChatEntry>,
    pub has_older: bool,
    pub pending: Vec<ChatPendingMessage>,
    /// The explicit harness choice; `None` is the surface's default routing.
    pub harness: Option<ChatHarnessChoice>,
    /// A workstream chat: the workstream's version read before the page.
    #[contract(optional)]
    pub version: Option<i64>,
}

/* ------------------------------------------------------------------ */
/* Projection core                                                     */
/* ------------------------------------------------------------------ */

/// A stored chat event row, as every surface records it.
#[view]
pub struct ChatEventRow {
    pub seq: i64,
    #[contract(rename = "type")]
    pub kind: String,
    pub payload: Map<String, Value>,
    pub created_at: String,
    pub turn_id: Option<String>,
}

/// Worker events every chat records as its agent stream.
pub const CHAT_AGENT_STREAM_TYPES: &[&str] = &["agent.message", "agent.thinking", "tool.call", "run.progress"];

/// A row of the chat store, as the API and stream send it.
#[view]
pub struct ChatStoredEvent {
    #[contract(flatten)]
    pub row: ChatEventRow,
    pub surface: ChatSurface,
    pub chat_id: String,
    pub actor_id: String,
}

/// The surface-specific part of a projection; ordering, folding activity
/// bursts and interleaving are shared.
pub trait ChatProjection {
    type State;
    /// Rows the transcript shows.
    fn visible(&self, _row: &ChatEventRow) -> bool {
        true
    }
    /// Event types folded into one rolling activity line.
    fn activity_types(&self) -> &[&str] {
        &[]
    }
    fn prepare(&self, rows: &[ChatEventRow]) -> Self::State;
    fn entries(&self, row: &ChatEventRow, state: &Self::State) -> Vec<ChatEntry>;
    /// Entries without an event, placed by `createdAt` before the first later event.
    fn anchored(&self, _state: &Self::State) -> Vec<ChatEntry> {
        Vec::new()
    }
    /// Entries that always follow the transcript.
    fn trailing(&self, _state: &Self::State) -> Vec<ChatEntry> {
        Vec::new()
    }
}

fn ms(text: &str) -> f64 {
    crate::js::parse_date_ms(text).unwrap_or(f64::NAN)
}

/// `Date.parse(a) - Date.parse(b) || a.localeCompare(b)` for sorting.
fn by_time_then(a_time: &str, b_time: &str, a_key: &str, b_key: &str) -> std::cmp::Ordering {
    let diff = ms(a_time) - ms(b_time);
    if diff.is_nan() || diff == 0.0 {
        crate::js::locale_compare(a_key, b_key)
    } else if diff < 0.0 {
        std::cmp::Ordering::Less
    } else {
        std::cmp::Ordering::Greater
    }
}

pub fn chat_entries_from_events<P: ChatProjection>(strategy: &P, events: &[ChatEventRow], live: bool) -> Vec<ChatEntry> {
    let mut rows: Vec<ChatEventRow> = events.iter().filter(|row| strategy.visible(row)).cloned().collect();
    rows.sort_by_key(|row| row.seq);
    let rows = fold_streamed_messages(fold_tool_calls(rows));
    let state = strategy.prepare(&rows);
    let mut anchored = strategy.anchored(&state);
    anchored.sort_by(|a, b| by_time_then(&a.created_at, &b.created_at, &a.key, &b.key));
    let activity: HashSet<&str> = strategy.activity_types().iter().copied().collect();

    let mut entries: Vec<ChatEntry> = Vec::new();
    let mut burst: Vec<ChatEventRow> = Vec::new();
    // The last row inside the open burst that projected to nothing.
    let mut silent: Option<ChatEventRow> = None;
    let mut cursor = 0;
    let close = |entries: &mut Vec<ChatEntry>, burst: &mut Vec<ChatEventRow>, silent: &mut Option<ChatEventRow>, live: bool, ended_by: Option<&ChatEventRow>| {
        if !burst.is_empty() {
            let end = ended_by.filter(|row| ends_burst(&burst[0], row)).or(silent.as_ref());
            entries.push(activity_entry(burst, live, end, |row| strategy.entries(row, &state)));
            burst.clear();
        }
        *silent = None;
    };

    for row in &rows {
        let at = ms(&row.created_at);
        while cursor < anchored.len() && ms(&anchored[cursor].created_at) <= at {
            close(&mut entries, &mut burst, &mut silent, false, None);
            entries.push(anchored[cursor].clone());
            cursor += 1;
        }
        if activity.contains(row.kind.as_str()) {
            burst.push(row.clone());
            continue;
        }
        let projected = strategy.entries(row, &state);
        // A row the transcript does not show (a superseded draft, a status row) must not split the burst around it.
        if !burst.is_empty() && projected.is_empty() {
            silent = Some(row.clone());
            continue;
        }
        close(&mut entries, &mut burst, &mut silent, false, Some(row));
        entries.extend(projected);
    }
    if cursor < anchored.len() {
        close(&mut entries, &mut burst, &mut silent, false, None);
        entries.extend(anchored[cursor..].iter().cloned());
    }
    // Only the trailing burst is still happening.
    close(&mut entries, &mut burst, &mut silent, live, None);
    entries.extend(strategy.trailing(&state));
    entries
}

/// One row per tool call: a later `tool.call` with the same turn and `callId`
/// folds into the first, which keeps its place in the transcript.
fn fold_tool_calls(rows: Vec<ChatEventRow>) -> Vec<ChatEventRow> {
    let mut calls: HashMap<String, usize> = HashMap::new();
    let mut folded: Vec<ChatEventRow> = Vec::with_capacity(rows.len());
    for row in rows {
        let call_id = if row.kind == "tool.call" { row.payload.get("callId").and_then(Value::as_str).filter(|id| !id.is_empty()) } else { None };
        let Some(call_id) = call_id else {
            folded.push(row);
            continue;
        };
        let key = format!("{}:{call_id}", row.turn_id.as_deref().unwrap_or(""));
        let Some(&index) = calls.get(&key) else {
            calls.insert(key, folded.len());
            folded.push(row);
            continue;
        };
        let first = &mut folded[index];
        let first_args = first.payload.get("args").cloned();
        let has_duration = first.payload.contains_key("durationMs") || row.payload.contains_key("durationMs");
        for (field, value) in &row.payload {
            first.payload.insert(field.clone(), value.clone());
        }
        if !has_keys(row.payload.get("args")) {
            match first_args {
                Some(args) => first.payload.insert("args".into(), args),
                None => first.payload.shift_remove("args"),
            };
        }
        if !has_duration {
            let elapsed = ms(&row.created_at) - ms(&first.created_at);
            if elapsed.is_finite() && elapsed >= 0.0 {
                first.payload.insert("durationMs".into(), json!(elapsed as i64));
            }
        }
    }
    folded
}

/// Whether an `agent.message` whose text is `next_text` continues `previous`,
/// the turn's newest `agent.message` payload: it is still streaming
/// (`partial: true`, which only a streaming harness such as Grok sets) and
/// the new text extends what it said so far. The control plane then
/// rewrites that row instead of storing another, and a transcript shows one.
pub fn continues_streamed_message(previous: &Map<String, Value>, next_text: &str) -> bool {
    if previous.get("partial") != Some(&Value::Bool(true)) {
        return false;
    }
    previous.get("text").and_then(Value::as_str).is_some_and(|said| !said.is_empty() && next_text.starts_with(said))
}

/// One row per streamed message: an `agent.message` that continues the
/// turn's open (partial) one replaces its payload and keeps its place, seq
/// and key, so rows stored apart (before the control plane rewrote them in
/// place) still read as the one message that grew.
fn fold_streamed_messages(rows: Vec<ChatEventRow>) -> Vec<ChatEventRow> {
    let mut open: HashMap<String, usize> = HashMap::new();
    let mut folded: Vec<ChatEventRow> = Vec::with_capacity(rows.len());
    for row in rows {
        if row.kind != "agent.message" {
            folded.push(row);
            continue;
        }
        let turn = row.turn_id.clone().unwrap_or_default();
        let text = row.payload.get("text").and_then(Value::as_str).unwrap_or("");
        if let Some(&index) = open.get(&turn) {
            if continues_streamed_message(&folded[index].payload, text) {
                folded[index].payload = row.payload;
                continue;
            }
        }
        open.insert(turn, folded.len());
        folded.push(row);
    }
    folded
}

fn has_keys(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Object(map)) if !map.is_empty())
}

const INTENT_MAX: usize = 120;

fn first_line(text: &str) -> String {
    let line = text.split('\n').map(crate::js::trim).find(|part| !part.is_empty()).unwrap_or("");
    if crate::js::length(line) > INTENT_MAX {
        format!("{}…", crate::js::slice(line, 0, INTENT_MAX - 1))
    } else {
        line.to_string()
    }
}

fn tool_command(args: &Map<String, Value>) -> Option<String> {
    let command = args.get("command").filter(|value| !value.is_null()).or_else(|| args.get("cmd"));
    let text = match command? {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(|part| s(Some(part))).collect::<Vec<_>>().join(" "),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

const INTENT_PATH_KEYS: &[&str] = &["file_path", "filePath", "path", "notebook_path"];
const INTENT_TEXT_KEYS: &[&str] = &["pattern", "query", "url", "prompt"];

fn tool_intent(args: &Map<String, Value>) -> Option<String> {
    let text = |keys: &[&str]| keys.iter().filter_map(|key| args.get(*key).and_then(Value::as_str)).find(|value| !crate::js::trim(value).is_empty());
    if let Some(description) = text(&["description"]) {
        return Some(first_line(description));
    }
    if let Some(command) = tool_command(args) {
        return Some(first_line(&command));
    }
    if let Some(file) = text(INTENT_PATH_KEYS) {
        let name = file.rsplit(['/', '\\']).next().unwrap_or("");
        return Some(if name.is_empty() { file } else { name }.to_string());
    }
    text(INTENT_TEXT_KEYS).map(first_line)
}

/// How much of a tool call a surface shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallShow {
    Full,
    /// The tool's name, duration and outcome only.
    Intent,
}

/// The one place a `tool.call` payload becomes what a chat shows
/// (`ToolCallView` in `chat.ts`). `Intent` surfaces (PM, breakout, Head of
/// Product) never get its arguments, command, output, read range or diff.
pub fn tool_call_view(payload: &Map<String, Value>, show: ToolCallShow) -> Value {
    let finite = |key: &str| payload.get(key).filter(|value| value.as_f64().is_some_and(f64::is_finite)).cloned();
    let phase = payload.get("phase").and_then(Value::as_str);
    let mut view = Map::new();
    view.insert("name".into(), json!(str_default(payload, "name", "tool")));
    view.insert("ok".into(), json!(payload.get("ok") != Some(&Value::Bool(false))));
    view.insert("status".into(), json!(if phase == Some("started") { "started" } else { "completed" }));
    view.insert("content".into(), json!("withheld"));
    if let Some(call_id) = payload.get("callId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
        view.insert("callId".into(), json!(call_id));
    }
    for key in ["durationMs", "exitCode"] {
        if let Some(value) = finite(key) {
            view.insert(key.into(), value);
        }
    }
    if show == ToolCallShow::Intent {
        return Value::Object(view);
    }

    let empty = Map::new();
    let args = match payload.get("args") {
        Some(Value::Object(map)) => map,
        _ => &empty,
    };
    let output = s(payload.get("output"));
    let edit = payload.get("edit").filter(|value| value.is_object());
    let recorded = phase == Some("completed") || !output.is_empty() || edit.is_some();
    view.insert("content".into(), json!(if recorded { "recorded" } else { "missing" }));
    if let Some(intent) = tool_intent(args) {
        view.insert("intent".into(), json!(intent));
    }
    view.insert("args".into(), Value::Object(args.clone()));
    if let Some(command) = tool_command(args) {
        view.insert("command".into(), json!(command));
    }
    view.insert("output".into(), json!(output));
    if let Some(range) = payload.get("range").filter(|value| value.is_object()) {
        view.insert("range".into(), range.clone());
    }
    if let Some(edit) = edit {
        view.insert("edit".into(), edit.clone());
    }
    Value::Object(view)
}

/// An event in the burst's own turn ends it; an unrelated later row does not.
fn ends_burst(first: &ChatEventRow, row: &ChatEventRow) -> bool {
    first.turn_id.is_some() && row.turn_id == first.turn_id
}

/// The burst's end: the event that ended it, never before its last action.
fn burst_end<'a>(first: &ChatEventRow, last: &'a ChatEventRow, ended_by: Option<&'a ChatEventRow>) -> &'a str {
    let Some(ended_by) = ended_by.filter(|row| ends_burst(first, row)) else { return &last.created_at };
    let (last_ms, end_ms) = (ms(&last.created_at), ms(&ended_by.created_at));
    if last_ms.is_finite() && end_ms.is_finite() && end_ms > last_ms {
        &ended_by.created_at
    } else {
        &last.created_at
    }
}

fn activity_entry(rows: &[ChatEventRow], live: bool, ended_by: Option<&ChatEventRow>, project: impl Fn(&ChatEventRow) -> Vec<ChatEntry>) -> ChatEntry {
    let first = &rows[0];
    let last = &rows[rows.len() - 1];
    let latest = latest_activity(last);
    let summary = summarize_activity(rows);
    let mut entry = ChatEntry::bare(
        // Pinned to the first event so an expanded burst stays expanded as it grows.
        format!("activity:{}:{}", first.turn_id.as_deref().unwrap_or("none"), first.seq),
        Some(first.seq),
        first.turn_id.clone(),
        first.created_at.clone(),
        ChatRole::Agent,
        ChatEntryKind::Activity,
    );
    entry.activity = Some(ChatActivity {
        label: if live { latest.clone() } else { summary.clone() },
        events: activity_count(rows) as i64,
        latest,
        summary,
        live,
        duration: format_span(ms(&first.created_at), ms(burst_end(first, last, ended_by))),
        entries: rows.iter().flat_map(project).collect(),
    });
    entry
}

/// `value == null ? fallback : String(value)`.
fn str_or(value: Option<&Value>, fallback: &str) -> String {
    crate::js::to_string(value).unwrap_or_else(|| fallback.to_string())
}

fn s(value: Option<&Value>) -> String {
    str_or(value, "")
}

/// `payload.key ?? fallback`, then `String()`.
fn str_default(payload: &Map<String, Value>, key: &str, fallback: &str) -> String {
    match payload.get(key).filter(|value| !value.is_null()) {
        Some(value) => s(Some(value)),
        None => fallback.to_string(),
    }
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// A streamed reasoning chain is one thing the model did, so it counts once.
fn activity_count(rows: &[ChatEventRow]) -> usize {
    let thinking = rows.iter().any(|row| row.kind == "agent.thinking");
    rows.iter().filter(|row| row.kind != "agent.thinking").count() + usize::from(thinking)
}

fn summarize_activity(rows: &[ChatEventRow]) -> String {
    let mut files: Vec<String> = Vec::new();
    let (mut commits, mut tests, mut failed) = (0, 0, 0);
    for row in rows {
        match row.kind.as_str() {
            "file.changed" => {
                let file = crate::js::trim(&s(row.payload.get("path"))).to_string();
                if !file.is_empty() && !files.contains(&file) {
                    files.push(file);
                }
            }
            "git.commit" => commits += 1,
            "test.result" => {
                tests += 1;
                if row.payload.get("status").and_then(Value::as_str) == Some("failed") {
                    failed += 1;
                }
            }
            _ => {}
        }
    }
    let mut parts = vec![plural(activity_count(rows), "action")];
    if !files.is_empty() {
        parts.push(plural(files.len(), "file"));
    }
    if commits > 0 {
        parts.push(plural(commits, "commit"));
    }
    if tests > 0 {
        parts.push(if failed > 0 { format!("{}, {failed} failed", plural(tests, "test")) } else { format!("{} passed", plural(tests, "test")) });
    }
    parts.join(" · ")
}

fn latest_activity(row: &ChatEventRow) -> String {
    let p = &row.payload;
    match row.kind.as_str() {
        "tool.call" => {
            let output = s(p.get("output"));
            let lines = if output.is_empty() { 0 } else { output.split('\n').count() };
            format!(
                "{}{}{}",
                if p.get("ok") == Some(&Value::Bool(false)) { "Failed " } else { "" },
                str_default(p, "name", "tool"),
                if lines > 0 { format!(" · {lines} lines") } else { String::new() }
            )
        }
        "run.progress" | "agent.progress" => str_default(p, "message", "Working"),
        "agent.thinking" => latest_thinking_line(&s(p.get("text"))),
        "file.changed" => format!(
            "{} +{} −{}",
            str_default(p, "path", "file"),
            str_default(p, "additions", "0"),
            str_default(p, "deletions", "0")
        ),
        "git.commit" => format!("Committed {} · {}", crate::js::slice(&s(p.get("sha")), 0, 7), s(p.get("subject"))),
        "test.result" => format!("{} {}", str_default(p, "name", "tests"), s(p.get("status"))),
        other => other.to_string(),
    }
}

struct ThinkingPatterns {
    newline: Regex,
    ansi: Regex,
    heading: Regex,
    quote: Regex,
    bullet: Regex,
    image: Regex,
    link: Regex,
    decoration: Regex,
    whitespace: Regex,
}

/// The one line a collapsed reasoning block shows: its latest line, without Markdown decoration.
pub fn latest_thinking_line(text: &str) -> String {
    static P: OnceLock<ThinkingPatterns> = OnceLock::new();
    let p = P.get_or_init(|| ThinkingPatterns {
        newline: Regex::new(r"\r\n?").unwrap(),
        ansi: Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap(),
        heading: Regex::new(r"^#{1,6}\s+").unwrap(),
        quote: Regex::new(r"^>\s*").unwrap(),
        bullet: Regex::new(r"^([-*+]|\d+[.)])\s+").unwrap(),
        image: Regex::new(r"!\[([^\]]*)\]\([^)]*\)").unwrap(),
        link: Regex::new(r"\[([^\]]+)\]\([^)]*\)").unwrap(),
        decoration: Regex::new(r"[*_~`]").unwrap(),
        whitespace: Regex::new(r"\s+").unwrap(),
    });
    let normalized = p.newline.replace_all(text, "\n");
    let cleaned = p.ansi.replace_all(&normalized, "");
    let last = cleaned.split('\n').map(crate::js::trim).rfind(|line| !line.is_empty()).unwrap_or_default();
    let line = p.heading.replace(last, "");
    let line = p.quote.replace(&line, "");
    let line = p.bullet.replace(&line, "");
    let line = p.image.replace_all(&line, "$1");
    let line = p.link.replace_all(&line, "$1");
    let line = p.decoration.replace_all(&line, "");
    let line = p.whitespace.replace_all(&line, " ");
    crate::js::trim(&line).to_string()
}

/// The chat's duration buckets for a span that is still running.
pub fn format_elapsed(from: &str, now_ms: f64) -> String {
    format_span(ms(from), now_ms)
}

fn format_span(start: f64, end: f64) -> String {
    if !start.is_finite() || !end.is_finite() || end <= start {
        return String::new();
    }
    let seconds = (((end - start) / 1000.0).round() as i64).max(1);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    let rest = seconds % 60;
    if minutes < 60 {
        return if rest > 0 { format!("{minutes}m {rest}s") } else { format!("{minutes}m") };
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

fn base(row: &ChatEventRow, role: ChatRole, kind: ChatEntryKind, key: Option<String>) -> ChatEntry {
    let mut entry = ChatEntry::bare(
        key.unwrap_or_else(|| format!("event-{}", row.seq)),
        Some(row.seq),
        row.turn_id.clone(),
        row.created_at.clone(),
        role,
        kind,
    );
    entry.event_type = Some(row.kind.clone());
    entry
}

fn text_entry(row: &ChatEventRow, role: ChatRole, text: String, attachments: Option<&Value>) -> ChatEntry {
    let mut entry = base(row, role, ChatEntryKind::Text, None);
    entry.text = Some(text);
    if let Some(Value::Array(items)) = attachments {
        entry.attachments = Some(items.clone());
    }
    entry
}

fn widget_entry(row: &ChatEventRow, role: ChatRole, kind: WidgetKind, data: Value, key: Option<String>) -> ChatEntry {
    let mut entry = base(row, role, ChatEntryKind::Widget, key);
    entry.widget = Some(ChatWidget { kind, data });
    entry
}

/// A message sent into a chat: the user's, or another agent's under its name (`agent_threads`).
fn message_entry(row: &ChatEventRow) -> ChatEntry {
    let p = &row.payload;
    let mut entry = text_entry(row, ChatRole::User, s(p.get("text")), p.get("attachments"));
    entry.author = agent_author(p).map(|author| author.name);
    entry
}

/// One agent-to-agent exchange's line in a main conversation. The row names
/// only the thread and exchange; the API fills in the two agents, where the
/// exchange stands and the thread behind it (`AgentThreadView`).
fn agent_thread_entry(row: &ChatEventRow) -> ChatEntry {
    let p = &row.payload;
    widget_entry(row, ChatRole::System, WidgetKind::AgentThread, json!({ "threadId": s(p.get("threadId")), "exchangeId": s(p.get("exchangeId")) }), None)
}

fn thinking_entry(row: &ChatEventRow) -> ChatEntry {
    let mut entry = base(row, ChatRole::Agent, ChatEntryKind::Thinking, None);
    entry.text = Some(s(row.payload.get("text")));
    entry
}

fn payload_value(row: &ChatEventRow) -> Value {
    Value::Object(row.payload.clone())
}

/* ------------------------------------------------------------------ */
/* Workstream                                                          */
/* ------------------------------------------------------------------ */

/// Events the model emits while it works; they fold into one burst.
pub const WORKSTREAM_ACTIVITY_TYPES: &[&str] = &["run.progress", "agent.thinking", "tool.call", "file.changed", "git.commit", "test.result"];

/// What an agent's turn reports that a workstream transcript shows: its
/// activity, messages and images. A workflow node's turn keeps exactly these
/// on its step workstream, so they render as an engineering run's do.
pub const AGENT_TURN_TYPES: &[&str] = &[
    "run.progress",
    "agent.thinking",
    "tool.call",
    "file.changed",
    "git.commit",
    "test.result",
    "agent.message",
    "agent.image",
    "agent.image.missing",
];

/// A finished workflow step whose agent reported nothing: no agent started on it.
pub const STEP_NEVER_RAN: &str = "This step never ran: no agent started on it.";
/// A finished workflow step whose agent ran and reported nothing.
pub const STEP_RAN_QUIETLY: &str = "The agent ran but reported no turns.";
/// A finished workflow step from before node turns were kept on its workstream.
pub const STEP_TURNS_NOT_RECORDED: &str = "No agent turns were recorded: this step ran before node runs kept them.";

/// What a finished workflow step's transcript says when it shows no agent
/// turns, and the `step.status` row it follows: that the step never ran, ran
/// without a word, or ran before its turns were kept. None while it is still
/// queued or running, when it shows turns, or on a workstream that is not a step.
pub fn step_turns_note(rows: &[ChatEventRow]) -> Option<(&ChatEventRow, &'static str)> {
    let status = |row: &ChatEventRow| s(row.payload.get("status"));
    let statuses: Vec<&ChatEventRow> = rows.iter().filter(|row| row.kind == "step.status").collect();
    let last = *statuses.last()?;
    if matches!(status(last).as_str(), "queued" | "running") || rows.iter().any(|row| AGENT_TURN_TYPES.contains(&row.kind.as_str())) {
        return None;
    }
    let note = if !statuses.iter().any(|row| status(row) == "running") {
        STEP_NEVER_RAN
    } else if statuses.iter().any(|row| row.payload.get("recordsTurns") == Some(&Value::Bool(true))) {
        STEP_RAN_QUIETLY
    } else {
        STEP_TURNS_NOT_RECORDED
    };
    Some((last, note))
}

/// The entry for one activity event, on every surface that shows the full stream.
fn activity_entries(row: &ChatEventRow) -> Vec<ChatEntry> {
    let kind = row.kind.as_str();
    match kind {
        "agent.thinking" => vec![thinking_entry(row)],
        "tool.call" => vec![widget_entry(row, ChatRole::Agent, WidgetKind::ToolCall, tool_call_view(&row.payload, ToolCallShow::Full), None)],
        "run.progress" => vec![widget_entry(row, ChatRole::System, WidgetKind::RunProgress, payload_value(row), None)],
        "file.changed" | "git.commit" | "test.result" => {
            vec![widget_entry(row, ChatRole::Agent, WidgetKind::from_wire(kind).expect("a widget kind"), payload_value(row), None)]
        }
        _ => vec![],
    }
}

pub struct WorkstreamState {
    first_task_seq: Option<i64>,
    answered_turns: HashSet<String>,
    /// A finished step's note on its missing turns (`step_turns_note`).
    step_note: Option<ChatEntry>,
}

/// The first task row is the opening objective, unless a user message came first.
fn first_task_prompt_seq(rows: &[ChatEventRow]) -> Option<i64> {
    let task = rows.iter().find(|row| row.kind == "task.created")?;
    if rows.iter().any(|row| row.kind == "user.message" && row.seq < task.seq) {
        None
    } else {
        Some(task.seq)
    }
}

/// Turns whose answer was already streamed; their completion summary would repeat it.
fn turns_with_agent_answer(rows: &[ChatEventRow]) -> HashSet<String> {
    rows.iter()
        .filter(|row| row.kind == "agent.message")
        .filter_map(|row| {
            let turn = row.turn_id.as_ref()?;
            let text = row.payload.get("text")?.as_str()?;
            (!crate::js::trim(text).is_empty()).then(|| turn.clone())
        })
        .collect()
}

fn workstream_line(row: &ChatEventRow) -> String {
    let p = &row.payload;
    let get = |key: &str| p.get(key);
    match row.kind.as_str() {
        "workstream.created" => format!("Workstream created on {}", s(get("branch"))),
        "workstream.imported" => {
            let workspace = if crate::js::truthy(get("workspaceName")) { get("workspaceName") } else { get("workspaceId") };
            format!(
                "Imported from {} workspace {} on {}{}",
                s(get("source")),
                s(workspace),
                s(get("branch")),
                if crate::js::truthy(get("state")) { format!(" · state: {}", s(get("state"))) } else { String::new() }
            )
        }
        "task.created" => format!("Task created · {} risk", s(get("risk"))),
        "routing.decided" => {
            let reasons = match get("reasons") {
                Some(Value::Array(items)) => items.iter().map(|item| s(Some(item))).filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · "),
                _ => String::new(),
            };
            let model_reason = s(get("modelReason"));
            let reason = if model_reason.is_empty() { reasons } else { model_reason };
            // Which harness ran and why the chosen one was skipped comes first: never a silent switch.
            let reason = [s(get("harnessFallback")), reason].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" · ");
            format!(
                "Routed to {} / {}{}{}",
                s(get("adapter")),
                s(get("model")),
                if reason.is_empty() { String::new() } else { format!(" — {reason}") },
                if get("fallback") == Some(&Value::Bool(true)) { " · fallback" } else { "" }
            )
        }
        "run.queued" => format!("Run queued (attempt {})", s(get("attempt"))),
        "run.leased" => format!("Leased to {} · epoch {}", s(get("runtimeId")), s(get("epoch"))),
        "run.started" => "Run started".to_string(),
        "attention.resolved" => format!("Attention resolved · {}", s(get("dedupeKey"))),
        "investigate.watch.started" => crate::investigate::investigation_watch_label(&s(get("stream")), &s(get("computer"))),
        "investigate.watch.stopped" => crate::investigate::investigation_watch_stopped_label(&s(get("stream")), &s(get("reason"))),
        // Discovery's own account of itself: one text, shared with the ticket.
        "discovery.recorded" | "discovery.decided" | "review.automated" | "step.status" | "workflow.delivered" => {
            let message = s(get("message"));
            if message.is_empty() { row.kind.clone() } else { message }
        }
        "workstream.integrated" => format!("Merged into {}", s(get("branch"))),
        "workstream.archived" => "Archived · hidden from the lists (branch kept)".to_string(),
        "workstream.unarchived" => "Restored to the lists".to_string(),
        "workstream.unpushed.held" if get("refused").is_some_and(Value::is_object) => {
            format!("The forge refused the push; the commits are held on {}", s(get("runtimeName")))
        }
        "workstream.unpushed.held" => format!("Unpushed commits are held on {}", s(get("runtimeName"))),
        "workstream.unpushed.cleared" => {
            if s(get("reason")) == "discarded" {
                format!("Unpushed commits on {} were discarded", s(get("runtimeName")))
            } else {
                "Unpushed commits were pushed".to_string()
            }
        }
        "git.pushed" => format!("Pushed {} to the forge", crate::js::slice(&s(get("sha")), 0, 7)),
        other => other.to_string(),
    }
}

fn run_status(row: &ChatEventRow, status: &str, extra: (&str, Value)) -> ChatEntry {
    run_status_many(row, status, &[extra])
}

fn run_status_many(row: &ChatEventRow, status: &str, extras: &[(&str, Value)]) -> ChatEntry {
    let mut data = Map::new();
    data.insert("status".into(), json!(status));
    for (key, value) in extras {
        data.insert((*key).into(), value.clone());
    }
    data.insert("payload".into(), payload_value(row));
    widget_entry(row, ChatRole::System, WidgetKind::RunStatus, Value::Object(data), None)
}

fn workstream_entries(row: &ChatEventRow, state: &WorkstreamState) -> Vec<ChatEntry> {
    let p = &row.payload;
    let kind = row.kind.as_str();
    if WORKSTREAM_ACTIVITY_TYPES.contains(&kind) {
        return activity_entries(row);
    }
    // State the header already shows, not something that happened in the conversation.
    if matches!(
        kind,
        "change.observed"
            | "ci.observed"
            | "workstream.workspace.chosen"
            | "workstream.workspace.prepared"
            | "workstream.workspace.failed"
            | "workstream.state.baselined"
            | "run.stop.requested"
            | "run.status.baselined"
    ) {
        return Vec::new();
    }
    vec![match kind {
        "user.message" => message_entry(row),
        AGENT_THREAD_EVENT => agent_thread_entry(row),
        "task.created" => {
            let objective = crate::js::trim(&s(p.get("objective"))).to_string();
            let prompt = if objective.is_empty() { crate::js::trim(&s(p.get("title"))).to_string() } else { objective };
            if Some(row.seq) == state.first_task_seq && !prompt.is_empty() {
                text_entry(row, ChatRole::User, prompt, p.get("attachments"))
            } else {
                text_entry(row, ChatRole::System, workstream_line(row), None)
            }
        }
        "agent.message" => text_entry(row, ChatRole::Agent, s(p.get("text")), None),
        "agent.image" => {
            let image = p.get("image").and_then(parse_image_output);
            widget_entry(row, ChatRole::Agent, WidgetKind::Image, json!({ "image": image }), None)
        }
        "agent.image.missing" => {
            let reason = crate::js::trim(&s(p.get("reason"))).to_string();
            text_entry(row, ChatRole::System, format!("Screenshot not captured: {}", if reason.is_empty() { "no reason given" } else { &reason }), None)
        }
        "run.completed" => {
            let answered = row.turn_id.as_ref().is_some_and(|turn| state.answered_turns.contains(turn));
            run_status(row, "completed", ("hasAnswer", json!(answered)))
        }
        "run.failed" => run_status(row, "failed", ("error", json!(s(p.get("error"))))),
        "run.stalled" => run_status(row, "stalled", ("reason", json!(s(p.get("reason"))))),
        "run.interrupted" => run_status_many(
            row,
            "recovering",
            &[
                ("reason", json!(s(p.get("reason")))),
                ("safePoint", json!(s(p.get("safePoint")))),
                ("recoverable", json!(p.get("recoverable").and_then(Value::as_bool).unwrap_or(true))),
            ],
        ),
        "run.resumed" => run_status_many(
            row,
            "resumed",
            &[
                ("reason", json!(s(p.get("reason")))),
                ("safePoint", json!(s(p.get("safePoint")))),
            ],
        ),
        "run.paused" => run_status(row, "paused", ("reason", json!(s(p.get("reason"))))),
        "run.continued" => run_status(row, "continued", ("reason", json!(s(p.get("reason"))))),
        "run.cancelled" => run_status(row, "cancelled", ("reason", json!(s(p.get("reason"))))),
        "approval.requested" | "approval.resolved" => approval_entry(row),
        "change.requested" | "change.opened" | "change.ready" | "change.failed" => {
            widget_entry(row, ChatRole::System, WidgetKind::Change, payload_value(row), None)
        }
        _ => text_entry(row, ChatRole::System, workstream_line(row), None),
    }]
}

/// The workstream transcript.
pub struct WorkstreamProjection;

impl ChatProjection for WorkstreamProjection {
    type State = WorkstreamState;

    fn activity_types(&self) -> &[&str] {
        WORKSTREAM_ACTIVITY_TYPES
    }

    fn prepare(&self, rows: &[ChatEventRow]) -> WorkstreamState {
        let step_note = step_turns_note(rows).map(|(row, note)| {
            let mut entry = base(row, ChatRole::System, ChatEntryKind::Text, Some(format!("step-note-{}", row.seq)));
            entry.text = Some(note.to_string());
            entry
        });
        WorkstreamState { first_task_seq: first_task_prompt_seq(rows), answered_turns: turns_with_agent_answer(rows), step_note }
    }

    fn entries(&self, row: &ChatEventRow, state: &WorkstreamState) -> Vec<ChatEntry> {
        workstream_entries(row, state)
    }

    fn trailing(&self, state: &WorkstreamState) -> Vec<ChatEntry> {
        state.step_note.iter().cloned().collect()
    }
}

/// Workstream events keep their run id as the turn id.
pub fn chat_row_from_stored_event(event: &crate::events::StoredEvent) -> ChatEventRow {
    ChatEventRow {
        seq: event.seq as i64,
        kind: event.kind.clone(),
        payload: event.payload.clone(),
        created_at: event.created_at.clone(),
        turn_id: event.run_id.clone(),
    }
}

pub fn chat_entries_from_workstream_events(events: &[crate::events::StoredEvent], live: bool) -> Vec<ChatEntry> {
    let rows: Vec<ChatEventRow> = events.iter().map(chat_row_from_stored_event).collect();
    chat_entries_from_events(&WorkstreamProjection, &rows, live)
}

/* ------------------------------------------------------------------ */
/* Planning and breakout                                               */
/* ------------------------------------------------------------------ */

pub const PLANNING_TRANSCRIPT_TYPES: &[&str] = &[
    "user.message",
    "agent.message",
    "action.proposed",
    "action.result",
    "panel.focus",
    "config.requested",
    "config.updated",
    "refinement.started",
    "memory.created",
    "memory.corrected",
    "breakout.opened",
    "breakout.returned",
    "approval.requested",
    "approval.resolved",
    PM_REPORT_EVENT,
    AGENT_THREAD_EVENT,
];

/// What an intent-only surface folds into its activity burst: the control
/// plane's `agent.progress` lines and tool calls with their content withheld.
pub const INTENT_ACTIVITY_TYPES: &[&str] = &["agent.progress", "tool.call"];

pub fn intent_activity_entries(row: &ChatEventRow) -> Vec<ChatEntry> {
    if row.kind == "tool.call" {
        return vec![widget_entry(row, ChatRole::Agent, WidgetKind::ToolCall, tool_call_view(&row.payload, ToolCallShow::Intent), None)];
    }
    vec![widget_entry(row, ChatRole::System, WidgetKind::RunProgress, json!({ "message": s(row.payload.get("message")) }), None)]
}

/// What a planning projection reads beside the events.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanningProjectionContext {
    pub actions: Vec<PlanningAction>,
    pub refinements: Vec<NoteRefinementSession>,
    /// Set when this conversation is itself a breakout.
    pub breakout: Option<PlanningBreakout>,
    /// Breakouts known for the project, beyond the ones this detail carries.
    pub breakouts: Vec<PlanningBreakout>,
    /// The newest page of the transcript.
    pub latest_page: bool,
}

pub struct PlanningState {
    started: HashSet<String>,
    proposed: HashSet<String>,
    superseded: HashSet<i64>,
    /// The latest known state of each configuration request, by id.
    configurations: HashMap<String, Map<String, Value>>,
}

/// Fold `config.requested` and later `config.updated` rows into one state per request.
fn configuration_states(rows: &[ChatEventRow]) -> HashMap<String, Map<String, Value>> {
    let mut states: HashMap<String, Map<String, Value>> = HashMap::new();
    for row in rows.iter().filter(|row| row.kind == "config.requested") {
        if let Some(Value::Object(request)) = row.payload.get("request") {
            states.insert(str_or(request.get("id"), "undefined"), request.clone());
        }
    }
    for row in rows.iter().filter(|row| row.kind == "config.updated") {
        let p = &row.payload;
        let Some(existing) = states.get_mut(&s(p.get("requestId"))) else { continue };
        let status = p.get("status").and_then(Value::as_str).filter(|status| matches!(*status, "pending" | "set" | "revoked"));
        if let Some(status) = status {
            existing.insert("status".into(), json!(status));
        } else {
            let current = existing.get("status").cloned().unwrap_or(Value::Null);
            existing.insert("status".into(), current);
        }
        let scope = p.get("scope").and_then(Value::as_str).filter(|scope| matches!(*scope, "project" | "account"));
        existing.insert("valueScope".into(), scope.map_or(Value::Null, |scope| json!(scope)));
        let nullable = |key: &str| match p.get(key) {
            None | Some(Value::Null) => Value::Null,
            value => json!(s(value)),
        };
        existing.insert("setBy".into(), nullable("setBy"));
        existing.insert("setAt".into(), nullable("setAt"));
    }
    states
}

/// Every `agent.message` row but the newest of its turn.
pub fn superseded_agent_messages(rows: &[ChatEventRow]) -> HashSet<i64> {
    let mut latest: HashMap<&str, i64> = HashMap::new();
    for row in rows.iter().filter(|row| row.kind == "agent.message") {
        if let Some(turn) = row.turn_id.as_deref() {
            let entry = latest.entry(turn).or_insert(row.seq);
            *entry = (*entry).max(row.seq);
        }
    }
    rows.iter()
        .filter(|row| row.kind == "agent.message")
        .filter(|row| row.turn_id.as_deref().is_some_and(|turn| latest.get(turn) != Some(&row.seq)))
        .map(|row| row.seq)
        .collect()
}

fn is_live_action(action: &PlanningAction) -> bool {
    matches!(action.status, PlanningActionStatus::Pending | PlanningActionStatus::Applying)
}

fn is_refine_note(action: &PlanningAction) -> bool {
    matches!(action.action, PlanningActionInput::RefineNote(_))
}

/// A session with the full actions behind its proposals.
fn refinement_data(session: &NoteRefinementSession, actions: &[PlanningAction], working_session: bool) -> Value {
    let ids: HashSet<&str> = session.notes.iter().flat_map(|note| note.proposals.iter().map(|proposal| proposal.action_id.as_str())).collect();
    let actions: Vec<&PlanningAction> = actions.iter().filter(|action| ids.contains(action.id.as_str())).collect();
    json!({ "session": session, "actions": actions, "workingSession": working_session })
}

/// The PM and breakout transcript.
pub struct PlanningProjection {
    pub context: PlanningProjectionContext,
}

impl ChatProjection for PlanningProjection {
    type State = PlanningState;

    fn visible(&self, row: &ChatEventRow) -> bool {
        PLANNING_TRANSCRIPT_TYPES.contains(&row.kind.as_str()) || INTENT_ACTIVITY_TYPES.contains(&row.kind.as_str())
    }

    fn activity_types(&self) -> &[&str] {
        INTENT_ACTIVITY_TYPES
    }

    fn prepare(&self, rows: &[ChatEventRow]) -> PlanningState {
        PlanningState {
            started: rows.iter().filter(|row| row.kind == "refinement.started").map(|row| s(row.payload.get("sessionId"))).collect(),
            proposed: rows.iter().filter(|row| row.kind == "action.proposed").map(|row| s(row.payload.get("actionId"))).collect(),
            superseded: superseded_agent_messages(rows),
            configurations: configuration_states(rows),
        }
    }

    fn entries(&self, row: &ChatEventRow, state: &PlanningState) -> Vec<ChatEntry> {
        let context = &self.context;
        let p = &row.payload;
        match row.kind.as_str() {
            "user.message" => {
                let mut entry = message_entry(row);
                entry.delivery = chat_delivery(Some(p));
                vec![entry]
            }
            "agent.message" => {
                if state.superseded.contains(&row.seq) {
                    vec![]
                } else {
                    vec![text_entry(row, ChatRole::Agent, s(p.get("text")), None)]
                }
            }
            "agent.progress" | "tool.call" => intent_activity_entries(row),
            "panel.focus" => vec![widget_entry(row, ChatRole::Agent, WidgetKind::PlanningFocus, json!({ "focus": p }), None)],
            "approval.requested" | "approval.resolved" => vec![approval_entry(row)],
            "config.requested" => {
                let id = s(p.get("request").and_then(|request| request.get("id")));
                // One card per request, kept where it was asked for while later updates fold into it.
                match state.configurations.get(&id) {
                    Some(request) => vec![widget_entry(
                        row,
                        ChatRole::Agent,
                        WidgetKind::ConfigRequest,
                        json!({ "request": request }),
                        Some(format!("config-{}", s(request.get("id")))),
                    )],
                    None => vec![],
                }
            }
            "config.updated" => vec![],
            "memory.created" | "memory.corrected" => {
                let mut data = Map::new();
                data.insert("kind".into(), json!(if row.kind == "memory.corrected" { "corrected" } else { "created" }));
                for key in ["memory", "previousStatement", "reason"] {
                    if let Some(value) = p.get(key) {
                        data.insert(key.into(), value.clone());
                    }
                }
                vec![widget_entry(row, ChatRole::System, WidgetKind::PlanningMemory, Value::Object(data), None)]
            }
            "breakout.opened" | "breakout.returned" => {
                let breakout_id = p.get("breakoutId");
                let matches = |item: &PlanningBreakout| breakout_id == Some(&Value::String(item.id.clone()));
                let linked = context.breakouts.iter().find(|item| matches(item)).or(context.breakout.as_ref().filter(|item| matches(item)));
                // A returned breakout is one card at its return point; inside the
                // breakout itself the banner already shows the return.
                if row.kind == "breakout.opened" && linked.is_some_and(|item| item.status == PlanningBreakoutStatus::Returned) {
                    return vec![];
                }
                if row.kind == "breakout.returned" && context.breakout.is_some() {
                    return vec![];
                }
                vec![widget_entry(
                    row,
                    ChatRole::System,
                    WidgetKind::PlanningBreakout,
                    json!({ "breakoutId": s(breakout_id), "breakout": linked, "payload": p }),
                    None,
                )]
            }
            PM_REPORT_EVENT => vec![widget_entry(row, ChatRole::System, WidgetKind::PmReport, json!({ "report": p }), None)],
            AGENT_THREAD_EVENT => vec![agent_thread_entry(row)],
            "refinement.started" => {
                let session = context.refinements.iter().find(|item| p.get("sessionId") == Some(&Value::String(item.id.clone())));
                match session {
                    Some(session) => vec![widget_entry(row, ChatRole::Agent, WidgetKind::PlanningRefinement, refinement_data(session, &context.actions, context.breakout.is_some()), None)],
                    None => vec![],
                }
            }
            "action.proposed" => context
                .actions
                .iter()
                .filter(|action| p.get("actionId") == Some(&Value::String(action.id.clone())) && is_live_action(action) && !is_refine_note(action))
                .map(|action| {
                    widget_entry(
                        row,
                        ChatRole::Agent,
                        WidgetKind::PlanningAction,
                        json!({ "kind": "proposal", "action": action }),
                        Some(format!("event-{}-{}", row.seq, action.id)),
                    )
                })
                .collect(),
            _ => {
                // The action names what the outcome changed; the event alone only has its id.
                let action = context.actions.iter().find(|item| p.get("actionId") == Some(&Value::String(item.id.clone())));
                vec![widget_entry(
                    row,
                    ChatRole::System,
                    WidgetKind::PlanningAction,
                    json!({ "kind": "outcome", "actionId": s(p.get("actionId")), "payload": p, "action": action }),
                    None,
                )]
            }
        }
    }

    fn anchored(&self, state: &PlanningState) -> Vec<ChatEntry> {
        if !self.context.latest_page {
            return Vec::new();
        }
        let mut sessions: Vec<&NoteRefinementSession> = self.context.refinements.iter().filter(|session| !state.started.contains(&session.id)).collect();
        sessions.sort_by(|a, b| by_time_then(&a.created_at, &b.created_at, &a.id, &b.id));
        sessions
            .into_iter()
            .map(|session| {
                let mut entry = ChatEntry::bare(format!("refinement-{}", session.id), None, None, session.created_at.clone(), ChatRole::Agent, ChatEntryKind::Widget);
                entry.widget = Some(ChatWidget { kind: WidgetKind::PlanningRefinement, data: refinement_data(session, &self.context.actions, self.context.breakout.is_some()) });
                entry
            })
            .collect()
    }

    fn trailing(&self, state: &PlanningState) -> Vec<ChatEntry> {
        if !self.context.latest_page {
            return Vec::new();
        }
        self.context
            .actions
            .iter()
            .filter(|action| action.status == PlanningActionStatus::Pending && !is_refine_note(action) && !state.proposed.contains(&action.id))
            .map(|action| {
                let mut entry = ChatEntry::bare(format!("action-{}", action.id), None, None, action.created_at.clone(), ChatRole::Agent, ChatEntryKind::Widget);
                entry.widget = Some(ChatWidget { kind: WidgetKind::PlanningAction, data: json!({ "kind": "proposal", "action": action }) });
                entry
            })
            .collect()
    }
}

pub fn chat_row_from_planning_event(event: &PlanningEvent) -> ChatEventRow {
    ChatEventRow {
        seq: event.seq,
        kind: event.kind.clone(),
        payload: event.payload.clone(),
        created_at: event.created_at.clone(),
        turn_id: event.turn_id.clone(),
    }
}

/// The planning transcript from its events and the detail beside them.
#[allow(clippy::too_many_arguments)]
pub fn chat_entries_from_planning(
    events: &[PlanningEvent],
    actions: &[PlanningAction],
    refinements: &[NoteRefinementSession],
    breakout: Option<&PlanningBreakout>,
    detail_breakouts: &[PlanningBreakout],
    option_breakouts: &[PlanningBreakout],
    latest_page: Option<bool>,
    live: bool,
) -> Vec<ChatEntry> {
    let context = PlanningProjectionContext {
        actions: actions.to_vec(),
        refinements: refinements.to_vec(),
        breakout: breakout.cloned(),
        breakouts: option_breakouts.iter().chain(detail_breakouts).cloned().collect(),
        latest_page: latest_page.unwrap_or(true),
    };
    let rows: Vec<ChatEventRow> = events.iter().map(chat_row_from_planning_event).collect();
    chat_entries_from_events(&PlanningProjection { context }, &rows, live)
}

/* ------------------------------------------------------------------ */
/* Design (legacy derived conversations)                               */
/* ------------------------------------------------------------------ */

fn design_stage_summary(version: &DesignVersionView) -> String {
    let artifact = &version.artifact;
    if version.stage == DesignStage::Brief {
        return "I wrote the discovery brief and listed the questions I need answered before drawing designs.".to_string();
    }
    if version.stage == DesignStage::Directions {
        let names: Vec<&str> = match &artifact.options {
            Some(options) => options.iter().map(|option| option.name.as_str()).collect(),
            None => artifact.directions.iter().flatten().map(|direction| direction.name.as_str()).collect(),
        };
        if !names.is_empty() {
            return format!("I worked out {} designs: {}. The canvas has the previews.", names.len(), names.join(", "));
        }
    }
    if artifact.format == crate::design_review::DesignArtifactFormat::Html {
        return format!("{}. The interactive prototype is ready in the Spec tab of the canvas.", artifact.title);
    }
    static PATTERNS: OnceLock<(Regex, Regex, Regex)> = OnceLock::new();
    let (heading, emphasis, paragraph_break) = PATTERNS.get_or_init(|| {
        (Regex::new(r"(?m)^#{1,6}\s+.*$").unwrap(), Regex::new(r"(?m)^_.*_$").unwrap(), Regex::new(r"\n\s*\n").unwrap())
    });
    let clean = heading.replace_all(&artifact.body, "");
    let clean = emphasis.replace_all(&clean, "");
    let clean = crate::js::trim(&clean);
    let paragraph = paragraph_break.split(clean).map(crate::js::trim).find(|part| !part.is_empty());
    match paragraph {
        Some(paragraph) => format!(
            "{}. {}{}",
            artifact.title,
            crate::js::slice(paragraph, 0, 280),
            if crate::js::length(paragraph) > 280 { "…" } else { "" }
        ),
        None => artifact.title.clone(),
    }
}

/// The transcript a review derives when the API did not send one.
fn derived_design_conversation(review: &DesignReviewView) -> Vec<DesignConversationEntry> {
    let entry = |id: String, role, kind, body: String, stage, version_id: Option<String>, created_at: String| DesignConversationEntry {
        id,
        role,
        kind,
        body,
        stage,
        version_id,
        turn_id: None,
        questions: None,
        answered: None,
        created_at,
    };
    let mut entries = vec![entry(
        "brief".into(),
        DesignConversationRole::User,
        DesignConversationKind::Brief,
        review.brief.clone(),
        None,
        None,
        review.created_at.clone(),
    )];
    let mut versions: Vec<&DesignVersionView> = review.versions.iter().collect();
    versions.sort_by(|a, b| crate::js::locale_compare(&a.created_at, &b.created_at));
    for version in versions {
        if !crate::js::trim(&version.notes).is_empty() {
            entries.push(entry(
                format!("note-{}", version.id),
                DesignConversationRole::User,
                DesignConversationKind::Message,
                version.notes.clone(),
                Some(version.stage),
                Some(version.id.clone()),
                version.created_at.clone(),
            ));
        }
        entries.push(entry(
            format!("stage-{}", version.id),
            DesignConversationRole::Agent,
            DesignConversationKind::Stage,
            design_stage_summary(version),
            Some(version.stage),
            Some(version.id.clone()),
            version.created_at.clone(),
        ));
    }
    for decision in &review.gates {
        let gate = decision.gate.as_str().to_uppercase();
        let note = if decision.note.is_empty() { String::new() } else { format!(" {}", decision.note) };
        let approved = decision.decision == crate::design_review::DesignGateDecision::Approved;
        let body = if approved {
            let direction = decision.direction_id.as_deref().filter(|id| !id.is_empty()).map(|id| format!(" — {id}")).unwrap_or_default();
            format!("{gate} approved{direction}.{note}")
        } else {
            format!("{gate} rejected.{note}")
        };
        let kind = if decision.gate == crate::design_review::DesignGate::G2 && approved {
            DesignConversationKind::Handoff
        } else {
            DesignConversationKind::Gate
        };
        let stage = design_gates().iter().find(|gate| gate.id == decision.gate).map(|gate| gate.stage);
        entries.push(entry(
            format!("gate-{}", decision.id),
            DesignConversationRole::System,
            kind,
            body,
            stage,
            Some(decision.version_id.clone()),
            decision.created_at.clone(),
        ));
    }
    entries.sort_by(|a, b| crate::js::locale_compare(&a.created_at, &b.created_at));
    entries
}

fn design_options(version: &DesignVersionView) -> Vec<DesignVisualOption> {
    if let Some(options) = version.artifact.options.as_ref().filter(|options| !options.is_empty()) {
        return options.clone();
    }
    version
        .artifact
        .directions
        .iter()
        .flatten()
        .map(|direction| {
            let mut body = vec![format!("## {}", direction.name), String::new(), direction.summary.clone(), String::new()];
            body.extend(direction.tradeoffs.iter().map(|tradeoff| format!("- {tradeoff}")));
            body.push(String::new());
            body.push(format!("**Best for:** {}", direction.best_for));
            DesignVisualOption {
                id: direction.id.clone(),
                name: direction.name.clone(),
                summary: direction.summary.clone(),
                html: None,
                body: Some(body.join("\n")),
                annotations: None,
                impact: None,
            }
        })
        .collect()
}

fn design_body(entry: &DesignConversationEntry) -> String {
    static DOCTYPE: OnceLock<Regex> = OnceLock::new();
    let doctype = DOCTYPE.get_or_init(|| Regex::new(r"(?i)<!doctype\s+html").unwrap());
    // Older rows were projected from HTML artifact bodies before they were summarised.
    if entry.role == DesignConversationRole::Agent && entry.stage == Some(DesignStage::Spec) && doctype.is_match(&entry.body) {
        return format!("{} output. The interactive prototype is ready in the Spec tab of the canvas.", DesignStage::Spec.label());
    }
    entry.body.clone()
}

fn chat_role(role: DesignConversationRole) -> ChatRole {
    match role {
        DesignConversationRole::User => ChatRole::User,
        DesignConversationRole::Agent => ChatRole::Agent,
        DesignConversationRole::System => ChatRole::System,
    }
}

/// An approval card or its decision: an engineering run's, or a design run's tool call.
fn approval_entry(row: &ChatEventRow) -> ChatEntry {
    widget_entry(row, ChatRole::System, WidgetKind::Approval, payload_value(row), None)
}

/// The design agent stream folded the same way as other surfaces.
struct DesignStreamProjection;

impl ChatProjection for DesignStreamProjection {
    type State = ();

    fn activity_types(&self) -> &[&str] {
        WORKSTREAM_ACTIVITY_TYPES
    }

    fn prepare(&self, _rows: &[ChatEventRow]) {}

    fn entries(&self, row: &ChatEventRow, _state: &()) -> Vec<ChatEntry> {
        let p = &row.payload;
        match row.kind.as_str() {
            "user.message" => vec![text_entry(row, ChatRole::User, s(p.get("text")), p.get("attachments"))],
            "agent.message" => vec![text_entry(row, ChatRole::Agent, s(p.get("text")), None)],
            "approval.requested" | "approval.resolved" => vec![approval_entry(row)],
            _ => activity_entries(row),
        }
    }
}

/// A design review whose turns recorded their agent stream; the review record
/// still owns the brief, stage outputs and gates, placed among the rows by time.
pub fn chat_entries_from_design_events(
    review: &DesignReviewView,
    rows: &[ChatEventRow],
    live: bool,
    latest_page: Option<bool>,
    stored_user_turns: Option<&HashSet<String>>,
) -> Vec<ChatEntry> {
    let record: Vec<ChatEntry> = if latest_page == Some(false) {
        Vec::new()
    } else {
        chat_entries_from_design(review)
            .into_iter()
            .filter(|entry| {
                entry.role != ChatRole::User
                    || entry.turn_id.is_none()
                    || !stored_user_turns.is_some_and(|turns| turns.contains(entry.turn_id.as_ref().unwrap()))
            })
            .collect()
    };
    if rows.is_empty() {
        return record;
    }
    let stream = chat_entries_from_events(&DesignStreamProjection, rows, live);
    // Not `anchored`: that re-sorts by key on equal times.
    let mut merged = Vec::new();
    let mut next = 0;
    for entry in stream {
        while next < record.len() && ms(&record[next].created_at) <= ms(&entry.created_at) {
            merged.push(record[next].clone());
            next += 1;
        }
        merged.push(entry);
    }
    merged.extend(record[next..].iter().cloned());
    merged
}

fn meta(item: &DesignConversationEntry) -> IndexMap<&'static str, Value> {
    let mut meta = IndexMap::new();
    meta.insert("stage", json!(item.stage));
    meta.insert("versionId", json!(item.version_id));
    meta
}

fn with_meta(item: &DesignConversationEntry, extra: Vec<(&'static str, Value)>) -> Value {
    let mut data = meta(item);
    for (key, value) in extra {
        data.insert(key, value);
    }
    json!(data)
}

/// Entries for a design review whose conversation is derived from the record.
pub fn chat_entries_from_design(review: &DesignReviewView) -> Vec<ChatEntry> {
    let conversation = match review.conversation.as_ref().filter(|items| !items.is_empty()) {
        Some(items) => items.clone(),
        None => derived_design_conversation(review),
    };
    let mut entries = Vec::new();
    for item in &conversation {
        let turn_id = item.turn_id.clone().flatten();
        let entry = ChatEntry::bare(item.id.clone(), None, turn_id.clone(), item.created_at.clone(), chat_role(item.role), ChatEntryKind::Widget);
        let widget = |kind: WidgetKind, data: Value| {
            let mut entry = entry.clone();
            entry.widget = Some(ChatWidget { kind, data });
            entry
        };
        match item.kind {
            DesignConversationKind::Brief => entries.push(widget(WidgetKind::DesignBrief, with_meta(item, vec![("body", json!(item.body))]))),
            DesignConversationKind::Message => {
                let mut text = entry.clone();
                text.kind = ChatEntryKind::Text;
                text.text = Some(item.body.clone());
                entries.push(text);
            }
            DesignConversationKind::Stage => {
                entries.push(widget(WidgetKind::DesignStage, with_meta(item, vec![("body", json!(design_body(item)))])));
                let version = if item.stage == Some(DesignStage::Directions) {
                    review.versions.iter().find(|candidate| Some(&candidate.id) == item.version_id.as_ref())
                } else {
                    None
                };
                let options = version.map(design_options).unwrap_or_default();
                if !options.is_empty() {
                    let mut card = widget(WidgetKind::DesignOptions, with_meta(item, vec![("options", json!(options))]));
                    card.key = format!("options-{}", item.version_id.as_deref().unwrap_or("null"));
                    entries.push(card);
                }
            }
            DesignConversationKind::Question => {
                let mut extra = vec![("body", json!(item.body))];
                if let Some(questions) = item.questions.as_ref().filter(|questions| !questions.is_empty()) {
                    extra.push(("questions", json!(questions)));
                    extra.push(("answered", json!(item.answered.unwrap_or(false))));
                    extra.push(("turnId", json!(turn_id)));
                }
                entries.push(widget(WidgetKind::DesignQuestion, with_meta(item, extra)));
            }
            DesignConversationKind::Gate | DesignConversationKind::Handoff => {
                entries.push(widget(WidgetKind::DesignGate, with_meta(item, vec![("kind", json!(item.kind)), ("body", json!(item.body))])));
            }
            DesignConversationKind::Error => entries.push(widget(WidgetKind::Error, with_meta(item, vec![("body", json!(item.body))]))),
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(seq: i64, kind: &str, payload: Value, at: &str, turn: Option<&str>) -> ChatEventRow {
        ChatEventRow {
            seq,
            kind: kind.into(),
            payload: payload.as_object().cloned().unwrap_or_default(),
            created_at: at.into(),
            turn_id: turn.map(str::to_string),
        }
    }

    #[test]
    fn a_harness_fallback_is_stated_in_the_routing_line() {
        let routed = json!({ "adapter": "claude", "model": "claude/opus", "modelReason": "requested model", "harnessFallback": "Fell back to \"claude\": \"dsh\" is not assigned to this project.", "fallback": true });
        let rows = vec![row(1, "routing.decided", routed, "2026-11-18T10:00:00Z", None)];
        let entries = chat_entries_from_events(&WorkstreamProjection, &rows, false);
        assert_eq!(
            entries[0].text.as_deref(),
            Some("Routed to claude / claude/opus — Fell back to \"claude\": \"dsh\" is not assigned to this project. · requested model · fallback")
        );
    }

    #[test]
    fn discovery_reaches_the_run_conversation_as_its_own_text() {
        let rows = vec![
            row(1, "discovery.recorded", json!({ "projectTaskId": "t1", "status": "split_proposed", "message": "Discovery · Needs you" }), "2026-11-18T10:00:00Z", Some("r1")),
            row(2, "discovery.decided", json!({ "projectTaskId": "t1", "decision": "accept_risk", "message": "Risk accepted by Ada." }), "2026-11-18T10:05:00Z", None),
        ];
        let entries = chat_entries_from_events(&WorkstreamProjection, &rows, false);
        let texts: Vec<_> = entries.iter().map(|entry| (entry.role, entry.text.as_deref())).collect();
        assert_eq!(texts, vec![(ChatRole::System, Some("Discovery · Needs you")), (ChatRole::System, Some("Risk accepted by Ada."))]);
    }

    #[test]
    fn a_workflow_step_shows_its_turns_or_says_why_it_has_none() {
        let at = "2026-12-09T10:00:00Z";
        let status = |seq: i64, state: &str, recorded: bool| {
            let mut payload = json!({ "turnId": "nturn_1", "status": state, "message": format!("Review {state}") });
            if recorded {
                payload["recordsTurns"] = json!(true);
            }
            row(seq, "step.status", payload, at, None)
        };
        let texts = |rows: &[ChatEventRow]| -> Vec<String> {
            chat_entries_from_events(&WorkstreamProjection, rows, false).iter().filter_map(|entry| entry.text.clone()).collect()
        };
        // Its turns, as an engineering run's.
        let ran = vec![
            status(1, "queued", true),
            status(2, "running", false),
            row(3, "tool.call", json!({ "name": "Read", "output": "a" }), at, Some("nturn_1")),
            row(4, "agent.message", json!({ "text": "Approved." }), at, Some("nturn_1")),
            status(5, "completed", false),
        ];
        let entries = chat_entries_from_events(&WorkstreamProjection, &ran, false);
        assert!(entries.iter().any(|entry| entry.activity.is_some()));
        assert_eq!(texts(&ran), vec!["Review queued", "Review running", "Approved.", "Review completed"]);
        // Still under way: nothing to explain yet.
        assert_eq!(texts(&[status(1, "queued", true), status(2, "running", false)]), vec!["Review queued", "Review running"]);
        // Never started, ran quietly, or ran before turns were kept.
        assert_eq!(texts(&[status(1, "queued", true), status(2, "cancelled", false)]).last().map(String::as_str), Some(STEP_NEVER_RAN));
        assert_eq!(
            texts(&[status(1, "queued", true), status(2, "running", false), status(3, "completed", false)]).last().map(String::as_str),
            Some(STEP_RAN_QUIETLY)
        );
        assert_eq!(
            texts(&[status(1, "queued", false), status(2, "running", false), status(3, "completed", false)]).last().map(String::as_str),
            Some(STEP_TURNS_NOT_RECORDED)
        );
        // An engineering workstream has no step note.
        assert_eq!(texts(&[row(1, "git.pushed", json!({ "sha": "0123456789" }), at, None)]), vec!["Pushed 0123456 to the forge"]);
    }

    #[test]
    fn a_workflow_delivery_reads_as_its_message() {
        let rows = vec![row(
            1,
            "workflow.delivered",
            json!({ "event": "pr.opened", "from": { "id": "engineering", "title": "Engineering" }, "reached": [], "message": "pr.opened from Engineering reached no node" }),
            "2026-12-09T10:00:00Z",
            None,
        )];
        let entries = chat_entries_from_events(&WorkstreamProjection, &rows, false);
        assert_eq!(entries[0].text.as_deref(), Some("pr.opened from Engineering reached no node"));
        assert_eq!(entries[0].role, ChatRole::System);
    }

    #[test]
    fn a_push_shows_in_the_conversation_but_header_state_does_not() {
        let at = "2026-11-22T10:00:00Z";
        let rows = vec![
            row(1, "git.pushed", json!({ "sha": "0123456789abcdef" }), at, None),
            row(2, "change.observed", json!({ "status": { "state": "open" } }), at, None),
            row(3, "workstream.workspace.chosen", json!({ "mode": "forge" }), at, None),
            row(4, "workstream.workspace.prepared", json!({ "branchBaseSha": null }), at, None),
            row(5, "workstream.workspace.failed", json!({ "error": "x" }), at, None),
            row(6, "workstream.state.baselined", json!({ "repoReady": true }), at, None),
        ];
        let entries = chat_entries_from_events(&WorkstreamProjection, &rows, false);
        let texts: Vec<_> = entries.iter().map(|entry| (entry.role, entry.text.as_deref())).collect();
        assert_eq!(texts, vec![(ChatRole::System, Some("Pushed 0123456 to the forge"))]);
    }

    #[test]
    fn workstream_activity_folds_into_one_burst_ended_by_a_message() {
        let rows = vec![
            row(1, "task.created", json!({ "objective": "Fix it", "risk": "low" }), "2026-11-16T10:00:00Z", None),
            row(2, "agent.thinking", json!({ "text": "## Plan\n- **read** the code" }), "2026-11-16T10:00:01Z", Some("r1")),
            row(3, "tool.call", json!({ "name": "Read", "output": "a\nb" }), "2026-11-16T10:00:02Z", Some("r1")),
            row(4, "file.changed", json!({ "path": "a.rs", "additions": 2, "deletions": 1 }), "2026-11-16T10:00:03Z", Some("r1")),
            row(5, "agent.message", json!({ "text": "Done" }), "2026-11-16T10:01:05Z", Some("r1")),
        ];
        let entries = chat_entries_from_events(&WorkstreamProjection, &rows, false);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].role, ChatRole::User);
        assert_eq!(entries[0].text.as_deref(), Some("Fix it"));
        let activity = entries[1].activity.as_ref().unwrap();
        assert_eq!(entries[1].key, "activity:r1:2");
        assert_eq!(activity.summary, "3 actions · 1 file");
        assert_eq!(activity.latest, "a.rs +2 −1");
        assert_eq!(activity.duration, "1m 4s");
        assert_eq!(activity.entries.len(), 3);
    }

    #[test]
    fn a_design_runs_tool_approval_is_the_shared_approval_card() {
        let rows = vec![
            row(1, "approval.requested", json!({ "approvalId": "apv_1", "action": "tool", "title": "Run python3" }), "2026-11-21T10:00:00Z", Some("t1")),
            row(2, "approval.resolved", json!({ "approvalId": "apv_1", "decision": "approved" }), "2026-11-21T10:00:05Z", Some("t1")),
        ];
        let entries = chat_entries_from_events(&DesignStreamProjection, &rows, false);
        let kinds: Vec<_> = entries.iter().map(|entry| entry.widget.as_ref().map(|w| w.kind)).collect();
        assert_eq!(kinds, vec![Some(WidgetKind::Approval), Some(WidgetKind::Approval)]);
        assert_eq!(entries[0].widget.as_ref().unwrap().data["approvalId"], "apv_1");
    }

    #[test]
    fn thinking_lines_lose_markdown() {
        assert_eq!(latest_thinking_line("first\n\n## **Reading** [the docs](http://x)\n"), "Reading the docs");
        assert_eq!(format_span(0.0, 500.0), "1s");
        assert_eq!(format_span(0.0, 3_600_000.0 + 120_000.0), "1h 2m");
    }

    #[test]
    fn planning_keeps_only_the_latest_agent_message_per_turn() {
        let rows = vec![
            row(1, "agent.message", json!({ "text": "Draft" }), "2026-11-16T10:00:00Z", Some("t1")),
            row(2, "agent.message", json!({ "text": "Final" }), "2026-11-16T10:00:01Z", Some("t1")),
            row(3, "run.progress", json!({}), "2026-11-16T10:00:02Z", Some("t1")),
        ];
        let context = PlanningProjectionContext { actions: vec![], refinements: vec![], breakout: None, breakouts: vec![], latest_page: true };
        let entries = chat_entries_from_events(&PlanningProjection { context }, &rows, false);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text.as_deref(), Some("Final"));
    }

    #[test]
    fn a_streamed_message_stored_apart_reads_as_one_row_on_every_surface() {
        let at = |second: u32| format!("2026-11-16T10:00:{second:02}Z");
        let mut rows: Vec<ChatEventRow> = ["The ", "The shared ", "The shared rule."]
            .iter()
            .enumerate()
            .map(|(index, text)| row(index as i64 + 1, "agent.message", json!({ "text": text, "partial": true }), &at(index as u32), Some("r1")))
            .collect();
        rows.push(row(4, "agent.message", json!({ "text": "The shared rule.", "partial": false }), &at(3), Some("r1")));
        rows.push(row(5, "tool.call", json!({ "name": "Read", "args": { "file_path": "a.rs" } }), &at(4), Some("r1")));
        rows.push(row(6, "agent.message", json!({ "text": "Next", "partial": true }), &at(5), Some("r1")));
        rows.push(row(7, "agent.message", json!({ "text": "Next step" }), &at(6), Some("r1")));
        // Full-message harnesses never mark a message partial: each stays its own row.
        rows.push(row(8, "agent.message", json!({ "text": "Done" }), &at(7), Some("r2")));
        rows.push(row(9, "agent.message", json!({ "text": "Done again" }), &at(8), Some("r2")));

        let texts = |entries: Vec<ChatEntry>| -> Vec<(String, Option<i64>)> {
            entries.into_iter().filter(|entry| entry.event_type.as_deref() == Some("agent.message")).map(|entry| (entry.text.unwrap_or_default(), entry.seq)).collect()
        };
        let expected = |pairs: &[(&str, i64)]| -> Vec<(String, Option<i64>)> { pairs.iter().map(|(text, seq)| (text.to_string(), Some(*seq))).collect() };
        assert_eq!(
            texts(chat_entries_from_events(&WorkstreamProjection, &rows, true)),
            expected(&[("The shared rule.", 1), ("Next step", 6), ("Done", 8), ("Done again", 9)])
        );
        assert_eq!(
            texts(chat_entries_from_events(&DesignStreamProjection, &rows, true)),
            expected(&[("The shared rule.", 1), ("Next step", 6), ("Done", 8), ("Done again", 9)])
        );
        let context = PlanningProjectionContext { actions: vec![], refinements: vec![], breakout: None, breakouts: vec![], latest_page: true };
        assert_eq!(texts(chat_entries_from_events(&PlanningProjection { context }, &rows, true)), expected(&[("Next step", 6), ("Done again", 9)]));

        assert!(continues_streamed_message(json!({ "text": "Hello ", "partial": true }).as_object().unwrap(), "Hello world"));
        assert!(!continues_streamed_message(json!({ "text": "Hello ", "partial": true }).as_object().unwrap(), "Goodbye"));
        assert!(!continues_streamed_message(json!({ "text": "Hello ", "partial": false }).as_object().unwrap(), "Hello world"));
        assert!(!continues_streamed_message(json!({ "text": "Hello " }).as_object().unwrap(), "Hello world"));
        assert!(!continues_streamed_message(json!({ "text": "", "partial": true }).as_object().unwrap(), "Hello"));
    }

    fn tool(entry: &ChatEntry) -> &Value {
        &entry.widget.as_ref().unwrap().data
    }

    #[test]
    fn a_call_and_its_result_fold_into_one_entry() {
        let rows = vec![
            row(1, "tool.call", json!({ "name": "Bash", "callId": "c1", "phase": "started", "args": { "command": "ls -la", "description": "list files" } }), "2026-11-16T10:00:00Z", Some("r1")),
            row(2, "tool.call", json!({ "name": "Bash", "callId": "c1", "phase": "completed", "args": {}, "output": "", "exitCode": 0 }), "2026-11-16T10:00:08Z", Some("r1")),
            row(3, "tool.call", json!({ "name": "Read", "callId": "c2", "phase": "started", "args": { "file_path": "/src/composer.rs" } }), "2026-11-16T10:00:09Z", Some("r1")),
            row(4, "tool.call", json!({ "name": "Read", "args": { "file_path": "/src/old.rs" } }), "2026-11-16T10:00:10Z", Some("r1")),
        ];
        let entries = chat_entries_from_events(&WorkstreamProjection, &rows, true);
        let activity = entries[0].activity.as_ref().unwrap();
        assert_eq!(activity.events, 3);
        let bash = tool(&activity.entries[0]);
        assert_eq!(
            *bash,
            json!({
                "name": "Bash", "ok": true, "status": "completed", "content": "recorded", "callId": "c1", "durationMs": 8000, "exitCode": 0,
                "intent": "list files", "args": { "command": "ls -la", "description": "list files" }, "command": "ls -la", "output": "",
            })
        );
        assert_eq!(activity.entries[0].seq, Some(1));
        assert_eq!(tool(&activity.entries[1])["status"], "started");
        assert_eq!(tool(&activity.entries[1])["content"], "missing");
        assert_eq!(tool(&activity.entries[1])["intent"], "composer.rs");
        // An event from before pairing: one row, its empty output not known to be a result.
        assert_eq!(tool(&activity.entries[2])["status"], "completed");
        assert_eq!(tool(&activity.entries[2])["content"], "missing");
    }

    #[test]
    fn planning_shows_activity_without_arguments_or_output() {
        let rows = vec![
            row(1, "user.message", json!({ "text": "Plan" }), "2026-11-16T10:00:00Z", Some("t1")),
            row(2, "agent.progress", json!({ "message": "Reviewing project context" }), "2026-11-16T10:00:01Z", Some("t1")),
            row(3, "tool.call", json!({ "name": "Bash", "callId": "c1", "phase": "started", "args": { "command": "cat secrets" } }), "2026-11-16T10:00:02Z", Some("t1")),
            row(4, "agent.message", json!({ "text": "Draft" }), "2026-11-16T10:00:03Z", Some("t1")),
            row(5, "tool.call", json!({ "name": "Bash", "callId": "c1", "phase": "completed", "output": "hunter2", "exitCode": 1, "ok": false, "range": { "start": 1, "end": 2 }, "edit": { "path": "a", "diff": "+x" } }), "2026-11-16T10:00:04Z", Some("t1")),
            row(6, "agent.thinking", json!({ "text": "private" }), "2026-11-16T10:00:05Z", Some("t1")),
            row(7, "agent.message", json!({ "text": "Final" }), "2026-11-16T10:00:06Z", Some("t1")),
        ];
        let context = PlanningProjectionContext { actions: vec![], refinements: vec![], breakout: None, breakouts: vec![], latest_page: true };
        let entries = chat_entries_from_events(&PlanningProjection { context }, &rows, false);
        assert_eq!(entries.iter().map(|entry| entry.key.as_str()).collect::<Vec<_>>(), ["event-1", "activity:t1:2", "event-7"]);
        let activity = entries[1].activity.as_ref().unwrap();
        assert!(!activity.live);
        assert_eq!(activity.duration, "5s");
        assert_eq!(activity.entries.len(), 2);
        assert_eq!(*tool(&activity.entries[0]), json!({ "message": "Reviewing project context" }));
        assert_eq!(
            *tool(&activity.entries[1]),
            json!({ "name": "Bash", "ok": false, "status": "completed", "content": "withheld", "callId": "c1", "durationMs": 2000, "exitCode": 1 })
        );
    }
}
