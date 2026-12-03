//! What a client opens with answers as recorded: `GET /api/snapshot` and
//! `GET /api/workspace`, held to the answers the TypeScript handlers gave
//! (see `tests/parity.rs` and `docs/server.md`).

mod support;

use serde_json::{json, Value};

use support::parity::{command, Check};
use support::{start, Database, Server, Side};

#[tokio::test(flavor = "multi_thread")]
async fn opening_reads_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;

    seed(&db).await;
    let mut failures = Vec::new();
    failures.extend(snapshot(&server).await);
    failures.extend(workspace(&server).await);

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

async fn run(db: &sqlx::PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// A command the TypeScript API runs, for setup; it must succeed.
async fn setup(server: &Server, kind: &str, payload: Value) {
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&command(kind, payload))).await;
    assert!(status == 200 && answer["ok"] == true, "{kind}: {answer}");
}

/// A second project, open and archived workstreams, computers with and
/// without an active lease, and stored events for the cursor.
async fn seed(db: &sqlx::PgPool) {
    run(db, &[
        // The seeded project's repository lives in this run's temporary directory.
        "update repos set remote_url = '/srv/git/notes-api' where id = 'repo_notes'",
        "insert into projects (id, name, slug, description, stage, sort_order, configuration, created_at)
           values ('proj_reads', 'Reads', 'reads', 'Second', 'planning', 5, '{}'::jsonb, '2026-10-01T00:00:00Z')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, created_at)
           values ('repo_reads', 'proj_reads', 'reads', '/tmp/reads.git', 'https://github.com/acme/reads.git', 'main', '2026-10-01T00:00:00Z')",
        // The local runtime reports the machine the test runs on.
        "update runtimes set os = 'darwin', arch = 'arm64' where id = 'rt_local'",
        "insert into runtimes (id, name, host, machine_id, os, arch, status, token, max_concurrent, created_at) values
           ('rt_busy', 'Busy', 'busy.local', 'mach_busy', 'darwin', 'arm64', 'online', 'x', 2, '2026-10-01T00:00:00Z'),
           ('rt_idle', 'Idle', null, '', null, null, 'gone', 'y', null, '2026-10-02T00:00:00Z')",
        "insert into workstreams (id, project_id, repo_id, title, branch, status, archived, updated_at) values
           ('ws_open', 'proj_reads', 'repo_reads', 'Open', 'open', 'running', false, '2026-11-02T10:00:00Z'),
           ('ws_later', 'proj_reads', 'repo_reads', 'Later', 'later', 'queued', false, '2026-11-03T10:00:00Z'),
           ('ws_gone', 'proj_reads', 'repo_reads', 'Gone', 'gone', 'done', true, '2026-11-04T10:00:00Z')",
        "insert into tasks (id, workstream_id, title) values ('task_open', 'ws_open', 'Open')",
        "insert into runs (id, task_id, workstream_id, attempt, status, adapter, runtime_id, created_at)
           values ('run_open', 'task_open', 'ws_open', 1, 'running', 'claude', 'rt_busy', '2026-11-02T10:00:00Z')",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, created_at)
           values ('lease_open', 'run_open', 'rt_busy', 1, '2099-01-01T00:00:00Z', 'active', '2026-11-02T10:00:00Z')",
        "insert into events (seq, workstream_id, run_id, type, payload, actor_id, created_at)
           values (700001, 'ws_open', 'run_open', 'run.started', '{}', 'rt_busy', '2026-11-02T10:01:00Z')",
    ])
    .await;
}

async fn snapshot(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "snapshot");
    check.same("GET", "/api/snapshot", None).await;
    check.finish()
}

/// Each plugin's server status and what it provides, as published by the
/// last reload: running, turned off, and back on.
async fn workspace(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "workspace");
    check.same("GET", "/api/workspace", None).await;
    setup(server, "plugin.disable", json!({ "pluginId": "autopilot.linear" })).await;
    check.same("GET", "/api/workspace", None).await;
    setup(server, "plugin.enable", json!({ "pluginId": "autopilot.linear" })).await;
    check.same("GET", "/api/workspace", None).await;
    check.finish()
}
