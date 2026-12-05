//! The planning reads: port of `PlanningService.detail`, `chatEntries` and
//! the `reconcileDelegations` they run first (`apps/api/src/domain/planning.ts`).
//!
//! With both switches at `rust` the rest of the planning service runs here
//! too (`planning_turns`, `planning_tools`, `planning_actions`,
//! `planning_refinement`); otherwise the TypeScript `PlanningService` does
//! (`docs/server.md`, "The chat engine").

use std::collections::{HashMap, HashSet};

use autopilot_contracts::chat::{chat_entries_from_events, ChatSurface, CHAT_AGENT_STREAM_TYPES, PlanningProjection, PlanningProjectionContext, INTENT_ACTIVITY_TYPES};
use autopilot_contracts::planning::{
    NoteRefinementSession, PlanningAction, PlanningActionInput, PlanningActionStatus, PlanningActor, PlanningActorKind, PlanningBreakout,
    PlanningBreakoutStatus, PlanningConversationKind,
};
use autopilot_contracts::workstream_presentation::ACTIVE_WORKSTREAM_STATUSES;
use autopilot_contracts::{js, parse_opt};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt, stored_json, stored_object};
use crate::domain::chat::planning_surface;
use crate::domain::note_refinement::list_refinement_sessions;
use crate::domain::task_worker::planning_settings_from;
use crate::domain::{agent_threads, store};

pub(crate) const SUPERSEDED_BY_NEWER: &str = "Replaced by a newer worker-start proposal for this ticket.";
pub(crate) const ALREADY_STARTED: &str = "This ticket already has an active worker, so this proposal can no longer start one.";
pub(crate) const STALE_PROPOSAL: &str = "This task changed after the proposal. Ask the PM to refresh its plan before applying it.";

/// The agent stream the PM workspace's history never shows (`PLANNING_STREAM_ONLY_TYPES`).
fn planning_stream_only_types() -> Vec<&'static str> {
    CHAT_AGENT_STREAM_TYPES.iter().copied().filter(|kind| *kind != "agent.message").collect()
}

/// The detail's events: at most this many, and at most this many bytes of payload (as UTF-16).
const DETAIL_EVENTS: usize = 100;
const DETAIL_EVENT_BYTES: usize = 1_000_000;

pub(crate) fn active_workstream_sql() -> String {
    ACTIVE_WORKSTREAM_STATUSES.iter().map(|status| format!("'{status}'")).collect::<Vec<_>>().join(",")
}

/// `conversationKind`: an unknown kind reads as the PM's.
pub fn conversation_kind(kind: Option<&str>) -> PlanningConversationKind {
    match kind {
        Some("mcp") => PlanningConversationKind::Mcp,
        Some("breakout") => PlanningConversationKind::Breakout,
        Some("canvas") => PlanningConversationKind::Canvas,
        Some("agent") => PlanningConversationKind::Agent,
        _ => PlanningConversationKind::Pm,
    }
}

/// A planning conversation's row.
pub struct Conversation {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub kind: Option<String>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

pub async fn conversation(db: &PgPool, id: &str) -> sqlx::Result<Option<Conversation>> {
    sqlx::query("select id, project_id, title, kind, updated_at from planning_conversations where id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .map(|row| {
            Ok(Conversation {
                id: row.try_get("id")?,
                project_id: row.try_get("project_id")?,
                title: row.try_get("title")?,
                kind: row.try_get("kind")?,
                updated_at: row.try_get("updated_at")?,
            })
        })
        .transpose()
}

/* Reconciling delegations */

