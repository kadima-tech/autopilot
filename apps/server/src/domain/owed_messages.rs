//! The messages to a workstream that no run has been given yet, because one was working when they came.

use anyhow::Result;
use autopilot_contracts::delegations::DelegationOutcome;
use autopilot_contracts::js;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgExecutor, PgPool};

use crate::db::stored_json;
use crate::domain::hosted_commands::Reach;
use crate::domain::lease_fence::STOPPING_RUNS;
use crate::domain::projector::lock_workstream;
use crate::domain::review_handoffs::Moving;
use crate::domain::store::append_workstream;
use crate::domain::tasks::prepare_continuation;
use crate::domain::ticket_history::IN_PROGRESS_RUN_STATUSES;
use crate::domain::{delegations, questions};

/// What a new message to a workstream has to wait for.
pub struct Ahead {
    pub latest: Option<String>,
    /// The run that works now.
    pub running: Option<String>,
    /// Messages that came earlier, or a next workstream that the last run still has to start.
    pub waits: bool,
}

impl Ahead {
    pub fn is_clear(&self) -> bool {
        self.running.is_none() && !self.waits
    }
}

pub async fn ahead(db: &mut PgConnection, workstream_id: &str) -> sqlx::Result<Ahead> {
    let (latest, running, waits) = sqlx::query_as(&format!(
        "select (select id from runs where workstream_id = $1 order by created_at desc limit 1),
                (select id from runs where workstream_id = $1 and (status = any($2) or id in ({STOPPING_RUNS})) order by created_at desc limit 1),
                exists (select 1 from owed_messages where workstream_id = $1) or exists (select 1 from runs where workstream_id = $1 and start_owed)",
    ))
    .bind(workstream_id)
    .bind(IN_PROGRESS_RUN_STATUSES.map(String::from).to_vec())
    .fetch_one(db)
    .await?;
    Ok(Ahead { latest, running, waits })
}

/// Stored with the message itself. The messages that a stop held go with it.
pub async fn owe(tx: &mut PgConnection, workstream_id: &str, event_seq: i64) -> sqlx::Result<()> {
    release(&mut *tx, workstream_id).await?;
    sqlx::query("insert into owed_messages (event_seq, workstream_id) values ($1, $2)").bind(event_seq).bind(workstream_id).execute(tx).await?;
    Ok(())
}

/// Someone stopped the run or closed the work, so what waits starts nothing until they write again.
pub async fn hold(tx: &mut PgConnection, workstream_id: &str) -> Result<()> {
    questions::withdraw(tx, workstream_id).await?;
    sqlx::query("update owed_messages set held = true where workstream_id = $1").bind(workstream_id).execute(tx).await?;
    Ok(())
}

/// The work goes on where it was closed.
pub async fn release(tx: &mut PgConnection, workstream_id: &str) -> sqlx::Result<()> {
    sqlx::query("update owed_messages set held = false where workstream_id = $1").bind(workstream_id).execute(tx).await?;
    Ok(())
}

/// Whether the workstream has a message that starts its next run, also after a run that was stopped for it, or a
/// question whose answer does.
pub async fn goes_on(db: impl PgExecutor<'_>, workstream_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(&format!("select {GOES_ON} from (select $1::text as workstream_id) d")).bind(workstream_id).fetch_one(db).await
}

/// [`goes_on`] for the workstream of the row `d`.
pub const GOES_ON: &str = concat!(
    "(exists (select 1 from owed_messages o where o.workstream_id = d.workstream_id and not o.held)
    or exists (select 1 from chat_pending_messages p where p.surface = 'workstream' and p.chat_id = d.workstream_id and p.mode = 'steer' and p.status in ('pending','delivering'))
    or ",
    questions::open_question!(),
    ")"
);

/// Whether a message starts the next run once this one has ended. A stop holds the chat's queue.
pub async fn starts_next(db: &mut PgConnection, workstream_id: &str, stopped: bool) -> sqlx::Result<bool> {
    if goes_on(&mut *db, workstream_id).await? {
        return Ok(true);
    }
    sqlx::query_scalar("select not $2 and exists (select 1 from chat_pending_messages where surface = 'workstream' and chat_id = $1 and status in ('pending','delivering'))")
        .bind(workstream_id)
        .bind(stopped)
        .fetch_one(db)
        .await
}

struct Said {
    seqs: Vec<i64>,
    text: String,
    attachments: Vec<Value>,
}

