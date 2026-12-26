use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::delegations::{AgentReport, Delegation, DelegationKind, DelegationOutcome, Delegator, DelegatorKind};
use autopilot_contracts::planning::PlanningAutonomy;
use autopilot_contracts::pm_reports::{pm_report_for_event, PmReport, PmReportSource, PmReportSubject, PM_REPORT_EVENT, REVIEW_APPROVED, REVIEW_NEEDS_PERSON, REVIEW_OUT_OF_ROUNDS, WORK_NOT_STARTED};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgExecutor, PgPool, Row};

use crate::db::iso;
use crate::domain::agent_threads::{self, QUESTION_RUN_MODE};
use crate::domain::chat::planning_surface;
use crate::domain::ids::new_id;
use crate::domain::owed_messages::GOES_ON;
use crate::domain::review_handoffs::{self, IN_REVIEW, OPEN, UNSTARTED};
use crate::domain::run_completion::HANDOFF_ACTION;
use crate::domain::store;
use crate::domain::task_worker::planning_settings_from;
use crate::domain::work_updates;

const REPLACED: &str = "A newer delegation of this ticket took over.";
const RESTARTED: &str = "The server restarted before the next run of this work could start. Start it again.";

/// Joins `d`, the newest delegation of the work of the workstream `w`. A step has that of the work it judges, or of its ticket's.
pub const HANDED_OVER_BY: &str = "join lateral (
             select d.* from delegations d
               left join lateral (select workstream_id, project_task_id from node_turns where step_workstream_id = w.id limit 1) step on true
              where d.workstream_id = coalesce(step.workstream_id, w.id) or (step.workstream_id is null and d.ticket_id = step.project_task_id)
              order by d.created_at desc, d.id desc limit 1) d on true";

pub enum DelegatedBy {
    Chat { surface: ChatSurface, id: String },
    Workstream(String),
    /// An MCP client, and the conversation its proposals are kept in.
    Client { id: String, chat: Option<String> },
}

pub struct NewDelegation {
    /// The same key is the same delegation, however often it is sent.
    pub request_key: String,
    pub project_id: String,
    pub kind: DelegationKind,
    pub title: String,
    pub ticket_id: Option<String>,
    pub by: DelegatedBy,
}

pub fn action_key(action_id: &str) -> String {
    format!("action:{action_id}")
}

/// Records the delegation and returns its id; `None` when its key is already taken.
pub async fn open(tx: &mut PgConnection, new: &NewDelegation) -> anyhow::Result<Option<String>> {
    let (kind, asker, chat) = match &new.by {
        DelegatedBy::Chat { surface, id } => (DelegatorKind::Chat, id, Some((surface.as_str(), id))),
        DelegatedBy::Workstream(id) => (DelegatorKind::Workstream, id, None),
        DelegatedBy::Client { id, chat } => (DelegatorKind::Client, id, chat.as_ref().map(|chat| (ChatSurface::Planning.as_str(), chat))),
    };
    let id = new_id("dlg");
    let opened: Option<String> = sqlx::query_scalar(
        "insert into delegations (id, request_key, project_id, kind, title, asker_kind, asker_id, asker_surface, asker_chat_id, ticket_id)
         values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) on conflict (request_key) do nothing returning id",
    )
    .bind(&id)
    .bind(&new.request_key)
    .bind(&new.project_id)
    .bind(new.kind.as_str())
    .bind(&new.title)
    .bind(kind.as_str())
    .bind(asker)
    .bind(chat.map(|(surface, _)| surface))
    .bind(chat.map(|(_, id)| id))
    .bind(&new.ticket_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let (Some(opened), Some(ticket)) = (&opened, &new.ticket_id) {
        let older = sqlx::query(&format!("select * from delegations d where ticket_id = $1 and id <> $2 and {UNSTARTED} for update"))
            .bind(ticket)
            .bind(opened)
            .fetch_all(&mut *tx)
            .await?;
        for row in &older {
            report(tx, row, &Ending::unstarted(DelegationOutcome::Cancelled, REPLACED), None, true).await?;
        }
    }
    Ok(opened)
}

