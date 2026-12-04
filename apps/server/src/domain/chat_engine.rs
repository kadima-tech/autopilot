//! The chat engine's writes for the surfaces whose turns this server runs
//! (`AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust`): planning,
//! breakout, canvas and workstream, and the supervisor chats' sends and
//! stops. Port of `ChatEngine.send`, `stop`, `deliverNext`, `turnEnded`,
//! `updatePending` (a steer), `deliverPending` and `resumePending`
//! (`apps/api/src/domain/chat/engine.ts`) with the planning, workstream and
//! supervisor handlers (`handlers/planning.ts`, `handlers/workstream.ts`,
//! `supervisor_turns.rs`). A design review's `send` runs here too,
//! with the design handler's reply (`design_commands::send_from_chat`).
//!
//! One delivery at a time per chat: the TypeScript engine chained promises
//! by chat in its memory; here a delivery holds a Postgres advisory lock on
//! the chat for its whole length, so the TypeScript engine's own sends to the
//! same chat (the Head of Product's) cannot interleave with it either.
//!
//! `chat.decide` runs here for every surface with both switches: a planning
//! widget applies or dismisses through `planning_actions`, and an approval,
//! a design gate or a design pick runs its command wherever that command
//! runs (`board_start::execute_command`).


use std::time::{Duration, Instant};

use anyhow::Result;
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::commands::{ChatDecide, ChatPendingDeliver, ChatPendingUpdate, ChatSend, ChatStop, CommandInput};
use autopilot_contracts::js;
use autopilot_contracts::domain::ChatDeliveryMode;
use autopilot_contracts::workflow_events::chat_spec;
use axum::http::StatusCode;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::iso;
use crate::domain::attachments::ImageInput;
use crate::domain::chat::{assert_exists, ChatError};
use crate::domain::ids::{new_id, random_uuid};
use crate::domain::planning_turns::{self, MessageInput};
use crate::domain::supervisor_turns;
use crate::domain::turn_store;
use crate::domain::worker_hub::WorkerHub;
use crate::domain::hosted_commands::Reach;
use crate::domain::planning_actions::{self, Planning};
use crate::domain::{board_start, planning_refinement};

/// Recorded on a turn a steering message stopped.
pub const STEER_REASON: &str = "Interrupted: the user sent a message to change course.";
const STOPPED: &str = "Stopped by user";
const BUSY: &str = "The PM is still responding. Wait or stop this turn before sending another message.";
const DESIGN_BUSY: &str = "Wait for the design agent to finish before sending another message.";
const PENDING_WAIT: Duration = Duration::from_secs(10);
/// A pending request older than this was abandoned by a crashed process.
const PENDING_STALE_MS: f64 = 120_000.0;
const WAITING: &str = "('pending','delivering','failed')";
const ORDER: &str = "(mode = 'steer') desc, position asc, created_at asc, id asc";

/// The surfaces whose pending messages this engine delivers.
pub const ENGINE_SURFACES: &[&str] = &["planning", "breakout", "canvas", "workstream"];

/// Whether this server runs the engine's writes for one chat surface.
pub fn owns(hub: Option<&WorkerHub>, surface: &str) -> bool {
    hub.is_some_and(|hub| hub.run_context().is_some()) && ENGINE_SURFACES.contains(&surface)
}

/// Whether this server runs the supervisor chats' sends and stops: it runs their turns.
pub fn owns_supervisor(hub: Option<&WorkerHub>) -> bool {
    hub.is_some_and(|hub| hub.run_context().is_some())
}

/// The command types the engine runs here for the surfaces it owns. The
/// supervisor chats keep no pending messages, so only a send and a stop.
pub fn takes(hub: Option<&WorkerHub>, kind: &str, payload: Option<&Value>) -> bool {
    let surface = payload.and_then(|payload| payload.pointer("/ref/surface")).and_then(Value::as_str).unwrap_or_default();
    let engine = match kind {
        "chat.send" | "chat.stop" | "chat.pending.deliver" => true,
        "chat.pending.update" => crate::domain::chat::update_steers(payload),
        _ => false,
    };
    let design_send = kind == "chat.send" && surface == "design" && hub.is_some_and(|hub| hub.run_context().is_some());
    let decide = kind == "chat.decide" && hub.is_some_and(|hub| hub.run_context().is_some());
    let message = kind == "workstream.message" && owns(hub, "workstream");
    let supervised = matches!(kind, "chat.send" | "chat.stop") && surface == "supervisor" && owns_supervisor(hub);
    (engine && owns(hub, surface)) || design_send || decide || message || supervised
}

fn chat_error(status: StatusCode, message: &str) -> anyhow::Error {
    anyhow::Error::new(ChatError::new(status, message))
}

