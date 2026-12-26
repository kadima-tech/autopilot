use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row};

use crate::domain::projector::lock_workstream;
use crate::domain::settings_audit::{self, AuditInput};
use crate::domain::store::append_workstream;
use crate::domain::tool_approvals::{append_approval_events, Conversation};

/// What a run asks the user to decide.
pub struct Request<'a> {
    pub workstream_id: &'a str,
    pub task_id: Option<&'a str>,
    pub run_id: Option<&'a str>,
    pub action: &'a str,
    pub title: &'a str,
    pub detail: &'a str,
    pub severity: &'a str,
    pub scope: Value,
}

/// Writes the approval and the event that puts its card on the workstream, in the caller's transaction.
pub async fn request(tx: &mut PgConnection, approval_id: &str, request: &Request<'_>, actor_id: &str) -> anyhow::Result<()> {
    sqlx::query(
        "insert into approvals (id, workstream_id, task_id, run_id, action, scope, status)
         values ($1,$2,$3,$4,$5,$6::jsonb,'pending')",
    )
    .bind(approval_id)
    .bind(request.workstream_id)
    .bind(request.task_id)
    .bind(request.run_id)
    .bind(request.action)
    .bind(&request.scope)
    .execute(&mut *tx)
    .await?;
    let payload = json!({
        "approvalId": approval_id,
        "runId": request.run_id,
        "action": request.action,
        "title": request.title,
        "detail": request.detail,
        "severity": request.severity,
        "scope": request.scope,
    });
    append_workstream(tx, request.workstream_id, &[("approval.requested", payload)], actor_id).await?;
    Ok(())
}

/// What the user decided about a request.
pub(crate) struct Answer<'a> {
    pub approval_id: &'a str,
    pub run_id: Option<&'a str>,
    pub approved: bool,
    pub note: Option<&'a str>,
    /// What else the event says: the rule the answer made, or the option it chose.
    pub details: Vec<(&'a str, Value)>,
    pub actor_id: &'a str,
}

/// Stores the answer and writes the event that takes the card away, then the events that follow from it, in the caller's transaction.
pub(crate) async fn answer(tx: &mut PgConnection, conversation: Option<&Conversation>, answer: Answer<'_>, following: Vec<(&str, Value)>) -> anyhow::Result<()> {
    // Everything that locks both takes the workstream before the approval's row.
    if let Some(Conversation::Workstream(id)) = conversation {
        lock_workstream(tx, id).await?;
    }
    let decision = if answer.approved { "approved" } else { "denied" };
    sqlx::query("update approvals set status = $2, note = $3, resolved_at = now(), resolved_by = $4 where id = $1")
        .bind(answer.approval_id)
        .bind(decision)
        .bind(answer.note)
        .bind(answer.actor_id)
        .execute(&mut *tx)
        .await?;
    let Some(conversation) = conversation else { return Ok(()) };
    let mut resolved = json!({ "approvalId": answer.approval_id, "decision": decision });
    if let Some(note) = answer.note.filter(|note| !note.is_empty()) {
        resolved["note"] = json!(note);
    }
    for (key, value) in answer.details {
        resolved[key] = value;
    }
    let mut events = vec![("approval.resolved", resolved)];
    events.extend(following);
    append_approval_events(tx, conversation, answer.run_id, &events, answer.actor_id).await
}

/// Takes back what nobody answered: the requests of one run, or of all the workstream's runs.
pub(crate) async fn withdraw(tx: &mut PgConnection, workstream_id: &str, run_id: Option<&str>, action: &str) -> anyhow::Result<()> {
    lock_workstream(tx, workstream_id).await?;
    let unanswered: Vec<String> = sqlx::query_scalar(
        "update approvals set status = 'withdrawn', resolved_at = now(), resolved_by = 'system'
          where workstream_id = $1 and ($2::text is null or run_id = $2) and action = $3 and status = 'pending' returning id",
    )
    .bind(workstream_id)
    .bind(run_id)
    .bind(action)
    .fetch_all(&mut *tx)
    .await?;
    for approval_id in unanswered {
        let withdrawn = json!({ "approvalId": approval_id, "decision": "denied", "withdrawn": true });
        append_workstream(&mut *tx, workstream_id, &[("approval.resolved", withdrawn)], "system").await?;
    }
    Ok(())
}

/// Set on an approved card until what it starts has started, or has become a new card.
const START_OWED: &str = "startOwed";

/// Notes that an approved card owes a start, in the transaction that stores the answer.
pub(crate) async fn owe_start(tx: &mut PgConnection, approval_id: &str) -> sqlx::Result<()> {
    sqlx::query("update approvals set scope = scope || jsonb_build_object($2::text, true) where id = $1").bind(approval_id).bind(START_OWED).execute(tx).await?;
    Ok(())
}