/// Puts delegated work on the workstream just made for it. Its run takes it up when that is queued.
pub async fn bind(tx: &mut PgConnection, workstream_id: &str, delegation: Option<&str>, ticket: Option<&str>, predecessor: Option<&str>) -> sqlx::Result<()> {
    sqlx::query(&format!(
        "update delegations set workstream_id = $1, run_id = null
          where id = $2 or workstream_id = $4
             or id = (select id from delegations d where ticket_id = $3 and run_id is null and not {IN_REVIEW} order by created_at desc, id desc limit 1)"
    ))
    .bind(workstream_id)
    .bind(delegation)
    .bind(ticket)
    .bind(predecessor)
    .execute(tx)
    .await?;
    Ok(())
}

/// The run's work goes on in another run, so the ending of this one is not the end of the delegation.
pub async fn hand_on(tx: &mut PgConnection, run_id: &str) -> sqlx::Result<()> {
    sqlx::query("update delegations set run_id = null where run_id = $1 and ended_at is null").bind(run_id).execute(tx).await?;
    Ok(())
}

/// A review of work whose delegation ended is a new episode of it.
pub async fn taken_up_for_review(tx: &mut PgConnection, workstream_id: &str) -> sqlx::Result<()> {
    sqlx::query("update delegations set episode = episode + 1, ended_at = null, run_id = null where workstream_id = $1 and ended_at is not null").bind(workstream_id).execute(tx).await?;
    Ok(())
}

pub struct Reviewed<'a> {
    pub outcome: DelegationOutcome,
    pub said: &'a str,
    pub round: i32,
    pub by_person: bool,
}

/// Ends the delegations whose finished run was handed to review, in the transaction that records how that went.
pub async fn reviewed(tx: &mut PgConnection, workstream_id: &str, run_id: &str, review: &Reviewed<'_>) -> anyhow::Result<()> {
    let Reviewed { outcome, said, round, by_person } = *review;
    let rows = sqlx::query("select * from delegations where workstream_id = $1 and run_id is null and ended_at is null for update").bind(workstream_id).fetch_all(&mut *tx).await?;
    if rows.is_empty() {
        return Ok(());
    }
    let (completed, seq) = review_handoffs::completion_of(tx, run_id).await?;
    let mut payload = completed.as_object().cloned().unwrap_or_default();
    let done = payload.get("summary").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    let kind = match outcome {
        DelegationOutcome::Approved => REVIEW_APPROVED,
        DelegationOutcome::OutOfRounds => REVIEW_OUT_OF_ROUNDS,
        DelegationOutcome::NeedsPerson => REVIEW_NEEDS_PERSON,
        DelegationOutcome::Cancelled => "run.cancelled",
        _ => "run.completed",
    };
    payload.insert("runId".into(), json!(run_id));
    payload.insert("review".into(), json!(said));
    payload.insert("reason".into(), json!(said));
    payload.insert("round".into(), json!(round));
    payload.insert("byPerson".into(), json!(by_person));
    let summary = match (said.trim(), done.as_str()) {
        ("", done) => done.to_string(),
        (said, "") => said.to_string(),
        (said, done) => format!("{said}\n\nWhat the engineer said about the work: {done}"),
    };
    let ending = Ending { outcome, run_id: Some(run_id.to_string()), summary };
    for row in &rows {
        report(tx, row, &ending, Some(&Source { kind, payload: &payload, seq }), true).await?;
    }
    Ok(())
}

/// Ends what was handed on from this workstream when the next run did not start.
pub async fn not_handed_on(tx: &mut PgConnection, workstream_id: &str, outcome: DelegationOutcome, reason: &str) -> anyhow::Result<()> {
    let rows = sqlx::query(&format!("select * from delegations d where workstream_id = $1 and {UNSTARTED} for update")).bind(workstream_id).fetch_all(&mut *tx).await?;
    end_unstarted(tx, &rows, outcome, reason).await
}

/// Ends the delegation of a ticket that waits for a person instead of starting.
pub async fn ticket_parked(tx: &mut PgConnection, ticket_id: &str, reason: &str) -> anyhow::Result<()> {
    let rows = sqlx::query(&format!("select * from delegations d where ticket_id = $1 and {UNSTARTED} for update")).bind(ticket_id).fetch_all(&mut *tx).await?;
    end_unstarted(tx, &rows, DelegationOutcome::Stalled, reason).await
}

