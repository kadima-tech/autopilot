use std::collections::{HashMap, HashSet};

use autopilot_contracts::agent_threads::AGENT_REPLY_EVENT;
use autopilot_contracts::chat::{ChatEntry, ChatSurface, WidgetKind};
use autopilot_contracts::delegations::DelegationOutcome;
use autopilot_contracts::js;
use autopilot_contracts::stream::chat_hint;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};

use crate::db::iso_opt;
use crate::domain::delegations::{ending_of, Ending};
use crate::domain::ids::new_id;
use crate::domain::store;
use crate::domain::worker_hub::WorkerHub;

const OPEN: &str = "('waiting','asked')";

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

fn reply_text(answerer: &str, question: &str, ok: bool, text: &str) -> String {
    let question = if js::length(question) > 300 { format!("{}…", js::truncate(question, 299)) } else { question.to_string() };
    if ok {
        format!("{answerer} replied to your question \"{question}\":\n\n{text}")
    } else {
        format!("{answerer} could not answer your question \"{question}\": {text}")
    }
}

pub async fn ensure_pm_conversation(db: &mut PgConnection, project_id: &str) -> sqlx::Result<String> {
    let existing: Option<String> =
        sqlx::query_scalar("select id from planning_conversations where project_id=$1 and kind='pm' order by updated_at desc, id limit 1")
            .bind(project_id)
            .fetch_optional(&mut *db)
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

async fn answered(db: &PgPool, exchange_id: &str, ok: bool, text: &str) -> anyhow::Result<Option<(String, String)>> {
    let mut tx = db.begin().await?;
    let asker = record_answer(&mut tx, exchange_id, ok, text).await?;
    tx.commit().await?;
    Ok(asker)
}

async fn record_answer(tx: &mut PgConnection, exchange_id: &str, ok: bool, text: &str) -> anyhow::Result<Option<(String, String)>> {
    let Some(exchange) = sqlx::query(&format!(
        "update agent_exchanges set status=$2,answer=$3,error=$4,answered_at=now() where id=$1 and status in {OPEN} returning thread_id, question"
    ))
    .bind(exchange_id)
    .bind(if ok { "answered" } else { "failed" })
    .bind(ok.then_some(text))
    .bind((!ok).then_some(text))
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let thread_id: String = exchange.try_get("thread_id")?;
    let question: String = exchange.try_get("question")?;
    let thread = sqlx::query("update agent_threads set updated_at=now() where id=$1 returning *").bind(&thread_id).fetch_one(&mut *tx).await?;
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
        "pm" => Some(("planning".to_string(), ensure_pm_conversation(tx, &thread.try_get::<String, _>("answerer_id")?).await?)),
        _ => None,
    };
    let answerer = (thread.try_get::<String, _>("answerer_surface")?, thread.try_get::<String, _>("answerer_chat_id")?);
    store::append_chat(tx, surface, &asker_chat, None, AGENT_REPLY_EVENT, &payload, "local-user").await?;
    for (hint_surface, id) in main.iter().chain(std::iter::once(&answerer)) {
        crate::stream::publish(tx, &chat_hint(hint_surface, id)).await?;
    }
    Ok(Some((asker_surface, asker_chat)))
}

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

/// The final message a run wrote.
pub async fn last_message(tx: &mut PgConnection, workstream_id: &str, run_id: &str) -> sqlx::Result<String> {
    let text: Option<Option<String>> = sqlx::query_scalar(
        "select payload->>'text' from events where chat_surface='workstream' and chat_id=$1 and turn_id=$2 and type='agent.message' order by seq desc limit 1",
    )
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(tx)
    .await?;
    Ok(js::trim(&text.flatten().unwrap_or_default()).to_string())
}

