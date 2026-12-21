mod support;

use std::future::{poll_fn, Future};
use std::str::FromStr;
use std::task::Poll;
use std::time::Duration;

use autopilot_server::domain::lease_fence::{adopt, expire, open_lease, NewLease, Running};
use autopilot_server::domain::store::append_workstream;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;

use support::Database;

const RUN: &str = "run_interrupted";
const WORKSTREAM: &str = "ws_interrupted";

async fn pool_named(url: &str, name: &str, connections: u32) -> PgPool {
    let options = PgConnectOptions::from_str(url).unwrap().application_name(name);
    PgPoolOptions::new().max_connections(connections).connect_with(options).await.unwrap()
}

async fn run_status(db: &PgPool) -> String {
    sqlx::query_scalar("select status from runs where id = $1").bind(RUN).fetch_one(db).await.unwrap()
}

async fn dispatch(db: &PgPool, runtime_id: &str) -> Option<i32> {
    if !matches!(run_status(db).await.as_str(), "queued" | "recovering") {
        return None;
    }
    let lease_id = format!("lease_{runtime_id}_{}", rand_suffix());
    let lease = NewLease { lease_id: &lease_id, run_id: RUN, runtime_id, tool_token: None, incarnation: None, git: None };
    let epoch = open_lease(db, &lease).await.unwrap()?;
    let mut tx = db.begin().await.unwrap();
    let leased = json!({ "runId": RUN, "runtimeId": runtime_id, "epoch": epoch, "branch": "feature/interrupted", "worktree": "" });
    append_workstream(&mut tx, WORKSTREAM, &[("run.leased", leased)], "system").await.unwrap();
    sqlx::query("update runs set runtime_id = $2 where id = $1").bind(RUN).bind(runtime_id).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    Some(epoch)
}

fn rand_suffix() -> u32 {
    let mut random = [0u8; 4];
    getrandom::getrandom(&mut random).unwrap();
    u32::from_le_bytes(random)
}

async fn wait_on_lock(db: &PgPool, name: &str) {
    for _ in 0..400 {
        let waiting: bool = sqlx::query_scalar("select exists (select 1 from pg_stat_activity where application_name = $1 and wait_event_type = 'Lock')")
            .bind(name)
            .fetch_one(db)
            .await
            .unwrap();
        if waiting {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{name} never waited on the lease row");
}

#[tokio::test(flavor = "multi_thread")]
async fn adopt_and_expire_racing_on_one_lapsed_lease_interrupt_the_run_once() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    autopilot_server::db::apply_schema(&db).await.unwrap();
    for statement in [
        "insert into projects (id, name, slug) values ('proj_interrupted', 'Interrupted', 'interrupted')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_interrupted', 'proj_interrupted', 'Interrupted', 'feature/interrupted')",
        "insert into tasks (id, workstream_id, title) values ('task_interrupted', 'ws_interrupted', 'Task')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_interrupted', 'task_interrupted', 'ws_interrupted', 'scripted', 'queued')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    assert_eq!(dispatch(&db, "rt_w1").await, Some(1));
    assert_eq!(run_status(&db).await, "leased");
    sqlx::query("update leases set expires_at = now() - interval '1 second' where run_id = $1").bind(RUN).execute(&db).await.unwrap();

    let expiring = pool_named(&database.url, "lease_expire", 4).await;
    let adopting = pool_named(&database.url, "lease_adopt", 1).await;

    let mut holding = db.begin().await.unwrap();
    sqlx::query("select 1 from leases where run_id = $1 and epoch = 1 for update").bind(RUN).execute(&mut *holding).await.unwrap();
    let expired = tokio::spawn({
        let expiring = expiring.clone();
        async move { expire(&expiring).await.unwrap().len() }
    });
    wait_on_lock(&db, "lease_expire").await;
    let adopted = tokio::spawn({
        let adopting = adopting.clone();
        async move { adopt(&adopting, "rt_w1", None, Running::default()).await.unwrap() }
    });
    wait_on_lock(&db, "lease_adopt").await;
    let mut parking = Box::pin(adopting.acquire());
    poll_fn(|cx| {
        assert!(parking.as_mut().poll(cx).is_pending(), "adopt holds the pool's only connection");
        Poll::Ready(())
    })
    .await;
    holding.commit().await.unwrap();

    assert_eq!(expired.await.unwrap(), 1, "the expiry loop interrupts the run");
    let parked = parking.await.unwrap();
    assert_eq!(run_status(&db).await, "recovering");
    assert_eq!(dispatch(&db, "rt_w1").await, Some(2), "the recovering run is leased again");
    drop(parked);
    assert_eq!(adopted.await.unwrap(), 0);
    dispatch(&db, "rt_w2").await;

    let active: Vec<i32> = sqlx::query_scalar("select epoch from leases where run_id = $1 and status = 'active' order by epoch").bind(RUN).fetch_all(&db).await.unwrap();
    assert_eq!(active, [2], "one run holds one active lease");
    let interrupted: i64 = sqlx::query_scalar("select count(*) from events where run_id = $1 and type = 'run.interrupted'").bind(RUN).fetch_one(&db).await.unwrap();
    assert_eq!(interrupted, 1, "one lapsed lease interrupts its run once");
    assert_eq!(run_status(&db).await, "leased");
    let second = NewLease { lease_id: "lease_second", run_id: RUN, runtime_id: "rt_w2", tool_token: None, incarnation: None, git: None };
    assert_eq!(open_lease(&db, &second).await.unwrap(), None, "a run holding an active lease is not leased again");

    expiring.close().await;
    adopting.close().await;
    db.close().await;
    database.close().await;
}