/// Ends the delegation of a planning action that was refused. Its chat already hears that from the action itself.
pub async fn refused(tx: &mut PgConnection, action_id: &str, error: &str) -> anyhow::Result<()> {
    let row = sqlx::query(&format!("select * from delegations d where request_key = $1 and {UNSTARTED} for update")).bind(action_key(action_id)).fetch_optional(&mut *tx).await?;
    if let Some(row) = row {
        report(tx, &row, &Ending::unstarted(DelegationOutcome::Failed, error), None, false).await?;
    }
    Ok(())
}

async fn end_unstarted(tx: &mut PgConnection, rows: &[PgRow], outcome: DelegationOutcome, reason: &str) -> anyhow::Result<()> {
    for row in rows {
        report(tx, row, &Ending::unstarted(outcome, reason), None, true).await?;
    }
    Ok(())
}

/// Ends the delegations a restart left without a run or anything that would start one.
pub async fn recover(db: &PgPool) -> anyhow::Result<usize> {
    let mut tx = db.begin().await?;
    let rows = sqlx::query(&format!(
        "select d.* from delegations d left join project_tasks t on t.id = d.ticket_id
          where {UNSTARTED} and coalesce(t.discovery->>'status', '') <> 'discovering'
            and not exists (select 1 from runs r where r.workstream_id = d.workstream_id and r.start_owed) and not {GOES_ON} for update of d"
    ))
    .fetch_all(&mut *tx)
    .await?;
    end_unstarted(&mut tx, &rows, DelegationOutcome::Stalled, RESTARTED).await?;
    tx.commit().await?;
    Ok(rows.len())
}

pub struct Ending {
    pub outcome: DelegationOutcome,
    pub run_id: Option<String>,
    pub summary: String,
}

impl Ending {
    fn unstarted(outcome: DelegationOutcome, reason: &str) -> Ending {
        Ending { outcome, run_id: None, summary: reason.to_string() }
    }
}

/// The events after which nothing continues the run by itself.
pub fn ending_of(kind: &str, payload: &Map<String, Value>) -> Option<Ending> {
    let (outcome, said) = match kind {
        "run.completed" => (DelegationOutcome::Done, "summary"),
        "run.failed" => (DelegationOutcome::Failed, "error"),
        "run.cancelled" => (DelegationOutcome::Cancelled, "reason"),
        "run.paused" if payload.get("autoContinue") == Some(&Value::Bool(true)) => return None,
        "run.stalled" | "run.paused" => (DelegationOutcome::Stalled, "reason"),
        _ => return None,
    };
    let text = |key: &str| payload.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_string);
    Some(Ending { outcome, run_id: Some(text("runId")?), summary: text(said).unwrap_or_default() })
}

fn started_run<'a>(kind: &str, payload: &'a Map<String, Value>) -> Option<&'a str> {
    let starts = kind == "run.queued" || kind == "approval.requested" && payload.get("action").and_then(Value::as_str) == Some("execute");
    payload.get("runId").and_then(Value::as_str).filter(|_| starts)
}

struct Source<'a> {
    kind: &'a str,
    payload: &'a Map<String, Value>,
    seq: i64,
}

/// Follows a workstream's runs: a start takes up its delegations, an ending is reported in the transaction that records it.
pub async fn follow(tx: &mut PgConnection, workstream_id: &str, events: &[(&str, &Map<String, Value>)], seqs: &[i64]) -> anyhow::Result<()> {
    for run_id in events.iter().filter_map(|(kind, payload)| started_run(kind, payload)) {
        agent_threads::run_resumed(tx, run_id).await?;
        review_handoffs::run_started(tx, workstream_id, run_id).await?;
        sqlx::query(
            "update delegations set run_id = $2, episode = episode + (ended_at is not null)::int, ended_at = null
              where workstream_id = $1 and (run_id is distinct from $2 or ended_at is not null)
                and not exists (select 1 from runs where id = $2 and mode = $3)",
        )
        .bind(workstream_id)
        .bind(run_id)
        .bind(QUESTION_RUN_MODE)
        .execute(&mut *tx)
        .await?;
    }
    for ((kind, payload), seq) in events.iter().zip(seqs) {
        let source = Source { kind, payload, seq: *seq };
        notice(tx, workstream_id, &source).await?;
        let Some(mut ending) = ending_of(kind, payload) else { continue };
        let run_id = ending.run_id.clone().unwrap_or_default();
        let answered = agent_threads::run_over(tx, workstream_id, &run_id, &ending).await?;
        let rows = sqlx::query("select * from delegations where workstream_id = $1 and run_id = $2 and ended_at is null for update").bind(workstream_id).bind(&run_id).fetch_all(&mut *tx).await?;
        if rows.is_empty() {
            continue;
        }
        if ending.summary.is_empty() {
            ending.summary = agent_threads::last_message(tx, workstream_id, &run_id).await?;
        }
        for row in &rows {
            let told = answered && row.try_get::<String, _>("kind")? == DelegationKind::Investigation.as_str();
            report(tx, row, &ending, Some(&source), !told).await?;
        }
    }
    Ok(())
}