/// Answers the question a run was asked, in the transaction that ends the run. True when it had one.
pub async fn run_over(tx: &mut PgConnection, workstream_id: &str, run_id: &str, ending: &Ending) -> anyhow::Result<bool> {
    let open: Option<String> = sqlx::query_scalar(
        "select e.id from agent_exchanges e join agent_threads t on t.id=e.thread_id
          where t.answerer_kind='workstream' and t.answerer_chat_id=$1 and e.status='asked'
            and case when exists(select 1 from workstreams w where w.id=$1 and w.kind='investigation')
                 then exists(select 1 from runs r where r.id=$2 and r.workstream_id=$1 and (e.answer_turn_id=r.id or r.created_at>=e.created_at)
                             and not exists(select 1 from runs n where n.workstream_id=$1 and (n.created_at, n.id) > (r.created_at, r.id)))
                 else (e.answer_turn_id=$2 or (e.answer_turn_id is null and exists(select 1 from runs r where r.id=$2 and r.created_at>=e.created_at)))
            end
          order by e.created_at limit 1",
    )
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(open) = open else { return Ok(false) };
    sqlx::query("update agent_exchanges set answer_turn_id=$2 where id=$1").bind(&open).bind(run_id).execute(&mut *tx).await?;
    let reply = last_message(tx, workstream_id, run_id).await?;
    let (ok, text) = match (ending.outcome, ending.summary.as_str()) {
        (DelegationOutcome::Done, _) if !reply.is_empty() => (true, reply),
        (DelegationOutcome::Cancelled, _) => (false, "Its run was stopped before it answered.".into()),
        (DelegationOutcome::Stalled, why) if !why.is_empty() => (false, format!("Its run stopped before it answered and does not continue by itself: {why}")),
        (DelegationOutcome::Failed, error) if !error.is_empty() => (false, error.to_string()),
        _ => (false, "Its run ended without an answer.".into()),
    };
    record_answer(tx, &open, ok, &text).await?;
    Ok(true)
}

/// A run that stalled and starts again is still being asked, so its next ending answers.
pub async fn run_resumed(tx: &mut PgConnection, run_id: &str) -> sqlx::Result<()> {
    sqlx::query(&format!(
        "update agent_exchanges e set status='asked', error=null, answered_at=null, delivered_at=null
          where e.answer_turn_id=$1 and e.status='failed'
            and exists(select 1 from agent_threads t where t.id=e.thread_id and t.answerer_kind='workstream')
            and not exists(select 1 from agent_exchanges o where o.thread_id=e.thread_id and o.status in {OPEN})"
    ))
    .bind(run_id)
    .execute(tx)
    .await?;
    Ok(())
}

async fn run_ended(hub: &WorkerHub, workstream_id: &str, run_id: &str) -> anyhow::Result<()> {
    let asker: Option<(String, String)> = sqlx::query_as(
        "select t.asker_surface, t.asker_chat_id from agent_exchanges e join agent_threads t on t.id=e.thread_id
          where t.answerer_kind='workstream' and t.answerer_chat_id=$1 and e.answer_turn_id=$2 and e.status in ('answered','failed') and e.delivered_at is null limit 1",
    )
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(hub.db())
    .await?;
    if let Some((surface, chat)) = asker {
        crate::domain::planning_turns::wake_asker(hub, &surface, &chat).await;
    }
    answerer_free(hub, "workstream", workstream_id).await
}

struct RunEnd {
    workstream_id: String,
    run_id: String,
}

fn run_end_of(event: &Value) -> Option<RunEnd> {
    let ending = ending_of(event.get("type")?.as_str()?, event.get("payload")?.as_object()?)?;
    Some(RunEnd { workstream_id: event.get("workstreamId")?.as_str()?.to_string(), run_id: ending.run_id? })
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

pub async fn listen_for_run_ends(url: &str, hub: std::sync::Arc<WorkerHub>) -> anyhow::Result<()> {
    use autopilot_contracts::stream::STREAM_NOTIFY_CHANNEL;
    let mut listener = sqlx::postgres::PgListener::connect(url).await?;
    listener.listen(STREAM_NOTIFY_CHANNEL).await?;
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
            if let Err(err) = run_ended(&hub, &end.workstream_id, &end.run_id).await {
                eprintln!("[server] agent threads: could not pass on a worker's answer for run {}: {err:#}", end.run_id);
            }
        }
    });
    Ok(())
}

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

