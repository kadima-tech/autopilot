//! The worker hub answers a worker the same whichever side holds its socket
//! (`AUTOPILOT_WORKER_HUB`, "The worker hub" in `docs/server.md`): one
//! scripted worker goes through enrolment, approval, a leased run, renewal, a
//! stale and a forged fence, an expired lease and its re-grant, a cancelled
//! run, a vault push, a restart that rebuilds its lease and removal against
//! each hub on a fresh database, and the frames it receives and the rows left
//! behind must match.

mod support;

use std::time::Duration;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, rows_json};
use support::worker::{admit, fence, wait_for, with, Transcript, Worker, KEY, RUNTIME, SETTLE};
use support::{start_with, Database, Side};

async fn runtime_row(db: &PgPool) -> Value {
    rows_json(
        db,
        "select id, name, host, os, arch, status, approval_state, fingerprint, public_key, legacy_unclaimed, machine_id, capabilities, max_concurrent
           from runtimes",
    )
    .await
}

async fn run_rows(db: &PgPool, run: &str) -> Value {
    json!({
        "run": rows_json(db, &format!("select id, status, runtime_id, error, summary, attempt from runs where id = '{run}'")).await,
        "leases": rows_json(
            db,
            &format!(
                "select run_id, runtime_id, epoch, status, status <> 'active' or expires_at > now() + interval '30 seconds' as fresh
                   from leases where run_id = '{run}' order by created_at"
            ),
        )
        .await,
        "checkpoint": rows_json(db, &format!("select interruptions, recoveries, safe_point, parked_reason from run_checkpoints where run_id = '{run}'")).await,
        "events": rows_json(db, &format!("select type, actor_id, payload from events where run_id = '{run}' order by seq")).await,
    })
}