async fn report(tx: &mut PgConnection, delegation: &PgRow, ending: &Ending, source: Option<&Source<'_>>, tell_chat: bool) -> anyhow::Result<()> {
    let id: String = delegation.try_get("id")?;
    let episode: i32 = delegation.try_get("episode")?;
    let workstream_id: Option<String> = delegation.try_get::<Option<String>, _>("workstream_id")?.filter(|_| ending.run_id.is_some());
    let written = sqlx::query(
        "insert into agent_reports (delegation_id, episode, outcome, summary, workstream_id, run_id, source_seq)
         values ($1,$2,$3,$4,$5,$6,$7) on conflict (delegation_id, episode) do nothing",
    )
    .bind(&id)
    .bind(episode)
    .bind(ending.outcome.as_str())
    .bind(&ending.summary)
    .bind(&workstream_id)
    .bind(&ending.run_id)
    .bind(source.map(|source| source.seq))
    .execute(&mut *tx)
    .await?;
    sqlx::query("update delegations set ended_at = now() where id = $1").bind(&id).execute(&mut *tx).await?;
    if written.rows_affected() == 0 || !tell_chat {
        return Ok(());
    }
    let Some(chat) = delegation.try_get::<Option<String>, _>("asker_chat_id")? else { return Ok(()) };
    let project_id: String = delegation.try_get("project_id")?;
    let subject = subject_of(tx, delegation, workstream_id.as_deref()).await?;
    let unstarted = json!({ "delegationId": id, "reason": ending.summary });
    let unstarted = unstarted.as_object().expect("an object");
    let (kind, payload, seq) = match source {
        Some(source) => (source.kind, source.payload, source.seq),
        None => (WORK_NOT_STARTED, unstarted, 0),
    };
    let event = PmReportSource { seq: seq as f64, kind: kind.into(), payload: payload.clone(), created_at: iso(chrono::Utc::now()) };
    let Some(mut said) = pm_report_for_event(&event, &subject) else { return Ok(()) };
    said.dedupe_key = format!("delegation:{id}:{episode}");
    let (chat, kind) = listening_chat(tx, &project_id, chat).await?;
    let surface = planning_surface(kind.as_deref());
    if kind.as_deref() != Some("mcp") {
        sqlx::query("update agent_reports set chat_surface = $3, chat_id = $4 where delegation_id = $1 and episode = $2")
            .bind(&id)
            .bind(episode)
            .bind(surface.as_str())
            .bind(&chat)
            .execute(&mut *tx)
            .await?;
    }
    post(tx, &project_id, &chat, surface, &said).await
}

async fn subject_of(tx: &mut PgConnection, delegation: &PgRow, workstream_id: Option<&str>) -> anyhow::Result<PmReportSubject> {
    let configuration: Value =
        sqlx::query_scalar("select configuration from projects where id = $1").bind(delegation.try_get::<String, _>("project_id")?).fetch_one(&mut *tx).await?;
    let mut subject = PmReportSubject {
        workstream_id: workstream_id.unwrap_or_default().to_string(),
        workstream_title: delegation.try_get("title")?,
        project_task_id: delegation.try_get("ticket_id")?,
        changed_files: None,
        pm_acts: planning_settings_from(&configuration).autonomy == PlanningAutonomy::Delegate,
    };
    if let Some(workstream) = workstream_id {
        subject.workstream_title = sqlx::query_scalar("select title from workstreams where id = $1").bind(workstream).fetch_one(tx).await?;
    }
    Ok(subject)
}