pub const QUESTION_RUN_MODE: &str = "question";

pub const WORKER_QUESTION_NOTE: &str = "Autopilot: the project manager (an agent, not the user) asks you a question in an agent-to-agent thread. Answer it from the work you have already done, using the conversation of this workstream below. This run has no checkout of the repository and its branch may no longer exist, so do not look for code and do not change anything, commit or open a change request. If the question can only be answered by reading the code, say so in your answer and say what you would need to look at: that is a complete answer. Your final message is sent back to the project manager as your answer.";
pub const WORKSTREAM_NOT_IN_PROJECT: &str =
    "Workstream does not belong to this project. Use a workstream id from context.workstreams or context.archivedWorkstreams.";

pub struct Asker {
    pub kind: &'static str,
    pub surface: ChatSurface,
    pub chat_id: String,
    pub name: String,
}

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

async fn main_chat(tx: &mut PgConnection, answerer_kind: &str, answerer_id: &str) -> sqlx::Result<Option<(String, String)>> {
    Ok(match answerer_kind {
        "pm" => Some(("planning".to_string(), ensure_pm_conversation(tx, answerer_id).await?)),
        _ => None,
    })
}

async fn hint(tx: &mut PgConnection, surface: &str, id: &str) -> sqlx::Result<()> {
    crate::stream::publish(tx, &chat_hint(surface, id)).await
}

async fn line(tx: &mut PgConnection, surface: &str, chat_id: &str, thread_id: &str, exchange_id: &str, project_id: &str) -> anyhow::Result<()> {
    let surface = ChatSurface::from_wire(surface).ok_or_else(|| anyhow::anyhow!("unknown chat surface {surface}"))?;
    let mut payload = Map::new();
    payload.insert("threadId".into(), json!(thread_id));
    payload.insert("exchangeId".into(), json!(exchange_id));
    payload.insert("projectIds".into(), json!([project_id]));
    store::append_chat(tx, surface, chat_id, None, autopilot_contracts::agent_threads::AGENT_THREAD_EVENT, &payload, "local-user").await?;
    Ok(())
}

