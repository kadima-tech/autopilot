//! A worker whose socket stays down past the lease TTL while it still runs
//! a turn, and whose run is then granted to it again (the TLA+ lease pilot's
//! `finding-stale-cancels-new-turn` and `finding-adopt-by-run-id`, in
//! `verification/leases`). The old turn and the new lease are both the same
//! run, so only the lease tells them apart: the stale error names the lease
//! it refused, and a hello that lists leases is adopted lease by lease.

mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::{admit, answer_probe, fence, queue_run, wait_for, with, Worker};
use support::{start, Database};

const RUN: &str = "run_regrant";

async fn lease_status(db: &PgPool, epoch: i64) -> String {
    sqlx::query_scalar(&format!("select status from leases where run_id = '{RUN}' and epoch = {epoch}")).fetch_one(db).await.unwrap()
}

/// The same process comes back on a new socket, listing what it still runs.
async fn reconnect(server: &support::Server, worker: &mut Worker, leases: &[&str]) {
    *worker = Worker::connect(server).await;
    worker.hello_listing("inc_dispatch", Some(&[RUN]), Some(leases)).await;
    let ok = worker.until(Some("hello.ok")).await;
    answer_probe(worker, &ok).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_granted_again_after_an_outage_is_told_apart_from_its_old_turn() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')").execute(&db).await.unwrap();
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    // Lease 1 runs; the socket stays down past the TTL, so lease 1 lapses.
    queue_run(&db, RUN).await;
    let first = worker.until(Some("lease")).await;
    assert_eq!(first["epoch"], 1, "{first}");
    worker.socket = None;
    sqlx::query(&format!("update leases set expires_at = now() - interval '1 second' where run_id = '{RUN}'")).execute(&db).await.unwrap();

    // The worker comes back still running the old turn; the run is granted to it again.
    let old_lease = first["leaseId"].as_str().unwrap().to_owned();
    reconnect(&server, &mut worker, &[&old_lease]).await;
    let second = worker.until(Some("lease")).await;
    assert_eq!(second["epoch"], 2, "{second}");
    assert_eq!(lease_status(&db, 1).await, "expired");

    // The old turn's heartbeat is stale: the error names the old lease, so
    // the worker abandons that turn and not the new one.
    worker.received.clear();
    worker.send(with(&fence(&first), json!({ "type": "heartbeat" }))).await;
    let stale = worker.until(Some("error")).await;
    assert_eq!(stale["message"], format!("stale lease epoch for run {RUN}"));
    assert_eq!((&stale["runId"], &stale["leaseId"], &stale["epoch"]), (&json!(RUN), &first["leaseId"], &json!(1)), "{stale}");

    // The socket drops before the worker took lease 2. It reconnects still
    // running only the old turn: listing run ids would have the hub renew
    // lease 2, which nobody runs; listing leases has it interrupted at once.
    worker.socket = None;
    reconnect(&server, &mut worker, &[&old_lease]).await;
    wait_for(&db, &format!("select status <> 'active' from leases where run_id = '{RUN}' and epoch = 2")).await;
    assert_eq!(lease_status(&db, 2).await, "expired", "the hub renewed a lease the worker is not running");
    let reason: Value = sqlx::query_scalar(&format!("select payload from events where run_id = '{RUN}' and type = 'run.interrupted' order by seq desc limit 1"))
        .fetch_one(&db)
        .await
        .unwrap();
    assert!(reason.to_string().contains("no longer has this run in flight"), "{reason}");

    // A worker that lists the lease it does run keeps it.
    let third = worker.until(Some("lease")).await;
    assert_eq!(third["epoch"], 3, "{third}");
    worker.socket = None;
    let third_lease = third["leaseId"].as_str().unwrap().to_owned();
    reconnect(&server, &mut worker, &[&old_lease, &third_lease]).await;
    worker.send(with(&fence(&third), json!({ "type": "heartbeat" }))).await;
    worker.send(with(&fence(&third), json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
    wait_for(&db, &format!("select status = 'completed' from runs where id = '{RUN}'")).await;
    assert_eq!(lease_status(&db, 3).await, "completed");

    drop(server);
    db.close().await;
    database.close().await;
}
