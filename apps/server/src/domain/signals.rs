//! User actions recorded as `signals` rows, delivered once, in order, to the workstream types they touch ([`reaction`]) and to subscribed plugin containers.

use std::sync::OnceLock;
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::views::WorkstreamKind;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use tokio::sync::Notify;

use crate::domain::hosted_commands::{Core, Reach};
use crate::domain::store::archive_if_finished;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalKind {
    PrMerged,
    PrClosed,
    TicketMoved,
    DesignApproved,
}

impl SignalKind {
    pub const ALL: [SignalKind; 4] = [SignalKind::PrMerged, SignalKind::PrClosed, SignalKind::TicketMoved, SignalKind::DesignApproved];

    /// The name a plugin subscribes to.
    pub const fn as_str(self) -> &'static str {
        match self {
            SignalKind::PrMerged => "signal.pr.merged",
            SignalKind::PrClosed => "signal.pr.closed",
            SignalKind::TicketMoved => "signal.ticket.moved",
            SignalKind::DesignApproved => "signal.design.approved",
        }
    }

    pub fn from_wire(value: &str) -> Option<SignalKind> {
        SignalKind::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Subject,
    /// A step workstream whose node turn judges the subject, such as its review.
    Attached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    /// Archive unless a run is live, commits are unpushed or someone restored it after it finished.
    Archive,
    /// Cancel its turn, which archives it.
    Cancel,
    Continue,
    Ignore,
}

/// Anything not named here is ignored, so a signal never stops work its type does not claim.
pub fn reaction(kind: WorkstreamKind, role: Role, signal: SignalKind) -> Reaction {
    use Reaction::*;
    use SignalKind::*;
    match (kind, role, signal) {
        (WorkstreamKind::Work | WorkstreamKind::Investigation, Role::Subject, PrMerged | PrClosed) => Archive,
        (WorkstreamKind::Review, Role::Attached, PrMerged | PrClosed) => Cancel,
        // Tech debt is found after a merge: the merge is what it works on.
        (WorkstreamKind::Debt, Role::Attached, PrMerged) => Continue,
        _ => Ignore,
    }
}

pub struct Signal {
    pub kind: SignalKind,
    pub project_id: Option<String>,
    pub workstream_id: Option<String>,
    pub task_id: Option<String>,
    pub payload: Value,
    pub actor_id: String,
}

fn wake() -> &'static Notify {
    static WAKE: OnceLock<Notify> = OnceLock::new();
    WAKE.get_or_init(Notify::new)
}

/// Delivered once `tx` commits; the project defaults to the workstream's or the ticket's.
pub async fn record(tx: &mut PgConnection, signal: &Signal) -> sqlx::Result<i64> {
    let seq: i64 = sqlx::query_scalar(
        "insert into signals (kind, project_id, workstream_id, task_id, payload, actor_id)
         values ($1,
                 coalesce($2, (select project_id from workstreams where id = $3), (select project_id from project_tasks where id = $4)),
                 $3, $4, $5::jsonb, $6)
         returning seq",
    )
    .bind(signal.kind.as_str())
    .bind(&signal.project_id)
    .bind(&signal.workstream_id)
    .bind(&signal.task_id)
    .bind(&signal.payload)
    .bind(&signal.actor_id)
    .fetch_one(&mut *tx)
    .await?;
    wake().notify_one();
    Ok(seq)
}

/// For an action already committed.
pub async fn record_now(db: &PgPool, signal: &Signal) -> sqlx::Result<i64> {
    let mut conn = db.acquire().await?;
    record(&mut conn, signal).await
}

/// Merged or closed, once, on the reading that first says so.
pub fn change_signal(before: Option<&Value>, after: Option<&Value>) -> Option<SignalKind> {
    let state = |reading: Option<&Value>| -> (bool, bool) {
        let Some(reading) = reading else { return (false, false) };
        let state = reading.get("state").and_then(Value::as_str);
        let merged = autopilot_contracts::workstream_presentation::change_merged(state, reading.get("merged").and_then(Value::as_bool).unwrap_or(false));
        let closed = !merged && state.is_some_and(|state| state.eq_ignore_ascii_case("closed"));
        (merged, closed)
    };
    let (was_merged, was_closed) = state(before);
    let (merged, closed) = state(after);
    if merged && !was_merged {
        Some(SignalKind::PrMerged)
    } else if closed && !was_closed && !was_merged {
        Some(SignalKind::PrClosed)
    } else {
        None
    }
}

async fn pending(db: &PgPool, limit: i64) -> sqlx::Result<Vec<(i64, String, Option<String>, Option<String>, Option<String>, Value, String)>> {
    sqlx::query_as("select seq, kind, project_id, workstream_id, task_id, payload, actor_id from signals where delivered_at is null order by seq asc limit $1")
        .bind(limit)
        .fetch_all(db)
        .await
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub archived: Vec<String>,
    pub cancelled: Vec<String>,
    pub continued: Vec<String>,
    pub plugins: Vec<String>,
}

