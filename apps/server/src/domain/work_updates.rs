//! What a project's PM is told about work while it goes on: by the agent that does it, by the user, or from a breakout.
//! An update ends nothing. Like a report it wakes the chat that hears it, and a completed turn of that chat handles it.

use std::collections::HashMap;

use anyhow::Result;
use autopilot_contracts::delegations::{UpdateAuthor, WorkUpdate, WorkUpdateSent};
use autopilot_contracts::js;
use autopilot_contracts::pending::ChatPointer;
use autopilot_contracts::planning::BreakoutUpdate;
use autopilot_contracts::pm_reports::{pm_report_for_event, PmReportSource, PmReportSubject, WORK_UPDATE};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::{iso, stored_json};
use crate::domain::agent_threads::ensure_pm_conversation;
use crate::domain::agent_tools::{tool_run, Refusal, ToolAnswer};
use crate::domain::chat::planning_surface;
use crate::domain::delegations::{listening_chat, post, HANDED_OVER_BY};
use crate::domain::ids::new_id;
use crate::domain::node_turns::{NodeTurn, NO_WORKSTREAM};
use crate::domain::projector::lock_workstream;

/// Everything of one sender: a run, a workstream's user or a breakout. Keys and repeats count within it.
#[derive(Clone, Copy)]
pub struct Sender<'a> {
    pub scope: &'a str,
    pub author: UpdateAuthor,
}

pub struct NewUpdate<'a> {
    pub sender: Sender<'a>,
    pub request_key: Option<&'a str>,
    pub project_id: &'a str,
    pub text: &'a str,
    pub delegation_id: Option<&'a str>,
    pub workstream_id: Option<&'a str>,
    pub run_id: Option<&'a str>,
    pub breakout: Option<OfBreakout<'a>>,
    /// The chat that hears it, and whether a turn starts there for it.
    pub chat: &'a ChatPointer,
    pub wakes: bool,
}

pub struct OfBreakout<'a> {
    pub id: &'a str,
    pub note_ids: &'a [String],
    pub action_ids: &'a [String],
    /// The breakout returned with this.
    pub closing: bool,
}

/// The update this repeats: the one with its key, or without a key the sender's last when that says the same. The
/// caller holds a lock that keeps the sender's updates one after another.
async fn repeated(tx: &mut PgConnection, sender: Sender<'_>, request_key: Option<&str>, text: &str) -> sqlx::Result<Option<WorkUpdateSent>> {
    let found = sqlx::query(
        "select id, chat_surface, chat_id from agent_updates u
          where scope = $1 and author = $2 and case when $3::text is null
                then summary = $4 and not exists (select 1 from agent_updates later where later.scope = $1 and later.author = $2 and later.seq > u.seq)
                else request_key = $3 end",
    )
    .bind(sender.scope)
    .bind(sender.author.as_str())
    .bind(request_key)
    .bind(text)
    .fetch_optional(tx)
    .await?;
    found
        .map(|row| {
            Ok(WorkUpdateSent {
                update_id: row.try_get("id")?,
                duplicate: true,
                chat: ChatPointer { surface: row.try_get("chat_surface")?, id: row.try_get("chat_id")? },
            })
        })
        .transpose()
}

/// Stores the update, unless it repeats one. What a breakout closes with is always news.
pub async fn record(tx: &mut PgConnection, new: &NewUpdate<'_>) -> Result<WorkUpdateSent> {
    let breakout = new.breakout.as_ref();
    let closing = breakout.is_some_and(|breakout| breakout.closing);
    if !closing {
        if let Some(before) = repeated(tx, new.sender, new.request_key, new.text).await? {
            return Ok(before);
        }
    }
    let id = new_id("upd");
    sqlx::query(
        "insert into agent_updates (id, scope, request_key, project_id, author, summary, delegation_id, workstream_id, run_id, breakout_id, note_ids, action_ids, closing, chat_surface, chat_id, handled_at)
         values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15, case when $16 then null else now() end)",
    )
    .bind(&id)
    .bind(new.sender.scope)
    .bind(new.request_key)
    .bind(new.project_id)
    .bind(new.sender.author.as_str())
    .bind(new.text)
    .bind(new.delegation_id)
    .bind(new.workstream_id)
    .bind(new.run_id)
    .bind(breakout.map(|breakout| breakout.id))
    .bind(json!(breakout.map_or(&[][..], |breakout| breakout.note_ids)))
    .bind(json!(breakout.map_or(&[][..], |breakout| breakout.action_ids)))
    .bind(closing)
    .bind(&new.chat.surface)
    .bind(&new.chat.id)
    .bind(new.wakes)
    .execute(tx)
    .await?;
    Ok(WorkUpdateSent { update_id: id, duplicate: false, chat: ChatPointer { surface: new.chat.surface.clone(), id: new.chat.id.clone() } })
}

