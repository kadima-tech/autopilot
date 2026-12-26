//! What a run asks the user, and how the answer gets back to its work exactly once.

use anyhow::Result;
use autopilot_contracts::delegations::DelegationOutcome;
use autopilot_contracts::questions::{question_waiting, AgentQuestion, AgentQuestionInput, AGENT_QUESTION_ACTION};
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgExecutor, PgPool, Row as _};

use crate::db::stored_json;
use crate::domain::access_grants::request_approval;
use crate::domain::agent_tools::tool_run;
use crate::domain::hosted_commands::Reach;
use crate::domain::lease_fence::STOPPING_RUNS;
use crate::domain::projector::lock_workstream;
use crate::domain::review_handoffs::Moving;
use crate::domain::store::append_workstream;
use crate::domain::ticket_history::IN_PROGRESS_RUN_STATUSES;
use crate::domain::tool_approvals::Conversation;
use crate::domain::{approvals, delegations, owed_messages, signals};
use crate::stream;

const OVER: &str = "The run has already finished";
const CLOSED: &str = "The work was closed while it waited for the user's answer.";

/// That the workstream of the row `d` has a question whose answer goes on with the work: nobody answered it, or the
/// answer is on its way. An answer that no run has read yet has `answerOwed` in its scope.
macro_rules! open_question {
    () => {
        "exists (select 1 from approvals q where q.workstream_id = d.workstream_id and q.action = 'agent_question'
            and (q.status = 'pending' or q.scope->'answerOwed' = 'true'))"
    };
}
pub(crate) use open_question;

/// Whether an answer still goes on with this work.
pub async fn is_open(db: impl PgExecutor<'_>, workstream_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar(concat!("select ", open_question!(), " from (select $1::text as workstream_id) d")).bind(workstream_id).fetch_one(db).await
}

fn answer_view(row: &PgRow) -> Result<Value> {
    let (id, status, note): (String, String, Option<String>) = (row.try_get("id")?, row.try_get("status")?, row.try_get("note")?);
    let scope = stored_json(&row.try_get("scope")?);
    if status == "pending" {
        return Ok(json!({ "questionId": id, "status": "pending", "message": question_waiting(&id) }));
    }
    let option = scope["option"].as_i64();
    let answered = status == "approved";
    let told = AgentQuestion::of_scope(&scope).told(answered, option, note.as_deref());
    Ok(json!({ "questionId": id, "status": if answered { "answered" } else { "declined" }, "option": option, "note": note, "message": told }))
}

/// Gives the run that asked its answer. From then on the answer is the run's, so no message brings it again.
async fn read(tx: &mut PgConnection, run_id: &str, question: &PgRow) -> Result<Result<Value, String>> {
    let working: bool = sqlx::query_scalar("select status in ('leased','running') and finished_at is null from runs where id = $1").bind(run_id).fetch_one(&mut *tx).await?;
    if !working {
        return Ok(Err(OVER.into()));
    }
    sqlx::query("update approvals set scope = scope - 'answerOwed' where id = $1").bind(question.try_get::<String, _>("id")?).execute(tx).await?;
    Ok(Ok(answer_view(question)?))
}

/// Asks the user. A run that asks the same again gets the question it asked before, and its answer if there is one.
pub async fn ask(db: &PgPool, token: &str, input: &Value) -> Result<Result<Value, String>> {
    let input = match autopilot_contracts::parse::<AgentQuestionInput>(input) {
        Ok(input) => input,
        Err(error) => return Ok(Err(error.message().to_string())),
    };
    let run = match tool_run(db, token, OVER, None).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal.error)),
    };
    let question = input.asked();
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, &run.workstream_id).await?;
    let asked = sqlx::query("select * from approvals where run_id = $1 and action = $2 and scope->>'question' = $3 and scope->'options' = $4::jsonb order by requested_at desc limit 1")
        .bind(&run.run_id)
        .bind(AGENT_QUESTION_ACTION)
        .bind(&question.question)
        .bind(json!(question.options))
        .fetch_optional(&mut *tx)
        .await?;
    let answer = match asked {
        Some(asked) => read(&mut tx, &run.run_id, &asked).await?,
        None => {
            let id = request_approval(&mut tx, &run, AGENT_QUESTION_ACTION, &question.question, input.detail.as_deref().unwrap_or_default(), question.scope()).await?;
            stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
            Ok(json!({ "questionId": id, "status": "pending", "message": question_waiting(&id) }))
        }
    };
    tx.commit().await?;
    Ok(answer)
}

pub async fn read_answer(db: &PgPool, token: &str, id: &str) -> Result<Result<Value, String>> {
    let run = match tool_run(db, token, OVER, None).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal.error)),
    };
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, &run.workstream_id).await?;
    let asked = sqlx::query("select * from approvals where id = $1 and run_id = $2 and action = $3").bind(id).bind(&run.run_id).bind(AGENT_QUESTION_ACTION).fetch_optional(&mut *tx).await?;
    let answer = match asked {
        Some(asked) => read(&mut tx, &run.run_id, &asked).await?,
        None => Err("This run asked no such question.".into()),
    };
    tx.commit().await?;
    Ok(answer)
}

