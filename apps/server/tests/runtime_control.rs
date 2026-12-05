//! What the operator decides reaches the worker connections: removing a
//! runtime disconnects its worker as soon as the decision commits, and a
//! broker write pushes the vault to connected workers.

mod support;

use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout};

use serde_json::json;
use support::{repo_root, start, Database, Server, TOKEN};

/// An approved worker connected to `server`, waiting for what `expect` names.
async fn approved_worker(server: &Server, expect: &str) -> (Child, Lines<BufReader<ChildStdout>>) {
    let mut worker = tokio::process::Command::new("node")
        .args(["--import", "tsx", "apps/server/tests/support/runtime-control.mjs", &server.base, TOKEN, expect])
        .current_dir(repo_root())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(worker.stdout.take().unwrap()).lines();
    let ready = tokio::time::timeout(Duration::from_secs(30), output.next_line()).await.unwrap().unwrap();
    assert_eq!(ready.as_deref(), Some("approved worker connected"));
    (worker, output)
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_runtime_disconnects_its_worker() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    let server = start(&database.data_dir(), &database.url).await;
    let (mut worker, _output) = approved_worker(&server, "revocation").await;

    let (status, body) = server.call("POST", "/api/runtimes/rt_control/remove", None).await;
    assert_eq!(status, 200, "{body}");
    let status = tokio::time::timeout(Duration::from_secs(10), worker.wait()).await.unwrap().unwrap();
    assert!(status.success(), "a committed revocation must close the worker");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn connecting_a_subscription_account_pushes_the_vault_to_connected_workers() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    let server = start(&database.data_dir(), &database.url).await;
    let wrap = json!({ "v": 1, "alg": "hkdf-sha256+xchacha20poly1305-ietf", "salt": "c2FsdA", "nonce": "bm9uY2U", "ciphertext": "Y2lwaGVy" });
    sqlx::query("insert into credential_vaults (id, recovery_wrap) values ('vault_install', $1)").bind(&wrap).execute(&db).await.unwrap();
    let (mut worker, mut output) = approved_worker(&server, "vault").await;

    let ciphertext = json!({ "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "ciphertext": "Y2lwaGVy" });
    let body = json!({ "harnessId": "codex", "accountId": "acct_push", "ciphertext": ciphertext });
    let (status, answer) = server.call("POST", "/api/broker/accounts", Some(&body)).await;
    assert_eq!(status, 200, "{answer}");
    let pushed = tokio::time::timeout(Duration::from_secs(20), output.next_line()).await.unwrap().unwrap();
    assert_eq!(pushed.as_deref(), Some("vault pushed"));
    assert!(worker.wait().await.unwrap().success());

    drop(server);
    db.close().await;
    database.close().await;
}
