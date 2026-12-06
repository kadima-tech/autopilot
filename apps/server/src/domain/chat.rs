//! The chat engine's database half: port of `ChatEngine.view`,
//! `selectHarness`, `updatePending` and `removePending`
//! (`apps/plugin-host/src/domain/chat/engine.ts`), the pending-message store
//! (`pending.ts`), the turn reads of `turn-store.ts` and every handler's
//! `project` (the planning and supervisor ones in `planning.rs` and
//! `supervisor.rs`).
//!
//! Sending, stopping, deciding, delivering a pending message and steering
//! start or stop turns whose leases live in the TypeScript services' memory,
//! so those stay in the TypeScript engine (`docs/server.md`, "The chat engine").

use std::collections::HashSet;

use autopilot_contracts::agent_threads::{AgentThreadRef, AGENT_THREAD_EVENT};
use autopilot_contracts::chat::{
    chat_entries_from_design_events, chat_entries_from_events, ChatEventRow, ChatSurface, WorkstreamProjection, WORKSTREAM_ACTIVITY_TYPES,
};
use autopilot_contracts::commands::{ChatHarnessSelect, ChatPendingRemove, ChatPendingUpdate, ChatRefInput};
use autopilot_contracts::domain::ChatDeliveryMode;
use autopilot_contracts::schema::parse_opt;
use autopilot_contracts::stream::chat_hint;
use autopilot_contracts::supervisor::SUPERVISOR_ID;
use autopilot_contracts::voice::VOICE_CHAT_ID;
use autopilot_contracts::workflow_events::chat_spec;
use axum::http::StatusCode;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::iso;
use crate::domain::{agent_threads, design_review, planning, store, supervisor};

/// A refusal the caller shows as it is; `status` is the HTTP status for routes (`ChatError`).
#[derive(Debug)]
pub struct ChatError {
    pub status: StatusCode,
    pub message: String,
}

impl ChatError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> ChatError {
        ChatError { status, message: message.into() }
    }
}

impl std::fmt::Display for ChatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ChatError {}

fn refusal<T>(message: &str) -> Result<T, ChatError> {
    Err(ChatError { status: StatusCode::BAD_REQUEST, message: message.to_string() })
}

fn not_found<T>(message: &str) -> Result<T, ChatError> {
    Err(ChatError { status: StatusCode::NOT_FOUND, message: message.to_string() })
}

/// The chat a planning conversation's turns are written to (`planningChatRef`).
pub fn planning_surface(kind: Option<&str>) -> ChatSurface {
    match kind {
        Some("breakout") => ChatSurface::Breakout,
        Some("canvas") => ChatSurface::Canvas,
        _ => ChatSurface::Planning,
    }
}

/// Surfaces whose messages sent during a turn wait as pending messages (a handler's `pendingMessages`).
fn keeps_pending(surface: ChatSurface) -> bool {
    matches!(surface, ChatSurface::Workstream | ChatSurface::Planning | ChatSurface::Breakout | ChatSurface::Canvas)
}

/// Whether the user picks this chat's harness: it has a picker and takes per-turn overrides.
fn choosable(surface: ChatSurface) -> bool {
    let spec = chat_spec(surface);
    spec.composer.harness_picker && spec.harness.allow_per_turn_override
}

/// Each handler's `assertExists`.
pub(crate) async fn assert_exists(db: &PgPool, surface: ChatSurface, id: &str) -> sqlx::Result<Result<(), ChatError>> {
    let exists = |sql: &'static str| async move { sqlx::query(sql).bind(id).fetch_optional(db).await.map(|row| row.is_some()) };
    Ok(match surface {
        ChatSurface::Workstream => match exists("select id from workstreams where id = $1").await? {
            true => Ok(()),
            false => not_found("Unknown workstream"),
        },
        ChatSurface::Design => match exists("select id from design_reviews where id = $1").await? {
            true => Ok(()),
            false => not_found("Unknown design review"),
        },
        ChatSurface::Planning | ChatSurface::Breakout | ChatSurface::Canvas => {
            let kind: Option<Option<String>> =
                sqlx::query_scalar("select kind from planning_conversations where id = $1").bind(id).fetch_optional(db).await?;
            match kind {
                Some(kind) if planning_surface(kind.as_deref()) == surface => Ok(()),
                _ => not_found("Conversation not found"),
            }
        }
        ChatSurface::Supervisor => match id == SUPERVISOR_ID || id == VOICE_CHAT_ID {
            true => Ok(()),
            false => not_found("Supervisor not found"),
        },
    })
}

fn command_surface(chat: &ChatRefInput) -> ChatSurface {
    ChatSurface::from_wire(chat.surface.as_str()).expect("a command's chat surface is a chat surface")
}