async fn owed(db: impl PgExecutor<'_>, workstream_id: &str) -> sqlx::Result<Vec<(i64, Value)>> {
    sqlx::query_as("select o.event_seq, e.payload from owed_messages o join events e on e.seq = o.event_seq where o.workstream_id = $1 order by o.event_seq").bind(workstream_id).fetch_all(db).await
}

/// All the messages as one, with each image once.
fn together(messages: &[(i64, Value)]) -> Said {
    let mut texts = Vec::new();
    let mut attachments: Vec<(String, Value)> = Vec::new();
    for payload in messages.iter().map(|(_, payload)| stored_json(payload)) {
        let text = js::trim(&js::to_string(payload.get("text").filter(|text| !text.is_null())).unwrap_or_default()).to_string();
        if !text.is_empty() {
            texts.push(text);
        }
        for attachment in payload.get("attachments").and_then(Value::as_array).into_iter().flatten() {
            let Some(id) = attachment.get("id").filter(|id| js::truthy(Some(id))).and_then(|id| js::to_string(Some(id))) else { continue };
            let field = |key: &str, fallback: &str| js::to_string(attachment.get(key).filter(|value| !value.is_null())).unwrap_or_else(|| fallback.into());
            let reference = json!({
                "id": id,
                "name": field("name", "image"),
                "mimeType": field("mimeType", "image/png"),
                "size": js::to_number(attachment.get("size").filter(|size| !size.is_null()).or(Some(&json!(0)))),
            });
            match attachments.iter_mut().find(|(seen, _)| *seen == id) {
                Some(entry) => entry.1 = reference,
                None => attachments.push((id, reference)),
            }
        }
    }
    Said { seqs: messages.iter().map(|(seq, _)| *seq).collect(), text: texts.join("\n\n"), attachments: attachments.into_iter().map(|(_, reference)| reference).collect() }
}

/// Takes the messages that wait on a workstream out of the queue, as one text.
pub async fn take(tx: &mut PgConnection, workstream_id: &str) -> sqlx::Result<String> {
    let said = together(&owed(&mut *tx, workstream_id).await?);
    sqlx::query("delete from owed_messages where event_seq = any($1)").bind(&said.seqs).execute(tx).await?;
    Ok(said.text)
}

/// Starts the workstream's next run with the messages that wait. `None` when nothing started.
pub async fn deliver(db: &PgPool, workstream_id: &str) -> Result<Option<Value>> {
    loop {
        let messages = owed(db, workstream_id).await?;
        if !ready(&mut *db.acquire().await?, workstream_id).await? {
            return Ok(None);
        }
        let said = together(&messages);
        let next = match said.text.is_empty() && said.attachments.is_empty() {
            true => None,
            false => Some(prepare_continuation(db, workstream_id, &said.text, said.attachments.len(), "work").await?),
        };
        let mut tx = db.begin().await?;
        lock_workstream(&mut tx, workstream_id).await?;
        let ready = ready(&mut tx, workstream_id).await?;
        let taken: Vec<i64> = sqlx::query_scalar("delete from owed_messages where workstream_id = $1 returning event_seq").bind(workstream_id).fetch_all(&mut *tx).await?;
        let latest = ahead(&mut tx, workstream_id).await?.latest;
        let more_came = taken.len() != said.seqs.len() || taken.iter().any(|seq| !said.seqs.contains(seq));
        let outdated = matches!(&next, Some(Ok(next)) if next.after != latest);
        if !ready || more_came || outdated {
            tx.rollback().await?;
            continue;
        }
        let started = match next {
            None => None,
            Some(Ok(next)) => Some(next.start(&mut tx, "user", &said.attachments).await?),
            Some(Err(error)) => {
                refused(&mut tx, workstream_id, latest.as_deref(), &error).await?;
                None
            }
        };
        tx.commit().await?;
        return Ok(started);
    }
}

/// The workstreams `w` whose waiting messages can start a run. Those of a node turn wait for that turn.
fn ready_to_start() -> String {
    format!(
        "exists (select 1 from owed_messages o where o.workstream_id = w.id and not o.held)
         and not exists (select 1 from runs r where r.workstream_id = w.id and (r.status = any($1) or r.start_owed or r.id in ({STOPPING_RUNS})))
         and not exists (select 1 from node_turns n where n.step_workstream_id = w.id)"
    )
}

