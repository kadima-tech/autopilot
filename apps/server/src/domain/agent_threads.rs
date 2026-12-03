//! What a transcript reads of agent threads (`withThreads`, `view`,
//! `workstreamThreads`), and what a PM turn this server finished does with
//! them (`markRead`, `unread`, `answerFromTurn`): port of
//! `apps/api/src/domain/agent-threads.ts`. Asking a question and a worker's
//! answer from its run stay in the TypeScript API with the PM's `ask` tool.

use std::collections::{HashMap, HashSet};

use autopilot_contracts::agent_threads::AGENT_REPLY_EVENT;
use autopilot_contracts::chat::{ChatEntry, ChatSurface, WidgetKind};
use autopilot_contracts::js;
use autopilot_contracts::stream::chat_hint;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::iso_opt;
use crate::domain::ids::new_id;
use crate::domain::store;

/// Exchanges still waiting for their answer.
const OPEN: &str = "('waiting','asked')";

/// A turn of the asking chat starts: every reply written so far is in what it reads (`markRead`).
pub async fn mark_read(db: &PgPool, surface: ChatSurface, chat_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "update agent_exchanges e set delivered_at=now() from agent_threads t
          where t.id=e.thread_id and t.asker_surface=$1 and t.asker_chat_id=$2 and e.status in ('answered','failed') and e.delivered_at is null",
    )
    .bind(surface.as_str())
    .bind(chat_id)
    .execute(db)
    .await?;
    Ok(())
}

/// The newest reply the asking chat has not read yet (`unread`).
pub async fn unread(db: &PgPool, surface: &str, chat_id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "select e.id from agent_exchanges e join agent_threads t on t.id=e.thread_id
          where t.asker_surface=$1 and t.asker_chat_id=$2 and e.status in ('answered','failed') and e.delivered_at is null
          order by e.answered_at desc limit 1",
    )
    .bind(surface)
    .bind(chat_id)
    .fetch_optional(db)
    .await
}

/// How the question appears to the agent that asked, once answered (`replyText`).
fn reply_text(answerer: &str, question: &str, ok: bool, text: &str) -> String {
    let question = if js::length(question) > 300 { format!("{}…", js::truncate(question, 299)) } else { question.to_string() };
    if ok {
        format!("{answerer} replied to your question \"{question}\":\n\n{text}")
    } else {
        format!("{answerer} could not answer your question \"{question}\": {text}")
    }
}

/// The answering PM's own conversation (`ensurePmConversation`), made the first time it is needed.
pub async fn ensure_pm_conversation(db: &PgPool, project_id: &str) -> sqlx::Result<String> {
    let existing: Option<String> =
        sqlx::query_scalar("select id from planning_conversations where project_id=$1 and kind='pm' order by updated_at desc, id limit 1")
            .bind(project_id)
            .fetch_optional(db)
            .await?;
    if let Some(id) = existing {
        return Ok(id);
    }
    sqlx::query_scalar("insert into planning_conversations(id,project_id,title,kind) values($1,$2,'Project manager','pm') returning id")
        .bind(new_id("pconv"))
        .bind(project_id)
        .fetch_one(db)
        .await
}

/// Record an answer and hand it to the asking agent (`answered`). The asking
/// chat, to be woken, when this call recorded it.
async fn answered(db: &PgPool, exchange_id: &str, ok: bool, text: &str) -> anyhow::Result<Option<(String, String)>> {
    let Some(exchange) = sqlx::query(&format!(
        "update agent_exchanges set status=$2,answer=$3,error=$4,answered_at=now() where id=$1 and status in {OPEN} returning thread_id, question"
    ))
    .bind(exchange_id)
    .bind(if ok { "answered" } else { "failed" })
    .bind(ok.then_some(text))
    .bind((!ok).then_some(text))
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let thread_id: String = exchange.try_get("thread_id")?;
    let question: String = exchange.try_get("question")?;
    let thread = sqlx::query("select * from agent_threads where id=$1").bind(&thread_id).fetch_one(db).await?;
    sqlx::query("update agent_threads set updated_at=now() where id=$1").bind(&thread_id).execute(db).await?;
    let asker_surface: String = thread.try_get("asker_surface")?;
    let asker_chat: String = thread.try_get("asker_chat_id")?;
    let answerer_name: String = thread.try_get("answerer_name")?;
    let answerer_kind: String = thread.try_get("answerer_kind")?;
    let project_id: String = thread.try_get("project_id")?;
    let mut payload = Map::new();
    payload.insert("threadId".into(), json!(thread_id));
    payload.insert("exchangeId".into(), json!(exchange_id));
    payload.insert("ok".into(), json!(ok));
    payload.insert("from".into(), json!(answerer_name));
    payload.insert("text".into(), json!(reply_text(&answerer_name, &question, ok, text)));
    payload.insert("projectIds".into(), json!([project_id]));
    let surface = ChatSurface::from_wire(&asker_surface).ok_or_else(|| anyhow::anyhow!("unknown chat surface {asker_surface}"))?;
    let main = match answerer_kind.as_str() {
        "pm" => Some(("planning".to_string(), ensure_pm_conversation(db, &thread.try_get::<String, _>("answerer_id")?).await?)),
        _ => None,
    };
    let answerer = (thread.try_get::<String, _>("answerer_surface")?, thread.try_get::<String, _>("answerer_chat_id")?);
    let mut tx = db.begin().await?;
    store::append_chat(&mut tx, surface, &asker_chat, None, AGENT_REPLY_EVENT, &payload, "local-user").await?;
    for (hint_surface, id) in main.iter().chain(std::iter::once(&answerer)) {
        crate::stream::publish(&mut tx, &chat_hint(hint_surface, id)).await?;
    }
    tx.commit().await?;
    Ok(Some((asker_surface, asker_chat)))
}

/// A PM turn in a thread conversation ended: its final message answers the
/// open question, unless it asked a worker first and waits for that reply
/// (`answerFromTurn`). The asking chat to wake, when it was answered.
pub async fn answer_from_turn(db: &PgPool, surface: ChatSurface, chat_id: &str, turn_id: &str, ok: bool, text: &str, error: Option<&str>) -> anyhow::Result<Option<(String, String)>> {
    let open: Option<String> = sqlx::query_scalar(
        "select e.id from agent_exchanges e join agent_threads t on t.id=e.thread_id
          where t.answerer_surface=$1 and t.answerer_chat_id=$2 and e.status='asked' order by e.created_at limit 1",
    )
    .bind(surface.as_str())
    .bind(chat_id)
    .fetch_optional(db)
    .await?;
    let Some(open) = open else { return Ok(None) };
    if ok {
        let waiting: Option<i32> = sqlx::query_scalar(&format!(
            "select 1 as ok from agent_exchanges e join agent_threads t on t.id=e.thread_id
              where t.asker_surface=$1 and t.asker_chat_id=$2 and e.status in {OPEN} limit 1"
        ))
        .bind(surface.as_str())
        .bind(chat_id)
        .fetch_optional(db)
        .await?;
        if waiting.is_some() {
            return Ok(None);
        }
    }
    sqlx::query("update agent_exchanges set answer_turn_id=$2 where id=$1").bind(&open).bind(turn_id).execute(db).await?;
    let text = js::trim(text);
    if ok && !text.is_empty() {
        return answered(db, &open, true, text).await;
    }
    let failure = error.filter(|error| !error.is_empty()).map(str::to_string).unwrap_or_else(|| if text.is_empty() { "Its turn ended without an answer.".into() } else { text.to_string() });
    answered(db, &open, false, &failure).await
}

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