async fn queue_run(db: &PgPool, id: &str) {
    for statement in [
        format!("insert into workstreams (id, project_id, title, branch) values ('ws_{id}', 'proj_parity', '{id}', '{id}')"),
        format!("insert into tasks (id, workstream_id, title) values ('task_{id}', 'ws_{id}', 'Task')"),
        format!("insert into runs (id, task_id, workstream_id, adapter, status) values ('{id}', 'task_{id}', 'ws_{id}', 'scripted', 'queued')"),
    ] {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(db).await.unwrap();
}

/// One worker's whole life against one hub.
async fn transcript(hub: &str) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let mut server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", hub)]).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')").execute(&db).await.unwrap();
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };

    let mut worker = Worker::connect(&server).await;
    worker.hello("inc_parity").await;
    worker.until(Some("hello.ok")).await;
    t.step("enrolled pending", &mut worker, runtime_row(&db).await);

    let (status, answer) = server.call(Side::Rust, "POST", &format!("/api/runtimes/{RUNTIME}/approve"), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("plugins.update")).await;
    t.step("approved", &mut worker, runtime_row(&db).await);

    worker.hello("inc_parity").await;
    let ok = worker.until(Some("hello.ok")).await;
    let probe = ok["workspaceProbe"].as_str().expect("a workspace probe path");
    let install_id = std::fs::read_to_string(probe).unwrap().trim().to_string();
    worker.send(json!({ "type": "workspace.probe", "installId": install_id })).await;
    t.step("re-registered", &mut worker, runtime_row(&db).await);

    let mut second = Worker::connect(&server).await;
    second.hello("inc_second").await;
    tokio::join!(worker.listen(Duration::from_secs(5)), second.until(None));
    let closed = second.closed.clone().map(|(code, reason)| json!({ "code": code, "reason": reason }));
    t.step("a second process is refused", &mut second, json!({ "close": closed, "runtime": runtime_row(&db).await }));
    t.step("the first process keeps its connection", &mut worker, Value::Null);

    queue_run(&db, "run_done").await;
    let lease = worker.until(Some("lease")).await;
    t.step("leased", &mut worker, run_rows(&db, "run_done").await);
    let fenced = fence(&lease);
    worker.send(with(&fenced, json!({ "type": "heartbeat" }))).await;
    worker.send(with(&fenced, json!({ "type": "event", "event": { "type": "run.progress", "payload": { "message": "working" } } }))).await;
    worker.send(with(&fenced, json!({ "type": "event", "event": { "type": "run.progress", "payload": { "message": "zombie" } }, "epoch": 0 }))).await;
    worker.until(Some("error")).await;
    worker.send(with(&fenced, json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
    wait_for(&db, "select status in ('completed','failed') from runs where id = 'run_done'").await;
    tokio::time::sleep(SETTLE).await;
    t.step("completed", &mut worker, run_rows(&db, "run_done").await);

    queue_run(&db, "run_stop").await;
    let lease = worker.until(Some("lease")).await;
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&command("run.cancel", json!({ "runId": "run_stop" })))).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("cancel")).await;
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "cancelled" }))).await;
    wait_for(&db, "select status = 'cancelled' from runs where id = 'run_stop'").await;
    tokio::time::sleep(SETTLE).await;
    t.step("cancelled", &mut worker, run_rows(&db, "run_stop").await);

    queue_run(&db, "run_lapse").await;
    let lease = worker.until(Some("lease")).await;
    sqlx::query("update leases set expires_at = now() + interval '5 seconds' where run_id = 'run_lapse'").execute(&db).await.unwrap();
    worker.send(with(&fence(&lease), json!({ "type": "heartbeat" }))).await;
    wait_for(&db, "select expires_at > now() + interval '30 seconds' from leases where run_id = 'run_lapse'").await;
    t.step("a heartbeat renews the lease", &mut worker, run_rows(&db, "run_lapse").await);
    worker.send(with(&fence(&lease), json!({ "type": "heartbeat", "leaseId": "lease_forged" }))).await;
    worker.until(Some("error")).await;
    worker.send(with(&fence(&lease), json!({ "type": "heartbeat", "runId": "run_other" }))).await;
    worker.until(Some("error")).await;
    t.step("a forged fence is refused", &mut worker, run_rows(&db, "run_lapse").await);

    sqlx::query("update leases set expires_at = now() - interval '1 second' where run_id = 'run_lapse'").execute(&db).await.unwrap();
    let regranted = worker.until(Some("lease")).await;
    assert_eq!(regranted["epoch"], 2, "{regranted}");
    t.step("an expired lease is interrupted and granted again", &mut worker, run_rows(&db, "run_lapse").await);
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "completed", "summary": "late" }))).await;
    worker.until(Some("error")).await;
    t.step("the expired lease writes nothing", &mut worker, run_rows(&db, "run_lapse").await);
    worker.send(with(&fence(&regranted), json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
    wait_for(&db, "select status = 'completed' from runs where id = 'run_lapse'").await;
    tokio::time::sleep(SETTLE).await;
    t.step("the new lease completes", &mut worker, run_rows(&db, "run_lapse").await);

    queue_run(&db, "run_restart").await;
    let lease = worker.until(Some("lease")).await;
    t.step("leased before a restart", &mut worker, run_rows(&db, "run_restart").await);
    drop(server);
    worker.until(None).await;
    worker.received.clear();
    server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", hub)]).await;
    t.base = server.base.clone();
    t.step("the restart is recorded and the lease kept", &mut worker, run_rows(&db, "run_restart").await);
    let mut worker = Worker::connect(&server).await;
    worker.hello_running("inc_parity", Some(&["run_restart"])).await;
    worker.until(Some("hello.ok")).await;
    worker.send(with(&fence(&lease), json!({ "type": "heartbeat" }))).await;
    wait_for(&db, "select exists (select 1 from events where run_id = 'run_restart' and type = 'run.resumed')").await;
    tokio::time::sleep(SETTLE).await;
    t.step("the same worker adopts it after the restart", &mut worker, run_rows(&db, "run_restart").await);
    worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
    wait_for(&db, "select status = 'completed' from runs where id = 'run_restart'").await;
    tokio::time::sleep(SETTLE).await;
    t.step("and completes it", &mut worker, run_rows(&db, "run_restart").await);

    let wrap = json!({ "v": 1, "alg": "hkdf-sha256+xchacha20poly1305-ietf", "salt": "c2FsdA", "nonce": "bm9uY2U", "ciphertext": "Y2lwaGVy" });
    sqlx::query("insert into credential_vaults (id, recovery_wrap) values ('vault_install', $1)").bind(&wrap).execute(&db).await.unwrap();
    let ciphertext = json!({ "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "ciphertext": "Y2lwaGVy" });
    let body = json!({ "harnessId": "codex", "accountId": "acct_parity", "ciphertext": ciphertext });
    let (status, answer) = server.call(Side::Rust, "POST", "/api/broker/accounts", Some(&body)).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("vault.update")).await;
    t.step("vault pushed", &mut worker, Value::Null);

    let (status, answer) = server.call(Side::Rust, "POST", &format!("/api/runtimes/{RUNTIME}/remove"), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(None).await;
    wait_for(&db, "select status = 'offline' from runtimes where id = 'rt_parity'").await;
    let closed = worker.closed.clone().map(|(code, reason)| json!({ "code": code, "reason": reason }));
    t.step("removed", &mut worker, json!({ "close": closed, "runtime": runtime_row(&db).await }));

    let steps = t.steps;
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_sees_the_same_hub_whichever_side_holds_its_socket() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = transcript("typescript").await;
    let rust = transcript("rust").await;
    for (expected, actual) in typescript.iter().zip(&rust) {
        assert_eq!(
            expected,
            actual,
            "step {} differs\n typescript: {}\n rust:       {}",
            expected["step"],
            serde_json::to_string_pretty(expected).unwrap(),
            serde_json::to_string_pretty(actual).unwrap()
        );
    }
    assert_eq!(typescript.len(), rust.len());
}

/// Where the full run's repository lives as far as the control plane knows: a
/// GitLab project, whose API is a local stub and whose git remote is the
/// test's own source repository (`url.<source>.insteadOf`).
const FORGE_REMOTE: &str = "https://gitlab.example.test/acme/app.git";

/// GitLab's API for the full run: the account, opening merge request 12 and its (empty) diff.
fn gitlab_answer(method: &str, target: &str, _body: &str) -> (u16, String) {
    let path = target.split('?').next().unwrap_or(target);
    match (method, path) {
        ("GET", "/api/v4/user") => (200, json!({ "id": 7, "username": "stub-user" }).to_string()),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests") => {
            (201, json!({ "iid": 12, "web_url": "https://gitlab.example.test/acme/app/-/merge_requests/12", "state": "opened" }).to_string())
        }
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/12/diffs") => (200, "[]".into()),
        _ => (404, json!({ "message": "404 Not found" }).to_string()),
    }
}

/// What the control plane asked of the forge about merge requests, in order.
fn merge_request_calls(stub: &support::http_stub::Stub) -> Value {
    json!(stub.received().into_iter().filter(|call| call["target"].as_str().is_some_and(|target| target.contains("/merge_requests"))).collect::<Vec<_>>())
}

/// The rows a full workstream run leaves, without generated ids or clocks.
async fn full_run_rows(db: &PgPool) -> Value {
    json!({
        "runs": rows_json(db, "select status, runtime_id, branch, worktree_path, base_sha, error, summary, billing_mode, billing_label, billing_source, attempt, waiting
                                 from runs where workstream_id = 'ws_full' order by created_at").await,
        "leases": rows_json(db, "select l.runtime_id, l.epoch, l.status, l.git is null as shared from leases l join runs r on r.id = l.run_id where r.workstream_id = 'ws_full' order by l.created_at").await,
        "worktrees": rows_json(db, "select path, branch, base_ref, status from worktrees where workstream_id = 'ws_full' order by created_at").await,
        "sessions": rows_json(db, "select harness_session_id, resumable from sessions where workstream_id = 'ws_full'").await,
        "checkpoints": rows_json(db, "select c.branch, c.worktree_path, c.base_sha, c.head_sha, c.safe_point, c.resume_session_id from run_checkpoints c join runs r on r.id = c.run_id where r.workstream_id = 'ws_full' order by r.created_at").await,
        "snapshots": rows_json(db, "select task_snapshot, context_snapshot from runs where workstream_id = 'ws_full' order by created_at").await,
        "events": rows_json(db, "select type, actor_id, payload from events where workstream_id = 'ws_full' order by seq").await,
        "workstream": rows_json(db, "select status, head_sha, workspace_mode, pr_provider, pr_number, pr_url from workstreams where id = 'ws_full'").await,
    })
}

/// A run on a real repository from lease to completion with its merge
/// request opened on a stubbed GitLab, a message queued while it worked
/// becoming the next run, and that run pausing on a usage limit, against one
/// control plane.
async fn full_run_transcript(envs: &[(&str, &str)]) -> Vec<Value> {
    use support::git::{commit, git};
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let source = data_dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    let base_sha = commit(&source, "README.md", "hello\n", "Initial commit");
    std::fs::create_dir_all(data_dir.join("repos")).unwrap();
    let mirror = data_dir.join("repos/repo_full.git");
    git(&data_dir, &["clone", "-q", "--bare", source.to_str().unwrap(), mirror.to_str().unwrap()]);

    let stub = support::http_stub::serve(gitlab_answer).await;
    let scratch = tempfile::tempdir().unwrap();
    let path = support::failing_clis(scratch.path());
    let gitlab = stub.url();
    let instead_of = format!("url.{}.insteadOf", source.display());
    let mut envs = envs.to_vec();
    envs.extend([
        ("PATH", path.as_str()),
        ("GITLAB_HOST", gitlab.as_str()),
        ("GITLAB_TOKEN", "stub-token"),
        ("GL_TOKEN", ""),
        ("GITHUB_TOKEN", ""),
        ("GH_TOKEN", ""),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", instead_of.as_str()),
        ("GIT_CONFIG_VALUE_0", FORGE_REMOTE),
        // No poller may read the forge between the steps.
        ("AUTOPILOT_CHANGE_SYNC_MS", "0"),
        ("CI_RESPONDER_POLL_MS", "0"),
    ]);
    let server = start_with(&data_dir, &database.url, &envs).await;
    let db = database.pool().await;
    for statement in [
        "insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')".to_string(),
        format!(
            "insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_full', 'proj_parity', 'full', '{}', '{}')",
            mirror.display(),
            FORGE_REMOTE
        ),
        "insert into workstreams (id, project_id, repo_id, title, branch, base_branch, repo_ready) values ('ws_full', 'proj_parity', 'repo_full', 'Full run', 'feature/full', 'main', true)".into(),
        "insert into tasks (id, workstream_id, title, objective) values ('task_full', 'ws_full', 'Make it full', 'Write the full file')".into(),
    ] {
        sqlx::query(&statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    sqlx::query("insert into runs (id, task_id, workstream_id, adapter, status) values ('run_full', 'task_full', 'ws_full', 'scripted', 'queued')").execute(&db).await.unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(&db).await.unwrap();
    let lease = worker.until(Some("lease")).await;
    t.step("leased on its repository", &mut worker, full_run_rows(&db).await);

    let fenced = fence(&lease);
    let event = |kind: &str, payload: Value| with(&fenced, json!({ "type": "event", "event": { "type": kind, "payload": payload } }));
    // One at a time: the TypeScript hub handles a worker's frames concurrently, so their stored order is only fixed by waiting.
    for (kind, payload) in [
        ("run.started", json!({ "adapter": "scripted", "model": "", "baseSha": base_sha })),
        ("session.started", json!({ "sessionId": "harness-session-1", "resumable": true })),
        ("run.progress", json!({ "message": "writing the file" })),
    ] {
        worker.send(event(kind, payload)).await;
        wait_for(&db, &format!("select exists (select 1 from events where workstream_id = 'ws_full' and type = '{kind}')")).await;
    }
    sqlx::query(
        "insert into events (workstream_id, type, payload, actor_id, chat_surface, chat_id)
         values ('ws_full', 'user.message', '{\"text\":\"Also mention it in the README\"}', 'user', 'workstream', 'ws_full')",
    )
    .execute(&db)
    .await
    .unwrap();
    let home = std::path::PathBuf::from(lease["workspace"]["path"].as_str().unwrap());
    commit(&home, "full.txt", "full\n", "Write the full file");
    worker.send(with(&fenced, json!({ "type": "complete", "status": "completed", "summary": "Wrote it" }))).await;
    let next = worker.until(Some("lease")).await;
    wait_for(&db, "select exists (select 1 from events where workstream_id = 'ws_full' and type = 'change.opened')").await;
    let mut rows = full_run_rows(&db).await;
    rows["merge requests"] = merge_request_calls(&stub);
    t.step("completed, fast-forwarded, its merge request opened, and the queued message leased", &mut worker, rows);

    let fenced = fence(&next);
    worker
        .send(with(&fenced, json!({ "type": "complete", "status": "failed", "error": "You've hit your usage limit. Try again later." })))
        .await;
    wait_for(&db, "select exists (select 1 from events where workstream_id = 'ws_full' and type = 'run.paused')").await;
    tokio::time::sleep(SETTLE).await;
    t.step("the next run pauses on a usage limit", &mut worker, full_run_rows(&db).await);

    let steps = t.steps;
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_run_is_the_same_whichever_side_runs_its_lifecycle() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = full_run_transcript(&[("AUTOPILOT_WORKER_HUB", "typescript")]).await;
    let mut sides = vec![("rust hub, TypeScript grant", full_run_transcript(&[("AUTOPILOT_WORKER_HUB", "rust")]).await)];
    for stream in ["typescript", "rust"] {
        let envs = [("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust"), ("AUTOPILOT_STREAM", stream)];
        sides.push((if stream == "rust" { "all rust" } else { "rust lifecycle" }, full_run_transcript(&envs).await));
    }
    for (name, steps) in &sides {
        for (expected, actual) in typescript.iter().zip(steps) {
            assert_eq!(
                expected,
                actual,
                "{name}: step {} differs\n typescript: {}\n {name}: {}",
                expected["step"],
                serde_json::to_string_pretty(expected).unwrap(),
                serde_json::to_string_pretty(actual).unwrap()
            );
        }
        assert_eq!(typescript.len(), steps.len(), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_typescript_api_closes_the_workers_and_admits_them_again() {
    if !support::typescript_runs() {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, &[("AUTOPILOT_WORKER_HUB", "rust")]).await;
    let mut worker = Worker::connect(&server).await;
    worker.hello("inc_parity").await;
    worker.until(Some("hello.ok")).await;

    let children = std::process::Command::new("pgrep").args(["-P", &server.pid().to_string()]).output().unwrap();
    for pid in String::from_utf8_lossy(&children.stdout).split_whitespace() {
        // SAFETY: plain signal delivery to the server's TypeScript child.
        unsafe { libc::kill(pid.parse().unwrap(), libc::SIGTERM) };
    }
    worker.until(None).await;
    assert_eq!(worker.closed, Some((1012, "control plane restarting".to_string())));

    // The server restarts the API; a hello sent meanwhile waits for the link.
    let mut worker = Worker::connect(&server).await;
    worker.hello("inc_parity").await;
    let ok = worker.until(Some("hello.ok")).await;
    assert_eq!(ok["approval"]["state"], "pending");

    drop(server);
    database.close().await;
}

/// A completion (fenced here, ended by the TypeScript hub) races this
/// server's expiry for leases about to run out: whichever statement takes the
/// row first wins, and the run is either completed or interrupted, never both.
#[tokio::test(flavor = "multi_thread")]
async fn a_completion_racing_an_expiry_ends_the_lease_once() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, &[("AUTOPILOT_WORKER_HUB", "rust")]).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')").execute(&db).await.unwrap();
    let mut worker = Worker::connect(&server).await;
    worker.hello("inc_parity").await;
    worker.until(Some("hello.ok")).await;
    let (status, answer) = server.call(Side::Rust, "POST", &format!("/api/runtimes/{RUNTIME}/approve"), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.hello("inc_parity").await;
    let ok = worker.until(Some("hello.ok")).await;
    let install_id = std::fs::read_to_string(ok["workspaceProbe"].as_str().unwrap()).unwrap().trim().to_string();
    worker.send(json!({ "type": "workspace.probe", "installId": install_id })).await;

    let mut expired = 0;
    for round in 0..6u64 {
        let run = format!("run_race_{round}");
        queue_run(&db, &run).await;
        let lease = worker.until(Some("lease")).await;
        worker.received.clear();
        let lapses = format!("update leases set expires_at = now() + interval '{} milliseconds' where run_id = $1", round * 120);
        sqlx::query(&lapses).bind(&run).execute(&db).await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        worker.send(with(&fence(&lease), json!({ "type": "complete", "status": "completed", "summary": "raced" }))).await;
        let ended = format!(
            "select r.status = 'completed' or exists (select 1 from events e where e.run_id = r.id and e.type = 'run.interrupted') from runs r where r.id = '{run}'"
        );
        wait_for(&db, &ended).await;
        worker.listen(SETTLE).await;
        let first: String = sqlx::query_scalar("select status from leases where run_id = $1 and epoch = 1").bind(&run).fetch_one(&db).await.unwrap();
        let event = |kind: &'static str| {
            sqlx::query_scalar::<_, bool>("select exists (select 1 from events where run_id = $1 and type = $2)").bind(run.clone()).bind(kind)
        };
        let interrupted = event("run.interrupted").fetch_one(&db).await.unwrap();
        let completed = event("run.completed").fetch_one(&db).await.unwrap();
        let refused = worker.received.iter().any(|frame| frame["type"] == "error");
        if interrupted {
            assert_eq!((first.as_str(), completed, refused), ("expired", false, true), "{run}: the expiry won, so the completion writes nothing");
            let granted = worker.received.iter().find(|frame| frame["type"] == "lease").cloned();
            let regranted = match granted {
                Some(lease) => lease,
                None => worker.until(Some("lease")).await,
            };
            worker.send(with(&fence(&regranted), json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
            wait_for(&db, &format!("select status = 'completed' from runs where id = '{run}'")).await;
            expired += 1;
        } else {
            assert_eq!((first.as_str(), completed, refused), ("completed", true, false), "{run}: the completion won, so nothing expires it");
        }
    }
    eprintln!("the expiry won {expired} of 6 races");

    drop(server);
    db.close().await;
    database.close().await;
}

const RUNTIME_A: &str = "rt_dispatch_a";
const RUNTIME_B: &str = "rt_dispatch_b";
const KEY_B: &str = "x25519:ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8";

/// Queue runs in one transaction, oldest first: `(id, adapter, the runtime holding its unpushed commits)`.
async fn queue_runs(db: &PgPool, runs: &[(&str, &str, Option<&str>)]) {
    let mut tx = db.begin().await.unwrap();
    for (index, (id, adapter, unpushed)) in runs.iter().enumerate() {
        sqlx::query("insert into workstreams (id, project_id, title, branch, unpushed_runtime_id) values ($1, 'proj_parity', $2, $2, $3)")
            .bind(format!("ws_{id}"))
            .bind(id)
            .bind(unpushed)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("insert into tasks (id, workstream_id, title) values ($1, $2, 'Task')")
            .bind(format!("task_{id}"))
            .bind(format!("ws_{id}"))
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "insert into runs (id, task_id, workstream_id, adapter, status, created_at)
             values ($1, $2, $3, $4, 'queued', now() + make_interval(secs => $5))",
        )
        .bind(id)
        .bind(format!("task_{id}"))
        .bind(format!("ws_{id}"))
        .bind(adapter)
        .bind(index as f64 / 1000.0)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
}

/// Read until `count` leases arrived (and `SETTLE` after the last).
async fn leases(worker: &mut Worker, count: usize) -> Vec<Value> {
    while worker.received.iter().filter(|frame| frame["type"] == "lease").count() < count {
        worker.until(Some("lease")).await;
    }
    worker.received.iter().filter(|frame| frame["type"] == "lease").cloned().collect()
}

async fn dispatch_rows(db: &PgPool) -> Value {
    json!({
        "runs": rows_json(db, "select id, status, runtime_id, waiting from runs order by id").await,
        "leases": rows_json(db, "select run_id, runtime_id, epoch, status from leases order by run_id, epoch").await,
        "turns": rows_json(db, "select id, surface, status, runtime_id, error from chat_turns order by id").await,
    })
}

/// Two workers with different capacities against one hub: who gets which
/// turn, in what order, what a full computer and a refused grant leave
/// queued, and what a completion frees.
async fn dispatch_transcript(hub: &str) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", hub)]).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')").execute(&db).await.unwrap();
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };

    let capabilities = |max: u32, adapters: Value| json!({ "protocol": 2, "adapters": adapters, "maxConcurrent": max, "workspaces": ["shared"] });
    let mut a = Worker::connect_as(&server, RUNTIME_A, KEY, capabilities(1, json!(["scripted"]))).await;
    admit(&server, &mut a).await;
    let mut b = Worker::connect_as(&server, RUNTIME_B, KEY_B, capabilities(2, json!(["scripted"]))).await;
    admit(&server, &mut b).await;

    sqlx::query(
        "insert into design_reviews (id, project_id, title, brief, mode) values ('dreview_parity', 'proj_parity', 'Checkout', 'Brief', 'annotated-spec')",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query(
        "insert into chat_turns (id, surface, chat_id, review_id, adapter, data)
         values ('dturn_parity', 'design', 'dreview_parity', 'dreview_parity', 'scripted',
                 jsonb_build_object('stage', 'brief', 'request', '{\"objective\":\"Design checkout\"}'::jsonb))",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"design\"}')").execute(&db).await.unwrap();
    let design = a.until(Some("lease")).await;
    b.listen(SETTLE).await;
    let rows = dispatch_rows(&db).await;
    t.step("a design turn takes the only slot of the first computer", &mut a, rows);
    t.step("the other computer gets nothing", &mut b, Value::Null);

    queue_runs(
        &db,
        &[
            ("run_d0_elsewhere", "scripted", Some("rt_elsewhere")),
            ("run_d1_unoffered", "unoffered", None),
            ("run_d2", "scripted", None),
            ("run_d3", "scripted", None),
            ("run_d4", "scripted", None),
        ],
    )
    .await;
    let granted = leases(&mut b, 2).await;
    assert_eq!(granted.iter().map(|lease| lease["runId"].clone()).collect::<Vec<_>>(), [json!("run_d2"), json!("run_d3")]);
    a.listen(SETTLE).await;
    let rows = dispatch_rows(&db).await;
    t.step("the full computer is skipped", &mut a, Value::Null);
    t.step("the other fills its slots oldest first, past a refused grant and an unoffered harness", &mut b, rows);

    let complete = json!({ "type": "complete", "surface": "design", "status": "failed", "error": "stopped" });
    a.send(with(&with(&fence(&design), json!({ "surface": "design" })), complete)).await;
    let next = a.until(Some("lease")).await;
    assert_eq!(next["runId"], "run_d4", "{next}");
    b.listen(SETTLE).await;
    let rows = dispatch_rows(&db).await;
    t.step("finishing the design turn frees the slot for the next run", &mut a, rows);
    t.step("the full computer gets nothing more", &mut b, Value::Null);

    b.send(with(&fence(&granted[0]), json!({ "type": "complete", "status": "completed", "summary": "done" }))).await;
    wait_for(&db, "select status = 'completed' from runs where id = 'run_d2'").await;
    b.listen(Duration::from_secs(2)).await;
    a.listen(SETTLE).await;
    let rows = dispatch_rows(&db).await;
    t.step("a completion frees a slot that nothing queued can use", &mut b, rows);
    t.step("and nothing more is leased", &mut a, Value::Null);

    drop(server);
    db.close().await;
    database.close().await;
    t.steps
}

#[tokio::test(flavor = "multi_thread")]
async fn dispatch_is_the_same_whichever_side_decides_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = dispatch_transcript("typescript").await;
    let rust = dispatch_transcript("rust").await;
    for (expected, actual) in typescript.iter().zip(&rust) {
        assert_eq!(
            expected,
            actual,
            "step {} differs\n typescript: {}\n rust:       {}",
            expected["step"],
            serde_json::to_string_pretty(expected).unwrap(),
            serde_json::to_string_pretty(actual).unwrap()
        );
    }
    assert_eq!(typescript.len(), rust.len());
}

const NODE_AGENT: &str = "autopilot.discovery/agent";

async fn node_rows(db: &PgPool) -> Value {
    json!({
        "turns": rows_json(db, "select id, status, runtime_id, epoch, error, summary, output, waiting, lease_id is not null as leased, finished_at is not null as finished from node_turns order by id").await,
        "sessions": rows_json(db, "select node_turn_id, workstream_id, harness_session_id, resumable from sessions where node_turn_id is not null order by node_turn_id").await,
        "discovery": rows_json(db, "select id, discovery->>'status' as status, discovery->>'summary' as summary, discovery->>'failed' as failed from project_tasks order by id").await,
    })
}

async fn queue_node_turn(db: &PgPool, id: &str, workstream: Option<&str>) {
    let objective = "Ticket: ptask_node\nActor: local-user\nTrigger: drag\nTitle: Inspect it";
    sqlx::query(
        "insert into node_turns (id, project_id, agent, workstream_id, project_task_id, adapter, title, objective)
         values ($1, 'proj_parity', $2, $3, 'ptask_node', 'scripted', 'Discovery: Inspect it', $4)",
    )
    .bind(id)
    .bind(NODE_AGENT)
    .bind(workstream)
    .bind(objective)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(db).await.unwrap();
}

/// A plugin node's turn on one control plane: leased, renewed, its session
/// kept, a stale fence refused, completed with a failure its plugin records on
/// the ticket, and a second turn whose lease runs out.
async fn node_turn_transcript(envs: &[(&str, &str)]) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, envs).await;
    let db = database.pool().await;
    for statement in [
        "insert into projects (id, name, slug) values ('proj_parity', 'Parity', 'parity')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_node', 'proj_parity', 'Node', 'node')",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values ('ptask_node', 'proj_parity', 'Inspect it', 'Look.', 'backlog', 0, 'feature')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue_node_turn(&db, "nturn_a", Some("ws_node")).await;
    let lease = worker.until(Some("lease")).await;
    t.step("the node turn is leased", &mut worker, node_rows(&db).await);

    let fenced = json!({ "runId": lease["runId"], "leaseId": lease["leaseId"], "epoch": lease["epoch"], "surface": NODE_AGENT });
    worker.send(with(&fenced, json!({ "type": "heartbeat" }))).await;
    let session = json!({ "type": "event", "event": { "type": "session.started", "payload": { "sessionId": "node-session", "resumable": false } } });
    worker.send(with(&fenced, session)).await;
    wait_for(&db, "select exists (select 1 from sessions where node_turn_id = 'nturn_a')").await;
    worker.send(with(&fenced, json!({ "type": "heartbeat", "epoch": 99 }))).await;
    worker.until(Some("error")).await;
    t.step("renewed, its session kept and a stale fence refused", &mut worker, node_rows(&db).await);

    worker.send(with(&fenced, json!({ "type": "complete", "status": "failed", "error": "The harness crashed." }))).await;
    wait_for(&db, "select exists (select 1 from project_tasks where id = 'ptask_node' and discovery is not null)").await;
    worker.listen(SETTLE).await;
    t.step("its failure reaches the plugin, which records it on the ticket", &mut worker, node_rows(&db).await);

    queue_node_turn(&db, "nturn_b", None).await;
    worker.until(Some("lease")).await;
    sqlx::query("update node_turns set lease_expires_at = now() - interval '1 second' where id = 'nturn_b'").execute(&db).await.unwrap();
    wait_for(&db, "select exists (select 1 from node_turns where id = 'nturn_b' and status = 'failed')").await;
    worker.listen(SETTLE).await;
    t.step("a lapsed lease fails the turn", &mut worker, node_rows(&db).await);

    let steps = t.steps;
    drop(server);
    db.close().await;
    database.close().await;
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_turn_is_the_same_whichever_side_runs_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = node_turn_transcript(&[("AUTOPILOT_WORKER_HUB", "typescript"), ("AUTOPILOT_PLUGIN_HOST", "rust")]).await;
    let sides = [
        ("all typescript", node_turn_transcript(&[]).await),
        ("all rust", node_turn_transcript(&[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust")]).await),
    ];
    for (name, steps) in &sides {
        for (expected, actual) in typescript.iter().zip(steps) {
            assert_eq!(
                expected,
                actual,
                "{name}: step {} differs\n typescript hub: {}\n {name}: {}",
                expected["step"],
                serde_json::to_string_pretty(expected).unwrap(),
                serde_json::to_string_pretty(actual).unwrap()
            );
        }
        assert_eq!(typescript.len(), steps.len(), "{name}");
    }
}
