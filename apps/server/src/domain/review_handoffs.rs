use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::delegations::{DelegationOutcome, DelegationReview, EarlierRound, PersonDecision, PersonReview, ReviewStage};
use autopilot_contracts::project_workflow::project_workflow;
use autopilot_contracts::workflow_events::route_workflow_event;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::iso;
use crate::domain::agent_threads::QUESTION_RUN_MODE;
use crate::domain::ci_responder::clip;
use crate::domain::delegations::Reviewed;
use crate::domain::hosted_commands::{Core, Reach};
use crate::domain::ids::new_id;
use crate::domain::projector::lock_workstream;
use crate::domain::workflow_dispatch::change_update_event;
use crate::domain::workstream_lifecycle::{self as lifecycle, text};
use crate::domain::workstream_messages::{message_workstream, Message};
use crate::domain::{delegations, node_turns, usage_limit, workstream_steps};
use crate::plugins::native::plugin_enabled;
use crate::plugins::review::{ReviewSettings, REVIEW_ACTOR, REVIEW_AGENT, REVIEW_PLUGIN_ID};

const TICK: Duration = Duration::from_secs(3);
/// How often one round's review is started before a person gets the change.
const ATTEMPTS: i32 = 3;
/// How long a step that keeps failing is tried again before a person gets the change.
const GIVE_UP_MINUTES: i32 = 10;

/// How much of a verdict and of all the rounds before it a report quotes.
const SAID_CHARS: usize = 2_200;
const EARLIER_CHARS: usize = 1_000;

/// The stages in which the delegation is not over.
macro_rules! open_stages {
    () => {
        "('opening','reviewing','returning')"
    };
}
pub const OPEN: &str = open_stages!();
/// The stages in which the change is the user's: to merge once it is approved, or to decide on.
macro_rules! users_stages {
    () => {
        "('approved','needs_person','out_of_rounds')"
    };
}
/// Whether review holds the work of the delegation `d`.
macro_rules! in_review {
    () => {
        concat!("exists (select 1 from review_handoffs h where h.workstream_id = d.workstream_id and h.stage in ", open_stages!(), ")")
    };
}
pub const IN_REVIEW: &str = in_review!();
/// Whether the delegation `d` is open with neither a run nor a review working on it.
pub const UNSTARTED: &str = concat!("d.run_id is null and d.ended_at is null and not ", in_review!());

/// Whether the change of the handoff `h` of the workstream `w` still waits on the user, who merges it or decides on it.
pub const AWAITS_THE_USER: &str = concat!(
    "h.stage in ",
    users_stages!(),
    " and h.resolved_at is null and not w.archived
       and coalesce(w.pr_status->>'merged', 'false') <> 'true' and lower(coalesce(w.pr_status->>'state', '')) not in ('merged','closed')
       and not exists (select 1 from runs r where r.workstream_id = h.workstream_id and r.id <> h.run_id and r.mode is distinct from 'question' and r.created_at > h.updated_at)"
);

/// The latest thing a person decided about the handoff `h`, as `p`.
pub const PERSONS_WORD: &str = "left join lateral (select * from person_reviews where handoff_id = h.id order by created_at desc, id desc limit 1) p on true";

/// The workstreams whose handoff a task of this process is moving on, so the sweep leaves them alone.
static MOVING: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

pub struct Moving(String);

fn moving() -> MutexGuard<'static, Option<HashMap<String, usize>>> {
    MOVING.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Moving {
    pub fn hold(workstream_id: &str) -> Moving {
        *moving().get_or_insert_default().entry(workstream_id.to_string()).or_default() += 1;
        Moving(workstream_id.to_string())
    }

    pub fn unless_held(workstream_id: &str) -> Option<Moving> {
        let free = moving().as_ref().is_none_or(|held| !held.contains_key(workstream_id));
        free.then(|| Moving::hold(workstream_id))
    }
}

impl Drop for Moving {
    fn drop(&mut self) {
        let mut held = moving();
        let held = held.get_or_insert_default();
        if let Some(count) = held.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.0);
            }
        }
    }
}

