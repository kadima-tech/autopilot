//! Shared by native plugins whose nodes queue agent turns (technical debt, formal verification).

use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;

use super::native::NativeStorage;

/// The planning conversations whose user messages are the user's answers.
const PLANNING_SURFACES: [&str; 2] = ["planning", "breakout"];
const PENDING: &str = "pending";

pub const NOT_ASKED: &str = "Only the planning conversation can ask the user; a worker run cannot.";

/// 1 to `max` characters after trimming, as an agent's schema requires.
pub fn bounded(value: &Value, max: usize) -> Option<String> {
    let text = js::trim(value.as_str()?).to_string();
    let length = text.encode_utf16().count();
    (length >= 1 && length <= max).then_some(text)
}

pub fn text(payload: &Value, name: &str) -> Option<String> {
    payload.get(name).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

pub fn refused(error: &str) -> Value {
    json!({ "ok": false, "error": error })
}

/// Absent or null is empty; more than `max` entries is unreadable.
pub fn list_field(value: &Value, name: &str, max: usize) -> Option<Vec<Value>> {
    match value.get(name) {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::Array(entries)) if entries.len() <= max => Some(entries.clone()),
        Some(_) => None,
    }
}

/// `<prefix>_` and the first 16 hex digits of the SHA-1 of `key`.
pub fn digest_id(prefix: &str, key: &str) -> String {
    use sha1::{Digest, Sha1};
    let hex: String = Sha1::digest(key).iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}_{}", &hex[..16])
}

pub struct NodeTurn {
    pub agent: &'static str,
    pub project_id: String,
    pub workstream_id: Option<String>,
    pub task_id: Option<String>,
    pub title: String,
    pub objective: String,
    pub instructions: Vec<String>,
}

/// The node's own harness, else the project's worker default; `Err` is why the harness cannot run.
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

/// Keyed `<project>:<turn>` until the worker answers.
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

/// `(name, remote, default branch)`.
pub async fn project_remotes(db: &PgPool, project_id: &str) -> Result<Vec<(String, String, String)>> {
    let repos: Vec<(String, Option<String>, String)> =
        sqlx::query_as("select name, remote_url, default_branch from repos where project_id = $1 order by sort_order, id").bind(project_id).fetch_all(db).await?;
    Ok(repos.into_iter().filter_map(|(name, remote, branch)| remote.filter(|remote| !remote.is_empty()).map(|remote| (name, remote, branch))).collect())
}

pub fn remotes_objective(remotes: &[(String, String, String)]) -> Vec<String> {
    let mut lines = vec!["Repositories:".to_string()];
    lines.extend(remotes.iter().map(|(name, remote, branch)| format!("- {name}: {remote} (branch {branch})")));
    lines
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestion {
    pub kind: String,
    pub question: String,
    pub conversation_id: String,
    /// The newest event of that conversation when it was asked; the answer is a later user message.
    pub asked_after_seq: i64,
    pub asked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
}

pub async fn newest_seq(db: &PgPool, conversation_id: &str) -> Result<i64> {
    let seq: Option<i64> = sqlx::query_scalar("select max(seq)::bigint from events where chat_surface = any($1::text[]) and chat_id = $2")
        .bind(&PLANNING_SURFACES[..])
        .bind(conversation_id)
        .fetch_one(db)
        .await?;
    Ok(seq.unwrap_or(0))
}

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

/// `None` once the user has answered in this conversation.
pub async fn unanswered(db: &PgPool, question: Option<&UserQuestion>, conversation_id: &str) -> Result<Option<&'static str>> {
    let Some(question) = question.filter(|question| question.answered_at.is_none()) else {
        return Ok(Some("The user has not been asked about this. Call ask first."));
    };
    if question.conversation_id != conversation_id || !answered_since(db, conversation_id, question.asked_after_seq).await? {
        return Ok(Some("The user has not answered yet. Put the question to them and wait; nothing was changed."));
    }
    Ok(None)
}

pub fn said_yes(answer: Option<&str>) -> bool {
    answer.map(|answer| js::trim(answer).to_lowercase()).as_deref() == Some("yes")
}
