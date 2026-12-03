//! What a transcript reads of agent threads: port of `withThreads`, `view`
//! and `workstreamThreads` in `apps/api/src/domain/agent-threads.ts`. Asking,
//! answering and waking agents start turns, so they stay in the TypeScript
//! API with the chat engine.

use std::collections::{HashMap, HashSet};

use autopilot_contracts::chat::{ChatEntry, WidgetKind};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::db::iso_opt;

/// The `agent.thread` entries of a projected page, filled with their thread;
/// a line whose thread is gone is dropped.
pub async fn with_threads(db: &PgPool, entries: Vec<ChatEntry>) -> sqlx::Result<Vec<ChatEntry>> {
    let mut views: HashMap<String, Option<Value>> = HashMap::new();
    let mut out = Vec::with_capacity(entries.len());
    for mut entry in entries {
        let Some(widget) = entry.widget.as_mut().filter(|widget| widget.kind == WidgetKind::AgentThread) else {
            out.push(entry);
            continue;
        };
        let thread_id = autopilot_contracts::js::to_string(widget.data.get("threadId")).unwrap_or_else(|| "undefined".into());
        let exchange_id = autopilot_contracts::js::to_string(widget.data.get("exchangeId")).unwrap_or_else(|| "undefined".into());
        let key = format!("{thread_id}:{exchange_id}");
        if !views.contains_key(&key) {
            let view = view(db, &thread_id, &exchange_id).await?;
            views.insert(key.clone(), view);
        }
        if let Some(view) = &views[&key] {
            widget.data = view.clone();
            out.push(entry);
        }
    }
    Ok(out)
}

/// One exchange's line with the whole thread behind it (an `AgentThreadView`).
async fn view(db: &PgPool, thread_id: &str, exchange_id: &str) -> sqlx::Result<Option<Value>> {
    let Some(thread) = sqlx::query("select asker_kind, asker_name, answerer_kind, answerer_name from agent_threads where id = $1")
        .bind(thread_id)
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };
    let exchanges = sqlx::query(
        "select id, question, status, answer, error, created_at, answered_at from agent_exchanges where thread_id = $1 order by created_at, id",
    )
    .bind(thread_id)
    .fetch_all(db)
    .await?;
    let Some(current) = exchanges.iter().find(|exchange| exchange.get::<String, _>("id") == exchange_id) else { return Ok(None) };
    let party = |kind: &str, name: &str| -> sqlx::Result<Value> {
        Ok(json!({ "kind": thread.try_get::<Option<String>, _>(kind)?, "name": thread.try_get::<Option<String>, _>(name)? }))
    };
    let (asker, answerer) = (party("asker_kind", "asker_name")?, party("answerer_kind", "answerer_name")?);
    let mut messages = Vec::new();
    for exchange in &exchanges {
        let id: String = exchange.try_get("id")?;
        let status: String = exchange.try_get("status")?;
        messages.push(json!({
            "exchangeId": id, "role": "question", "from": asker, "text": exchange.try_get::<Option<String>, _>("question")?,
            "at": iso_opt(exchange.try_get("created_at")?), "failed": false,
        }));
        if status == "answered" || status == "failed" {
            let text = exchange.try_get::<Option<String>, _>(if status == "answered" { "answer" } else { "error" })?.unwrap_or_default();
            messages.push(json!({
                "exchangeId": id, "role": "reply", "from": answerer, "at": iso_opt(exchange.try_get("answered_at")?),
                "text": text, "failed": status == "failed",
            }));
        }
    }
    Ok(Some(json!({
        "threadId": thread_id,
        "exchangeId": exchange_id,
        "asker": asker,
        "answerer": answerer,
        "status": current.try_get::<String, _>("status")?,
        "messages": messages,
    })))
}

/// A workstream's questions and what answers them: the answering runs and
/// their tasks, so its transcript shows each question as one line and none
/// of its answer.
pub async fn workstream_threads(db: &PgPool, workstream_id: &str) -> sqlx::Result<(HashSet<String>, HashSet<String>)> {
    let rows = sqlx::query(
        "select e.answer_turn_id, r.task_id from agent_exchanges e join agent_threads t on t.id = e.thread_id
          left join runs r on r.id = e.answer_turn_id
          where t.answerer_kind = 'workstream' and t.answerer_chat_id = $1 and e.answer_turn_id is not null",
    )
    .bind(workstream_id)
    .fetch_all(db)
    .await?;
    let mut runs = HashSet::new();
    let mut tasks = HashSet::new();
    for row in rows {
        runs.insert(row.try_get::<String, _>("answer_turn_id")?);
        if let Some(task) = row.try_get::<Option<String>, _>("task_id")?.filter(|task| !task.is_empty()) {
            tasks.insert(task);
        }
    }
    Ok((runs, tasks))
}
