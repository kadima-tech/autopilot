mod support;

use std::future::{poll_fn, Future};
use std::str::FromStr;
use std::task::Poll;
use std::time::Duration;

use autopilot_server::domain::commands::cancel_run;
use autopilot_server::domain::lease_fence::{adopt, end_with_device, expire, open_lease, NewLease, Running};
use autopilot_server::domain::store::append_workstream;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgConnection, PgPool};

use support::worker::{accept_events, refuse_events};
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

fn lease<'a>(lease_id: &'a str, runtime_id: &'a str) -> NewLease<'a> {
    NewLease { lease_id, run_id: RUN, runtime_id, tool_token: None, incarnation: None, git: None }
}

async fn active_epochs(db: &PgPool) -> Vec<i32> {
    sqlx::query_scalar("select epoch from leases where run_id = $1 and status = 'active' order by epoch").bind(RUN).fetch_all(db).await.unwrap()
}

async fn interruptions(db: &PgPool) -> i64 {
    sqlx::query_scalar("select count(*) from events where run_id = $1 and type = 'run.interrupted'").bind(RUN).fetch_one(db).await.unwrap()
}

async fn queued_run(database: &Database) -> PgPool {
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
    db
}

async fn dispatch(db: &PgPool, runtime_id: &str) -> Option<i32> {
    if !matches!(run_status(db).await.as_str(), "queued" | "recovering") {
        return None;
    }
    let lease_id = format!("lease_{runtime_id}_{}", rand_suffix());
    let epoch = open_lease(db, &lease(&lease_id, runtime_id)).await.unwrap()?;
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
    panic!("{name} never waited on a lock");
}

#[tokio::test(flavor = "multi_thread")]
async fn adopt_and_expire_racing_on_one_lapsed_lease_interrupt_the_run_once() {
    let Some(database) = Database::open().await else { return };
    let db = queued_run(&database).await;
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

    assert_eq!(active_epochs(&db).await, [2], "one run holds one active lease");
    assert_eq!(interruptions(&db).await, 1, "one lapsed lease interrupts its run once");
    assert_eq!(run_status(&db).await, "leased");
    assert_eq!(open_lease(&db, &lease("lease_second", "rt_w2")).await.unwrap(), None, "a run holding an active lease is not leased again");

    expiring.close().await;
    adopting.close().await;
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lapsed_lease_whose_run_cannot_be_interrupted_yet_stays_until_it_can() {
    let Some(database) = Database::open().await else { return };
    let db = queued_run(&database).await;
    assert_eq!(dispatch(&db, "rt_w1").await, Some(1));
    for statement in [
        "insert into leases (id, run_id, runtime_id, epoch, expires_at) values ('lease_deleted_run', 'run_deleted', 'rt_w1', 1, now())",
        "update leases set expires_at = now() - interval '1 second'",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap();
    }

    refuse_events(&db, "run.interrupted").await;
    let ended = expire(&db).await.map_or(0, |ended| ended.len());
    assert_eq!((ended, run_status(&db).await.as_str()), (0, "leased"));
    assert_eq!(active_epochs(&db).await, [1], "the lease ends together with its run's interruption, or not at all");
    let deleted: String = sqlx::query_scalar("select status from leases where id = 'lease_deleted_run'").fetch_one(&db).await.unwrap();
    assert_eq!(deleted, "expired", "one lease that cannot end does not hold back the others");

    accept_events(&db).await;
    assert_eq!(expire(&db).await.unwrap().len(), 1);
    assert_eq!((run_status(&db).await.as_str(), interruptions(&db).await), ("recovering", 1));
    assert_eq!(active_epochs(&db).await, Vec::<i32>::new());

    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_grants_of_one_run_at_once_open_one_lease() {
    let Some(database) = Database::open().await else { return };
    let db = queued_run(&database).await;
    let granting = pool_named(&database.url, "lease_grant", 1).await;
    let second_grant = |lease_id: &'static str| {
        let granting = granting.clone();
        tokio::spawn(async move { open_lease(&granting, &lease(lease_id, "rt_w2")).await })
    };

    let mut undone = db.begin().await.unwrap();
    assert_eq!(open_lease(&mut *undone, &lease("lease_undone", "rt_w1")).await.unwrap(), Some(1));
    let waiting = second_grant("lease_after_undone");
    wait_on_lock(&db, "lease_grant").await;
    undone.rollback().await.unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), Some(1), "a grant that was undone holds nothing");
    sqlx::query("update leases set status = 'expired' where run_id = $1").bind(RUN).execute(&db).await.unwrap();

    let mut first = db.begin().await.unwrap();
    assert_eq!(open_lease(&mut *first, &lease("lease_first", "rt_w1")).await.unwrap(), Some(2));
    let waiting = second_grant("lease_late");
    wait_on_lock(&db, "lease_grant").await;
    first.commit().await.unwrap();
    assert_eq!(waiting.await.unwrap().unwrap(), None, "the other grant holds the run");
    assert_eq!(active_epochs(&db).await, [2]);

    granting.close().await;
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_with_two_active_leases_of_one_run_keeps_the_newest() {
    let Some(database) = Database::open().await else { return };
    let db = queued_run(&database).await;
    sqlx::query("drop index if exists leases_one_active_idx").execute(&db).await.unwrap();
    sqlx::query(
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status) values
           ('lease_old', $1, 'rt_w1', 1, now() + interval '1 hour', 'active'),
           ('lease_new', $1, 'rt_w2', 2, now() + interval '1 hour', 'active'),
           ('lease_else', 'run_else', 'rt_w1', 1, now() + interval '1 hour', 'active')",
    )
    .bind(RUN)
    .execute(&db)
    .await
    .unwrap();
    autopilot_server::db::apply_schema(&db).await.unwrap();
    let left: Vec<(String, String)> = sqlx::query_as("select id, status from leases order by id").fetch_all(&db).await.unwrap();
    let left: Vec<(&str, &str)> = left.iter().map(|(id, status)| (id.as_str(), status.as_str())).collect();
    assert_eq!(left, [("lease_else", "active"), ("lease_new", "active"), ("lease_old", "expired")]);
    let second = sqlx::query("insert into leases (id, run_id, runtime_id, epoch, expires_at) values ('lease_third', $1, 'rt_w1', 3, now())").bind(RUN).execute(&db).await;
    assert!(second.unwrap_err().as_database_error().is_some_and(|err| err.is_unique_violation()));
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_whose_device_goes_away_stays_cancelled() {
    let Some(database) = Database::open().await else { return };
    let db = queued_run(&database).await;
    assert_eq!(dispatch(&db, "rt_w1").await, Some(1));
    assert!(cancel_run(&db, RUN, "local-user", "cancelled by user").await.unwrap());
    assert_eq!((run_status(&db).await.as_str(), active_epochs(&db).await.as_slice()), ("cancelled", [1].as_slice()), "its worker has yet to stop");

    let mut tx = db.begin().await.unwrap();
    end_with_device(&mut tx, "rt_w1", "its device is gone").await.unwrap();
    tx.commit().await.unwrap();

    assert_eq!(active_epochs(&db).await, Vec::<i32>::new());
    assert_eq!(run_status(&db).await, "cancelled");
    assert_eq!(interruptions(&db).await, 0);
    db.close().await;
    database.close().await;
}

