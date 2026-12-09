//! What the native plugins whose nodes queue agent turns share: reading an
//! agent's JSON leniently, queuing a turn on the node's harness and
//! remembering where it came from, the project's readable repositories, and
//! the Project Lead's two-step "ask, then act once the user answered".
//!
//! The technical debt and formal verification plugins use it; a plugin of
//! that shape takes these rather than another copy.

use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;

use super::native::NativeStorage;

/// The planning conversations whose user messages are the user's answers.
const PLANNING_SURFACES: [&str; 2] = ["planning", "breakout"];
/// The collection a queued turn's source waits in until the worker answers.
const PENDING: &str = "pending";

/// Why a worker run cannot ask the user.
pub const NOT_ASKED: &str = "Only the planning conversation can ask the user; a worker run cannot.";

/// A trimmed string of 1 to `max` characters, as an agent's schema requires.
pub fn bounded(value: &Value, max: usize) -> Option<String> {
    let text = js::trim(value.as_str()?).to_string();
    let length = text.encode_utf16().count();
    (length >= 1 && length <= max).then_some(text)
}

/// A field of a payload as trimmed text, none when absent or blank.
pub fn text(payload: &Value, name: &str) -> Option<String> {
    payload.get(name).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

/// A tool's refusal.
pub fn refused(error: &str) -> Value {
    json!({ "ok": false, "error": error })
}

/// A list field of an agent's JSON: absent or null is empty, more than `max` entries is unreadable.
pub fn list_field(value: &Value, name: &str, max: usize) -> Option<Vec<Value>> {
    match value.get(name) {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(entries)) if entries.len() <= max => Some(entries.clone()),
        Some(_) => None,
    }
}

/// A stable id for an entry: `<prefix>_` and the first 16 hex digits of the SHA-1 of `key`.
pub fn digest_id(prefix: &str, key: &str) -> String {
    use sha1::{Digest, Sha1};
    let hex: String = Sha1::digest(key).iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}_{}", &hex[..16])
}

/// The turn a node queues, before the harness is chosen.
pub struct NodeTurn {
    pub agent: &'static str,
    pub project_id: String,
    pub workstream_id: Option<String>,
    pub task_id: Option<String>,
    pub title: String,
    pub objective: String,
    pub instructions: Vec<String>,
}

/// Queue one turn on the node's own harness, else the project's worker
/// default. `label` names the node in a refusal. A harness that cannot run is
/// the `Err` the caller reports; the turn's id otherwise.
pub async fn queue_node_turn(db: &PgPool, turn: NodeTurn, node: Option<&ProjectWorkflowNode>, label: &str) -> Result<std::result::Result<String, String>> {
    let harness = match crate::domain::task_worker::node_turn_harness(db, &turn.project_id, node, label).await? {
        Ok(harness) => harness,
        Err(error) => return Ok(Err(error)),
    };
    let request = json!({
        "agent": turn.agent,
        "projectId": turn.project_id,
        "workstreamId": turn.workstream_id,
        "projectTaskId": turn.task_id,
        "title": turn.title,
        "objective": turn.objective,
        "instructions": turn.instructions,
    });
    Ok(crate::domain::node_turns::enqueue_on_harness(db, request, harness).await)
}

/// Where a queued turn came from, kept in a plugin's storage until the worker
/// answers, keyed `<project>:<turn>`.
pub struct PendingTurns<'a>(pub NativeStorage<'a>);

impl PendingTurns<'_> {
    pub async fn remember<T: Serialize>(&self, project_id: &str, turn_id: &str, source: &T) -> Result<()> {
        self.0.put(PENDING, &format!("{project_id}:{turn_id}"), serde_json::to_value(source)?).await
    }

    pub async fn recall<T: for<'de> Deserialize<'de>>(&self, project_id: &str, turn_id: &str) -> Result<Option<T>> {
        Ok(serde_json::from_value(self.0.get(PENDING, &format!("{project_id}:{turn_id}")).await?).ok())
    }

    pub async fn forget(&self, project_id: &str, turn_id: &str) -> Result<()> {
        self.0.delete(PENDING, &format!("{project_id}:{turn_id}")).await
    }
}