/// Mark a pending proposal as no longer live (`supersedeAction`). The row and
/// its `action.proposed` event stay; the update is guarded by
/// `status='pending'`, so two readers reconciling the same proposal record
/// one event. Each step commits on its own, as the TypeScript service's did.
pub(crate) async fn supersede_action(db: &PgPool, id: &str, reason: &str, superseded_by: Option<&str>) -> anyhow::Result<bool> {
    let result = json!({ "ok": false, "error": reason, "supersededBy": superseded_by });
    let Some(action) = sqlx::query(
        "update planning_actions set status='superseded', result=$2::jsonb where id=$1 and status='pending'
          returning conversation_id, turn_id, action, reason",
    )
    .bind(id)
    .bind(&result)
    .fetch_optional(db)
    .await?
    else {
        return Ok(false);
    };
    let conversation_id: String = action.try_get("conversation_id")?;
    let Some(c) = conversation(db, &conversation_id).await? else { anyhow::bail!("Conversation not found") };
    let mut payload = Map::new();
    payload.insert("actionId".into(), json!(id));
    payload.insert("action".into(), Value::Object(stored_object(action.try_get("action")?)));
    payload.insert("reason".into(), json!(action.try_get::<Option<String>, _>("reason")?));
    payload.insert("supersededBy".into(), json!(superseded_by));
    payload.insert("message".into(), json!(reason));
    let turn_id: Option<String> = action.try_get("turn_id")?;
    let mut tx = db.begin().await?;
    store::append_chat(&mut tx, planning_surface(c.kind.as_deref()), &c.id, turn_id.as_deref(), "action.superseded", &payload, "local-user").await?;
    tx.commit().await?;
    sqlx::query("update planning_conversations set updated_at=now() where id=$1").bind(&c.id).execute(db).await?;
    let mut conn = db.acquire().await?;
    crate::stream::publish_planning(&mut conn, &c.project_id, &c.id).await?;
    Ok(true)
}

/// Proposals whose task moved after they were made (`supersedeStaleDelegates`).
async fn supersede_stale_delegates(db: &PgPool, project_id: &str) -> anyhow::Result<()> {
    let ids: Vec<String> = sqlx::query_scalar(
        "select a.id from planning_actions a join planning_conversations c on c.id=a.conversation_id
           join project_tasks t on t.id=a.action->>'taskId'
          where a.status='pending' and a.action->>'kind'='delegate'
            and a.expected_updated_at is not null and a.expected_updated_at <> t.updated_at and c.project_id=$1",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    for id in ids {
        supersede_action(db, &id, STALE_PROPOSAL, None).await?;
    }
    Ok(())
}

/// Resolve worker-start proposals that are no longer live before they are
/// read (`reconcileDelegations`): a ticket that already has an active worker
/// makes all of its proposals dead, and of the rest only the newest per
/// ticket stays. Their audit trail stays.
pub async fn reconcile_delegations(db: &PgPool, project_id: &str) -> anyhow::Result<()> {
    supersede_stale_delegates(db, project_id).await?;
    let pending = sqlx::query(
        "select a.id, a.action, c.project_id from planning_actions a join planning_conversations c on c.id=a.conversation_id
          where a.status='pending' and a.action->>'kind'='delegate' and c.project_id=$1
          order by a.action->>'taskId', a.created_at desc, a.id desc",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    if pending.is_empty() {
        return Ok(());
    }
    let mut active: HashMap<String, HashSet<String>> = HashMap::new();
    for row in &pending {
        let project: String = row.try_get("project_id")?;
        if active.contains_key(&project) {
            continue;
        }
        let tasks: Vec<String> = sqlx::query_scalar(&format!(
            "select distinct project_task_id from workstreams
              where project_id=$1 and archived=false and project_task_id is not null and status in ({})",
            active_workstream_sql()
        ))
        .bind(&project)
        .fetch_all(db)
        .await?;
        active.insert(project, tasks.into_iter().collect());
    }
    let mut live_by_task: HashMap<String, String> = HashMap::new();
    for row in &pending {
        let id: String = row.try_get("id")?;
        let project: String = row.try_get("project_id")?;
        let task = js::to_string(stored_object(row.try_get("action")?).get("taskId")).unwrap_or_default();
        if task.is_empty() {
            continue;
        }
        if active.get(&project).is_some_and(|tasks| tasks.contains(&task)) {
            supersede_action(db, &id, ALREADY_STARTED, None).await?;
            continue;
        }
        match live_by_task.get(&task) {
            Some(live) => {
                supersede_action(db, &id, SUPERSEDED_BY_NEWER, Some(live)).await?;
            }
            None => {
                live_by_task.insert(task, id);
            }
        }
    }
    Ok(())
}

