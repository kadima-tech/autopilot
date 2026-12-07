//! A run the worker refused for committing more files than the per-run limit:
//! the refusal opens an approval on its workstream, an approval lets exactly
//! one later run commit past the limit (`commitLimitOverride` on its lease),
//! and without one nothing changes.

mod support;

use autopilot_contracts::commit_limit::{CommitLimitRefusal, COMMIT_LIMIT_ACTION};
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, rows_json};
use support::worker::{admit, fence, wait_for, with, Worker, SETTLE};
use support::{start, Database};

fn refused() -> String {
    let refusal = CommitLimitRefusal { files: 1060, limit: 1000, largest: vec![("apps/web/".into(), 900), ("docs/".into(), 160)] };
    format!("claude exited with 1: {}", refusal.message())
}

async fn queue(db: &PgPool, run: &str) {
    sqlx::query("insert into runs (id, task_id, workstream_id, adapter, status) values ($1, 'task_big', 'ws_big', 'scripted', 'queued')").bind(run).execute(db).await.unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(db).await.unwrap();
}

async fn fail(worker: &mut Worker, db: &PgPool, lease: &Value, error: &str) {
    worker.send(with(&fence(lease), json!({ "type": "complete", "status": "failed", "error": error }))).await;
    let run = lease["runId"].as_str().unwrap();
    wait_for(db, &format!("select exists (select 1 from events where run_id = '{run}' and type = 'run.failed')")).await;
    worker.listen(SETTLE).await;
}

/// Whether the worker is offered no lease for a while.
async fn no_lease(worker: &mut Worker) -> bool {
    let before = worker.received.len();
    worker.listen(SETTLE).await;
    worker.received[before..].iter().all(|frame| frame["type"] != "lease")
}

async fn approvals(db: &PgPool) -> Value {
    rows_json(db, &format!("select id, run_id, status, scope from approvals where action = '{COMMIT_LIMIT_ACTION}' order by requested_at")).await
}

async fn resolve(server: &support::Server, approval: &str, extra: Value) -> Value {
    let mut payload = json!({ "approvalId": approval, "decision": "approved" });
    payload.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    let (status, answer) = server.call("POST", "/api/commands", Some(&command("approval.resolve", payload))).await;
    assert_eq!(status == 200, answer["ok"] == true, "{status} {answer}");
    answer
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_run_can_be_approved_once_and_is_refused_as_before_without_approval() {
    use support::git::{commit, git};
    let Some(database) = Database::open().await else { return };
    let data_dir = database.data_dir();
    let source = data_dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    commit(&source, "README.md", "hello\n", "Initial commit");
    std::fs::create_dir_all(data_dir.join("repos")).unwrap();
    let mirror = data_dir.join("repos/repo_big.git");
    git(&data_dir, &["clone", "-q", "--bare", source.to_str().unwrap(), mirror.to_str().unwrap()]);
    let server = start(&data_dir, &database.url).await;
    let db = database.pool().await;
    for statement in [
        "insert into projects (id, name, slug) values ('proj_big', 'Big', 'big')".to_string(),
        format!("insert into repos (id, project_id, name, mirror_path) values ('repo_big', 'proj_big', 'big', '{}')", mirror.display()),
        "insert into workstreams (id, project_id, repo_id, title, branch, base_branch, repo_ready) values ('ws_big', 'proj_big', 'repo_big', 'Big merge', 'feature/big', 'main', true)".into(),
        "insert into tasks (id, workstream_id, title, objective) values ('task_big', 'ws_big', 'Bring main in', 'Resolve the conflicts with main')".into(),
    ] {
        sqlx::query(&statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    // Today's behaviour: an ordinary failure asks nothing, and no lease carries an override.
    queue(&db, "run_plain").await;
    let lease = worker.until(Some("lease")).await;
    assert!(lease.get("commitLimitOverride").is_none(), "{lease:#}");
    fail(&mut worker, &db, &lease, "The harness crashed.").await;
    assert_eq!(approvals(&db).await, json!([]));

    // A refusal for size opens the approval, naming the count, the limit and the largest directories.
    queue(&db, "run_refused").await;
    let lease = worker.until(Some("lease")).await;
    assert!(lease.get("commitLimitOverride").is_none(), "{lease:#}");
    fail(&mut worker, &db, &lease, &refused()).await;
    let pending = approvals(&db).await;
    assert_eq!(pending[0]["run_id"], "run_refused");
    assert_eq!(pending[0]["status"], "pending");
    assert_eq!(pending[0]["scope"]["files"], 1060);
    assert_eq!(pending[0]["scope"]["subject"], "Bring main in");
    let approval = pending[0]["id"].as_str().unwrap().to_owned();
    let requested = rows_json(&db, "select payload from events where workstream_id = 'ws_big' and type = 'approval.requested'").await;
    assert_eq!(requested[0]["payload"]["title"], "Commit 1060 files, over the 1000-file limit?");
    let detail = requested[0]["payload"]["detail"].as_str().unwrap();
    assert!(detail.contains("Largest directories: apps/web/ (900), docs/ (160)."), "{detail}");
    assert!(no_lease(&mut worker).await, "nothing runs until the user answers");

    // It is approved one run at a time: never remembered.
    let refused_remember = resolve(&server, &approval, json!({ "remember": true })).await;
    assert_eq!(refused_remember["ok"], false, "{refused_remember}");

    // Approved: recorded, and the next run of the workstream carries the override.
    let answer = resolve(&server, &approval, json!({})).await;
    assert_eq!(answer["ok"], true, "{answer}");
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["commitLimitOverride"], json!(approval), "{lease:#}");
    let run = lease["runId"].as_str().unwrap().to_owned();
    let history = rows_json(&db, &format!("select type, payload from events where workstream_id = 'ws_big' and (run_id = '{run}' or type = 'approval.resolved') order by seq")).await;
    let history = history.as_array().unwrap();
    assert!(history.iter().any(|event| event["type"] == "approval.resolved" && event["payload"]["decision"] == "approved"), "{history:#?}");
    assert!(
        history.iter().any(|event| event["type"] == "run.progress" && event["payload"]["message"].as_str().is_some_and(|message| message.contains(&approval))),
        "the override is in the run's history: {history:#?}"
    );
    assert_eq!(approvals(&db).await[0]["scope"]["claimedByRunId"], json!(run));

    // One-off: the run after it is bounded again, and a refusal the user declines starts nothing.
    fail(&mut worker, &db, &lease, "boom").await;
    queue(&db, "run_after").await;
    let lease = worker.until(Some("lease")).await;
    assert!(lease.get("commitLimitOverride").is_none(), "{lease:#}");
    fail(&mut worker, &db, &lease, &refused()).await;
    let second = approvals(&db).await[1]["id"].as_str().unwrap().to_owned();
    let answer = resolve(&server, &second, json!({ "decision": "denied" })).await;
    assert_eq!(answer["ok"], true, "{answer}");
    assert!(no_lease(&mut worker).await, "a declined override starts no run");
    assert_eq!(approvals(&db).await[1]["status"], "denied");

    drop(server);
    db.close().await;
    database.close().await;
}