async fn ready(db: &mut PgConnection, workstream_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(&format!("select exists (select 1 from workstreams w where w.id = $2 and {})", ready_to_start()))
        .bind(IN_PROGRESS_RUN_STATUSES.map(String::from).to_vec())
        .bind(workstream_id)
        .fetch_one(db)
        .await
}

/// Locks the workstreams [`move_to`] takes from. A start does so first, since a run that ends locks its workstream before its delegations.
pub async fn lock_sources(tx: &mut PgConnection, ticket_id: Option<&str>, predecessor: Option<&str>) -> sqlx::Result<Vec<String>> {
    let sources: Vec<String> = sqlx::query_scalar("select id from workstreams where id = $1 or project_task_id = $2 and archived order by created_at, id")
        .bind(predecessor)
        .bind(ticket_id)
        .fetch_all(&mut *tx)
        .await?;
    for source in &sources {
        lock_workstream(tx, source).await?;
    }
    Ok(sources)
}

/// Moves what waits on the work that goes on in the new workstream `to` there: on the one it follows, and on the closed ones of its ticket.
pub async fn move_to(tx: &mut PgConnection, to: &str, ticket_id: Option<&str>, predecessor: Option<&str>) -> Result<()> {
    for from in lock_sources(tx, ticket_id, predecessor).await?.into_iter().filter(|from| from != to) {
        for (seq, payload) in owed(&mut *tx, &from).await? {
            let mut payload = stored_json(&payload);
            if let Some(payload) = payload.as_object_mut() {
                payload.remove("runId");
            }
            let images: Vec<String> = payload.get("attachments").and_then(Value::as_array).into_iter().flatten().filter_map(|image| image["id"].as_str()).map(str::to_string).collect();
            sqlx::query("update attachments set workstream_id = $2 where id = any($1)").bind(images).bind(to).execute(&mut *tx).await?;
            for moved in append_workstream(tx, to, &[("user.message", payload)], "user").await? {
                owe(tx, to, moved).await?;
            }
            sqlx::query("delete from owed_messages where event_seq = $1").bind(seq).execute(&mut *tx).await?;
        }
        sqlx::query(
            "update chat_pending_messages set chat_id = $2, updated_at = now(),
                    position = position + (select coalesce(max(position), 0) from chat_pending_messages where surface = 'workstream' and chat_id = $2)
              where surface = 'workstream' and chat_id = $1 and status in ('pending','failed')",
        )
        .bind(&from)
        .bind(to)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn refused(tx: &mut PgConnection, workstream_id: &str, run_id: Option<&str>, error: &str) -> Result<()> {
    let message = format!("The messages that waited for this run could not start the next one: {error}");
    append_workstream(tx, workstream_id, &[("run.progress", json!({ "runId": run_id, "message": message }))], "system").await?;
    delegations::not_handed_on(tx, workstream_id, DelegationOutcome::Stalled, &message).await
}

/// Delivers the messages whose run ended while this server was away, or without anyone looking for them.
pub async fn sweep(reach: &Reach<'_>) -> Result<()> {
    let waiting: Vec<String> = sqlx::query_scalar(&format!("select w.id from workstreams w where {}", ready_to_start()))
        .bind(IN_PROGRESS_RUN_STATUSES.map(String::from).to_vec())
        .fetch_all(reach.db)
        .await?;
    for workstream_id in waiting {
        let Some(_held) = Moving::unless_held(&workstream_id) else { continue };
        match deliver(reach.db, &workstream_id).await {
            Ok(None) => {}
            Ok(Some(_)) => {
                if let Some(hub) = reach.hub {
                    hub.wake();
                }
            }
            Err(err) => eprintln!("[server] could not deliver the messages that wait on {workstream_id}: {err:#}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_messages_become_one_with_each_image_once() {
        let image = |name: &str| json!({ "id": "att_1", "name": name, "mimeType": "image/png", "size": 3 });
        let said = together(&[
            (4, json!({ "text": " Round the totals ", "attachments": [image("old.png")] })),
            (6, json!({ "text": "", "attachments": [image("new.png"), { "name": "no id" }] })),
            (9, json!({ "text": "Add the tax" })),
        ]);
        assert_eq!(said.seqs, [4, 6, 9]);
        assert_eq!(said.text, "Round the totals\n\nAdd the tax");
        assert_eq!(said.attachments.len(), 1);
        assert_eq!(said.attachments[0]["name"], "new.png");
    }
}