/// Each signal is marked delivered even when a subscriber failed, so one bad handler cannot hold the rest back.
pub async fn deliver_pending(reach: &Reach<'_>) -> Result<Vec<Delivery>> {
    let mut done = Vec::new();
    loop {
        let batch = pending(reach.db, 50).await?;
        if batch.is_empty() {
            return Ok(done);
        }
        for (seq, kind, project_id, workstream_id, task_id, payload, actor_id) in batch {
            let claimed = sqlx::query("update signals set delivered_at = now() where seq = $1 and delivered_at is null").bind(seq).execute(reach.db).await?.rows_affected();
            if claimed == 0 {
                continue;
            }
            let Some(kind) = SignalKind::from_wire(&kind) else { continue };
            let signal = Signal { kind, project_id, workstream_id, task_id, payload, actor_id };
            // Delivered acting as the profile whose work it is about, so what it starts uses that profile's configuration.
            let about = signal.workstream_id.clone().or_else(|| signal.project_id.clone()).unwrap_or_default();
            match crate::profile_scope::for_owner(reach.db, &about, deliver(reach, &signal)).await.map_err(anyhow::Error::from).and_then(|delivered| delivered) {
                Ok(delivery) => done.push(delivery),
                Err(err) => eprintln!("[server] signal {} #{seq} could not be delivered: {err:#}", kind.as_str()),
            }
        }
    }
}

async fn deliver(reach: &Reach<'_>, signal: &Signal) -> Result<Delivery> {
    let mut delivery = match &signal.workstream_id {
        Some(subject) => react(reach, subject, signal.kind).await?,
        None => Delivery::default(),
    };
    if let Some(project_id) = &signal.project_id {
        delivery.plugins = deliver_to_plugins(reach, project_id, signal).await;
    }
    Ok(delivery)
}

async fn react(reach: &Reach<'_>, subject: &str, signal: SignalKind) -> Result<Delivery> {
    let mut delivery = Delivery::default();
    for (id, kind, role) in touched(reach.db, subject).await? {
        match reaction(kind, role, signal) {
            Reaction::Archive => {
                if archive_if_finished(reach.db, &id).await? {
                    delivery.archived.push(id);
                }
            }
            Reaction::Cancel => {
                let reason = cancel_reason(signal);
                let ended = crate::domain::node_turns::cancel_where(reach.db, reach.host, reach.hub, "step_workstream_id = $1", &id, reason).await?;
                delivery.cancelled.extend(ended);
                if archive_if_finished(reach.db, &id).await? {
                    delivery.archived.push(id);
                }
            }
            Reaction::Continue => delivery.continued.push(id),
            Reaction::Ignore => {}
        }
    }
    Ok(delivery)
}

/// One-off boot cleanup after `store::archive_finished_workstreams`: merged work whose review step still waits reacts as a merge signal would have made it; plugins are not told.
pub async fn settle_merged_before_signals(reach: &Reach<'_>) -> Result<Vec<String>> {
    let subjects: Vec<String> = sqlx::query_scalar(
        "select distinct n.workstream_id from node_turns n
           join workstreams w on w.id = n.workstream_id
           join workstreams s on s.id = n.step_workstream_id
          where n.status in ('queued','leased','running') and s.kind = 'review'
            and (w.status = 'done' or coalesce(w.pr_status->>'merged', 'false') = 'true' or lower(coalesce(w.pr_status->>'state', '')) = 'merged')
          order by n.workstream_id",
    )
    .fetch_all(reach.db)
    .await?;
    for subject in &subjects {
        react(reach, subject, SignalKind::PrMerged).await?;
    }
    Ok(subjects)
}

fn cancel_reason(kind: SignalKind) -> &'static str {
    match kind {
        SignalKind::PrMerged => "The change request was merged, so it needs no review.",
        SignalKind::PrClosed => "The change request was closed without merging, so it needs no review.",
        _ => "The user's action made this step unnecessary.",
    }
}

async fn touched(db: &PgPool, subject: &str) -> sqlx::Result<Vec<(String, WorkstreamKind, Role)>> {
    let mut found = Vec::new();
    let kind: Option<Option<String>> = sqlx::query_scalar("select kind from workstreams where id = $1").bind(subject).fetch_optional(db).await?;
    let Some(kind) = kind else { return Ok(found) };
    found.push((subject.to_string(), WorkstreamKind::from_stored(kind.as_deref()), Role::Subject));
    let rows = sqlx::query(
        "select distinct w.id, w.kind from node_turns n join workstreams w on w.id = n.step_workstream_id
          where n.workstream_id = $1 and w.id <> $1 order by w.id",
    )
    .bind(subject)
    .fetch_all(db)
    .await?;
    for row in rows {
        let id: String = row.try_get("id")?;
        let kind: Option<String> = row.try_get("kind")?;
        found.push((id, WorkstreamKind::from_stored(kind.as_deref()), Role::Attached));
    }
    Ok(found)
}