/* The detail's cards */

/// A stored action as the read model carries it. An action the contract no
/// longer reads is left out rather than failing the whole page.
fn action_view(row: &PgRow, conversation_id: &str) -> anyhow::Result<Option<PlanningAction>> {
    let id: String = row.try_get("id")?;
    let stored = stored_json(&row.try_get::<Value, _>("action")?);
    let Some(action) = parse_opt::<PlanningActionInput>(&stored).or_else(|| serde_json::from_value(stored.clone()).ok()) else {
        eprintln!("[server] planning action {id} does not read as an action; left out of the page");
        return Ok(None);
    };
    let status: String = row.try_get("status")?;
    let actor = match row.try_get::<Option<String>, _>("actor_id")? {
        Some(actor_id) => Some(PlanningActor {
            kind: if row.try_get::<Option<String>, _>("actor_kind")?.as_deref() == Some("mcp") { PlanningActorKind::Mcp } else { PlanningActorKind::System },
            name: row.try_get::<Option<String>, _>("actor_name")?.unwrap_or_else(|| actor_id.clone()),
            id: actor_id,
        }),
        None => None,
    };
    let result: Option<Value> = row.try_get("result")?;
    Ok(Some(PlanningAction {
        id,
        conversation_id: conversation_id.to_string(),
        action,
        reason: row.try_get::<Option<String>, _>("reason")?.unwrap_or_default(),
        status: crate::domain::project_notes::known(Some(&status)).unwrap_or(PlanningActionStatus::Pending),
        result: result.map(|value| stored_object(Some(value))),
        created_at: iso(row.try_get("created_at")?),
        actor: Some(actor),
    }))
}

async fn actions(db: &PgPool, conversation_id: &str) -> anyhow::Result<Vec<PlanningAction>> {
    let rows = sqlx::query("select * from planning_actions where conversation_id=$1 order by (status='pending') desc, created_at desc, id limit 300")
        .bind(conversation_id)
        .fetch_all(db)
        .await?;
    let mut views = Vec::with_capacity(rows.len());
    for row in &rows {
        if let Some(view) = action_view(row, conversation_id)? {
            views.push(view);
        }
    }
    Ok(views)
}

fn breakout_view(row: &PgRow) -> anyhow::Result<PlanningBreakout> {
    let strings = |column: &str| -> anyhow::Result<Vec<String>> {
        Ok(match stored_json(&row.try_get::<Value, _>(column)?) {
            Value::Array(items) => items.iter().map(|item| js::to_string(Some(item)).unwrap_or_else(|| "null".into())).collect(),
            _ => Vec::new(),
        })
    };
    let status: String = row.try_get("status")?;
    Ok(PlanningBreakout {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        parent_conversation_id: row.try_get("parent_conversation_id")?,
        parent_conversation_title: row.try_get::<Option<String>, _>("parent_title")?.unwrap_or_default(),
        conversation_id: row.try_get("conversation_id")?,
        title: row.try_get("title")?,
        problem: row.try_get("problem")?,
        status: if status == "returned" {
            PlanningBreakoutStatus::Returned
        } else if row.try_get::<Option<bool>, _>("refinement_closed")? == Some(true) {
            PlanningBreakoutStatus::Closed
        } else {
            PlanningBreakoutStatus::Open
        },
        summary: row.try_get("summary")?,
        note_ids: strings("note_ids")?,
        action_ids: strings("action_ids")?,
        created_at: iso(row.try_get("created_at")?),
        updated_at: iso(row.try_get("updated_at")?),
        returned_at: iso_opt(row.try_get("returned_at")?),
    })
}