/// The most rounds of review the change of a finished run gets, or `None` when the workflow sends it to no review agent.
pub async fn rounds_for(reach: &Reach<'_>, ws: &lifecycle::Row) -> Result<Option<i64>> {
    let remote: Option<Option<String>> = sqlx::query_scalar("select remote_url from repos where id = $1").bind(text(ws, "repo_id")).fetch_optional(reach.db).await?;
    let Some(remote) = remote.flatten().filter(|url| !url.is_empty()) else { return Ok(None) };
    if reach.host.forge_for_remote(&remote).is_none() || !plugin_enabled(reach.db, REVIEW_PLUGIN_ID).await? {
        return Ok(None);
    }
    let project_id = text(ws, "project_id");
    let Some(engineering) = lifecycle::engineering_node_id(reach.db, &project_id).await? else { return Ok(None) };
    crate::plugins::refresh_harness_registry(reach.db).await?;
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&project_id).fetch_optional(reach.db).await?.flatten();
    let workflow = project_workflow(&configuration.unwrap_or(Value::Null)).workflow;
    let event = if text(ws, "pr_url").is_empty() { "pr.opened" } else { change_update_event(&workflow, Some(&engineering)) };
    let review = route_workflow_event(&workflow, event, Some(&engineering)).into_iter().find(|delivery| delivery.from.is_some() && delivery.agent.as_deref() == Some(REVIEW_AGENT));
    Ok(review.map(|delivery| ReviewSettings::from_config(delivery.to.config.as_ref()).max_rounds))
}

/// The round after one that asked for changes is the next; one that other work cut short is held again. What a person
/// sends back starts over, so the review agent has all its rounds for it.
async fn next_round(tx: &mut PgConnection, workstream_id: &str) -> sqlx::Result<i32> {
    let last: Option<(String, i32, bool)> = sqlx::query_as(&format!(
        "select h.stage, h.round, p.id is not null from review_handoffs h {PERSONS_WORD} where h.workstream_id = $1 order by h.created_at desc, h.id desc limit 1"
    ))
    .bind(workstream_id)
    .fetch_optional(tx)
    .await?;
    Ok(match last {
        Some((stage, round, false)) if stage == "returned" => round + 1,
        Some((stage, round, _)) if stage == "superseded" => round,
        _ => 1,
    })
}

/// Records who ended the wait of a reviewed change on the user, and how, once it is over.
pub async fn release(tx: &mut PgConnection, workstream_id: &str, actor_id: &str) -> sqlx::Result<()> {
    sqlx::query(&format!(
        "update review_handoffs h set resolved_at = now(), resolved_by = $2,
                resolved_with = case when coalesce(w.pr_status->>'merged', 'false') = 'true' or lower(coalesce(w.pr_status->>'state', '')) = 'merged' or w.status = 'done' then 'merged'
                                     when lower(coalesce(w.pr_status->>'state', '')) = 'closed' then 'closed'
                                     when w.archived then 'archived' else 'changes_requested' end
           from workstreams w
          where w.id = h.workstream_id and h.workstream_id = $1 and h.stage in {} and h.resolved_at is null and not ({AWAITS_THE_USER})",
        users_stages!()
    ))
    .bind(workstream_id)
    .bind(actor_id)
    .execute(tx)
    .await
    .map(drop)
}

async fn insert(tx: &mut PgConnection, workstream_id: &str, run_id: &str, max_rounds: i64, turn_id: Option<&str>) -> Result<()> {
    sqlx::query(concat!(
        "update review_handoffs set resolved_at = now(), resolved_by = 'system', resolved_with = 'resolved' where workstream_id = $1 and resolved_at is null and stage in ",
        users_stages!()
    ))
        .bind(workstream_id)
        .execute(&mut *tx)
        .await?;
    let round = next_round(tx, workstream_id).await?;
    sqlx::query("insert into review_handoffs (id, workstream_id, run_id, round, max_rounds, stage, turn_id) values ($1,$2,$3,$4,$5,$6,$7)")
        .bind(new_id("rhand"))
        .bind(workstream_id)
        .bind(run_id)
        .bind(round)
        .bind(max_rounds as i32)
        .bind(if turn_id.is_some() { "reviewing" } else { "opening" })
        .bind(turn_id)
        .execute(tx)
        .await?;
    Ok(())
}