/// What the chat behind delegated work should know although the work has not ended with it, or ended before it. A change
/// that review waits for is not among them: the review's own report says that it could not be opened.
async fn notice(tx: &mut PgConnection, workstream_id: &str, source: &Source<'_>) -> anyhow::Result<()> {
    let text = |key: &str| source.payload.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
    let (kind, summary) = match source.kind {
        "change.failed" => ("change_failed", text("error")),
        // The handoff's own report already says what waits, and starting a ticket's first run is what the chat asked for.
        "approval.requested" if text("action") != Some(HANDOFF_ACTION) => ("approval_requested", text("detail").or(text("title"))),
        _ => return Ok(()),
    };
    let Some(delegation) = sqlx::query(&format!(
        "select d.* from delegations d where d.workstream_id = $1 and d.asker_chat_id is not null
            and not exists (select 1 from review_handoffs h where h.workstream_id = $1 and h.stage in {OPEN} and $2 = 'change_failed')
            and ($3::text is distinct from 'execute' or (select count(*) from runs r where r.workstream_id = $1) > 1)
          order by d.created_at desc, d.id desc limit 1"
    ))
    .bind(workstream_id)
    .bind(kind)
    .bind(text("action"))
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    let event = PmReportSource { seq: source.seq as f64, kind: source.kind.into(), payload: source.payload.clone(), created_at: iso(chrono::Utc::now()) };
    let Some(said) = pm_report_for_event(&event, &subject_of(tx, &delegation, Some(workstream_id)).await?) else { return Ok(()) };
    let project_id: String = delegation.try_get("project_id")?;
    let (chat, chat_kind) = listening_chat(tx, &project_id, delegation.try_get("asker_chat_id")?).await?;
    let surface = planning_surface(chat_kind.as_deref());
    if chat_kind.as_deref() != Some("mcp") {
        let kept = sqlx::query(
            "insert into agent_notices (id, delegation_id, kind, summary, workstream_id, run_id, approval_id, chat_surface, chat_id)
             values ($1,$2,$3,$4,$5,$6,$7,$8,$9) on conflict (id) do nothing",
        )
        .bind(&said.dedupe_key)
        .bind(delegation.try_get::<String, _>("id")?)
        .bind(kind)
        .bind(summary.unwrap_or_default())
        .bind(workstream_id)
        .bind(text("runId"))
        .bind(text("approvalId"))
        .bind(surface.as_str())
        .bind(&chat)
        .execute(&mut *tx)
        .await?;
        if kept.rows_affected() == 0 {
            return Ok(());
        }
    }
    post(tx, &project_id, &chat, surface, &said).await
}

/// Writes a report into a project manager's chat.
pub async fn post(tx: &mut PgConnection, project_id: &str, chat: &str, surface: ChatSurface, said: &PmReport) -> anyhow::Result<()> {
    let payload = serde_json::to_value(said)?.as_object().cloned().unwrap_or_default();
    store::append_chat(tx, surface, chat, None, PM_REPORT_EVENT, &payload, "system").await?;
    sqlx::query("insert into pm_reports (dedupe_key, project_id, conversation_id, workstream_id, source_seq, kind, disposition) values ($1,$2,$3,$4,$5,$6,$7) on conflict do nothing")
        .bind(&said.dedupe_key)
        .bind(project_id)
        .bind(chat)
        .bind(Some(&said.workstream_id).filter(|id| !id.is_empty()))
        .bind(said.source_seq as i64)
        .bind(said.kind.as_str())
        .bind(said.disposition.as_str())
        .execute(&mut *tx)
        .await?;
    sqlx::query("update planning_conversations set updated_at = now() where id = $1").bind(chat).execute(&mut *tx).await?;
    crate::stream::publish_planning(tx, project_id, chat).await?;
    Ok(())
}

