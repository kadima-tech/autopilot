//! What a transcript reads of agent threads (`withThreads`, `view`,
//! `workstreamThreads`), and what a PM turn this server finished does with
//! them (`markRead`, `unread`, `answerFromTurn`): port of
//! `apps/api/src/domain/agent-threads.ts`; also asking (the PM's `ask` tool)
//! and a worker's answer, heard when its run ends (`listen_for_run_ends`).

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
use crate::domain::worker_hub::WorkerHub;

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

/// The run events that end a run a worker answers in.
pub const RUN_ENDS: [&str; 3] = ["run.completed", "run.failed", "run.cancelled"];

/// `runEnded`: a workstream run ended, which answers the question it was
/// started for (or, when that question queued behind another run, the first
/// run started after it was asked); then the next waiting question goes.
pub async fn run_ended(hub: &WorkerHub, workstream_id: &str, run_id: &str, kind: &str, error: Option<&str>) -> anyhow::Result<()> {
    let db = hub.db();
    let open: Option<String> = sqlx::query_scalar(
        "select e.id from agent_exchanges e join agent_threads t on t.id=e.thread_id
          where t.answerer_kind='workstream' and t.answerer_chat_id=$1 and e.status='asked'
            and (e.answer_turn_id=$2 or (e.answer_turn_id is null and exists(select 1 from runs r where r.id=$2 and r.created_at>=e.created_at)))
          order by e.created_at limit 1",
    )
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(db)
    .await?;
    if let Some(open) = open {
        sqlx::query("update agent_exchanges set answer_turn_id=$2 where id=$1").bind(&open).bind(run_id).execute(db).await?;
        let reply: Option<Option<String>> = sqlx::query_scalar(
            "select payload->>'text' from events where chat_surface='workstream' and chat_id=$1 and turn_id=$2 and type='agent.message' order by seq desc limit 1",
        )
        .bind(workstream_id)
        .bind(run_id)
        .fetch_optional(db)
        .await?;
        let reply = reply.flatten().unwrap_or_default();
        let reply = js::trim(&reply);
        let asker = if kind == "run.completed" && !reply.is_empty() {
            answered(db, &open, true, reply).await?
        } else {
            let failure = match (kind, error.filter(|error| !error.is_empty())) {
                ("run.cancelled", _) => "Its run was stopped before it answered.",
                (_, Some(error)) => error,
                _ => "Its run ended without an answer.",
            };
            answered(db, &open, false, failure).await?
        };
        if let Some((surface, chat)) = asker {
            crate::domain::planning_turns::wake_asker(hub, &surface, &chat).await;
        }
    }
    answerer_free(hub, "workstream", workstream_id).await
}

/// A run's end, as the stream announced it.
struct RunEnd {
    workstream_id: String,
    run_id: String,
    kind: String,
    error: Option<String>,
}

fn run_end_of(event: &Value) -> Option<RunEnd> {
    let kind = event.get("type")?.as_str()?;
    if !RUN_ENDS.contains(&kind) {
        return None;
    }
    let payload = event.get("payload").cloned().unwrap_or(Value::Null);
    let run_id = event.get("runId").and_then(Value::as_str).or_else(|| payload.get("runId").and_then(Value::as_str))?;
    Some(RunEnd {
        workstream_id: event.get("workstreamId")?.as_str()?.to_string(),
        run_id: run_id.to_string(),
        kind: kind.to_string(),
        error: payload.get("error").filter(|error| !error.is_null()).map(|error| js::to_string(Some(error)).unwrap_or_default()),
    })
}

async fn announced_run_end(db: &PgPool, payload: &str) -> Option<RunEnd> {
    use autopilot_contracts::stream::{read_bridged_message, BridgedMessage};
    match read_bridged_message(payload)? {
        BridgedMessage::EventRow(seq) => match store::event_message_at(db, seq).await {
            Ok(message) => message.and_then(|message| run_end_of(message.get("event")?)),
            Err(err) => {
                eprintln!("[server] agent threads: could not read event {seq}: {err:#}");
                None
            }
        },
        BridgedMessage::Publish(message) if message.get("kind").and_then(Value::as_str) == Some("event") => run_end_of(message.get("event")?),
        _ => None,
    }
}