/// Tell open clients one chat changed (`ChatEngine.changed`), in `tx`'s transaction.
async fn changed(tx: &mut PgConnection, surface: ChatSurface, id: &str) -> sqlx::Result<()> {
    crate::stream::publish(tx, &chat_hint(surface.as_str(), id)).await
}

/* Turns */

/// A turn row as a client sees it (`turnState`): a leased run is running.
fn turn_state(row: &PgRow) -> sqlx::Result<Value> {
    let status: String = row.try_get("status")?;
    let mut turn = json!({
        "id": row.try_get::<String, _>("id")?,
        "status": if status == "leased" { "running" } else { status.as_str() },
        "adapter": row.try_get::<Option<String>, _>("adapter")?.unwrap_or_default(),
        "model": row.try_get::<Option<String>, _>("model")?.unwrap_or_default(),
        "profileId": row.try_get::<Option<String>, _>("profile_id")?.filter(|id| !id.is_empty()),
        "error": if status == "paused" { None } else { row.try_get::<Option<String>, _>("error")? },
    });
    if let Some(waiting) = row.try_get::<Option<String>, _>("waiting")?.filter(|waiting| status == "queued" && !waiting.is_empty()) {
        turn["waiting"] = json!(waiting);
    }
    Ok(turn)
}

/// The newest turn of a chat on any surface, workstream runs included (`latestTurn`), as [`turn_state`].
async fn latest_turn(db: &PgPool, surface: ChatSurface, id: &str) -> sqlx::Result<Option<Value>> {
    sqlx::query(
        "select id, status, adapter, model, profile_id, error, waiting from chat_turns_all
          where surface = $1 and chat_id = $2 order by created_at desc, id desc limit 1",
    )
    .bind(surface.as_str())
    .bind(id)
    .fetch_optional(db)
    .await?
    .as_ref()
    .map(turn_state)
    .transpose()
}

/* Pending messages */

/// Rows the user still sees above the composer.
const WAITING: &str = "('pending','delivering','failed')";

fn pending_attachments(value: Option<Value>) -> Value {
    let parsed = match value {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Some(value) => value,
        None => Value::Null,
    };
    if parsed.is_array() { parsed } else { json!([]) }
}

/// A pending message as a client sees it (`pendingView`).
fn pending_view(row: &PgRow) -> sqlx::Result<Value> {
    let status: String = row.try_get("status")?;
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "text": row.try_get::<String, _>("text")?,
        "attachments": pending_attachments(row.try_get("attachments")?),
        "mode": if row.try_get::<String, _>("mode")? == "steer" { "steer" } else { "queue" },
        "status": match status.as_str() {
            "failed" => "failed",
            "delivering" => "delivering",
            _ => "pending",
        },
        "error": row.try_get::<Option<String>, _>("error")?,
        "sentAt": iso(row.try_get("created_at")?),
        "updatedAt": iso(row.try_get("updated_at")?),
    }))
}

/// Waiting messages in delivery order: an explicit steer first, then send order.
async fn list_pending(db: &PgPool, surface: ChatSurface, id: &str) -> sqlx::Result<Vec<Value>> {
    sqlx::query(&format!(
        "select * from chat_pending_messages where surface = $1 and chat_id = $2 and status in {WAITING}
          order by (mode = 'steer') desc, position asc, created_at asc, id asc"
    ))
    .bind(surface.as_str())
    .bind(id)
    .fetch_all(db)
    .await?
    .iter()
    .map(pending_view)
    .collect()
}

/// The refusal for a pending message that can no longer change (`notWaiting`).
async fn not_waiting(db: &PgPool, id: &str) -> sqlx::Result<ChatError> {
    let status: Option<String> = sqlx::query_scalar("select status from chat_pending_messages where id = $1").bind(id).fetch_optional(db).await?;
    let (status, message) = match status.as_deref() {
        None => (StatusCode::NOT_FOUND, "Pending message not found"),
        Some("delivered" | "delivering") => (StatusCode::CONFLICT, "This message has already been delivered, so it can no longer be changed."),
        Some(_) => (StatusCode::CONFLICT, "This message was removed."),
    };
    Ok(ChatError { status, message: message.to_string() })
}

/// `pendingHandler` and its `assertExists`.
async fn pending_chat(db: &PgPool, surface: ChatSurface, id: &str) -> sqlx::Result<Result<(), ChatError>> {
    if !keeps_pending(surface) {
        return Ok(refusal("This chat does not keep pending messages."));
    }
    assert_exists(db, surface, id).await
}

/// Whether `chat.pending.update` steers: stopping the running turn and
/// delivering the message start and stop turns, so the TypeScript engine runs it.
pub fn update_steers(payload: Option<&Value>) -> bool {
    payload.and_then(|payload| payload.get("mode")).and_then(Value::as_str) == Some(ChatDeliveryMode::Steer.as_str())
}

