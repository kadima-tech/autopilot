//! Runtime revocation reaches a connected worker even if its notification
//! was sent while the TypeScript bridge was reconnecting.

mod support;

use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

use support::{repo_root, start, Database, Side, TOKEN};

#[tokio::test(flavor = "multi_thread")]
async fn a_revocation_missed_during_reconnect_still_disconnects_the_worker() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    let server = start(&database.data_dir(), &database.url).await;
    let mut worker = tokio::process::Command::new("node")
        .args(["--import", "tsx", "apps/server/tests/support/runtime-control.mjs", &server.base, TOKEN])
        .current_dir(repo_root())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(worker.stdout.take().unwrap()).lines();
    let ready = tokio::time::timeout(Duration::from_secs(30), output.next_line()).await.unwrap().unwrap();
    assert_eq!(ready.as_deref(), Some("approved worker connected"));

    // Drop the actual LISTEN connection, then commit the operator's decision
    // during the listener's 500ms reconnect backoff. NOTIFY cannot replay it.
    let listeners: Vec<bool> = sqlx::query_scalar(
        "select pg_terminate_backend(pid) from pg_stat_activity where lower(query) = 'listen autopilot_stream'",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(listeners, [true], "the test must interrupt the real stream listener");
    let (status, body) = server.call(Side::Rust, "POST", "/api/runtimes/rt_control/remove", None).await;
    assert_eq!(status, 200, "{body}");
    let status = tokio::time::timeout(Duration::from_secs(10), worker.wait()).await.unwrap().unwrap();
    assert!(status.success(), "a committed revocation must close the worker even when its notification was missed");

    drop(server);
    db.close().await;
    database.close().await;
}