/// Tells the PM behind a workstream how its work is going. Work nobody's chat delegated is heard by the project's PM.
async fn send(db: &PgPool, workstream_id: &str, run_id: Option<&str>, sender: Sender<'_>, text: &str, request_key: Option<&str>) -> Result<Option<WorkUpdateSent>> {
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, workstream_id).await?;
    let found = sqlx::query(&format!(
        "select w.project_id, w.title, w.project_task_id, d.id as delegation_id, d.ticket_id, d.asker_chat_id,
                coalesce($2, (select r.id from runs r where r.workstream_id = w.id order by r.created_at desc limit 1)) as run_id
           from workstreams w left {HANDED_OVER_BY} where w.id = $1"
    ))
    .bind(workstream_id)
    .bind(run_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(work) = found else { return Ok(None) };
    let optional = |name: &str| work.try_get::<Option<String>, _>(name);
    let project_id: String = work.try_get("project_id")?;
    let (chat, kind) = match optional("asker_chat_id")? {
        Some(chat) => listening_chat(&mut tx, &project_id, chat).await?,
        None => (ensure_pm_conversation(&mut tx, &project_id).await?, Some("pm".into())),
    };
    let surface = planning_surface(kind.as_deref());
    let (run_id, delegation_id) = (optional("run_id")?, optional("delegation_id")?);
    let sent = record(
        &mut tx,
        &NewUpdate {
            sender,
            request_key,
            project_id: &project_id,
            text,
            delegation_id: delegation_id.as_deref(),
            workstream_id: Some(workstream_id),
            run_id: run_id.as_deref(),
            breakout: None,
            chat: &ChatPointer { surface: surface.as_str().into(), id: chat.clone() },
            wakes: kind.as_deref() != Some("mcp"),
        },
    )
    .await?;
    if !sent.duplicate {
        let payload = json!({ "updateId": sent.update_id, "runId": run_id, "text": text });
        let source = PmReportSource { seq: 0.0, kind: WORK_UPDATE.into(), payload: payload.as_object().cloned().unwrap_or_default(), created_at: iso(chrono::Utc::now()) };
        let subject = PmReportSubject {
            workstream_id: workstream_id.to_string(),
            workstream_title: work.try_get("title")?,
            project_task_id: optional("ticket_id")?.or(optional("project_task_id")?),
            ..PmReportSubject::default()
        };
        if let Some(said) = pm_report_for_event(&source, &subject) {
            post(&mut tx, &project_id, &chat, surface, &said).await?;
        }
    }
    tx.commit().await?;
    Ok(Some(sent))
}

/// An update from the agent whose run holds the token.
pub async fn from_run(db: &PgPool, token: &str, text: &str, request_key: Option<&str>) -> Result<ToolAnswer> {
    let run = match tool_run(db, token, "The run has already finished; how it ended is reported by itself", None).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let sender = Sender { scope: &run.run_id, author: UpdateAuthor::Agent };
    let sent = send(db, &run.workstream_id, Some(&run.run_id), sender, text, request_key).await?;
    Ok(Ok(serde_json::to_value(sent)?))
}

/// An update from a review or discovery turn, about the work it judges.
pub async fn from_turn(db: &PgPool, turn: &NodeTurn, text: &str, request_key: Option<&str>) -> Result<ToolAnswer> {
    let Some(step) = &turn.step_workstream_id else { return Ok(Err(Refusal::new(NO_WORKSTREAM))) };
    let sender = Sender { scope: &turn.id, author: UpdateAuthor::Agent };
    let sent = send(db, step, Some(&turn.id), sender, text, request_key).await?;
    Ok(Ok(serde_json::to_value(sent)?))
}

/// An update the user sends about a workstream.
pub async fn from_user(db: &PgPool, workstream_id: &str, text: &str, request_key: Option<&str>) -> Result<Result<Value, String>> {
    let sender = Sender { scope: workstream_id, author: UpdateAuthor::User };
    Ok(match send(db, workstream_id, None, sender, text, request_key).await? {
        Some(sent) => Ok(serde_json::to_value(sent)?),
        None => Err("Unknown workstream".into()),
    })
}

fn strings(row: &PgRow, column: &str) -> sqlx::Result<Vec<String>> {
    Ok(serde_json::from_value(stored_json(&row.try_get::<Value, _>(column)?)).unwrap_or_default())
}

fn author(row: &PgRow) -> sqlx::Result<UpdateAuthor> {
    Ok(UpdateAuthor::from_wire(&row.try_get::<String, _>("author")?).unwrap_or(UpdateAuthor::Agent))
}

/// The updates about each of these delegations, newest first.
pub async fn of_delegations(db: &PgPool, ids: &[String]) -> Result<HashMap<String, Vec<WorkUpdate>>> {
    let rows = sqlx::query("select * from agent_updates where delegation_id = any($1) order by seq desc").bind(ids).fetch_all(db).await?;
    let mut updates: HashMap<String, Vec<WorkUpdate>> = HashMap::new();
    for row in &rows {
        updates.entry(row.try_get("delegation_id")?).or_default().push(WorkUpdate {
            id: row.try_get("id")?,
            author: author(row)?,
            text: row.try_get("summary")?,
            run_id: row.try_get("run_id")?,
            sent_at: iso(row.try_get("created_at")?),
        });
    }
    Ok(updates)
}

/// The updates each of these breakouts sent before it returned, newest first.
pub async fn of_breakouts(db: &PgPool, ids: &[String]) -> Result<HashMap<String, Vec<BreakoutUpdate>>> {
    let rows = sqlx::query("select * from agent_updates where breakout_id = any($1) and not closing order by seq desc").bind(ids).fetch_all(db).await?;
    let mut updates: HashMap<String, Vec<BreakoutUpdate>> = HashMap::new();
    for row in &rows {
        updates.entry(row.try_get("breakout_id")?).or_default().push(BreakoutUpdate {
            id: row.try_get("id")?,
            author: author(row)?,
            summary: row.try_get("summary")?,
            note_ids: strings(row, "note_ids")?,
            action_ids: strings(row, "action_ids")?,
            sent_at: iso(row.try_get("created_at")?),
        });
    }
    Ok(updates)
}

/// The text of an update, trimmed, or why there is none.
pub fn text_of(text: &str) -> Result<String, String> {
    let text = js::trim(text);
    match js::length(text) {
        0 => Err("Write the update in text.".into()),
        length if length > autopilot_contracts::delegations::MAX_UPDATE_TEXT => Err(format!("An update has at most {} characters.", autopilot_contracts::delegations::MAX_UPDATE_TEXT)),
        _ => Ok(text.to_string()),
    }
}