/// Hands a finished run's change to review instead of reporting it, in the transaction that records the run's ending.
pub async fn begin(tx: &mut PgConnection, workstream_id: &str, run_id: &str, max_rounds: i64) -> Result<()> {
    lock_workstream(tx, workstream_id).await?;
    let known: bool = sqlx::query_scalar("select exists (select 1 from review_handoffs where run_id = $1)").bind(run_id).fetch_one(&mut *tx).await?;
    if !known {
        delegations::hand_on(tx, run_id).await?;
        insert(tx, workstream_id, run_id, max_rounds, None).await?;
    }
    Ok(())
}

/// Another run works on the branch now, so a review of what it held decides nothing any more.
pub async fn run_started(tx: &mut PgConnection, workstream_id: &str, run_id: &str) -> sqlx::Result<()> {
    sqlx::query(&format!(
        "update review_handoffs set stage = case stage when 'returning' then 'returned' else 'superseded' end, updated_at = now()
          where workstream_id = $1 and run_id <> $2 and stage in {OPEN} and not exists (select 1 from runs where id = $2 and mode = $3)"
    ))
    .bind(workstream_id)
    .bind(run_id)
    .bind(QUESTION_RUN_MODE)
    .execute(tx)
    .await?;
    Ok(())
}

/// The review's comments wait for the run that works now, and the next one starts with them.
pub async fn returned(tx: &mut PgConnection, workstream_id: &str) -> sqlx::Result<()> {
    sqlx::query("update review_handoffs set stage = 'returned', updated_at = now() where workstream_id = $1 and stage = 'returning'").bind(workstream_id).execute(tx).await?;
    Ok(())
}