/// Edit a waiting message's text, or keep it queued (`updatePending` without a steer).
pub async fn update_pending(db: &PgPool, input: &ChatPendingUpdate) -> anyhow::Result<Result<Value, ChatError>> {
    let surface = command_surface(&input.r#ref);
    if let Err(error) = pending_chat(db, surface, &input.r#ref.id).await? {
        return Ok(Err(error));
    }
    let mut tx = db.begin().await?;
    let row = sqlx::query(
        "update chat_pending_messages set text = coalesce($4, text), mode = coalesce($5, mode), updated_at = now()
          where id = $1 and surface = $2 and chat_id = $3 and status in ('pending','failed') returning *",
    )
    .bind(&input.id)
    .bind(surface.as_str())
    .bind(&input.r#ref.id)
    .bind(&input.text)
    .bind(input.mode.map(ChatDeliveryMode::as_str))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        drop(tx);
        return Ok(Err(not_waiting(db, &input.id).await?));
    };
    changed(&mut tx, surface, &input.r#ref.id).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "pending": pending_view(&row)? })))
}

/// Remove a waiting message (`removePending`).
pub async fn remove_pending(db: &PgPool, input: &ChatPendingRemove) -> anyhow::Result<Result<Value, ChatError>> {
    let surface = command_surface(&input.r#ref);
    if let Err(error) = pending_chat(db, surface, &input.r#ref.id).await? {
        return Ok(Err(error));
    }
    let mut tx = db.begin().await?;
    let removed = sqlx::query(
        "update chat_pending_messages set status = 'removed', updated_at = now()
          where id = $1 and surface = $2 and chat_id = $3 and status in ('pending','failed') returning id",
    )
    .bind(&input.id)
    .bind(surface.as_str())
    .bind(&input.r#ref.id)
    .fetch_optional(&mut *tx)
    .await?;
    if removed.is_none() {
        drop(tx);
        return Ok(Err(not_waiting(db, &input.id).await?));
    }
    changed(&mut tx, surface, &input.r#ref.id).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "removed": true, "id": input.id })))
}

/* The harness choice */

/// The harness the user chose for this chat, or null for its default routing (`harnessChoice`).
async fn harness_choice(db: &PgPool, surface: ChatSurface, id: &str) -> sqlx::Result<Value> {
    let row = sqlx::query("select adapter, profile_id, model from chat_harness_choices where surface = $1 and chat_id = $2")
        .bind(surface.as_str())
        .bind(id)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { return Ok(Value::Null) };
    Ok(json!({
        "adapter": row.try_get::<String, _>("adapter")?,
        "profileId": row.try_get::<Option<String>, _>("profile_id")?.filter(|id| !id.is_empty()),
        "model": row.try_get::<Option<String>, _>("model")?.filter(|model| !model.is_empty()),
    }))
}

/// Record the user's harness choice for a chat, or with no adapter return it
/// to its default routing (`selectHarness`). It is stored as chosen, even when
/// it cannot run right now, so the next send explains what is wrong.
pub async fn select_harness(db: &PgPool, input: &ChatHarnessSelect) -> anyhow::Result<Result<Value, ChatError>> {
    let surface = ChatSurface::from_wire(input.r#ref.surface.as_str()).expect("a choice's chat surface is a chat surface");
    let id = &input.r#ref.id;
    if let Err(error) = assert_exists(db, surface, id).await? {
        return Ok(Err(error));
    }
    if !choosable(surface) {
        return Ok(refusal("This chat keeps its harness; it cannot be chosen here."));
    }
    let present = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
    let adapter = present(&input.adapter);
    if present(&input.profile_id).is_some() && adapter.is_none() {
        return Ok(refusal("Choose the harness for this account."));
    }
    let mut tx = db.begin().await?;
    match adapter {
        Some(adapter) => {
            sqlx::query(
                "insert into chat_harness_choices (surface, chat_id, adapter, profile_id, model) values ($1, $2, $3, $4, $5)
                 on conflict (surface, chat_id) do update set adapter = excluded.adapter, profile_id = excluded.profile_id, model = excluded.model, updated_at = now()",
            )
            .bind(surface.as_str())
            .bind(id)
            .bind(adapter)
            .bind(present(&input.profile_id))
            .bind(present(&input.model))
            .execute(&mut *tx)
            .await?;
        }
        None => {
            sqlx::query("delete from chat_harness_choices where surface = $1 and chat_id = $2").bind(surface.as_str()).bind(id).execute(&mut *tx).await?;
        }
    }
    changed(&mut tx, surface, id).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "harness": harness_choice(db, surface, id).await? })))
}

/* Reading a chat */

/// The workstream transcript (`WorkstreamChatHandler.project`): a PM's
/// question to the worker is one line, and the run that answers it is not
/// shown, since the exchange lives in its agent-to-agent thread.
async fn workstream_entries(db: &PgPool, id: &str, before: Option<i64>, limit: i64, live: bool) -> anyhow::Result<(Value, bool)> {
    let (rows, has_older) = store::read_chat(db, ChatSurface::Workstream, id, before, limit, WORKSTREAM_ACTIVITY_TYPES).await?;
    let (answer_runs, answer_tasks) = agent_threads::workstream_threads(db, id).await?;
    let rows: Vec<ChatEventRow> = rows
        .into_iter()
        .filter_map(|row| {
            // A message's turn is the run before it, so the question is read before the run filter.
            if row.kind == "user.message" {
                if let Some(question) = row.payload.get("agentThread").and_then(parse_opt::<AgentThreadRef>) {
                    let payload: Map<String, Value> = serde_json::from_value(json!({ "threadId": question.thread_id, "exchangeId": question.exchange_id })).ok()?;
                    return Some(ChatEventRow { kind: AGENT_THREAD_EVENT.to_string(), payload, ..row });
                }
            }
            if row.kind == "task.created" {
                let task = autopilot_contracts::js::to_string(row.payload.get("taskId")).unwrap_or_else(|| "undefined".into());
                if answer_tasks.contains(&task) {
                    return None;
                }
            }
            let answering = row.turn_id.as_ref().is_some_and(|turn| !turn.is_empty() && answer_runs.contains(turn));
            (!answering || row.kind == "user.message").then_some(row)
        })
        .collect();
    let entries = chat_entries_from_events(&WorkstreamProjection, &rows, live);
    Ok((serde_json::to_value(agent_threads::with_threads(db, entries).await?)?, has_older))
}

/// The design review chat (`DesignChatHandler.project`): the review record
/// with the turns' stored agent stream placed among it.
async fn design_entries(db: &PgPool, id: &str, before: Option<i64>, limit: i64, live: bool) -> anyhow::Result<Result<(Value, bool), ChatError>> {
    let Some(review) = design_review::load_design_review_view(db, id).await? else { return Ok(not_found("Unknown design review")) };
    let (rows, has_older) = store::read_chat(db, ChatSurface::Design, id, before, limit, WORKSTREAM_ACTIVITY_TYPES).await?;
    let user_turns: HashSet<String> = sqlx::query_scalar::<_, Option<String>>(
        "select distinct turn_id from events where chat_surface = 'design' and chat_id = $1 and type = 'user.message'",
    )
    .bind(id)
    .fetch_all(db)
    .await?
    .into_iter()
    .flatten()
    .filter(|turn| !turn.is_empty())
    .collect();
    let entries = chat_entries_from_design_events(&review, &rows, live, Some(before.is_none()), Some(&user_turns));
    Ok(Ok((serde_json::to_value(entries)?, has_older)))
}

/// One page of a chat as a `ChatView` (`ChatEngine.view`).
pub async fn view(db: &PgPool, surface: ChatSurface, id: &str, before: Option<i64>, limit: i64) -> anyhow::Result<Result<Value, ChatError>> {
    if let Err(error) = assert_exists(db, surface, id).await? {
        return Ok(Err(error));
    }
    // Read before the page, so the page holds at least this version's events.
    let version = match surface {
        ChatSurface::Workstream => Some(
            sqlx::query_scalar::<_, Option<i64>>("select version::bigint from workstreams where id = $1")
                .bind(id)
                .fetch_optional(db)
                .await?
                .flatten()
                .unwrap_or(0),
        ),
        _ => None,
    };
    let turn = latest_turn(db, surface, id).await?;
    let live = turn.as_ref().is_some_and(|turn| turn["status"] == "running");
    let (entries, has_older) = match surface {
        ChatSurface::Workstream => workstream_entries(db, id, before, limit, live).await?,
        ChatSurface::Design => match design_entries(db, id, before, limit, live).await? {
            Ok(page) => page,
            Err(error) => return Ok(Err(error)),
        },
        ChatSurface::Planning | ChatSurface::Breakout | ChatSurface::Canvas => {
            let Some(conversation) = planning::conversation(db, id).await? else { return Ok(not_found("Conversation not found")) };
            planning::chat_entries(db, surface, &conversation, before, limit).await?
        }
        ChatSurface::Supervisor => supervisor::chat_entries(db, id, before, limit, live).await?,
    };
    let pending = if keeps_pending(surface) { list_pending(db, surface, id).await? } else { Vec::new() };
    let harness = if choosable(surface) { harness_choice(db, surface, id).await? } else { Value::Null };
    let mut view = json!({
        "ref": { "surface": surface.as_str(), "id": id },
        "spec": chat_spec(surface),
        "turn": turn,
        "entries": entries,
        "hasOlder": has_older,
        "pending": pending,
        "harness": harness,
    });
    if let Some(version) = version {
        view["version"] = json!(version);
    }
    Ok(Ok(view))
}