/// A command's answer: `{ ok, result }` or `{ ok: false, error }` with the refusal's message (`viaChat`).
pub async fn execute(hub: &WorkerHub, command: &CommandInput, actor_id: &str) -> Result<Value> {
    let outcome = match command {
        CommandInput::ChatSend(input) => send(hub, input, actor_id).await,
        CommandInput::WorkstreamMessage(input) => {
            let attachments = input.attachments.iter().map(attachment_json).collect();
            send_message(hub, ChatSurface::Workstream, &input.workstream_id, Outgoing::message(input.text.clone(), attachments, input.interrupt == Some(true), actor_id)).await
        }
        CommandInput::ChatStop(ChatStop { r#ref }) => stop(hub, surface_of(r#ref.surface.as_str()), &r#ref.id).await,
        CommandInput::ChatPendingDeliver(ChatPendingDeliver { r#ref, id }) => deliver_pending(hub, surface_of(r#ref.surface.as_str()), &r#ref.id, id.as_deref()).await,
        CommandInput::ChatPendingUpdate(input) => update_pending(hub, input).await,
        CommandInput::ChatDecide(input) => decide(hub, input).await,
        _ => anyhow::bail!("not a chat engine command"),
    };
    Ok(match outcome {
        Ok(result) => crate::domain::commands::done(result),
        Err(err) => crate::domain::commands::refused(err.to_string()),
    })
}

fn surface_of(surface: &str) -> ChatSurface {
    ChatSurface::from_wire(surface).unwrap_or(ChatSurface::Planning)
}

async fn exists(db: &PgPool, surface: ChatSurface, id: &str) -> Result<()> {
    assert_exists(db, surface, id).await?.map_err(anyhow::Error::new)
}

async fn changed(db: &PgPool, surface: ChatSurface, id: &str) -> Result<()> {
    planning_turns::chat_changed(db, surface.as_str(), id).await
}

/* Sending */

/// A message to send, as `ChatSendInput`.
#[derive(Default)]
pub struct Outgoing {
    pub text: String,
    pub attachments: Vec<Value>,
    pub interrupt: bool,
    pub mode: Option<ChatDeliveryMode>,
    pub adapter: Option<String>,
    pub model: Option<String>,
    pub profile_id: Option<String>,
    pub request_key: Option<String>,
    pub actor_id: String,
    /// The supervisor chats only: the project (and escalation) an instruction is for.
    pub supervisor_target: Option<(String, Option<i64>)>,
    /// The voice chat only: who raised the message, what it is about and what the app showed.
    pub voice: Option<Value>,
}

impl Outgoing {
    /// A message with no harness of its own and no request key (`messageToWorkstream`).
    pub fn message(text: String, attachments: Vec<Value>, interrupt: bool, actor_id: &str) -> Outgoing {
        Outgoing { text, attachments, interrupt, actor_id: actor_id.to_string(), ..Outgoing::default() }
    }
}

fn attachment_json(attachment: &autopilot_contracts::commands::ImageAttachmentInput) -> Value {
    json!({ "name": attachment.name, "mimeType": attachment.mime_type, "data": attachment.data })
}

async fn send(hub: &WorkerHub, input: &ChatSend, actor_id: &str) -> Result<Value> {
    let outgoing = Outgoing {
        text: input.text.clone(),
        attachments: input.attachments.iter().flatten().map(attachment_json).collect(),
        interrupt: input.interrupt == Some(true),
        mode: input.mode,
        adapter: input.adapter.clone(),
        model: input.model.clone(),
        profile_id: input.profile_id.clone(),
        request_key: Some(input.request_key.clone()),
        actor_id: actor_id.to_string(),
        ..Outgoing::default()
    };
    send_message(hub, surface_of(input.r#ref.surface.as_str()), &input.r#ref.id, outgoing).await
}

/// `ChatEngine.send` for a planning, breakout, canvas or supervisor chat.
pub async fn send_message(hub: &WorkerHub, surface: ChatSurface, id: &str, mut input: Outgoing) -> Result<Value> {
    let db = hub.db();
    let spec = chat_spec(surface);
    let supervised = surface == ChatSurface::Supervisor;
    exists(db, surface, id).await?;
    if !input.attachments.is_empty() && !spec.composer.attachments {
        return Err(chat_error(StatusCode::BAD_REQUEST, "This chat does not take attachments."));
    }
    if (input.adapter.is_some() || input.profile_id.is_some()) && !spec.harness.allow_per_turn_override {
        return Err(chat_error(StatusCode::BAD_REQUEST, "A workstream follow-up keeps its harness. Fork the transcript to continue on another harness."));
    }
    if input.adapter.is_none() && input.profile_id.is_none() && spec.composer.harness_picker && spec.harness.allow_per_turn_override {
        let chosen = sqlx::query("select adapter, profile_id, model from chat_harness_choices where surface = $1 and chat_id = $2")
            .bind(surface.as_str())
            .bind(id)
            .fetch_optional(db)
            .await?;
        if let Some(chosen) = chosen {
            input.adapter = Some(chosen.try_get("adapter")?);
            input.profile_id = chosen.try_get::<Option<String>, _>("profile_id")?.filter(|id| !id.is_empty());
            let model: Option<String> = chosen.try_get("model")?;
            input.model = input.model.filter(|model| !model.is_empty()).or(model.filter(|model| !model.is_empty()));
        }
    }
    if input.interrupt && !spec.composer.interrupt {
        return Err(chat_error(StatusCode::BAD_REQUEST, "This chat cannot interrupt a running turn; stop it instead."));
    }
    if let Some(key) = &input.request_key {
        if let Some(prior) = claim_request(db, surface, id, key).await? {
            return Ok(duplicate(prior));
        }
        let existing = match surface {
            _ if supervised => supervisor_turns::existing(db, id, key).await?,
            ChatSurface::Design | ChatSurface::Workstream => None,
            _ => {
                let turn: Option<String> = sqlx::query_scalar("select id from chat_turns where conversation_id = $1 and request_key = $2").bind(id).bind(key).fetch_optional(db).await?;
                turn.map(|turn| json!({ "turnId": turn }))
            }
        };
        if let Some(result) = existing {
            finish_request(db, surface, id, key, &result).await?;
            return Ok(duplicate(result));
        }
    }
    let key = input.request_key.clone();
    let sent = async {
        let active = turn_store::active_turn(db, surface.as_str(), id).await?;
        if active.is_some() && !spec.composer.queue_while_running {
            return Err(chat_error(StatusCode::CONFLICT, if supervised { supervisor_turns::BUSY } else if surface == ChatSurface::Design { DESIGN_BUSY } else { BUSY }));
        }
        if supervised {
            return supervisor_turns::enqueue(hub, id, &input).await;
        }
        if surface == ChatSurface::Design {
            let data_dir = &hub.run_context().ok_or_else(|| anyhow::anyhow!("The design turns are not this server's"))?.data_dir;
            let choice = (input.adapter.as_deref(), input.model.as_deref().filter(|model| !model.is_empty()), input.profile_id.as_deref());
            return crate::domain::design_commands::send_from_chat(hub, data_dir, id, &input.text, &input.attachments, choice)
                .await?
                .map_err(|error| chat_error(StatusCode::BAD_REQUEST, &error));
        }
        send_pending(hub, surface, id, input, active.is_some()).await
    };
    match sent.await {
        Ok(result) => {
            if let Some(key) = &key {
                finish_request(db, surface, id, key, &result).await?;
            }
            changed(db, surface, id).await?;
            hub.wake();
            Ok(result)
        }
        Err(err) => {
            if let Some(key) = &key {
                sqlx::query("delete from chat_requests where surface = $1 and chat_id = $2 and request_key = $3 and status = 'pending'")
                    .bind(surface.as_str())
                    .bind(id)
                    .bind(key)
                    .execute(db)
                    .await?;
            }
            Err(err)
        }
    }
}

fn duplicate(mut result: Value) -> Value {
    if let Some(map) = result.as_object_mut() {
        map.insert("duplicate".into(), json!(true));
    }
    result
}

/// The Head of Product's instructions say they are its, not the user's (`headOfProductAuthor`).
fn head_of_product(request_key: &str) -> Option<Value> {
    request_key.starts_with("supervisor:").then(|| json!({ "kind": "agent", "role": "head_of_product", "name": "Head of Product" }))
}

/// What a delivery hands the surface's handler (`ChatSendInput`).
struct Enqueued<'a> {
    text: &'a str,
    attachments: &'a [Value],
    request_key: Option<&'a str>,
    harness: (Option<String>, Option<String>, Option<String>),
    delivery: Option<Value>,
    interrupt: bool,
    actor_id: &'a str,
}

/// The handler's `enqueue`: the turn this message starts.
async fn enqueue(hub: &WorkerHub, surface: ChatSurface, id: &str, input: Enqueued<'_>) -> Result<Value> {
    if surface == ChatSurface::Workstream {
        let sent = crate::domain::workstream_messages::message_workstream(hub, id, input.text, input.attachments, input.actor_id, input.interrupt, "work", &Map::new()).await?;
        return sent.map_err(|error| chat_error(StatusCode::BAD_REQUEST, &error));
    }
    planning_enqueue(hub, id, input.text, input.attachments, input.request_key, input.harness, input.delivery).await
}

/// The planning handler's `enqueue`.
async fn planning_enqueue(hub: &WorkerHub, id: &str, text: &str, attachments: &[Value], request_key: Option<&str>, harness: (Option<String>, Option<String>, Option<String>), delivery: Option<Value>) -> Result<Value> {
    let request_id = request_key.map(str::to_string).unwrap_or_else(random_uuid);
    let images = attachments
        .iter()
        .map(|attachment| ImageInput {
            name: attachment["name"].as_str().unwrap_or_default().to_string(),
            mime_type: attachment["mimeType"].as_str().unwrap_or_default().to_string(),
            data: attachment["data"].as_str().unwrap_or_default().to_string(),
        })
        .collect();
    let from = head_of_product(&request_id);
    let (adapter, model, profile_id) = harness;
    let message = MessageInput { text: text.to_string(), attachments: images, request_id, adapter, model, profile_id };
    let turn = planning_turns::message(hub, id, message, delivery.as_ref(), from.as_ref()).await?;
    Ok(json!({ "turnId": turn }))
}

/// `sendPending`: a free chat with nothing waiting starts the turn now;
/// otherwise the message waits as pending, a steer stops the running turn,
/// and delivery takes the next message when the chat is free.
async fn send_pending(hub: &WorkerHub, surface: ChatSurface, id: &str, input: Outgoing, active: bool) -> Result<Value> {
    let db = hub.db();
    let mode = input.mode.unwrap_or(if input.interrupt { ChatDeliveryMode::Steer } else { ChatDeliveryMode::Queue });
    let harness = (input.adapter.clone(), input.model.clone().filter(|model| !model.is_empty()), input.profile_id.clone());
    if !active && waiting(db, surface, id).await? == 0 {
        let direct = Enqueued {
            text: &input.text,
            attachments: &input.attachments,
            request_key: input.request_key.as_deref(),
            harness: harness.clone(),
            delivery: None,
            interrupt: input.interrupt,
            actor_id: &input.actor_id,
        };
        match enqueue(hub, surface, id, direct).await {
            Ok(mut result) => {
                result["queued"] = json!(false);
                return Ok(result);
            }
            Err(err) => {
                if turn_store::active_turn(db, surface.as_str(), id).await?.is_none() {
                    return Err(err);
                }
            }
        }
    }
    let key = input.request_key.clone().unwrap_or_else(random_uuid);
    let inserted: Option<String> = sqlx::query_scalar(
        "insert into chat_pending_messages (id, surface, chat_id, request_key, position, text, attachments, mode, adapter, model, profile_id)
         values ($1, $2, $3, $4,
                 (select coalesce(max(position), 0) + 1 from chat_pending_messages where surface = $2 and chat_id = $3),
                 $5, $6::jsonb, $7, $8, $9, $10)
         on conflict (surface, chat_id, request_key) do nothing returning id",
    )
    .bind(new_id("pmsg"))
    .bind(surface.as_str())
    .bind(id)
    .bind(&key)
    .bind(&input.text)
    .bind(Value::Array(input.attachments.clone()))
    .bind(mode.as_str())
    .bind(&harness.0)
    .bind(&harness.1)
    .bind(&harness.2)
    .fetch_optional(db)
    .await?;
    let pending_id = match inserted {
        Some(id) => id,
        None => sqlx::query_scalar("select id from chat_pending_messages where surface = $1 and chat_id = $2 and request_key = $3")
            .bind(surface.as_str())
            .bind(id)
            .bind(&key)
            .fetch_optional(db)
            .await?
            .ok_or_else(|| anyhow::anyhow!("The message could not be recorded. Try again."))?,
    };
    let stored_mode: String = sqlx::query_scalar("select mode from chat_pending_messages where id = $1").bind(&pending_id).fetch_one(db).await?;
    if stored_mode == "steer" {
        steer(hub, surface, id).await?;
    }
    deliver_next(hub, surface, id, false).await?;
    let row = sqlx::query("select * from chat_pending_messages where id = $1").bind(&pending_id).fetch_one(db).await?;
    let status: String = row.try_get("status")?;
    if status == "delivered" {
        return Ok(json!({ "turnId": row.try_get::<Option<String>, _>("turn_id")?, "pendingId": pending_id, "queued": false }));
    }
    Ok(json!({ "pendingId": pending_id, "mode": row.try_get::<String, _>("mode")?, "queued": true, "pending": pending_view(&row)? }))
}

/// Stop the running turn for a steering message; its end delivers the steer.
async fn steer(hub: &WorkerHub, surface: ChatSurface, id: &str) -> Result<()> {
    if let Some(active) = turn_store::active_turn(hub.db(), surface.as_str(), id).await? {
        stop_turn(hub, surface, id, &active, STEER_REASON).await?;
    }
    Ok(())
}

/// The handler's `stop`. A workstream's steer keeps the run's partial work;
/// its Stop cancels the run outright.
async fn stop_turn(hub: &WorkerHub, surface: ChatSurface, id: &str, active: &turn_store::TurnRow, reason: &str) -> Result<()> {
    if surface == ChatSurface::Workstream {
        let run_id = turn_store::text(active, "id").unwrap_or_default();
        if reason == STEER_REASON {
            crate::domain::workstream_messages::stop_for_steering(hub.db(), id, &run_id, DECIDING_ACTOR).await?;
        } else {
            unwrap_command(crate::domain::commands::cancel_run_command(hub.db(), &run_id, DECIDING_ACTOR).await?)?;
        }
        return Ok(());
    }
    if let Some((turn, runtime)) = planning_turns::cancel(hub, id, reason).await? {
        if let Some(runtime) = &runtime {
            hub.cancel_turn(runtime, &turn);
        }
        hub.wake();
    }
    Ok(())
}

/// `ChatEngine.stop`.
pub async fn stop(hub: &WorkerHub, surface: ChatSurface, id: &str) -> Result<Value> {
    let db = hub.db();
    exists(db, surface, id).await?;
    let Some(active) = turn_store::active_turn(db, surface.as_str(), id).await? else { return Ok(json!({ "stopped": false })) };
    if surface == ChatSurface::Supervisor {
        let turn = turn_store::text(&active, "id").unwrap_or_default();
        if let Some((turn, Some(runtime))) = supervisor_turns::cancel(hub, &turn).await? {
            hub.cancel_turn(&runtime, &turn);
        }
    } else {
        stop_turn(hub, surface, id, &active, STOPPED).await?;
    }
    changed(db, surface, id).await?;
    hub.wake();
    Ok(json!({ "stopped": true, "turnId": turn_store::text(&active, "id") }))
}

/* Pending messages */

async fn waiting(db: &PgPool, surface: ChatSurface, id: &str) -> Result<i64> {
    Ok(sqlx::query_scalar(&format!("select count(*) from chat_pending_messages where surface = $1 and chat_id = $2 and status in {WAITING}"))
        .bind(surface.as_str())
        .bind(id)
        .fetch_one(db)
        .await?)
}

async fn head(db: &PgPool, surface: ChatSurface, id: &str) -> Result<Option<sqlx::postgres::PgRow>> {
    Ok(sqlx::query(&format!("select * from chat_pending_messages where surface = $1 and chat_id = $2 and status in {WAITING} order by {ORDER} limit 1"))
        .bind(surface.as_str())
        .bind(id)
        .fetch_optional(db)
        .await?)
}

fn pending_view(row: &sqlx::postgres::PgRow) -> Result<Value> {
    let status: String = row.try_get("status")?;
    let attachments = match row.try_get::<Option<Value>, _>("attachments")? {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Some(value) => value,
        None => Value::Null,
    };
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "text": row.try_get::<String, _>("text")?,
        "attachments": if attachments.is_array() { attachments } else { json!([]) },
        "mode": if row.try_get::<String, _>("mode")? == "steer" { "steer" } else { "queue" },
        "status": match status.as_str() { "failed" => "failed", "delivering" => "delivering", _ => "pending" },
        "error": row.try_get::<Option<String>, _>("error")?,
        "sentAt": iso(row.try_get("created_at")?),
        "updatedAt": iso(row.try_get("updated_at")?),
    }))
}

/// Holds a chat's delivery lock for as long as it lives; dropping the
/// connection mid-delivery (a crash) releases it with the session.
struct DeliveryLock(Option<sqlx::pool::PoolConnection<sqlx::Postgres>>);

const LOCK_KEY: &str = "hashtextextended('chat-delivery:' || $1 || ':' || $2, 0)";

impl DeliveryLock {
    async fn take(db: &PgPool, surface: ChatSurface, id: &str) -> Result<DeliveryLock> {
        let mut conn = db.acquire().await?;
        sqlx::query(&format!("select pg_advisory_lock({LOCK_KEY})")).bind(surface.as_str()).bind(id).execute(&mut *conn).await?;
        Ok(DeliveryLock(Some(conn)))
    }

    async fn release(mut self, surface: ChatSurface, id: &str) {
        if let Some(mut conn) = self.0.take() {
            let unlocked = sqlx::query(&format!("select pg_advisory_unlock({LOCK_KEY})")).bind(surface.as_str()).bind(id).execute(&mut *conn).await;
            if unlocked.is_err() {
                let _ = conn.detach();
            }
        }
    }
}

impl Drop for DeliveryLock {
    fn drop(&mut self) {
        if let Some(conn) = self.0.take() {
            drop(conn.detach());
        }
    }
}

/// `deliverNext`: when the chat is free, one message: steer first, then
/// send order. A failed message holds the ones behind it until the user
/// retries, edits or removes it.
pub async fn deliver_next(hub: &WorkerHub, surface: ChatSurface, id: &str, steer_only: bool) -> Result<()> {
    if !ENGINE_SURFACES.contains(&surface.as_str()) {
        return Ok(());
    }
    let lock = DeliveryLock::take(hub.db(), surface, id).await?;
    let delivered = deliver_locked(hub, surface, id, steer_only).await;
    lock.release(surface, id).await;
    delivered
}

async fn deliver_locked(hub: &WorkerHub, surface: ChatSurface, id: &str, steer_only: bool) -> Result<()> {
    let db = hub.db();
    loop {
        if turn_store::active_turn(db, surface.as_str(), id).await?.is_some() {
            return Ok(());
        }
        let Some(row) = head(db, surface, id).await? else { return Ok(()) };
        let status: String = row.try_get("status")?;
        let mode: String = row.try_get("mode")?;
        if status == "failed" || (steer_only && mode != "steer") {
            return Ok(());
        }
        let pending_id: String = row.try_get("id")?;
        let claimed: Option<String> = sqlx::query_scalar(
            "update chat_pending_messages set status = 'delivering', error = null, updated_at = now() where id = $1 and status = 'pending' returning id",
        )
        .bind(&pending_id)
        .fetch_optional(db)
        .await?;
        if claimed.is_none() {
            continue;
        }
        let attachments = match row.try_get::<Option<Value>, _>("attachments")? {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        };
        let delivery = json!({ "mode": if mode == "steer" { "steer" } else { "queue" }, "sentAt": iso(row.try_get("created_at")?) });
        let harness = (
            row.try_get::<Option<String>, _>("adapter")?.filter(|value| !value.is_empty()),
            row.try_get::<Option<String>, _>("model")?.filter(|value| !value.is_empty()),
            row.try_get::<Option<String>, _>("profile_id")?.filter(|value| !value.is_empty()),
        );
        let key: String = row.try_get("request_key")?;
        let text: String = row.try_get("text")?;
        let next = Enqueued { text: &text, attachments: &attachments, request_key: Some(&key), harness, delivery: Some(delivery), interrupt: false, actor_id: DECIDING_ACTOR };
        match enqueue(hub, surface, id, next).await {
            Ok(result) => {
                sqlx::query(
                    "update chat_pending_messages set status = 'delivered', turn_id = $2, delivered_at = now(), updated_at = now() where id = $1 and status = 'delivering'",
                )
                .bind(&pending_id)
                .bind(result["turnId"].as_str())
                .execute(db)
                .await?;
                hub.wake();
            }
            Err(err) => {
                if turn_store::active_turn(db, surface.as_str(), id).await?.is_some() {
                    sqlx::query("update chat_pending_messages set status = 'pending', updated_at = now() where id = $1 and status = 'delivering'").bind(&pending_id).execute(db).await?;
                } else {
                    sqlx::query("update chat_pending_messages set status = 'failed', error = $2, updated_at = now() where id = $1 and status = 'delivering'")
                        .bind(&pending_id)
                        .bind(autopilot_contracts::js::truncate(&err.to_string(), 2000))
                        .execute(db)
                        .await?;
                }
            }
        }
        changed(db, surface, id).await?;
        return Ok(());
    }
}

/// `turnEnded`: a completed turn hands the chat to the next message; a failed or stopped one only to a steer.
pub async fn turn_ended(hub: &WorkerHub, surface: ChatSurface, id: &str, status: &str) -> Result<()> {
    deliver_next(hub, surface, id, status != "completed").await
}

/// The refusal for a pending message that can no longer change (`notWaiting`).
async fn not_waiting(db: &PgPool, id: &str) -> Result<anyhow::Error> {
    let status: Option<String> = sqlx::query_scalar("select status from chat_pending_messages where id = $1").bind(id).fetch_optional(db).await?;
    Ok(match status.as_deref() {
        None => chat_error(StatusCode::NOT_FOUND, "Pending message not found"),
        Some("delivered" | "delivering") => chat_error(StatusCode::CONFLICT, "This message has already been delivered, so it can no longer be changed."),
        Some(_) => chat_error(StatusCode::CONFLICT, "This message was removed."),
    })
}

/// `updatePending` switching a message to steer: it stops the running turn and is delivered.
async fn update_pending(hub: &WorkerHub, input: &ChatPendingUpdate) -> Result<Value> {
    let db = hub.db();
    let surface = surface_of(input.r#ref.surface.as_str());
    let chat = &input.r#ref.id;
    exists(db, surface, chat).await?;
    let updated = sqlx::query(
        "update chat_pending_messages set text = coalesce($4, text), mode = coalesce($5, mode), updated_at = now()
          where id = $1 and surface = $2 and chat_id = $3 and status in ('pending','failed') returning *",
    )
    .bind(&input.id)
    .bind(surface.as_str())
    .bind(chat)
    .bind(&input.text)
    .bind(input.mode.map(ChatDeliveryMode::as_str))
    .fetch_optional(db)
    .await?;
    let Some(updated) = updated else { return Err(not_waiting(db, &input.id).await?) };
    if input.mode == Some(ChatDeliveryMode::Steer) {
        steer(hub, surface, chat).await?;
        deliver_next(hub, surface, chat, true).await?;
    }
    changed(db, surface, chat).await?;
    let current = sqlx::query("select * from chat_pending_messages where id = $1").bind(&input.id).fetch_optional(db).await?;
    Ok(json!({ "pending": pending_view(current.as_ref().unwrap_or(&updated))? }))
}

/// `deliverPending`: deliver held messages now; with `id`, retry that failed message first.
async fn deliver_pending(hub: &WorkerHub, surface: ChatSurface, chat: &str, id: Option<&str>) -> Result<Value> {
    let db = hub.db();
    exists(db, surface, chat).await?;
    if let Some(id) = id {
        let retried: Option<String> = sqlx::query_scalar(
            "update chat_pending_messages set status = 'pending', error = null, updated_at = now()
              where id = $1 and surface = $2 and chat_id = $3 and status in ('pending','failed') returning id",
        )
        .bind(id)
        .bind(surface.as_str())
        .bind(chat)
        .fetch_optional(db)
        .await?;
        if retried.is_none() {
            return Err(not_waiting(db, id).await?);
        }
    }
    deliver_next(hub, surface, chat, false).await?;
    changed(db, surface, chat).await?;
    let head = head(db, surface, chat).await?;
    Ok(json!({ "delivering": true, "waiting": waiting(db, surface, chat).await?, "head": head.as_ref().map(pending_view).transpose()? }))
}

/// At boot: deliver what waited behind turns that completed (`resumePending`).
pub async fn resume_pending(hub: &WorkerHub) -> Result<usize> {
    let db = hub.db();
    sqlx::query("update chat_pending_messages set status = 'pending', updated_at = now() where status = 'delivering' and surface = any($1::text[])")
        .bind(ENGINE_SURFACES)
        .execute(db)
        .await?;
    let chats: Vec<(String, String)> =
        sqlx::query_as("select distinct surface, chat_id from chat_pending_messages where status = 'pending' and surface = any($1::text[])").bind(ENGINE_SURFACES).fetch_all(db).await?;
    let mut resumed = 0;
    for (surface, id) in chats {
        let latest = turn_store::latest_turn(db, &surface, &id).await?;
        if latest.is_some_and(|turn| turn_store::text(&turn, "status").as_deref() != Some("completed")) {
            continue;
        }
        let _ = deliver_next(hub, surface_of(&surface), &id, false).await;
        resumed += 1;
    }
    Ok(resumed)
}

/* Request keys */

/// Reserve a request key: `None` when this call owns it, or the stored
/// result of the request that already used it (`claimRequest`).
async fn claim_request(db: &PgPool, surface: ChatSurface, id: &str, key: &str) -> Result<Option<Value>> {
    let deadline = Instant::now() + PENDING_WAIT;
    loop {
        let claimed: Option<String> =
            sqlx::query_scalar("insert into chat_requests (surface, chat_id, request_key) values ($1, $2, $3) on conflict do nothing returning request_key")
                .bind(surface.as_str())
                .bind(id)
                .bind(key)
                .fetch_optional(db)
                .await?;
        if claimed.is_some() {
            return Ok(None);
        }
        let row = sqlx::query(
            "select status, result, (extract(epoch from now() - created_at) * 1000)::float8 as age_ms from chat_requests
              where surface = $1 and chat_id = $2 and request_key = $3",
        )
        .bind(surface.as_str())
        .bind(id)
        .bind(key)
        .fetch_optional(db)
        .await?;
        let Some(row) = row else { continue };
        if row.try_get::<String, _>("status")? == "done" {
            return Ok(Some(row.try_get::<Option<Value>, _>("result")?.unwrap_or_else(|| json!({}))));
        }
        if row.try_get::<f64, _>("age_ms")? > PENDING_STALE_MS {
            sqlx::query("delete from chat_requests where surface = $1 and chat_id = $2 and request_key = $3 and status = 'pending'")
                .bind(surface.as_str())
                .bind(id)
                .bind(key)
                .execute(db)
                .await?;
            continue;
        }
        if Instant::now() > deadline {
            return Err(chat_error(StatusCode::CONFLICT, "This message is still being sent. Try again in a moment."));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn finish_request(db: &PgPool, surface: ChatSurface, id: &str, key: &str, result: &Value) -> Result<()> {
    sqlx::query("update chat_requests set status = 'done', result = $4::jsonb where surface = $1 and chat_id = $2 and request_key = $3")
        .bind(surface.as_str())
        .bind(id)
        .bind(key)
        .bind(result)
        .execute(db)
        .await?;
    Ok(())
}

/* Decisions */

/// A command's result as a chat result; a refusal becomes the chat's error (`unwrap`).
fn unwrap_command(result: Value) -> Result<Value> {
    if result["ok"] != Value::Bool(true) {
        return Err(chat_error(StatusCode::BAD_REQUEST, &js::to_string(result.get("error")).unwrap_or_else(|| "The command failed".into())));
    }
    Ok(result.get("result").filter(|result| !result.is_null()).cloned().unwrap_or_else(|| json!({})))
}

/// Approve or deny an approval card that belongs to this chat (`decideApproval`).
async fn decide_approval(reach: &Reach<'_>, input: &ChatDecide, owner: &str) -> Result<Value> {
    let column = if owner == "conversation" { "scope->'chat'->>'id'" } else { owner };
    let found: Option<Option<String>> =
        sqlx::query_scalar(&format!("select {column} as owner from approvals where id = $1")).bind(&input.target_id).fetch_optional(reach.db).await?;
    let place = match owner {
        "review_id" => "design",
        "workstream_id" => "workstream",
        _ => "conversation",
    };
    if found.flatten().as_deref() != Some(input.r#ref.id.as_str()) {
        return Err(chat_error(StatusCode::NOT_FOUND, &format!("Approval not found in this {place}")));
    }
    if input.decision != "approved" && input.decision != "denied" {
        return Err(chat_error(StatusCode::BAD_REQUEST, "An approval is approved or denied."));
    }
    let mut payload = Map::new();
    payload.insert("approvalId".into(), json!(input.target_id));
    payload.insert("decision".into(), json!(input.decision));
    if let Some(note) = &input.note {
        payload.insert("note".into(), json!(note));
    }
    unwrap_command(board_start::execute_command(reach, "approval.resolve", Value::Object(payload), DECIDING_ACTOR).await?)
}

const DECIDING_ACTOR: &str = "local-user";

async fn decide_design(reach: &Reach<'_>, input: &ChatDecide, widget: &str) -> Result<Value> {
    let review = &input.r#ref.id;
    match widget {
        "approval" => decide_approval(reach, input, "review_id").await,
        "design.gate" => {
            let stage: Option<String> =
                sqlx::query_scalar("select stage from design_versions where id = $1 and review_id = $2").bind(&input.target_id).bind(review).fetch_optional(reach.db).await?;
            let Some(stage) = stage else { return Err(chat_error(StatusCode::NOT_FOUND, "Design version not found in this review")) };
            let gate = autopilot_contracts::design_review::design_gates()
                .iter()
                .find(|gate| serde_json::to_value(gate.stage).ok().and_then(|value| value.as_str().map(str::to_string)).as_deref() == Some(stage.as_str()))
                .map(|gate| gate.id);
            let Some(gate) = gate else { return Err(chat_error(StatusCode::BAD_REQUEST, "This design stage has no gate.")) };
            if input.decision != "approved" && input.decision != "rejected" {
                return Err(chat_error(StatusCode::BAD_REQUEST, "A design gate is approved or rejected."));
            }
            let mut payload = Map::new();
            payload.insert("reviewId".into(), json!(review));
            payload.insert("gate".into(), json!(gate));
            payload.insert("decision".into(), json!(input.decision));
            payload.insert("versionId".into(), json!(input.target_id));
            if let Some(direction) = input.ids.as_ref().and_then(|ids| ids.first()).filter(|id| !id.is_empty()) {
                payload.insert("directionId".into(), json!(direction));
            }
            payload.insert("note".into(), json!(input.note.clone().unwrap_or_default()));
            unwrap_command(board_start::execute_command(reach, "design.gate.decide", Value::Object(payload), DECIDING_ACTOR).await?)
        }
        "design.options" => {
            if input.decision != "pick" {
                return Err(chat_error(StatusCode::BAD_REQUEST, "A design option is picked."));
            }
            let payload = json!({ "reviewId": review, "optionId": input.target_id, "note": input.note.clone().unwrap_or_default() });
            unwrap_command(board_start::execute_command(reach, "design.design.pick", payload, DECIDING_ACTOR).await?)
        }
        other => Err(chat_error(StatusCode::BAD_REQUEST, &format!("A design chat has no {other} decisions."))),
    }
}

async fn decide_planning(p: &Planning<'_>, input: &ChatDecide, surface: ChatSurface, widget: &str) -> Result<Value> {
    if widget == "approval" {
        return decide_approval(&p.reach, input, "conversation").await;
    }
    let apply = input.decision == "apply" || input.decision == "approve";
    if !apply && input.decision != "dismiss" && input.decision != "reject" {
        return Err(chat_error(StatusCode::BAD_REQUEST, "A PM decision is apply or dismiss."));
    }
    let chat = &input.r#ref.id;
    match widget {
        "planning.action" => {
            let found: Option<String> =
                sqlx::query_scalar("select id from planning_actions where id = $1 and conversation_id = $2").bind(&input.target_id).bind(chat).fetch_optional(p.db()).await?;
            if found.is_none() {
                return Err(chat_error(StatusCode::NOT_FOUND, "Action not found in this conversation"));
            }
            if apply {
                planning_actions::apply_action(p, &input.target_id).await
            } else {
                planning_actions::dismiss(p, &input.target_id).await
            }
        }
        "planning.refinement" => {
            let found: Option<String> = sqlx::query_scalar("select id from note_refinement_sessions where id = $1 and conversation_id = $2")
                .bind(&input.target_id)
                .bind(chat)
                .fetch_optional(p.db())
                .await?;
            if found.is_none() {
                return Err(chat_error(StatusCode::NOT_FOUND, "Refinement session not found in this conversation"));
            }
            planning_refinement::decide_refinement(p, chat, &input.target_id, apply, input.ids.as_deref()).await
        }
        other => Err(chat_error(StatusCode::BAD_REQUEST, &format!("A {} chat has no {other} decisions.", surface.as_str()))),
    }
}

/// `ChatEngine.decide`: a decision widget of any chat, with both switches at `rust`.
async fn decide(hub: &WorkerHub, input: &ChatDecide) -> Result<Value> {
    let db = hub.db();
    let surface = surface_of(input.r#ref.surface.as_str());
    let chat = &input.r#ref.id;
    exists(db, surface, chat).await?;
    let widget = serde_json::to_value(input.widget)?.as_str().unwrap_or_default().to_string();
    let offered = chat_spec(surface).widgets.iter().any(|kind| serde_json::to_value(kind).ok().and_then(|kind| kind.as_str().map(str::to_string)).as_deref() == Some(widget.as_str()));
    if !offered {
        return Err(chat_error(StatusCode::BAD_REQUEST, &format!("A {} chat has no {widget} decisions.", surface.as_str())));
    }
    let p = Planning::new(hub)?;
    let result = match surface {
        ChatSurface::Workstream if widget == "approval" => decide_approval(&p.reach, input, "workstream_id").await?,
        ChatSurface::Workstream => return Err(chat_error(StatusCode::BAD_REQUEST, &format!("A workstream has no {widget} decisions."))),
        ChatSurface::Design => decide_design(&p.reach, input, &widget).await?,
        ChatSurface::Supervisor => return Err(chat_error(StatusCode::BAD_REQUEST, "Use the originating project's existing approval controls.")),
        _ => decide_planning(&p, input, surface, &widget).await?,
    };
    changed(db, surface, chat).await?;
    hub.wake();
    Ok(result)
}