/// Queues a review turn and puts the workstream's change in its hands, or returns the turn that has it already.
pub async fn queue_review(db: &PgPool, turn: &Value, workstream_id: &str, max_rounds: i64) -> Result<String, String> {
    let fail = |err: anyhow::Error| format!("{err:#}");
    let mut tx = db.begin().await.map_err(|err| err.to_string())?;
    lock_workstream(&mut tx, workstream_id).await.map_err(|err| err.to_string())?;
    let open: Option<(String, Option<String>)> = sqlx::query_as(&format!("select stage, turn_id from review_handoffs where workstream_id = $1 and stage in {OPEN}"))
        .bind(workstream_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
    match open {
        Some((stage, Some(turn_id))) if stage == "reviewing" => return Ok(turn_id),
        Some((stage, _)) if stage == "returning" => return Err("The engineer is about to go on with the last review's comments.".into()),
        _ => {}
    }
    let turn_id = node_turns::insert_turn(&mut tx, turn).await?;
    if open.is_some() {
        sqlx::query("update review_handoffs set stage = 'reviewing', turn_id = $2, updated_at = now() where workstream_id = $1 and stage = 'opening'")
            .bind(workstream_id)
            .bind(&turn_id)
            .execute(&mut *tx)
            .await
            .map_err(|err| err.to_string())?;
    } else {
        let last: Option<(String, bool)> = sqlx::query_as(
            "select id, status in ('pending_approval','queued','leased','running','recovering') from runs
              where workstream_id = $1 and mode is distinct from $2 order by created_at desc limit 1",
        )
        .bind(workstream_id)
        .bind(QUESTION_RUN_MODE)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
        if matches!(last, Some((_, true))) {
            return Err("The engineer is at work on this change again. It is reviewed when that run ends.".into());
        }
        let run_id = last.map(|(id, _)| id);
        delegations::taken_up_for_review(&mut tx, workstream_id).await.map_err(|err| err.to_string())?;
        insert(&mut tx, workstream_id, &run_id.unwrap_or_default(), max_rounds, Some(&turn_id)).await.map_err(fail)?;
    }
    tx.commit().await.map_err(|err| err.to_string())?;
    workstream_steps::open_step(db, &turn_id).await;
    Ok(turn_id)
}

/// The round a workstream's open review is, and the most it can have.
pub async fn round_of(db: &PgPool, workstream_id: &str) -> sqlx::Result<Option<(i64, i64)>> {
    sqlx::query_as(&format!("select round::bigint, max_rounds::bigint from review_handoffs where workstream_id = $1 and stage in {OPEN}"))
        .bind(workstream_id)
        .fetch_optional(db)
        .await
}

/// The commit the review agent approved, while merging that change is the user's; the inner one is none when it was not recorded.
pub async fn approved_head(db: &PgPool, workstream_id: &str) -> sqlx::Result<Option<Option<String>>> {
    sqlx::query_scalar(&format!(
        "select h.reviewed_head from review_handoffs h join workstreams w on w.id = h.workstream_id
          where h.workstream_id = $1 and h.stage = 'approved' and {AWAITS_THE_USER} order by h.created_at desc, h.id desc limit 1"
    ))
    .bind(workstream_id)
    .fetch_optional(db)
    .await
}

/// Whether the changes of this workstream go through handoffs, so a signal from CI does not start a review of its own.
pub async fn knows(db: &PgPool, workstream_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("select exists (select 1 from review_handoffs where workstream_id = $1)").bind(workstream_id).fetch_one(db).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Goes back to the engineer with these comments.
    Return,
    Approved,
    OutOfRounds,
    NeedsPerson,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Decided {
    pub decision: Decision,
    pub said: String,
    /// What the engineer goes on with after a return.
    pub message: Option<String>,
    pub reviewed_head: Option<String>,
}

/// Which handoff a decision is about.
#[derive(Debug, Clone, Copy)]
pub enum Of<'a> {
    Turn(&'a str),
    /// The one of this workstream that is in this stage.
    At(&'a str, ReviewStage),
}

/// Records what became of a review and reports it, in one transaction. False when the handoff is past that already, or
/// other work replaced it. A turn that has no handoff decides for itself.
pub async fn decide(db: &PgPool, of: Of<'_>, decided: &Decided) -> Result<bool> {
    let ending = match decided.decision {
        Decision::Return => {
            let Of::Turn(turn_id) = of else { return Ok(false) };
            let moved = sqlx::query("update review_handoffs set stage = 'returning', feedback = $2, summary = $4, reviewed_head = $3, updated_at = now() where turn_id = $1 and stage = 'reviewing'")
                .bind(turn_id)
                .bind(&decided.message)
                .bind(&decided.reviewed_head)
                .bind(&decided.said)
                .execute(db)
                .await?;
            return Ok(moved.rows_affected() > 0 || !turn_known(db, turn_id).await?);
        }
        Decision::Approved => (ReviewStage::Approved, DelegationOutcome::Approved),
        Decision::OutOfRounds => (ReviewStage::OutOfRounds, DelegationOutcome::OutOfRounds),
        Decision::NeedsPerson => (ReviewStage::NeedsPerson, DelegationOutcome::NeedsPerson),
    };
    let ended = end(db, of, ending, &decided.said, decided.reviewed_head.as_deref()).await?;
    Ok(match of {
        Of::Turn(turn_id) => ended || !turn_known(db, turn_id).await?,
        Of::At(..) => ended,
    })
}

async fn turn_known(db: &PgPool, turn_id: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("select exists (select 1 from review_handoffs where turn_id = $1)").bind(turn_id).fetch_one(db).await
}

async fn end(db: &PgPool, of: Of<'_>, (stage, outcome): (ReviewStage, DelegationOutcome), said: &str, reviewed_head: Option<&str>) -> Result<bool> {
    let (turn_id, workstream_id, from) = match of {
        Of::Turn(turn_id) => (Some(turn_id), None, ReviewStage::Reviewing),
        Of::At(workstream_id, from) => (None, Some(workstream_id), from),
    };
    let found: Option<(String, String)> = sqlx::query_as("select id, workstream_id from review_handoffs where (turn_id = $1 or workstream_id = $2) and stage = $3")
        .bind(turn_id)
        .bind(workstream_id)
        .bind(from.as_str())
        .fetch_optional(db)
        .await?;
    let Some((id, workstream_id)) = found else { return Ok(false) };
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, &workstream_id).await?;
    let ended: Option<(String, i32)> = sqlx::query_as(
        "update review_handoffs set stage = $2, summary = $3, reviewed_head = coalesce($4, reviewed_head), updated_at = now()
          where id = $1 and stage = $5 returning run_id, round",
    )
    .bind(&id)
    .bind(stage.as_str())
    .bind(said)
    .bind(reviewed_head)
    .bind(from.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((run_id, round)) = ended else { return Ok(false) };
    let mut said = said.to_string();
    if matches!(outcome, DelegationOutcome::NeedsPerson | DelegationOutcome::OutOfRounds) {
        let of = [workstream_id.clone()];
        let earlier = latest(&mut tx, &of).await?.remove(&workstream_id).map(|review| review.earlier_rounds).unwrap_or_default();
        said = with_rounds(&said, &earlier);
    }
    delegations::reviewed(&mut tx, &workstream_id, &run_id, &Reviewed { outcome, said: &said, round, by_person: false }).await?;
    tx.commit().await?;
    Ok(true)
}

/// Ends an opening that put the change in nobody's hands: a person gets one that could not be opened, and a run
/// without a change to review is simply done.
pub async fn opened(db: &PgPool, workstream_id: &str, run_id: &str) -> Result<()> {
    let refused: Option<Option<String>> =
        sqlx::query_scalar("select payload->>'error' from events where run_id = $1 and type = 'change.failed' order by seq desc limit 1").bind(run_id).fetch_optional(db).await?;
    let ending = match &refused {
        Some(_) => (ReviewStage::NeedsPerson, DelegationOutcome::NeedsPerson),
        None => (ReviewStage::Unreviewed, DelegationOutcome::Done),
    };
    let said = refused.map(|error| format!("The change request could not be opened, so nothing is reviewed yet: {}", error.unwrap_or_default())).unwrap_or_default();
    end(db, Of::At(workstream_id, ReviewStage::Opening), ending, &said, None).await.map(drop)
}

/// Starts the same review again after its turn broke off. `None` when this round had its last try.
pub async fn try_again(db: &PgPool, turn_id: &str, next_id: &str, error: &str) -> Result<Option<String>> {
    if usage_limit::is_usage_limit(error) {
        return Ok(None);
    }
    let restarted = error == node_turns::RESTARTED;
    let mut tx = db.begin().await?;
    let kept = sqlx::query("update review_handoffs set turn_id = $2, attempts = attempts + $3, updated_at = now() where turn_id = $1 and stage = 'reviewing' and attempts + $3 < $4")
        .bind(turn_id)
        .bind(next_id)
        .bind(i32::from(!restarted))
        .bind(ATTEMPTS)
        .execute(&mut *tx)
        .await?;
    if kept.rows_affected() == 0 {
        return Ok(None);
    }
    node_turns::repeat_turn(&mut tx, turn_id, next_id).await?;
    tx.commit().await?;
    workstream_steps::open_step(db, next_id).await;
    Ok(Some(next_id.to_string()))
}

/// What a person did to the work while it was in review, when that settles it.
async fn settled_by_a_person(db: &PgPool, workstream_id: &str) -> sqlx::Result<Option<(DelegationOutcome, &'static str)>> {
    let state: Option<(bool, bool, bool)> = sqlx::query_as(
        "select coalesce(pr_status->>'merged', 'false') = 'true' or lower(coalesce(pr_status->>'state', '')) = 'merged',
                lower(coalesce(pr_status->>'state', '')) = 'closed', archived
           from workstreams where id = $1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    Ok(match state {
        Some((true, ..)) => Some((DelegationOutcome::Approved, "The change was merged before its review finished.")),
        Some((_, true, _)) => Some((DelegationOutcome::Cancelled, "The change request was closed before its review finished.")),
        Some((.., true)) => Some((DelegationOutcome::Cancelled, "The workstream was archived before its review finished.")),
        _ => None,
    })
}

/// The workstream whose open review this turn holds.
pub async fn reviewed_by(db: &PgPool, turn_id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("select workstream_id from review_handoffs where turn_id = $1 and stage = 'reviewing'").bind(turn_id).fetch_optional(db).await
}

/// A review turn was stopped: by what a person did to the change, or by someone who stopped the review itself.
pub async fn cancelled(db: &PgPool, turn_id: &str, reason: &str) -> Result<()> {
    let Some(workstream) = reviewed_by(db, turn_id).await? else { return Ok(()) };
    let (ending, said) = match settled_by_a_person(db, &workstream).await? {
        Some((outcome, said)) => ((ReviewStage::Settled, outcome), said.to_string()),
        None => ((ReviewStage::NeedsPerson, DelegationOutcome::NeedsPerson), format!("The review was stopped. {reason}")),
    };
    end(db, Of::Turn(turn_id), ending, &said, None).await.map(drop)
}

/// Moves on every handoff that nothing is working on: after a restart, or when a step failed.
pub async fn run(core: Core) {
    let since_boot = sqlx::query(&format!("update review_handoffs set updated_at = now() where stage in {OPEN}")).execute(&core.db).await;
    if let Err(err) = since_boot {
        eprintln!("[server] could not give the open reviews their time again: {err}");
    }
    loop {
        if let Err(err) = sweep(&core.reach()).await {
            eprintln!("[server] could not look for reviews to move on: {err:#}");
        }
        tokio::time::sleep(TICK).await;
    }
}

struct Waiting {
    workstream_id: String,
    run_id: String,
    stage: Option<ReviewStage>,
    turn_id: Option<String>,
    feedback: Option<String>,
    archived: bool,
    turn_over: bool,
    given_up: bool,
}

fn waiting(row: &PgRow) -> sqlx::Result<Waiting> {
    Ok(Waiting {
        workstream_id: row.try_get("workstream_id")?,
        run_id: row.try_get("run_id")?,
        stage: ReviewStage::from_wire(&row.try_get::<String, _>("stage")?),
        turn_id: row.try_get("turn_id")?,
        feedback: row.try_get("feedback")?,
        archived: row.try_get("archived")?,
        turn_over: row.try_get("turn_over")?,
        given_up: row.try_get("given_up")?,
    })
}

const WAITING: &str = concat!(
    "select h.workstream_id, h.run_id, h.stage, h.turn_id, h.feedback, w.archived, coalesce(n.status in ('completed','failed','cancelled'), true) as turn_over,
            greatest(h.updated_at, n.finished_at) < now() - make_interval(mins => $1) as given_up
       from review_handoffs h join workstreams w on w.id = h.workstream_id left join node_turns n on n.id = h.turn_id
      where (h.stage in ",
    open_stages!(),
    " and (h.stage <> 'reviewing' or w.archived or n.id is null or n.status in ('completed','failed','cancelled'))
             or h.stage = 'superseded' and n.status in ('queued','leased','running'))"
);

async fn sweep(reach: &Reach<'_>) -> Result<()> {
    let found: Vec<String> = sqlx::query_scalar(&format!("select workstream_id from ({WAITING}) found")).bind(GIVE_UP_MINUTES).fetch_all(reach.db).await?;
    for workstream_id in found {
        let Some(_held) = Moving::unless_held(&workstream_id) else { continue };
        let row = sqlx::query(&format!("{WAITING} and h.workstream_id = $2 order by h.created_at desc limit 1")).bind(GIVE_UP_MINUTES).bind(&workstream_id).fetch_optional(reach.db).await?;
        let Some(row) = row else { continue };
        let moved = crate::profile_scope::for_owner(reach.db, &workstream_id, Box::pin(move_on(reach, &waiting(&row)?))).await?;
        if let Err(err) = moved {
            eprintln!("[server] could not move the review of {workstream_id} on: {err:#}");
        }
    }
    Ok(())
}

async fn move_on(reach: &Reach<'_>, handoff: &Waiting) -> Result<()> {
    let db = reach.db;
    let Some(stage) = handoff.stage else { return Ok(()) };
    let id = handoff.workstream_id.as_str();
    if let (true, Some(turn_id)) = (stage == ReviewStage::Superseded || handoff.archived && !handoff.turn_over, &handoff.turn_id) {
        node_turns::cancel_where(db, reach.host, reach.hub, "id = $1", turn_id, "The work it reviews went on.").await?;
        return Ok(());
    }
    if handoff.archived {
        if let Some((outcome, said)) = settled_by_a_person(db, id).await? {
            end(db, Of::At(id, stage), (ReviewStage::Settled, outcome), said, None).await?;
        }
        return Ok(());
    }
    if handoff.given_up {
        let person = (ReviewStage::NeedsPerson, DelegationOutcome::NeedsPerson);
        end(db, Of::At(id, stage), person, "Autopilot could not move this review on; the server's log says why.", None).await?;
        return Ok(());
    }
    match stage {
        ReviewStage::Opening => {
            let (Some(run), Some(ws)) = (lifecycle::row(db, "runs", &handoff.run_id).await?, lifecycle::row(db, "workstreams", id).await?) else { return Ok(()) };
            open(reach, &run, &ws).await
        }
        ReviewStage::Reviewing => match &handoff.turn_id {
            Some(turn_id) => node_turns::tell_handler(db, reach.host, turn_id).await,
            None => Ok(()),
        },
        ReviewStage::Returning => match send_back(reach, id, handoff.feedback.as_deref().unwrap_or_default()).await? {
            Ok(()) => Ok(()),
            Err(why) => not_returned(db, id, &why).await,
        },
        _ => Ok(()),
    }
}

/// Opens or updates the change request of a run in review, which delivers it to the review agent.
pub async fn open(reach: &Reach<'_>, run: &lifecycle::Row, ws: &lifecycle::Row) -> Result<()> {
    let (run_id, workstream_id) = (text(run, "id"), text(ws, "id"));
    if let Err(err) = lifecycle::auto_open_change(reach, run, ws, true, true).await {
        lifecycle::record_change_failure(reach.db, &run_id, &workstream_id, &format!("{err:#}"), true).await?;
    }
    opened(reach.db, &workstream_id, &run_id).await
}

/// Starts the engineer on a review's comments.
pub async fn send_back(reach: &Reach<'_>, workstream_id: &str, message: &str) -> Result<Result<(), String>> {
    let Some(hub) = reach.hub else { return Ok(Err("No computers are connected.".into())) };
    let message = Message { workstream_id, text: message, attachments: &[], actor_id: REVIEW_ACTOR, interrupt: false, mode: "work", annotation: Map::new(), pending_id: None };
    let sent = message_workstream(hub, message).await?.map(drop);
    if sent.is_ok() {
        workstream_steps::link_review_return(reach.db, workstream_id).await?;
    }
    Ok(sent)
}

/// A person gets the change whose comments did not reach the engineer.
pub async fn not_returned(db: &PgPool, workstream_id: &str, why: &str) -> Result<()> {
    let asked: Option<(bool, Option<String>)> =
        sqlx::query_as(&format!("select p.id is not null, coalesce(p.comments, h.summary, h.feedback) from review_handoffs h {PERSONS_WORD} where h.workstream_id = $1 and h.stage = 'returning'"))
            .bind(workstream_id)
            .fetch_optional(db)
            .await?;
    let (by_person, findings) = asked.unwrap_or_default();
    let who = if by_person { "A person" } else { "The review" };
    let said = format!("{who} asked for changes, but the engineer could not go on with them: {why}\n\n{}", findings.unwrap_or_default());
    end(db, Of::At(workstream_id, ReviewStage::Returning), (ReviewStage::NeedsPerson, DelegationOutcome::NeedsPerson), said.trim(), None).await.map(drop)
}

fn person_of(row: &PgRow) -> Result<Option<PersonReview>> {
    let Some(decision) = row.try_get::<Option<String>, _>("person_decision")? else { return Ok(None) };
    Ok(Some(PersonReview {
        decision: PersonDecision::from_wire(&decision).ok_or_else(|| anyhow::anyhow!("a person's review has a decision this server does not know"))?,
        head: row.try_get("person_head")?,
        comments: row.try_get("person_comments")?,
        decided_at: iso(row.try_get("person_decided_at")?),
    }))
}

/// The latest review of each of these workstreams, with the rounds before it that sent the same work back.
pub async fn latest(db: &mut PgConnection, workstream_ids: &[String]) -> Result<HashMap<String, DelegationReview>> {
    let rows = sqlx::query(&format!(
        "select h.*, p.decision as person_decision, p.head as person_head, p.comments as person_comments, p.created_at as person_decided_at
           from review_handoffs h {PERSONS_WORD} where h.workstream_id = any($1) order by h.workstream_id, h.created_at desc, h.id desc"
    ))
    .bind(workstream_ids)
    .fetch_all(db)
    .await?;
    let mut found = HashMap::new();
    for handoffs in rows.chunk_by(|a, b| a.get::<&str, _>("workstream_id") == b.get::<&str, _>("workstream_id")) {
        let mut read = Vec::new();
        for row in handoffs {
            let stage: String = row.try_get("stage")?;
            let stage = ReviewStage::from_wire(&stage).ok_or_else(|| anyhow::anyhow!("a review has a stage this server does not know"))?;
            if !read.is_empty() && (!matches!(stage, ReviewStage::Returned | ReviewStage::Superseded) || person_of(row)?.is_some()) {
                break;
            }
            read.push((
                stage,
                EarlierRound {
                    round: row.try_get::<i32, _>("round")?.into(),
                    reviewed_head: row.try_get("reviewed_head")?,
                    summary: row.try_get::<Option<String>, _>("summary")?.filter(|said| !said.is_empty()).or(row.try_get("feedback")?),
                },
            ));
        }
        let mut read = read.into_iter();
        let Some((stage, last)) = read.next() else { continue };
        let mut earlier_rounds: Vec<EarlierRound> = read.filter(|(stage, _)| *stage == ReviewStage::Returned).map(|(_, round)| round).collect();
        earlier_rounds.reverse();
        let max_rounds = handoffs[0].try_get::<i32, _>("max_rounds")?.into();
        let review = DelegationReview { stage, round: last.round, max_rounds, reviewed_head: last.reviewed_head, summary: last.summary, person: person_of(&handoffs[0])?, earlier_rounds };
        found.insert(handoffs[0].try_get("workstream_id")?, review);
    }
    Ok(found)
}

/// What a report says of a review that took more than one round. The parts are clipped so that the project manager,
/// who reads the first 4000 characters, sees every round.
fn with_rounds(said: &str, earlier: &[EarlierRound]) -> String {
    if earlier.is_empty() {
        return said.to_string();
    }
    let each = EARLIER_CHARS / earlier.len();
    let rounds: Vec<String> = earlier
        .iter()
        .map(|round| {
            let asked = round.summary.as_deref().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
            format!("- Round {} asked for changes: {}", round.round, clip(&asked, each))
        })
        .collect();
    format!("{}\n\nEarlier rounds:\n{}", clip(said, SAID_CHARS), rounds.join("\n"))
}

/// The payload of a finished run's `run.completed` and its place in the log.
pub async fn completion_of(tx: &mut PgConnection, run_id: &str) -> sqlx::Result<(Value, i64)> {
    let found: Option<(Value, i64)> =
        sqlx::query_as("select payload, seq from events where run_id = $1 and type = 'run.completed' order by seq desc limit 1").bind(run_id).fetch_optional(tx).await?;
    Ok(found.map_or_else(|| (json!({ "runId": run_id }), 0), |(payload, seq)| (crate::db::stored_json(&payload), seq)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_shows_every_round_within_what_the_project_manager_reads() {
        assert_eq!(with_rounds(&"x".repeat(5_000), &[]).len(), 5_000, "one round is quoted as it is");
        let earlier: Vec<EarlierRound> = (1..=9).map(|round| EarlierRound { round, reviewed_head: None, summary: Some(format!("Fix\n{round}. {}", "y".repeat(9_000))) }).collect();
        let report = with_rounds(&"x".repeat(5_000), &earlier);
        assert!(report.chars().count() < 4_000, "{}", report.chars().count());
        for round in 1..=9 {
            assert!(report.contains(&format!("- Round {round} asked for changes: Fix {round}.")), "{report}");
        }
    }
}