/// Every `<project>:`-keyed entry of a collection that still parses.
pub async fn project_entries<T: for<'de> Deserialize<'de>>(storage: &NativeStorage<'_>, collection: &str, project_id: &str) -> Result<Vec<T>> {
    let prefix = format!("{project_id}:");
    Ok(storage
        .list(collection)
        .await?
        .into_iter()
        .filter(|(key, _)| key.starts_with(&prefix))
        .filter_map(|(_, value)| serde_json::from_value(value).ok())
        .collect())
}

/// The project's repositories that have a remote an agent can clone: `(name, remote, default branch)`.
pub async fn project_remotes(db: &PgPool, project_id: &str) -> Result<Vec<(String, String, String)>> {
    let repos: Vec<(String, Option<String>, String)> =
        sqlx::query_as("select name, remote_url, default_branch from repos where project_id = $1 order by sort_order, id").bind(project_id).fetch_all(db).await?;
    Ok(repos.into_iter().filter_map(|(name, remote, branch)| remote.filter(|remote| !remote.is_empty()).map(|remote| (name, remote, branch))).collect())
}

/// The `Repositories:` lines a scan's objective starts with.
pub fn remotes_objective(remotes: &[(String, String, String)]) -> Vec<String> {
    let mut lines = vec!["Repositories:".to_string()];
    lines.extend(remotes.iter().map(|(name, remote, branch)| format!("- {name}: {remote} (branch {branch})")));
    lines
}

/// What the Project Lead asked the user about one entry, and when the user answered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestion {
    pub kind: String,
    pub question: String,
    /// The planning conversation the question was put in.
    pub conversation_id: String,
    /// The newest event of that conversation when it was asked; the answer is a later user message.
    pub asked_after_seq: i64,
    pub asked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
}

/// The conversation's newest event, so a later user message is known to be an answer.
pub async fn newest_seq(db: &PgPool, conversation_id: &str) -> Result<i64> {
    let seq: Option<i64> = sqlx::query_scalar("select max(seq)::bigint from events where chat_surface = any($1::text[]) and chat_id = $2")
        .bind(&PLANNING_SURFACES[..])
        .bind(conversation_id)
        .fetch_one(db)
        .await?;
    Ok(seq.unwrap_or(0))
}

/// Whether the user has sent a message in the conversation after `seq`.
pub async fn answered_since(db: &PgPool, conversation_id: &str, seq: i64) -> Result<bool> {
    let row: Option<i64> = sqlx::query_scalar(
        "select seq::bigint from events where chat_surface = any($1::text[]) and chat_id = $2 and type = 'user.message' and seq > $3 limit 1",
    )
    .bind(&PLANNING_SURFACES[..])
    .bind(conversation_id)
    .bind(seq)
    .fetch_optional(db)
    .await?;
    Ok(row.is_some())
}

/// A question about to be put to the user in `conversation_id`.
pub async fn ask(db: &PgPool, conversation_id: &str, kind: String, question: &str, priority: Option<String>, now: &str) -> Result<UserQuestion> {
    Ok(UserQuestion {
        question: js::truncate(js::trim(question), 1000),
        conversation_id: conversation_id.to_string(),
        asked_after_seq: newest_seq(db, conversation_id).await?,
        asked_at: now.to_string(),
        priority,
        answered_at: None,
        kind,
    })
}

/// Why acting on `question` is refused yet: never asked, asked elsewhere, or
/// not answered since. `None` when the user has answered in this conversation.
pub async fn unanswered(db: &PgPool, question: Option<&UserQuestion>, conversation_id: &str) -> Result<Option<&'static str>> {
    let Some(question) = question.filter(|question| question.answered_at.is_none()) else {
        return Ok(Some("The user has not been asked about this. Call ask first."));
    };
    if question.conversation_id != conversation_id || !answered_since(db, conversation_id, question.asked_after_seq).await? {
        return Ok(Some("The user has not answered yet. Put the question to them and wait; nothing was changed."));
    }
    Ok(None)
}

/// Whether the user's answer, as the agent passes it on, is a yes.
pub fn said_yes(answer: Option<&str>) -> bool {
    answer.map(|answer| js::trim(answer).to_lowercase()).as_deref() == Some("yes")
}