/// A failing handler is logged; the others still run.
async fn deliver_to_plugins(reach: &Reach<'_>, project_id: &str, signal: &Signal) -> Vec<String> {
    let event = signal.kind.as_str();
    let agents = reach.host.subscribed_agents(event);
    if agents.is_empty() {
        return Vec::new();
    }
    let mut payload = match &signal.payload {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    payload.insert("signal".into(), json!(event));
    payload.insert("projectId".into(), json!(project_id));
    if let Some(id) = &signal.workstream_id {
        payload.entry("workstreamId").or_insert_with(|| json!(id));
    }
    if let Some(id) = &signal.task_id {
        payload.entry("taskId").or_insert_with(|| json!(id));
    }
    payload.insert("actorId".into(), json!(signal.actor_id));
    let payload = Value::Object(payload);
    let mut delivered = Vec::new();
    for agent in agents {
        let node = match crate::plugins::native::project_node(reach.db, project_id, &agent).await {
            Ok(Some(node)) => node,
            Ok(None) => continue,
            Err(err) => {
                eprintln!("[server] could not read the workflow of {project_id} for {event}: {err:#}");
                continue;
            }
        };
        let to = serde_json::to_value(&node).unwrap_or(Value::Null);
        let delivery = json!({ "trigger": event, "signal": true, "from": null, "to": to, "agent": agent, "config": to.get("config").cloned().unwrap_or_else(|| json!({})) });
        match reach.host.workflow_event(&agent, event, project_id, &payload, &delivery).await {
            Ok(_) => delivered.push(agent),
            Err(err) => eprintln!("[server] {agent} failed on {event}: {}", err.message),
        }
    }
    delivered
}

fn dispatch_interval() -> Duration {
    let ms = std::env::var("AUTOPILOT_SIGNAL_POLL_MS").ok().and_then(|value| value.trim().parse::<u64>().ok()).filter(|ms| *ms > 0).unwrap_or(5_000);
    Duration::from_millis(ms)
}

/// Also polls on a timer for signals a crash or another process left behind.
pub fn start_dispatch(core: Core) {
    crate::profile_scope::spawn(async move {
        loop {
            if let Err(err) = deliver_pending(&core.reach()).await {
                eprintln!("[server] signal delivery failed: {err:#}");
            }
            let _ = tokio::time::timeout(dispatch_interval(), wake().notified()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merge_archives_work_cancels_its_review_and_keeps_tech_debt_going() {
        assert_eq!(reaction(WorkstreamKind::Work, Role::Subject, SignalKind::PrMerged), Reaction::Archive);
        assert_eq!(reaction(WorkstreamKind::Review, Role::Attached, SignalKind::PrMerged), Reaction::Cancel);
        assert_eq!(reaction(WorkstreamKind::Debt, Role::Attached, SignalKind::PrMerged), Reaction::Continue);
        assert_eq!(reaction(WorkstreamKind::Discovery, Role::Attached, SignalKind::PrMerged), Reaction::Ignore);
    }

    #[test]
    fn signals_a_type_does_not_claim_leave_its_work_alone() {
        for kind in [WorkstreamKind::Work, WorkstreamKind::Investigation, WorkstreamKind::Discovery, WorkstreamKind::Review, WorkstreamKind::Debt] {
            for role in [Role::Subject, Role::Attached] {
                for signal in [SignalKind::TicketMoved, SignalKind::DesignApproved] {
                    assert_eq!(reaction(kind, role, signal), Reaction::Ignore, "{kind:?} {role:?} {signal:?}");
                }
            }
        }
        // A review is cancelled only for the work it judges, never as the subject.
        assert_eq!(reaction(WorkstreamKind::Review, Role::Subject, SignalKind::PrMerged), Reaction::Ignore);
        assert_eq!(reaction(WorkstreamKind::Debt, Role::Attached, SignalKind::PrClosed), Reaction::Ignore);
    }

    #[test]
    fn a_reading_signals_a_merge_or_a_close_once() {
        let open = json!({ "state": "open", "merged": false });
        let merged = json!({ "state": "closed", "merged": true });
        let closed = json!({ "state": "closed", "merged": false });
        assert_eq!(change_signal(Some(&open), Some(&merged)), Some(SignalKind::PrMerged));
        assert_eq!(change_signal(None, Some(&json!({ "state": "merged" }))), Some(SignalKind::PrMerged));
        assert_eq!(change_signal(Some(&merged), Some(&merged)), None);
        assert_eq!(change_signal(Some(&open), Some(&closed)), Some(SignalKind::PrClosed));
        assert_eq!(change_signal(Some(&closed), Some(&closed)), None);
        assert_eq!(change_signal(Some(&merged), Some(&closed)), None);
        assert_eq!(change_signal(Some(&open), Some(&open)), None);
    }

    #[test]
    fn every_signal_has_one_name() {
        for kind in SignalKind::ALL {
            assert_eq!(SignalKind::from_wire(kind.as_str()), Some(kind));
        }
    }
}
