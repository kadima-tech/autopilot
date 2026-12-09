//! Continuing or forking an investigation keeps it an investigation: the new
//! workstream reads and reports with no repository, branch, checkout or
//! change request, on the computer the source was pinned to. (It used to
//! become an engineering workstream with an empty branch, and the worker
//! failed on `git worktree add -B ''`.)

mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::command;
use support::{seed, start_with, Database, Server};

const NO_POLLING: &[(&str, &str)] = &[("CI_RESPONDER_POLL_MS", "0")];

async fn seed_investigation(db: &PgPool) {
    seed(db, &[
        "insert into runtimes (id, name, host, machine_id, status, token, last_seen, capabilities) values
           ('rt_inv', 'Laptop', 'laptop.local', 'mach_inv', 'online', 'x', now(), '{\"adapters\": [\"scripted\"]}'::jsonb)",
        "insert into projects (id, name, slug, configuration) values ('proj_inv', 'Inv', 'inv', '{}'::jsonb)",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_inv', 'proj_inv', 'web', '/mirrors/inv-web.git', 'https://github.com/acme/web.git', 'main', 0)",
        "insert into workstreams (id, project_id, title, objective, branch, base_branch, status, repo_ready, kind, required_runtime_id) values
           ('ws_inv', 'proj_inv', 'Why does sync stall', 'Find out why sync stalls', '', 'main', 'done', true, 'investigation', 'rt_inv')",
        "insert into tasks (id, workstream_id, title, objective, risk) values ('task_inv', 'ws_inv', 'Why does sync stall', 'Find out why sync stalls', 'low')",
        "insert into runs (id, task_id, workstream_id, adapter, model, status, created_at) values
           ('run_inv', 'task_inv', 'ws_inv', 'scripted', 'scripted/default', 'completed', now() - interval '1 hour')",
    ])
    .await;
}

/// Runs `workstream.forkTranscript` on the investigation and checks the new
/// workstream is a read-only investigation; returns its id.
async fn fork_stays_read_only(server: &Server, db: &PgPool, archive_source: bool) -> String {
    let (status, answer) = server
        .call("POST", "/api/commands", Some(&command("workstream.forkTranscript", json!({ "workstreamId": "ws_inv", "archiveSource": archive_source }))))
        .await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer.pointer("/result/branch"), Some(&json!("")), "{answer}");
    assert_eq!(answer.pointer("/result/repoId"), Some(&Value::Null), "{answer}");
    let forked = answer.pointer("/result/workstreamId").and_then(Value::as_str).unwrap_or_else(|| panic!("no workstream in {answer}")).to_string();

    let (kind, branch, repo_id, project_task_id, runtime, objective): (String, String, Option<String>, Option<String>, Option<String>, String) =
        sqlx::query_as("select kind, branch, repo_id, project_task_id, required_runtime_id, objective from workstreams where id = $1")
            .bind(&forked)
            .fetch_one(db)
            .await
            .unwrap();
    assert_eq!(kind, "investigation");
    assert_eq!(branch, "", "an investigation has no branch to create");
    // Without a repository no worktree is prepared or leased (checkout provisioning and the lease key on it).
    assert_eq!(repo_id, None, "an investigation has no checkout");
    assert_eq!(project_task_id, None);
    assert_eq!(runtime.as_deref(), Some("rt_inv"), "it stays on the computer the source investigated");
    assert!(objective.contains("This continues the investigation"), "{objective}");
    assert!(!objective.contains("same branch"), "{objective}");

    let changes: i64 = sqlx::query_scalar("select count(*) from events where workstream_id = $1 and type = 'change.opened'").bind(&forked).fetch_one(db).await.unwrap();
    assert_eq!(changes, 0, "an investigation opens no change request");
    let from: Option<String> = sqlx::query_scalar("select from_workstream_id from workstream_links where to_workstream_id = $1 and relation = 'continue'")
        .bind(&forked)
        .fetch_optional(db)
        .await
        .unwrap();
    assert_eq!(from.as_deref(), Some("ws_inv"), "the new investigation is linked to its source");
    forked
}

#[tokio::test(flavor = "multi_thread")]
async fn forking_and_continuing_an_investigation_stay_read_only() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, NO_POLLING).await;
    let db = database.pool().await;
    seed_investigation(&db).await;

    // Fork: a second investigation beside the source, which stays open.
    fork_stays_read_only(&server, &db, false).await;
    let archived: bool = sqlx::query_scalar("select archived from workstreams where id = 'ws_inv'").fetch_one(&db).await.unwrap();
    assert!(!archived, "a fork leaves the source open");

    // Continue: the investigation carries on and the source is archived.
    fork_stays_read_only(&server, &db, true).await;
    let archived: bool = sqlx::query_scalar("select archived from workstreams where id = 'ws_inv'").fetch_one(&db).await.unwrap();
    assert!(archived, "continuing archives the source");

    drop(server);
    db.close().await;
    database.close().await;
}