/// Who hears a report meant for a chat, and that conversation's kind: a breakout that was handed back is heard by the
/// chat it came from, and a chat that is gone or that an agent's question opened by the project's manager.
pub async fn listening_chat(tx: &mut PgConnection, project_id: &str, chat: String) -> sqlx::Result<(String, Option<String>)> {
    let found: Option<(String, Option<String>)> = sqlx::query_as(
        "select c.id, c.kind from planning_conversations c
          where c.id = coalesce((select b.parent_conversation_id from planning_breakouts b where b.conversation_id = $1 and b.status = 'returned'), $1)",
    )
    .bind(&chat)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(match found {
        Some((chat, kind)) if kind.as_deref() != Some("agent") => (chat, kind),
        _ => (agent_threads::ensure_pm_conversation(tx, project_id).await?, Some("pm".into())),
    })
}

/// Hands a chat's unhandled reports to whoever hears them now. True when that is another chat, or nobody is left there.
pub async fn pass_on(tx: &mut PgConnection, chat: &str) -> sqlx::Result<bool> {
    let projects: Vec<String> = sqlx::query_scalar(
        "select d.project_id from agent_reports r join delegations d on d.id = r.delegation_id where r.chat_id = $1 and r.handled_at is null
         union select d.project_id from agent_notices n join delegations d on d.id = n.delegation_id where n.chat_id = $1 and n.handled_at is null
         union select u.project_id from agent_updates u where u.chat_id = $1 and u.handled_at is null",
    )
    .bind(chat)
    .fetch_all(&mut *tx)
    .await?;
    let mut moved = false;
    for project in projects {
        let (heard_by, kind) = listening_chat(tx, &project, chat.to_string()).await?;
        if heard_by == chat {
            continue;
        }
        moved = true;
        for (news, of_project) in [
            ("agent_reports", "exists (select 1 from delegations d where d.id = r.delegation_id and d.project_id = $2)"),
            ("agent_notices", "exists (select 1 from delegations d where d.id = r.delegation_id and d.project_id = $2)"),
            ("agent_updates", "r.project_id = $2"),
        ] {
            sqlx::query(&format!("update {news} r set chat_surface = $3, chat_id = $4, turn_id = null where {of_project} and r.chat_id = $1 and r.handled_at is null"))
            .bind(chat)
            .bind(&project)
            .bind(planning_surface(kind.as_deref()).as_str())
            .bind(&heard_by)
            .execute(&mut *tx)
            .await?;
        }
    }
    let gone = sqlx::query(
        "update agent_exchanges e set delivered_at = now() from agent_threads t
          where t.id = e.thread_id and t.asker_chat_id = $1 and e.status in ('answered','failed') and e.delivered_at is null
            and not exists (select 1 from planning_conversations c where c.id = $1)",
    )
    .bind(chat)
    .execute(tx)
    .await?;
    Ok(moved || gone.rows_affected() > 0)
}

/// The key for a request that names none: a repeat is the same delegation until that ended, and a new one after.
pub async fn repeatable_key(db: &PgPool, base: &str) -> sqlx::Result<String> {
    let sent: Vec<(String, bool)> =
        sqlx::query_as("select request_key, ended_at is null from delegations where request_key = $1 or starts_with(request_key, $1 || '#') order by created_at desc, id desc")
            .bind(base)
            .fetch_all(db)
            .await?;
    Ok(match sent.first() {
        None => base.to_string(),
        Some((key, true)) => key.clone(),
        Some((_, false)) => format!("{base}#{}", sent.len()),
    })
}

/// What a repeated request gets back: the delegation its key already made.
pub async fn made_for(db: impl PgExecutor<'_>, request_key: &str) -> sqlx::Result<Option<Value>> {
    let row = sqlx::query(
        "select d.id, d.workstream_id, d.run_id, w.branch, w.project_id, exists(select 1 from runs r where r.id = d.run_id and r.status = 'pending_approval') as gated
           from delegations d left join workstreams w on w.id = d.workstream_id where d.request_key = $1",
    )
    .bind(request_key)
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        Ok(json!({
            "delegationId": row.try_get::<String, _>("id")?,
            "duplicate": true,
            "workstreamId": row.try_get::<Option<String>, _>("workstream_id")?,
            "runId": row.try_get::<Option<String>, _>("run_id")?,
            "branch": row.try_get::<Option<String>, _>("branch")?,
            "requiresApproval": row.try_get::<bool, _>("gated")?,
        }))
    })
    .transpose()
}

