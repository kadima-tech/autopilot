//! Who a plugin tool call comes from. Port of `CommandService.runToolCaller`
//! and `PlanningService.turnToolCaller`: an engineering run's tool token, or
//! a running PM, breakout or canvas turn's.

use sqlx::{PgPool, Row};

use crate::domain::agent_tools::{active_run_for_token, text_field};
use crate::plugin_host::ToolCaller;

/// The turn surfaces a planning conversation's turns run on (`PLANNING_SURFACES`).
const PLANNING_SURFACES: &[&str] = &["planning", "breakout", "canvas"];

/// `conversationToolRole`: the role a conversation's turns are leased and checked under.
fn conversation_tool_role(kind: Option<&str>) -> &'static str {
    match kind {
        Some("breakout") => "breakout",
        Some("canvas") => "canvas",
        _ => "pm",
    }
}

/// The caller and the lease (a run's lease, or the turn) its grants were pinned on.
pub async fn tool_caller(db: &PgPool, token: &str) -> sqlx::Result<Option<(String, ToolCaller)>> {
    if let Ok(run) = active_run_for_token(db, token, "The run has already finished").await? {
        let caller = ToolCaller {
            project_id: text_field(&run.ws, "project_id"),
            role: "engineering".into(),
            workstream_id: Some(run.workstream_id.clone()),
            conversation_id: None,
        };
        return Ok(Some((text_field(&run.lease, "id"), caller)));
    }
    if token.is_empty() {
        return Ok(None);
    }
    let turn = sqlx::query(
        "select t.id, t.conversation_id, c.project_id, c.kind
           from chat_turns t join planning_conversations c on c.id = t.conversation_id
          where t.token = $1 and t.status = 'running' and t.expires_at > now() and t.surface = any($2::text[])",
    )
    .bind(token)
    .bind(PLANNING_SURFACES)
    .fetch_optional(db)
    .await?;
    Ok(turn.map(|row| {
        let conversation_id: String = row.get("conversation_id");
        let caller = ToolCaller {
            project_id: row.get::<Option<String>, _>("project_id").unwrap_or_else(|| "null".into()),
            role: conversation_tool_role(row.get::<Option<String>, _>("kind").as_deref()).into(),
            workstream_id: None,
            conversation_id: Some(conversation_id),
        };
        (row.get("id"), caller)
    }))
}