/// The breakout a conversation is, if it is one (`breakoutForConversation`).
pub async fn breakout_for_conversation(db: &PgPool, conversation_id: &str) -> anyhow::Result<Option<PlanningBreakout>> {
    Ok(breakouts(db, "conversation_id", conversation_id).await?.into_iter().next())
}

/// The breakouts whose `column` is `value`, newest activity first.
pub(crate) async fn breakouts(db: &PgPool, column: &'static str, value: &str) -> anyhow::Result<Vec<PlanningBreakout>> {
    sqlx::query(&format!(
        "select b.*, p.title as parent_title,
                exists(select 1 from note_refinement_sessions s where s.conversation_id=b.conversation_id)
                and not exists(select 1 from note_refinement_sessions s where s.conversation_id=b.conversation_id and s.status='open')
                  as refinement_closed
           from planning_breakouts b join planning_conversations p on p.id=b.parent_conversation_id
          where b.{column}=$1
          order by b.updated_at desc, b.id"
    ))
    .bind(value)
    .fetch_all(db)
    .await?
    .iter()
    .map(breakout_view)
    .collect()
}

/// What a page shows beside the transcript: the cards `detail` and the chat both read.
struct Cards {
    actions: Vec<PlanningAction>,
    refinements: Vec<NoteRefinementSession>,
    turn: Option<Value>,
    breakout: Option<PlanningBreakout>,
    breakouts: Vec<PlanningBreakout>,
}

async fn cards(db: &PgPool, c: &Conversation) -> anyhow::Result<Cards> {
    let actions = actions(db, &c.id).await?;
    let refinements = list_refinement_sessions(db, &c.project_id, &c.id).await?;
    let turn = sqlx::query("select id, status, adapter, model, error from chat_turns where conversation_id=$1 order by created_at desc, id desc limit 1")
        .bind(&c.id)
        .fetch_optional(db)
        .await?
        .map(|row| -> sqlx::Result<Value> {
            Ok(json!({
                "id": row.try_get::<String, _>("id")?,
                "status": row.try_get::<Option<String>, _>("status")?,
                "adapter": row.try_get::<Option<String>, _>("adapter")?,
                "model": row.try_get::<Option<String>, _>("model")?,
                "error": row.try_get::<Option<String>, _>("error")?,
            }))
        })
        .transpose()?;
    // A PM thread renders its breakouts from the link rows, so they survive
    // pagination; a breakout renders its own parent link the same way.
    let kind = conversation_kind(c.kind.as_deref());
    let breakout = match kind {
        PlanningConversationKind::Breakout => breakouts(db, "conversation_id", &c.id).await?.into_iter().next(),
        _ => None,
    };
    let breakouts = match kind {
        PlanningConversationKind::Pm => breakouts(db, "parent_conversation_id", &c.id).await?,
        _ => Vec::new(),
    };
    Ok(Cards { actions, refinements, turn, breakout, breakouts })
}

/* Reads */

pub(crate) async fn plan(db: &PgPool, project_id: &str) -> sqlx::Result<Value> {
    let row = sqlx::query("select body, revision, updated_at from planning_plans where project_id=$1").bind(project_id).fetch_optional(db).await?;
    let Some(row) = row else { return Ok(Value::Null) };
    Ok(json!({
        "body": row.try_get::<String, _>("body")?,
        "revision": row.try_get::<i32, _>("revision")?,
        "updatedAt": iso(row.try_get("updated_at")?),
    }))
}