async fn made_device(db: &PgPool, id: &str, state: &str) {
    for statement in [
        "insert into runtimes (id, name, token) values ($1, $1, $2)",
        "insert into made_devices (device_id, made_by, template_id, template, driver, image, cpus, memory_mb, state) values ($1, $1, 'template', 'Linux', 'container', 'image', 1, 1024, $2)",
    ] {
        sqlx::query(statement).bind(id).bind(state).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn device_goes(tx: &mut PgConnection, id: &str) {
    sqlx::query("update made_devices set state = 'gone', gone_at = now() where device_id = $1").bind(id).execute(&mut *tx).await.unwrap();
    end_with_device(tx, id, "its device is gone").await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_made_device_that_is_draining_or_gone_is_not_given_a_lease() {
    let Some(database) = Database::open().await else { return };
    let db = queued_run(&database).await;
    for state in ["draining", "gone"] {
        made_device(&db, state, state).await;
        assert_eq!(open_lease(&db, &lease("lease_refused", state)).await.unwrap(), None, "{state}");
    }
    assert_eq!(active_epochs(&db).await, Vec::<i32>::new());
    made_device(&db, "ready", "ready").await;
    assert_eq!(open_lease(&db, &lease("lease_given", "ready")).await.unwrap(), Some(1));
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_grant_and_the_end_of_its_device_at_once_leave_no_lease() {
    let Some(database) = Database::open().await else { return };
    let db = queued_run(&database).await;
    let other = pool_named(&database.url, "lease_device", 1).await;

    made_device(&db, "goes_first", "ready").await;
    let mut going = db.begin().await.unwrap();
    device_goes(&mut going, "goes_first").await;
    let granting = tokio::spawn({
        let other = other.clone();
        async move { open_lease(&other, &lease("lease_late", "goes_first")).await.unwrap() }
    });
    wait_on_lock(&db, "lease_device").await;
    going.commit().await.unwrap();
    assert_eq!(granting.await.unwrap(), None, "the grant sees that the device went");

    made_device(&db, "granted_first", "ready").await;
    let mut granting = db.begin().await.unwrap();
    assert_eq!(open_lease(&mut *granting, &lease("lease_early", "granted_first")).await.unwrap(), Some(1));
    let going = tokio::spawn({
        let other = other.clone();
        async move {
            let mut tx = other.begin().await.unwrap();
            device_goes(&mut tx, "granted_first").await;
            tx.commit().await.unwrap();
        }
    });
    wait_on_lock(&db, "lease_device").await;
    granting.commit().await.unwrap();
    going.await.unwrap();
    assert_eq!(active_epochs(&db).await, Vec::<i32>::new(), "the device ends the lease it waited for");
    assert_eq!(run_status(&db).await, "recovering");

    other.close().await;
    db.close().await;
    database.close().await;
}