/// The start an approved card owed is made. False when it owed none any more.
pub(crate) async fn settle_start(tx: &mut PgConnection, approval_id: &str) -> sqlx::Result<bool> {
    let settled = sqlx::query("update approvals set scope = scope - $2::text where id = $1 and scope->$2::text = 'true'").bind(approval_id).bind(START_OWED).execute(tx).await?;
    Ok(settled.rows_affected() > 0)
}

/// Settles every start owed for a ticket, in the transaction that makes the ticket's next workstream.
pub(crate) async fn settle_ticket_starts(tx: &mut PgConnection, ticket_id: &str) -> sqlx::Result<()> {
    sqlx::query("update approvals set scope = scope - $2::text where scope->>'taskId' = $1 and scope->$2::text = 'true'").bind(ticket_id).bind(START_OWED).execute(tx).await?;
    Ok(())
}

/// The approved cards that still owe a start, with their workstreams.
pub(crate) async fn owed_starts(db: &PgPool) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as("select id, workstream_id from approvals where status = 'approved' and scope->$1::text = 'true' order by resolved_at, id").bind(START_OWED).fetch_all(db).await
}

#[derive(Clone, Copy, PartialEq)]
pub enum Decision {
    Approve,
    Reject,
    Remove,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Subject {
    Runtime,
    Device,
}

impl Subject {
    fn kind(self) -> &'static str {
        match self {
            Subject::Runtime => "runtime",
            Subject::Device => "device",
        }
    }

    fn update(self, decision: Decision) -> &'static str {
        match (self, decision) {
            (Subject::Runtime, Decision::Approve) => {
                "update runtimes set approval_state = 'approved', approved_by = $2, approved_at = now(),
                        rejected_at = null, removed_at = null, key_changed_at = null, legacy_unclaimed = false
                  where id = $1"
            }
            (Subject::Runtime, Decision::Reject) => {
                "update runtimes set approval_state = 'rejected', approved_by = null, approved_at = null,
                        rejected_at = now(), legacy_unclaimed = false
                  where id = $1"
            }
            (Subject::Runtime, Decision::Remove) => {
                "update runtimes set approval_state = 'removed', approved_by = null, approved_at = null,
                        removed_at = now(), legacy_unclaimed = false
                  where id = $1"
            }
            (Subject::Device, Decision::Approve) => {
                "update client_devices set approval_state = 'approved', approved_by = $2, approved_at = now(),
                        rejected_at = null, removed_at = null
                  where id = $1"
            }
            (Subject::Device, Decision::Reject) => {
                "update client_devices set approval_state = 'rejected', approved_by = null, approved_at = null,
                        rejected_at = now(), removed_at = null
                  where id = $1"
            }
            (Subject::Device, Decision::Remove) => {
                "update client_devices set approval_state = 'removed', approved_by = null, approved_at = null,
                        removed_at = now()
                  where id = $1"
            }
        }
    }

    fn lookup(self) -> &'static str {
        match self {
            Subject::Runtime => "select name, fingerprint, null::text as os from runtimes where id = $1",
            Subject::Device => "select name, fingerprint, os from client_devices where id = $1",
        }
    }
}

pub async fn decide(db: &PgPool, subject: Subject, id: &str, decision: Decision, actor: &str) -> sqlx::Result<bool> {
    let Some(row) = sqlx::query(subject.lookup()).bind(id).fetch_optional(db).await? else {
        return Ok(false);
    };
    let name: Option<String> = row.try_get("name")?;
    let fingerprint: Option<String> = row.try_get("fingerprint")?;
    let label = match (subject, name) {
        (Subject::Runtime, Some(name)) => name,
        (Subject::Device, Some(name)) if !name.is_empty() => name,
        _ => id.to_string(),
    };
    let detail: Value = match subject {
        Subject::Runtime => json!({ "fingerprint": fingerprint }),
        Subject::Device => json!({ "fingerprint": fingerprint, "os": row.try_get::<Option<String>, _>("os")? }),
    };
    let mut tx = db.begin().await?;
    let mut update = sqlx::query(subject.update(decision)).bind(id);
    if decision == Decision::Approve {
        update = update.bind(actor);
    }
    update.execute(&mut *tx).await?;
    if decision != Decision::Approve {
        sqlx::query("delete from credential_vault_recipients where recipient_kind = $1 and recipient_id = $2")
            .bind(subject.kind())
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    let verb = match decision {
        Decision::Approve => "approve",
        Decision::Reject => "reject",
        Decision::Remove => "revoke",
    };
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action: &format!("{}.{verb}", subject.kind()),
            subject_kind: subject.kind(),
            subject_id: id,
            subject_label: &label,
            actor_id: actor,
            detail,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}