/// The transcript as the PM workspace reads it: no raw agent stream, and one
/// `agent.message` per turn (the latest).
async fn transcript(db: &PgPool, surface: ChatSurface, id: &str, before: Option<i64>, limit: i64) -> sqlx::Result<Vec<PgRow>> {
    sqlx::query(
        "select e.seq, e.turn_id, e.type, e.payload, e.actor_id, e.created_at from events e
          where e.chat_surface=$1 and e.chat_id=$2 and ($3::bigint is null or e.seq<$3)
            and e.type <> all($4::text[])
            and (e.type <> 'agent.message' or e.turn_id is null or not exists (
              select 1 from events x where x.chat_surface=e.chat_surface and x.chat_id=e.chat_id
                 and x.seq>e.seq and x.turn_id=e.turn_id and x.type='agent.message'))
          order by e.seq desc limit $5",
    )
    .bind(surface.as_str())
    .bind(id)
    .bind(before)
    .bind(planning_stream_only_types())
    .bind(limit)
    .fetch_all(db)
    .await
}

/// A planning conversation's whole read model (`PlanningService.detail`):
/// it reconciles the project's delegations first. `None` when the
/// conversation does not exist.
pub async fn detail(db: &PgPool, id: &str, before: Option<i64>) -> anyhow::Result<Option<Value>> {
    let Some(c) = conversation(db, id).await? else { return Ok(None) };
    reconcile_delegations(db, &c.project_id).await?;
    let page = transcript(db, planning_surface(c.kind.as_deref()), id, before, DETAIL_EVENTS as i64 + 1).await?;
    let mut events = Vec::new();
    let mut bytes = 0;
    for row in page.iter().take(DETAIL_EVENTS) {
        let payload = stored_object(row.try_get("payload")?);
        let size = js::length(&serde_json::to_string(&payload)?) * 2;
        if bytes + size > DETAIL_EVENT_BYTES && !events.is_empty() {
            break;
        }
        bytes += size;
        events.insert(0, json!({
            "seq": row.try_get::<i64, _>("seq")?,
            "turnId": row.try_get::<Option<String>, _>("turn_id")?,
            "type": row.try_get::<String, _>("type")?,
            "payload": payload,
            "createdAt": iso(row.try_get("created_at")?),
        }));
    }
    let has_more_events = page.len() > events.len();
    let cards = cards(db, &c).await?;
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id=$1").bind(&c.project_id).fetch_optional(db).await?;
    let Some(configuration) = configuration else { anyhow::bail!("Project not found") };
    Ok(Some(json!({
        "plan": plan(db, &c.project_id).await?,
        "hasMoreEvents": has_more_events,
        "conversation": {
            "id": id,
            "projectId": c.project_id,
            "title": c.title,
            "updatedAt": iso(c.updated_at),
            "kind": conversation_kind(c.kind.as_deref()),
        },
        "events": events,
        "actions": cards.actions,
        "refinements": cards.refinements,
        "turn": cards.turn,
        "settings": planning_settings_from(&configuration),
        "breakout": cards.breakout,
        "breakouts": cards.breakouts,
    })))
}

/// A planning, breakout or canvas chat page as entries (`chatEntries`): the
/// full stored stream, with the cards `detail` reads, so both views agree on
/// what is live. The page is read before the delegations are reconciled, as
/// the TypeScript service's concurrent reads did, so what this read
/// supersedes shows in the cards now and in the transcript from the next read.
pub async fn chat_entries(db: &PgPool, surface: ChatSurface, c: &Conversation, before: Option<i64>, limit: i64) -> anyhow::Result<(Value, bool)> {
    let (rows, has_older) = store::read_chat(db, surface, &c.id, before, limit, INTENT_ACTIVITY_TYPES).await?;
    reconcile_delegations(db, &c.project_id).await?;
    let cards = cards(db, c).await?;
    let live = before.is_none() && cards.turn.as_ref().is_some_and(|turn| turn["status"] == "running");
    let projection = PlanningProjection {
        context: PlanningProjectionContext {
            actions: cards.actions,
            refinements: cards.refinements,
            breakout: cards.breakout,
            breakouts: cards.breakouts,
            latest_page: before.is_none(),
        },
    };
    let entries = chat_entries_from_events(&projection, &rows, live);
    Ok((serde_json::to_value(agent_threads::with_threads(db, entries).await?)?, has_older))
}