async fn thread(tx: &mut PgConnection, project_id: &str, asker: &Asker, answerer: &Answerer) -> anyhow::Result<sqlx::postgres::PgRow> {
    let find = || {
        sqlx::query("select * from agent_threads where asker_surface=$1 and asker_chat_id=$2 and answerer_kind=$3 and answerer_id=$4")
            .bind(asker.surface.as_str())
            .bind(asker.chat_id.clone())
            .bind(answerer.kind)
            .bind(answerer.id.clone())
    };
    if let Some(found) = find().fetch_optional(&mut *tx).await? {
        let asker_name: String = found.try_get("asker_name")?;
        let answerer_name: String = found.try_get("answerer_name")?;
        if asker_name != asker.name || answerer_name != answerer.name {
            sqlx::query("update agent_threads set asker_name=$2,answerer_name=$3 where id=$1")
                .bind(found.try_get::<String, _>("id")?)
                .bind(&asker.name)
                .bind(&answerer.name)
                .execute(&mut *tx)
                .await?;
            return Ok(find().fetch_one(&mut *tx).await?);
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
                .execute(&mut *tx)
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
    .execute(&mut *tx)
    .await?;
    Ok(find().fetch_one(&mut *tx).await?)
}

pub async fn ask(hub: &WorkerHub, project_id: &str, asker: &Asker, answerer: &Answerer, question: &str, request_key: &str, turn_id: Option<&str>) -> anyhow::Result<Value> {
    let db = hub.db();
    let mut tx = db.begin().await?;
    let thread = thread(&mut tx, project_id, asker, answerer).await?;
    let thread_id: String = thread.try_get("id")?;
    let existing: Option<(String, String)> =
        sqlx::query_as("select id,status from agent_exchanges where thread_id=$1 and request_key=$2").bind(&thread_id).bind(request_key).fetch_optional(&mut *tx).await?;
    if let Some((exchange, status)) = existing {
        return Ok(json!({ "threadId": thread_id, "exchangeId": exchange, "status": status, "duplicate": true }));
    }
    let open: Option<String> =
        sqlx::query_scalar(&format!("select id from agent_exchanges where thread_id=$1 and status in {OPEN} limit 1")).bind(&thread_id).fetch_optional(&mut *tx).await?;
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
        .execute(&mut *tx)
        .await?;
    sqlx::query("update agent_threads set updated_at=now() where id=$1").bind(&thread_id).execute(&mut *tx).await?;
    let thread_project: String = thread.try_get("project_id")?;
    let answerer_kind: String = thread.try_get("answerer_kind")?;
    let answerer_id: String = thread.try_get("answerer_id")?;
    line(&mut tx, thread.try_get::<String, _>("asker_surface")?.as_str(), &thread.try_get::<String, _>("asker_chat_id")?, &thread_id, &exchange_id, &thread_project).await?;
    if let Some((surface, chat)) = main_chat(&mut tx, &answerer_kind, &answerer_id).await? {
        let project = if answerer_kind == "pm" { answerer_id.clone() } else { thread_project.clone() };
        line(&mut tx, &surface, &chat, &thread_id, &exchange_id, &project).await?;
    }
    tx.commit().await?;
    deliver(hub, &exchange_id).await?;
    let status: String = sqlx::query_scalar("select status from agent_exchanges where id=$1").bind(&exchange_id).fetch_one(db).await?;
    Ok(json!({ "threadId": thread_id, "exchangeId": exchange_id, "status": status, "duplicate": false }))
}

const INVESTIGATION_NOTE: &str = "Autopilot: {asker} (an agent, not the user) needs evidence it cannot get itself and asks you to investigate. You have no branch and no change request of your own, and your working directory is a scratch area: your job is the findings.\n\nClone the project's repositories (listed below) into your working directory, read forge state with `gh`, gather evidence on the user's computers and systems with `autopilot investigate`, and use any other tool you have. Ask for access with `autopilot investigate request` when something is out of reach.\n\nDo not guess or substitute other data for what was asked. Your final message is the findings report and is sent back to {asker}: lead with the answer, then the evidence (what you looked at, with the output that supports it), then what you could not check.";

pub const PM_ASKER: &str = "the project manager";

pub fn investigation_objective(asker: &str, question: &str, scope: Option<&str>, repositories: &[(String, Option<String>)]) -> String {
    let mut brief = INVESTIGATION_NOTE.replace("{asker}", asker);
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

pub async fn investigation_task(db: &PgPool, project_id: &str, asker: &str, title: &str, question: &str, scope: Option<&str>) -> sqlx::Result<Map<String, Value>> {
    let repositories: Vec<_> = crate::domain::repo_switch::project_repos(db, project_id).await?.into_iter().map(|repo| (repo.name, repo.remote_url)).collect();
    let mut payload = Map::new();
    payload.insert("projectId".into(), json!(project_id));
    payload.insert("title".into(), json!(title));
    payload.insert("objective".into(), json!(investigation_objective(asker, question, scope, &repositories)));
    payload.insert("investigation".into(), json!(true));
    Ok(payload)
}

/// The question an investigation answers, and the chat that asked it.
pub struct Investigation<'a> {
    pub asker: &'a Asker,
    pub title: &'a str,
    pub question: &'a str,
    pub turn_id: Option<&'a str>,
}

/// Records the question in the transaction that makes the investigation, so its answer always has somewhere to go.
pub async fn open_investigation(tx: &mut PgConnection, project_id: &str, asked: &Investigation<'_>, workstream_id: &str, run_id: &str) -> anyhow::Result<()> {
    let asker = asked.asker;
    let answerer = Answerer { kind: "workstream", id: workstream_id.to_string(), name: investigation_name(asked.title) };
    let thread_id: String = thread(tx, project_id, asker, &answerer).await?.try_get("id")?;
    let exchange_id = new_id("aex");
    sqlx::query("insert into agent_exchanges(id,thread_id,request_key,asked_turn_id,question,status,answer_turn_id) values($1,$2,$3,$4,$5,'asked',$6)")
        .bind(&exchange_id)
        .bind(&thread_id)
        .bind(format!("investigation:{workstream_id}"))
        .bind(asked.turn_id)
        .bind(asked.question)
        .bind(run_id)
        .execute(&mut *tx)
        .await?;
    line(tx, asker.surface.as_str(), &asker.chat_id, &thread_id, &exchange_id, project_id).await?;
    hint(tx, asker.surface.as_str(), &asker.chat_id).await?;
    Ok(())
}

const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Settles what an earlier process left unanswered, then keeps offering waiting questions to agents that became free.
pub async fn keep_delivering(hub: std::sync::Arc<WorkerHub>) {
    if let Err(err) = answer_ended_runs(&hub).await {
        eprintln!("[server] agent threads: could not answer for the runs that ended before the restart: {err:#}");
    }
    loop {
        if let Err(err) = deliver_waiting(&hub).await {
            eprintln!("[server] agent threads: could not deliver the waiting questions: {err:#}");
        }
        tokio::time::sleep(SWEEP_EVERY).await;
    }
}

async fn answer_ended_runs(hub: &WorkerHub) -> anyhow::Result<()> {
    let ended: Vec<(String, String, String, Value)> = sqlx::query_as(
        "select distinct on (r.id) r.workstream_id, r.id, v.type, v.payload
           from agent_exchanges e join agent_threads t on t.id=e.thread_id
           join runs r on r.workstream_id=t.answerer_chat_id and (r.id=e.answer_turn_id or r.created_at>=e.created_at)
           join events v on v.run_id=r.id and v.type in ('run.completed','run.failed','run.cancelled','run.stalled','run.paused')
          where t.answerer_kind='workstream' and e.status='asked' and r.status in ('completed','failed','cancelled','stalled','paused')
          order by r.id, v.seq desc",
    )
    .fetch_all(hub.db())
    .await?;
    for (workstream_id, run_id, kind, payload) in ended {
        let Some(ending) = ending_of(&kind, &crate::db::stored_object(Some(payload))) else { continue };
        let mut tx = hub.db().begin().await?;
        crate::domain::projector::lock_workstream(&mut tx, &workstream_id).await?;
        run_over(&mut tx, &workstream_id, &run_id, &ending).await?;
        tx.commit().await?;
        run_ended(hub, &workstream_id, &run_id).await?;
    }
    Ok(())
}

async fn deliver_waiting(hub: &WorkerHub) -> anyhow::Result<()> {
    let waiting: Vec<(String, String)> = sqlx::query_as(
        "select distinct t.answerer_surface, t.answerer_chat_id from agent_exchanges e join agent_threads t on t.id=e.thread_id where e.status='waiting'",
    )
    .fetch_all(hub.db())
    .await?;
    for (surface, chat_id) in waiting {
        answerer_free(hub, &surface, &chat_id).await?;
    }
    Ok(())
}

static DELIVERING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn deliver(hub: &WorkerHub, exchange_id: &str) -> anyhow::Result<()> {
    let _one = DELIVERING.lock().await;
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
    let mut tx = db.begin().await?;
    sqlx::query("update agent_exchanges set status='asked',answer_turn_id=$2 where id=$1 and status='waiting'").bind(exchange_id).bind(turn).execute(&mut *tx).await?;
    hint(&mut tx, &thread.try_get::<String, _>("asker_surface")?, &thread.try_get::<String, _>("asker_chat_id")?).await?;
    if let Some((surface, chat)) = main_chat(&mut tx, &thread.try_get::<String, _>("answerer_kind")?, &thread.try_get::<String, _>("answerer_id")?).await? {
        hint(&mut tx, &surface, &chat).await?;
    }
    Ok(tx.commit().await?)
}

fn from_asker(thread: &sqlx::postgres::PgRow) -> anyhow::Result<Value> {
    Ok(json!({ "kind": "agent", "role": thread.try_get::<String, _>("asker_kind")?, "name": thread.try_get::<String, _>("asker_name")? }))
}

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