/// Answer workstream questions as their runs end, whichever process wrote
/// the end (`AgentThreads.start`): this server's appends announce
/// themselves on `autopilot_stream`, the built-in plugin host's on its own channel.
/// The answers are recorded one at a time, in the order the ends committed.
pub async fn listen_for_run_ends(url: &str, hub: std::sync::Arc<WorkerHub>) -> anyhow::Result<()> {
    use autopilot_contracts::stream::{STREAM_API_NOTIFY_CHANNEL, STREAM_NOTIFY_CHANNEL};
    let mut listener = sqlx::postgres::PgListener::connect(url).await?;
    listener.listen_all([STREAM_NOTIFY_CHANNEL, STREAM_API_NOTIFY_CHANNEL]).await?;
    let (sender, mut ends) = tokio::sync::mpsc::unbounded_channel::<RunEnd>();
    let db = hub.db().clone();
    crate::profile_scope::spawn(async move {
        loop {
            match listener.try_recv().await {
                Ok(Some(notification)) => {
                    if let Some(end) = announced_run_end(&db, notification.payload()).await {
                        if sender.send(end).is_err() {
                            return;
                        }
                    }
                }
                Ok(None) => eprintln!("[server] agent threads: the notification connection dropped; reconnecting"),
                Err(err) => {
                    eprintln!("[server] agent threads: listening failed ({err}); retrying");
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            }
        }
    });
    crate::profile_scope::spawn(async move {
        while let Some(end) = ends.recv().await {
            if let Err(err) = run_ended(&hub, &end.workstream_id, &end.run_id, &end.kind, end.error.as_deref()).await {
                eprintln!("[server] agent threads: could not record a worker's answer for run {}: {err:#}", end.run_id);
            }
        }
    });
    Ok(())
}

/// `answererFree`: hand every waiting question of this answerer over, oldest first, until it is busy.
pub async fn answerer_free(hub: &WorkerHub, surface: &str, chat_id: &str) -> anyhow::Result<()> {
    let waiting: Vec<String> = sqlx::query_scalar(
        "select e.id from agent_exchanges e join agent_threads t on t.id=e.thread_id
          where t.answerer_surface=$1 and t.answerer_chat_id=$2 and e.status='waiting' order by e.created_at, e.id",
    )
    .bind(surface)
    .bind(chat_id)
    .fetch_all(hub.db())
    .await?;
    for exchange in waiting {
        deliver(hub, &exchange).await?;
        let status: Option<String> = sqlx::query_scalar("select status from agent_exchanges where id=$1").bind(&exchange).fetch_optional(hub.db()).await?;
        if status.as_deref() == Some("waiting") {
            return Ok(());
        }
    }
    Ok(())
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
          where t.answerer_kind = 'workstream' and t.answerer_chat_id = $1 and e.answer_turn_id is not null
            and not exists (select 1 from workstreams w where w.id = t.answerer_chat_id and w.kind = 'investigation')",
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

/* Asking (the PM's `ask` tool) */

/// The run mode of a question to a worker: it reads the workstream's conversation, never its branch or repository (`workstream_grant`).
pub const QUESTION_RUN_MODE: &str = "question";

pub const WORKER_QUESTION_NOTE: &str = "Autopilot: the project manager (an agent, not the user) asks you a question in an agent-to-agent thread. Answer it from the work you have already done, using the conversation of this workstream below. This run has no checkout of the repository and its branch may no longer exist, so do not look for code and do not change anything, commit or open a change request. If the question can only be answered by reading the code, say so in your answer and say what you would need to look at: that is a complete answer. Your final message is sent back to the project manager as your answer.";
pub const WORKSTREAM_NOT_IN_PROJECT: &str =
    "Workstream does not belong to this project. Use a workstream id from context.workstreams or context.archivedWorkstreams.";

/// The asking chat of a question.
pub struct Asker {
    pub kind: &'static str,
    pub surface: ChatSurface,
    pub chat_id: String,
    pub name: String,
}

/// Who answers it: a project's PM or a workstream's worker.
pub struct Answerer {
    pub kind: &'static str,
    pub id: String,
    pub name: String,
}

pub fn pm_name(project_name: &str) -> String {
    format!("{project_name} PM")
}

pub fn worker_name(title: &str) -> String {
    format!("Worker: {title}")
}

pub fn investigation_name(title: &str) -> String {
    format!("Investigation: {title}")
}

fn conflict(message: String) -> anyhow::Error {
    anyhow::Error::new(crate::domain::chat::ChatError::new(axum::http::StatusCode::CONFLICT, message))
}

/// The answering PM's main conversation gets the exchange's line; a workstream's question is its own line.
async fn main_chat(db: &PgPool, answerer_kind: &str, answerer_id: &str) -> sqlx::Result<Option<(String, String)>> {
    Ok(match answerer_kind {
        "pm" => Some(("planning".to_string(), ensure_pm_conversation(db, answerer_id).await?)),
        _ => None,
    })
}

async fn hint(db: &PgPool, surface: &str, id: &str) -> sqlx::Result<()> {
    crate::stream::publish(&mut *db.acquire().await?, &chat_hint(surface, id)).await
}

async fn line(db: &PgPool, surface: &str, chat_id: &str, thread_id: &str, exchange_id: &str, project_id: &str) -> anyhow::Result<()> {
    let surface = ChatSurface::from_wire(surface).ok_or_else(|| anyhow::anyhow!("unknown chat surface {surface}"))?;
    let mut payload = Map::new();
    payload.insert("threadId".into(), json!(thread_id));
    payload.insert("exchangeId".into(), json!(exchange_id));
    payload.insert("projectIds".into(), json!([project_id]));
    let mut tx = db.begin().await?;
    store::append_chat(&mut tx, surface, chat_id, None, autopilot_contracts::agent_threads::AGENT_THREAD_EVENT, &payload, "local-user").await?;
    tx.commit().await?;
    Ok(())
}

/// The thread between this asker and answerer, opened the first time; names follow renames (`thread`).
async fn thread(hub: &WorkerHub, project_id: &str, asker: &Asker, answerer: &Answerer) -> anyhow::Result<sqlx::postgres::PgRow> {
    let db = hub.db();
    let find = || {
        sqlx::query("select * from agent_threads where asker_surface=$1 and asker_chat_id=$2 and answerer_kind=$3 and answerer_id=$4")
            .bind(asker.surface.as_str())
            .bind(asker.chat_id.clone())
            .bind(answerer.kind)
            .bind(answerer.id.clone())
    };
    if let Some(found) = find().fetch_optional(db).await? {
        let asker_name: String = found.try_get("asker_name")?;
        let answerer_name: String = found.try_get("answerer_name")?;
        if asker_name != asker.name || answerer_name != answerer.name {
            sqlx::query("update agent_threads set asker_name=$2,answerer_name=$3 where id=$1")
                .bind(found.try_get::<String, _>("id")?)
                .bind(&asker.name)
                .bind(&answerer.name)
                .execute(db)
                .await?;
            return Ok(find().fetch_one(db).await?);
        }
        return Ok(found);
    }
    let (surface, chat_id) = match answerer.kind {
        "pm" => {
            let id = new_id("pconv");
            sqlx::query("insert into planning_conversations(id,project_id,title,kind) values($1,$2,$3,'agent')")
                .bind(&id)
                .bind(&answerer.id)
                .bind(format!("{} ↔ {}", asker.name, answerer.name))
                .execute(db)
                .await?;
            ("planning".to_string(), id)
        }
        _ => ("workstream".to_string(), answerer.id.clone()),
    };
    sqlx::query(
        "insert into agent_threads(id,project_id,asker_kind,asker_surface,asker_chat_id,asker_name,answerer_kind,answerer_id,answerer_surface,answerer_chat_id,answerer_name)
         values($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) on conflict do nothing",
    )
    .bind(new_id("athread"))
    .bind(project_id)
    .bind(asker.kind)
    .bind(asker.surface.as_str())
    .bind(&asker.chat_id)
    .bind(&asker.name)
    .bind(answerer.kind)
    .bind(&answerer.id)
    .bind(&surface)
    .bind(&chat_id)
    .bind(&answerer.name)
    .execute(db)
    .await?;
    Ok(find().fetch_one(db).await?)
}

/// Ask a question; a retry with the same request key returns the exchange it opened (`AgentThreads.ask`).
pub async fn ask(hub: &WorkerHub, project_id: &str, asker: &Asker, answerer: &Answerer, question: &str, request_key: &str, turn_id: Option<&str>) -> anyhow::Result<Value> {
    let db = hub.db();
    let thread = thread(hub, project_id, asker, answerer).await?;
    let thread_id: String = thread.try_get("id")?;
    let existing: Option<(String, String)> =
        sqlx::query_as("select id,status from agent_exchanges where thread_id=$1 and request_key=$2").bind(&thread_id).bind(request_key).fetch_optional(db).await?;
    if let Some((exchange, status)) = existing {
        return Ok(json!({ "threadId": thread_id, "exchangeId": exchange, "status": status, "duplicate": true }));
    }
    let open: Option<String> =
        sqlx::query_scalar(&format!("select id from agent_exchanges where thread_id=$1 and status in {OPEN} limit 1")).bind(&thread_id).fetch_optional(db).await?;
    if open.is_some() {
        return Err(conflict(format!(
            "{} has not answered your earlier question yet. Its reply comes to you when it does; ask again after that.",
            thread.try_get::<String, _>("answerer_name")?
        )));
    }
    let exchange_id = new_id("aex");
    sqlx::query("insert into agent_exchanges(id,thread_id,request_key,asked_turn_id,question) values($1,$2,$3,$4,$5)")
        .bind(&exchange_id)
        .bind(&thread_id)
        .bind(request_key)
        .bind(turn_id)
        .bind(question)
        .execute(db)
        .await?;
    sqlx::query("update agent_threads set updated_at=now() where id=$1").bind(&thread_id).execute(db).await?;
    let thread_project: String = thread.try_get("project_id")?;
    let answerer_kind: String = thread.try_get("answerer_kind")?;
    let answerer_id: String = thread.try_get("answerer_id")?;
    line(db, thread.try_get::<String, _>("asker_surface")?.as_str(), &thread.try_get::<String, _>("asker_chat_id")?, &thread_id, &exchange_id, &thread_project).await?;
    if let Some((surface, chat)) = main_chat(db, &answerer_kind, &answerer_id).await? {
        let project = if answerer_kind == "pm" { answerer_id.clone() } else { thread_project.clone() };
        line(db, &surface, &chat, &thread_id, &exchange_id, &project).await?;
    }
    deliver(hub, &exchange_id).await?;
    let status: String = sqlx::query_scalar("select status from agent_exchanges where id=$1").bind(&exchange_id).fetch_one(db).await?;
    Ok(json!({ "threadId": thread_id, "exchangeId": exchange_id, "status": status, "duplicate": false }))
}

/// What an investigation engineer is told, ahead of the PM's question. It may
/// read everything it can reach; it may not change anything.
pub const INVESTIGATION_NOTE: &str = "Autopilot: the project manager (an agent, not the user) needs evidence it cannot get itself and asks you to investigate. You are read-only: look at anything you need, but never write. You have no branch and no change request, and your working directory is a scratch area.\n\nYou may read: clone the project's repositories (listed below) shallow into your working directory and read them (`git clone --depth 1`, `git fetch`, `git log`, `git show`, `git diff`, `git blame`, `git ls-remote`); read forge state with `gh` (`gh pr view|list`, `gh issue view|list`, `gh run view|list`, `gh api` with GET); gather evidence with `autopilot investigate` (read logs and files, read-only queries, GET requests on approved targets); and use any other read-only tool you have. Ask for access with `autopilot investigate request` when something is out of reach.\n\nYou must not write: no `git push`, no commit to a project repository, no pull request, issue, comment, review or label, no deploy, restart, migration or other change to a running system, no non-GET request, and no write query. If answering needs one of those, say so in your report instead.\n\nDo not guess or substitute other data for what was asked. Your final message is the findings report and is sent back to the project manager: lead with the answer, then the evidence (what you looked at, with the output that supports it), then what you could not check.";

/// The brief an investigation run starts from: the standing note, the project's
/// repositories, the question and its scope.
pub fn investigation_objective(question: &str, scope: Option<&str>, repositories: &[(String, Option<String>)]) -> String {
    let mut brief = INVESTIGATION_NOTE.to_string();
    if !repositories.is_empty() {
        brief.push_str("\n\n## Repositories");
        for (name, url) in repositories {
            brief.push_str(&format!("\n- {name}{}", url.as_deref().map(|url| format!(": {url}")).unwrap_or_default()));
        }
    }
    brief.push_str(&format!("\n\n## Question\n{}", question.trim()));
    if let Some(scope) = scope.map(str::trim).filter(|scope| !scope.is_empty()) {
        brief.push_str(&format!("\n\n## Scope\n{scope}"));
    }
    brief
}

/// A PM started an investigation engineer: its first run is the open question,
/// and the run's final message returns to the PM as the reply and starts its
/// next turn (`run_ended`). The PM's conversation gets the exchange's line.
#[allow(clippy::too_many_arguments)]
pub async fn open_investigation(hub: &WorkerHub, project_id: &str, asker: &Asker, workstream_id: &str, title: &str, question: &str, run_id: &str, turn_id: Option<&str>) -> anyhow::Result<()> {
    let db = hub.db();
    let answerer = Answerer { kind: "workstream", id: workstream_id.to_string(), name: investigation_name(title) };
    let thread = thread(hub, project_id, asker, &answerer).await?;
    let thread_id: String = thread.try_get("id")?;
    let exchange_id = new_id("aex");
    sqlx::query("insert into agent_exchanges(id,thread_id,request_key,asked_turn_id,question,status,answer_turn_id) values($1,$2,$3,$4,$5,'asked',$6)")
        .bind(&exchange_id)
        .bind(&thread_id)
        .bind(format!("investigation:{workstream_id}"))
        .bind(turn_id)
        .bind(question)
        .bind(run_id)
        .execute(db)
        .await?;
    line(db, asker.surface.as_str(), &asker.chat_id, &thread_id, &exchange_id, project_id).await?;
    hint(db, asker.surface.as_str(), &asker.chat_id).await?;
    Ok(())
}

/// Hand a waiting question to its answerer; a failure is its answer (`deliver`).
async fn deliver(hub: &WorkerHub, exchange_id: &str) -> anyhow::Result<()> {
    let db = hub.db();
    let Some(exchange) = sqlx::query("select * from agent_exchanges where id=$1").bind(exchange_id).fetch_optional(db).await? else { return Ok(()) };
    if exchange.try_get::<String, _>("status")? != "waiting" {
        return Ok(());
    }
    let thread = sqlx::query("select * from agent_threads where id=$1").bind(exchange.try_get::<String, _>("thread_id")?).fetch_one(db).await?;
    let sent = match thread.try_get::<String, _>("answerer_kind")?.as_str() {
        "pm" => ask_pm(hub, &thread, &exchange).await,
        _ => ask_worker(hub, &thread, &exchange).await,
    };
    let sent = match sent {
        Ok(sent) => sent,
        Err(err) => {
            if let Some((surface, chat)) = answered(db, exchange_id, false, &err.to_string()).await? {
                crate::domain::planning_turns::wake_asker(hub, &surface, &chat).await;
            }
            return Ok(());
        }
    };
    let Some(turn) = sent else { return Ok(()) };
    sqlx::query("update agent_exchanges set status='asked',answer_turn_id=$2 where id=$1 and status='waiting'").bind(exchange_id).bind(turn).execute(db).await?;
    hint(db, &thread.try_get::<String, _>("asker_surface")?, &thread.try_get::<String, _>("asker_chat_id")?).await?;
    if let Some((surface, chat)) = main_chat(db, &thread.try_get::<String, _>("answerer_kind")?, &thread.try_get::<String, _>("answerer_id")?).await? {
        hint(db, &surface, &chat).await?;
    }
    Ok(())
}

fn from_asker(thread: &sqlx::postgres::PgRow) -> anyhow::Result<Value> {
    Ok(json!({ "kind": "agent", "role": thread.try_get::<String, _>("asker_kind")?, "name": thread.try_get::<String, _>("asker_name")? }))
}

/// Another agent's question to a PM: a turn in the thread's conversation; `None` while it still answers (`askPm`).
async fn ask_pm(hub: &WorkerHub, thread: &sqlx::postgres::PgRow, exchange: &sqlx::postgres::PgRow) -> anyhow::Result<Option<Option<String>>> {
    use crate::domain::planning_turns;
    let db = hub.db();
    let c = planning_turns::conversation(db, &thread.try_get::<String, _>("answerer_chat_id")?).await?;
    let exchange_id: String = exchange.try_get("id")?;
    let question: String = exchange.try_get("question")?;
    let from = from_asker(thread)?;
    let link = json!({ "threadId": thread.try_get::<String, _>("id")?, "exchangeId": exchange_id });
    let harness = planning_turns::turn_harness(db, &c.project_id, None, None, None).await?;
    let record = planning_turns::Record::Message { text: &question, prepared: &[], delivery: None, from: Some(&from), thread: Some(&link) };
    let data_dir = &planning_turns::context_of(hub)?.data_dir;
    match planning_turns::queue_turn(db, data_dir, &c, &format!("agent:{exchange_id}"), &harness, json!({ "agentExchangeId": exchange_id }), record).await {
        Ok(turn) => {
            hub.wake();
            Ok(Some(Some(turn)))
        }
        Err(err) if err.to_string() == planning_turns::STILL_RESPONDING => Ok(None),
        Err(err) => Err(err),
    }
}

/// A PM's question to a worker: a follow-up run in its workstream, only while
/// none is in progress there (`askWorker`).
async fn ask_worker(hub: &WorkerHub, thread: &sqlx::postgres::PgRow, exchange: &sqlx::postgres::PgRow) -> anyhow::Result<Option<Option<String>>> {
    let db = hub.db();
    let workstream: Option<(String, bool)> = sqlx::query_as("select id,archived from workstreams where id=$1 and project_id=$2")
        .bind(thread.try_get::<String, _>("answerer_id")?)
        .bind(thread.try_get::<String, _>("project_id")?)
        .fetch_optional(db)
        .await?;
    let Some((workstream, archived)) = workstream else { anyhow::bail!(WORKSTREAM_NOT_IN_PROJECT) };
    if archived {
        anyhow::bail!("This workstream is archived; restore it before asking its worker.");
    }
    let busy: Option<i32> = sqlx::query_scalar("select 1 from runs where workstream_id=$1 and status in ('queued','leased','running','recovering','pending_approval') limit 1")
        .bind(&workstream)
        .fetch_optional(db)
        .await?;
    if busy.is_some() {
        return Ok(None);
    }
    let question: String = exchange.try_get("question")?;
    let annotation = json!({ "from": from_asker(thread)?, "agentThread": { "threadId": thread.try_get::<String, _>("id")?, "exchangeId": exchange.try_get::<String, _>("id")? } });
    let text = format!("{WORKER_QUESTION_NOTE}\n\n{question}");
    let actor = format!("planning:{}", thread.try_get::<String, _>("asker_chat_id")?);
    let annotation = annotation.as_object().cloned().unwrap_or_default();
    let result = match crate::domain::workstream_messages::message_workstream(hub, &workstream, &text, &[], &actor, false, QUESTION_RUN_MODE, &annotation).await? {
        Ok(result) => result,
        Err(error) => anyhow::bail!(if error.is_empty() { "The question could not be sent to the worker.".to_string() } else { error }),
    };
    Ok(Some(result.get("runId").and_then(Value::as_str).map(str::to_string)))
}