/// What the start behind a planning action made, or `None` when it made nothing. Work its ticket's discovery holds counts as taken up.
pub async fn taken_up(db: &PgPool, action_id: &str) -> sqlx::Result<Option<Value>> {
    let key = action_key(action_id);
    let taken: Option<bool> = sqlx::query_scalar(&format!(
        "select not ({UNSTARTED}) or coalesce(t.discovery->>'status', '') = 'discovering'
           from delegations d left join project_tasks t on t.id = d.ticket_id where d.request_key = $1"
    ))
    .bind(&key)
    .fetch_optional(db)
    .await?;
    if taken == Some(true) { made_for(db, &key).await } else { Ok(None) }
}

pub async fn workstream_of(db: &PgPool, run_id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("select workstream_id from runs where id = $1").bind(run_id).fetch_optional(db).await
}

pub enum Whose<'a> {
    Project(&'a str),
    Delegator(DelegatorKind, &'a str),
}

const LISTED: i64 = 50;

pub async fn list(db: &PgPool, whose: Whose<'_>) -> anyhow::Result<Vec<Delegation>> {
    let (project, kind, id) = match whose {
        Whose::Project(project) => (Some(project), None, None),
        Whose::Delegator(kind, id) => (None, Some(kind.as_str()), Some(id)),
    };
    let rows = sqlx::query(
        "select d.*, w.branch, w.pr_url from delegations d left join workstreams w on w.id = d.workstream_id
          where ($1::text is null or d.project_id = $1) and ($2::text is null or (d.asker_kind = $2 and d.asker_id = $3))
          order by d.created_at desc, d.id desc limit $4",
    )
    .bind(project)
    .bind(kind)
    .bind(id)
    .bind(LISTED)
    .fetch_all(db)
    .await?;
    let ids: Vec<String> = rows.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<_>>()?;
    let reported = sqlx::query("select * from agent_reports where delegation_id = any($1) order by episode desc").bind(&ids).fetch_all(db).await?;
    let mut updates = work_updates::of_delegations(db, &ids).await?;
    let workstreams: Vec<String> = rows.iter().filter_map(|row| row.try_get::<Option<String>, _>("workstream_id").transpose()).collect::<sqlx::Result<_>>()?;
    let mut reviews = review_handoffs::latest(&mut *db.acquire().await?, &workstreams).await?;
    rows.iter()
        .map(|row| {
            let id: String = row.try_get("id")?;
            let workstream_id: Option<String> = row.try_get("workstream_id")?;
            let episode: i32 = row.try_get("episode")?;
            let mut reports = Vec::new();
            for report in &reported {
                if report.try_get::<String, _>("delegation_id")? == id {
                    reports.push(report_view(report, episode)?);
                }
            }
            Ok(Delegation {
                project_id: row.try_get("project_id")?,
                kind: known(DelegationKind::from_wire(&row.try_get::<String, _>("kind")?))?,
                title: row.try_get("title")?,
                delegator: Delegator { kind: known(DelegatorKind::from_wire(&row.try_get::<String, _>("asker_kind")?))?, id: row.try_get("asker_id")? },
                ticket_id: row.try_get("ticket_id")?,
                review: workstream_id.as_ref().and_then(|id| reviews.remove(id)),
                workstream_id,
                run_id: row.try_get("run_id")?,
                branch: row.try_get::<Option<String>, _>("branch")?.filter(|branch| !branch.is_empty()),
                change_url: row.try_get("pr_url")?,
                open: row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("ended_at")?.is_none(),
                created_at: iso(row.try_get("created_at")?),
                reports,
                updates: updates.remove(&id).unwrap_or_default(),
                id,
            })
        })
        .collect()
}

fn known<T>(value: Option<T>) -> anyhow::Result<T> {
    value.ok_or_else(|| anyhow::anyhow!("a delegation has a kind this server does not know"))
}

fn report_view(row: &PgRow, current: i32) -> anyhow::Result<AgentReport> {
    let episode: i32 = row.try_get("episode")?;
    Ok(AgentReport {
        episode: episode.into(),
        outcome: known(DelegationOutcome::from_wire(&row.try_get::<String, _>("outcome")?))?,
        summary: row.try_get("summary")?,
        run_id: row.try_get("run_id")?,
        reported_at: iso(row.try_get("created_at")?),
        superseded: episode < current,
    })
}