/// Stores the user's answer, which the run that asked reads, or the next one starts with when that one is over.
pub async fn answer(reach: &Reach<'_>, approval_id: &str, answered: bool, option: Option<i64>, note: Option<&str>, actor_id: &str) -> Result<Result<(), String>> {
    let Some(workstream_id) = sqlx::query_scalar::<_, Option<String>>("select workstream_id from approvals where id = $1").bind(approval_id).fetch_optional(reach.db).await?.flatten() else {
        return Ok(Err("Unknown workstream".into()));
    };
    let mut tx = reach.db.begin().await?;
    lock_workstream(&mut tx, &workstream_id).await?;
    let row = sqlx::query("select a.scope, a.run_id, w.archived from approvals a join workstreams w on w.id = a.workstream_id where a.id = $1 and a.status = 'pending'")
        .bind(approval_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(row) = row else { return Ok(Err("Approval already resolved".into())) };
    if row.try_get("archived")? {
        return Ok(Err("The work that asked this is closed.".into()));
    }
    let question = AgentQuestion::of_scope(&stored_json(&row.try_get("scope")?));
    let option = option.filter(|_| answered);
    if let Some(problem) = answered.then(|| question.problem(option, note)).flatten() {
        return Ok(Err(problem));
    }
    let run_id: Option<String> = row.try_get("run_id")?;
    let details = option.map(|option| vec![("option", json!(option)), ("answer", json!(question.answer(Some(option), None)))]).unwrap_or_default();
    let given = approvals::Answer { approval_id, run_id: run_id.as_deref(), approved: answered, note, details, actor_id };
    approvals::answer(&mut tx, Some(&Conversation::Workstream(workstream_id.clone())), given, Vec::new()).await?;
    sqlx::query("update approvals set scope = scope || jsonb_build_object('answerOwed', true, 'option', $2::bigint) where id = $1").bind(approval_id).bind(option).execute(&mut *tx).await?;
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    tx.commit().await?;
    signals::look_again();
    Ok(Ok(()))
}

/// The answers `q` whose run is over, so that none will read them.
fn unread() -> String {
    format!(
        "q.action = 'agent_question' and q.scope->'answerOwed' = 'true'
         and not exists (select 1 from runs r where r.id = q.run_id and (r.status = any($1) or r.id in ({STOPPING_RUNS})))"
    )
}

fn in_progress() -> Vec<String> {
    IN_PROGRESS_RUN_STATUSES.map(String::from).to_vec()
}

/// Turns the answers that no run will read any more into messages, which start the next one.
pub async fn hand_over(tx: &mut PgConnection, workstream_id: &str) -> Result<()> {
    lock_workstream(tx, workstream_id).await?;
    let found = sqlx::query(&format!("select q.* from approvals q where {} and q.workstream_id = $2 order by q.resolved_at, q.id", unread()))
        .bind(in_progress())
        .bind(workstream_id)
        .fetch_all(&mut *tx)
        .await?;
    to_messages(tx, workstream_id, &found).await
}

async fn to_messages(tx: &mut PgConnection, workstream_id: &str, found: &[PgRow]) -> Result<()> {
    for row in found {
        let question = AgentQuestion::of_scope(&stored_json(&row.try_get("scope")?));
        let told = answer_view(row)?["message"].as_str().unwrap_or_default().to_string();
        let message = json!({ "runId": row.try_get::<Option<String>, _>("run_id")?, "text": question.delivered(&told), "attachments": [] });
        let actor = row.try_get::<Option<String>, _>("resolved_by")?.unwrap_or_else(|| "user".into());
        for seq in append_workstream(tx, workstream_id, &[("user.message", message)], &actor).await? {
            owed_messages::owe(tx, workstream_id, seq).await?;
        }
        sqlx::query("update approvals set scope = scope - 'answerOwed' where id = $1").bind(row.try_get::<String, _>("id")?).execute(&mut *tx).await?;
    }
    Ok(())
}

/// Hands over the answers that came after their run was over, or that a restart left.
pub async fn sweep(db: &PgPool) -> Result<()> {
    let waiting: Vec<String> = sqlx::query_scalar(&format!("select distinct q.workstream_id from approvals q where {} and q.workstream_id is not null", unread())).bind(in_progress()).fetch_all(db).await?;
    for workstream_id in waiting {
        let Some(_held) = Moving::unless_held(&workstream_id) else { continue };
        let mut tx = db.begin().await?;
        hand_over(&mut tx, &workstream_id).await?;
        tx.commit().await?;
    }
    Ok(())
}

/// The user stopped the work or closed it, so it waits for no answer. One that no run has read stays as a message.
pub async fn withdraw(tx: &mut PgConnection, workstream_id: &str) -> Result<()> {
    lock_workstream(tx, workstream_id).await?;
    let found = sqlx::query("select * from approvals where workstream_id = $1 and action = $2 and scope->'answerOwed' = 'true' order by resolved_at, id")
        .bind(workstream_id)
        .bind(AGENT_QUESTION_ACTION)
        .fetch_all(&mut *tx)
        .await?;
    let asked = is_open(&mut *tx, workstream_id).await?;
    to_messages(tx, workstream_id, &found).await?;
    approvals::withdraw(tx, workstream_id, None, AGENT_QUESTION_ACTION).await?;
    if asked {
        delegations::not_handed_on(tx, workstream_id, DelegationOutcome::Cancelled, CLOSED).await?;
    }
    Ok(())
}
