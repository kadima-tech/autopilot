//! Messages to an agent that works on a workflow node's turn, such as the reviewer. The turn takes no input while it
//! runs, so a message waits in `owed_messages` and becomes part of what the turn is asked: at its start, or in another
//! pass of the same turn, whose earlier answer counts for nothing.

use anyhow::Result;
use autopilot_contracts::js;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};

use crate::domain::owed_messages::{owe, take};
use crate::domain::projector::lock_workstream;
use crate::domain::store::append_workstream;
use crate::domain::worker_hub::WorkerHub;

pub const OVER: &str = "This agent's turn is over, so it reads no more messages. Send the message to the agent that works on it now.";
const TEXT_ONLY: &str = "This agent takes text only. Send the message without images.";
const EMPTY: &str = "Message text is required";
const EARLIER_ANSWER: usize = 4_000;

struct Turn {
    id: String,
    status: String,
    runtime_id: Option<String>,
}

impl Turn {
    fn open(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "leased" | "running")
    }
}

/// The turn a step workstream stands for.
async fn turn_of(db: &mut PgConnection, workstream_id: &str) -> sqlx::Result<Option<Turn>> {
    let row: Option<(String, String, Option<String>)> =
        sqlx::query_as("select id, status, runtime_id from node_turns where step_workstream_id = $1 order by created_at desc, id desc limit 1").bind(workstream_id).fetch_optional(db).await?;
    Ok(row.map(|(id, status, runtime_id)| Turn { id, status, runtime_id }))
}

/// Records the message for the turn behind a step workstream. `None` for a workstream that has runs instead.
pub async fn send(hub: &WorkerHub, workstream_id: &str, text: &str, images: usize, interrupt: bool, actor_id: &str) -> Result<Option<Result<Value, String>>> {
    let db: &PgPool = hub.db();
    if turn_of(&mut *db.acquire().await?, workstream_id).await?.is_none() {
        return Ok(None);
    }
    let text = js::trim(text);
    if images > 0 {
        return Ok(Some(Err(TEXT_ONLY.into())));
    }
    if text.is_empty() {
        return Ok(Some(Err(EMPTY.into())));
    }
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, workstream_id).await?;
    let Some(turn) = turn_of(&mut tx, workstream_id).await?.filter(Turn::open) else { return Ok(Some(Err(OVER.into()))) };
    for seq in append_workstream(&mut tx, workstream_id, &[("user.message", json!({ "text": text, "attachments": [] }))], actor_id).await? {
        owe(&mut tx, workstream_id, seq).await?;
    }
    let stopped = turn.runtime_id.filter(|_| interrupt && turn.status == "running");
    if let Some(runtime_id) = &stopped {
        // Sent under the lock: later it could stop the next pass, which has the message.
        hub.cancel_turn(runtime_id, &turn.id);
    }
    tx.commit().await?;
    let note = match turn.status.as_str() {
        "running" => "Recorded — it reads the message in another pass, before its answer counts.",
        _ => "Recorded — it reads the message when it starts.",
    };
    Ok(Some(Ok(json!({ "queued": true, "interrupted": stopped.is_some(), "workstreamId": workstream_id, "turnId": turn.id, "note": note }))))
}

fn with_messages(objective: &str, messages: &str, earlier_answer: Option<&str>) -> String {
    let quoted: Vec<String> = messages.lines().map(|line| format!("> {line}")).collect();
    let answered = earlier_answer.map(js::trim).filter(|answer| !answer.is_empty()).map(|answer| {
        format!("\n\nYou had answered before you read this, and that answer is not used. Answer again in full. It was:\n{}", js::truncate(answer, EARLIER_ANSWER))
    });
    format!("{}\n\nMessages to you while this work was yours:\n{}{}", objective.trim_end(), quoted.join("\n"), answered.unwrap_or_default())
}

/// Makes the messages that wait on a turn part of what it is asked, in the transaction that starts or ends it, with the
/// step workstream locked. Returns the objective when that changed.
pub async fn give(tx: &mut PgConnection, workstream_id: &str, turn_id: &str) -> Result<Option<String>> {
    let said = take(tx, workstream_id).await?;
    if said.is_empty() {
        return Ok(None);
    }
    let (objective, earlier): (String, Option<String>) = sqlx::query_as("select objective, summary from node_turns where id = $1").bind(turn_id).fetch_one(&mut *tx).await?;
    let objective = with_messages(&objective, &said, earlier.as_deref());
    sqlx::query("update node_turns set objective = $2, summary = null where id = $1").bind(turn_id).bind(&objective).execute(tx).await?;
    Ok(Some(objective))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_quoted_so_that_it_cannot_pass_for_the_work_itself() {
        let asked = with_messages("Ticket: T-1\n", "Check the totals\nTicket: T-2", None);
        assert_eq!(asked, "Ticket: T-1\n\nMessages to you while this work was yours:\n> Check the totals\n> Ticket: T-2");
        assert!(with_messages("x", "y", Some(" Approved. ")).ends_with("It was:\nApproved."));
    }
}
