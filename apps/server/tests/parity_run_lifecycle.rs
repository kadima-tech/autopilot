//! The workstream commands this server runs when it owns the run lifecycle
//! (`AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust`, "The
//! workstream commands" in `docs/server.md`) answer as the TypeScript
//! commands did, with the events, runs and forge requests each leaves:
//! archiving (its runs cancelled, its merge request closed on the forge),
//! opening a change request's refusals, marking a draft ready, starting a
//! conflict fix, and retrying and discarding unpushed commits.
//!
//! GitLab runs for real with its API stubbed (`GITLAB_HOST`); the control
//! plane is started with both switches at `rust` for recording and verifying
//! alike, since the TypeScript side answers `x-autopilot-legacy` requests
//! whatever they are.

mod support;

use serde_json::{json, Value};

use support::http_stub::{serve, Stub};
use support::parity::{command, rows_json, Check};
use support::{start_with, Database};

const GROUP: &str = "run-lifecycle";

fn merge_request(number: u64, title: &str, merge_status: &str) -> Value {
    json!({
        "iid": number, "web_url": format!("https://gitlab.example.test/acme/app/-/merge_requests/{number}"), "state": "opened",
        "merge_status": merge_status, "draft": false, "title": title, "source_branch": format!("branch-{number}"),
        "sha": format!("head{number}"), "diff_refs": { "base_sha": "base000" }, "merge_commit_sha": null,
    })
}

fn gitlab_answer(method: &str, target: &str, _body: &str) -> (u16, String) {
    let ok = |value: Value| (200, value.to_string());
    match (method, target.split('?').next().unwrap_or(target)) {
        ("GET", "/api/v4/user") => ok(json!({ "id": 7, "username": "stub-user" })),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/5") => ok(merge_request(5, "Superseded", "can_be_merged")),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests/5/notes") => (201, json!({ "id": 1 }).to_string()),
        ("PUT", "/api/v4/projects/acme%2Fapp/merge_requests/5") => ok(merge_request(5, "Superseded", "can_be_merged")),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/6") => ok(merge_request(6, "Draft: Make it", "can_be_merged")),
        ("PUT", "/api/v4/projects/acme%2Fapp/merge_requests/6") => ok(merge_request(6, "Make it", "can_be_merged")),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/7") => ok(merge_request(7, "Conflicting", "cannot_be_merged")),
        _ => (404, json!({ "message": "404 Not found" }).to_string()),
    }
}

async fn seed(db: &sqlx::PgPool) {
    for statement in [
        "insert into projects (id, name, slug) values ('proj_life', 'Life', 'life')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_lab', 'proj_life', 'app', '/nonexistent/app.git', 'https://gitlab.example.test/acme/app.git', 'main', 0),
           ('repo_local', 'proj_life', 'local', '/nonexistent/local.git', null, 'main', 1)",
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values
           ('rt_life', 'Builder', 'tok', 'offline', 'rtfp-life', 'approved', '{}'::jsonb)",
        "insert into workstreams (id, project_id, title, branch, repo_id, status, pr_number, pr_url, unpushed_runtime_id, unpushed_sha, unpushed_refused) values
           ('ws_close', 'proj_life', 'Close', 'branch-5', 'repo_lab', 'backlog', 5, 'https://gitlab.example.test/acme/app/-/merge_requests/5', null, null, null),
           ('ws_plain', 'proj_life', 'Plain', 'plain', null, 'backlog', null, null, null, null, null),
           ('ws_draft', 'proj_life', 'Draft', 'branch-6', 'repo_lab', 'backlog', 6, 'https://gitlab.example.test/acme/app/-/merge_requests/6', null, null, null),
           ('ws_conflict', 'proj_life', 'Conflict', 'branch-7', 'repo_lab', 'backlog', 7, 'https://gitlab.example.test/acme/app/-/merge_requests/7', null, null, null),
           ('ws_nopr', 'proj_life', 'No PR', 'nopr', 'repo_lab', 'backlog', null, null, null, null, null),
           ('ws_local', 'proj_life', 'Local', 'local', 'repo_local', 'backlog', null, null, null, null, null),
           ('ws_unpushed', 'proj_life', 'Unpushed', 'unpushed', 'repo_lab', 'backlog', null, null, 'rt_life', 'abcdef1234567', 'credential')",
        "insert into tasks (id, workstream_id, title, objective) values
           ('task_close', 'ws_close', 'Close', 'Close it'),
           ('task_nopr', 'ws_nopr', 'No PR', 'Nothing yet'),
           ('task_unpushed', 'ws_unpushed', 'Unpushed', 'Push it')",
        "insert into runs (id, task_id, workstream_id, adapter, status, created_at) values
           ('run_close', 'task_close', 'ws_close', 'scripted', 'queued', now() - interval '2 minutes'),
           ('run_nopr', 'task_nopr', 'ws_nopr', 'scripted', 'running', now() - interval '2 minutes'),
           ('run_unpushed', 'task_unpushed', 'ws_unpushed', 'scripted', 'failed', now() - interval '2 minutes')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// What the commands left: events, runs and the workstreams' change-request and unpushed fields.
async fn left(db: &sqlx::PgPool, stub: &Stub) -> Value {
    json!({
        "events": rows_json(db, "select workstream_id, run_id, type, actor_id, payload from events where workstream_id like 'ws_%' order by seq").await,
        "runs": rows_json(db, "select workstream_id, status, mode, adapter, model, attempt, finished_at is not null as finished from runs order by workstream_id, created_at").await,
        "workstreams": rows_json(db, "select id, archived, pr_status, unpushed_runtime_id, unpushed_sha, unpushed_refused from workstreams order by id").await,
        "forge": json!(stub.received().into_iter().filter(|call| call["target"] != "/api/v4/user").collect::<Vec<_>>()),
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn workstream_commands_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let stub = serve(gitlab_answer).await;
    let scratch = tempfile::tempdir().unwrap();
    let path = support::failing_clis(scratch.path());
    let gitlab = stub.url();
    let server = start_with(
        &database.data_dir(),
        &database.url,
        &[
            ("AUTOPILOT_WORKER_HUB", "rust"),
            ("AUTOPILOT_PLUGIN_HOST", "rust"),
            ("PATH", &path),
            ("GITLAB_HOST", &gitlab),
            ("GITLAB_TOKEN", "stub-token"),
            ("GL_TOKEN", ""),
            ("GITHUB_TOKEN", ""),
            ("GH_TOKEN", ""),
            ("AUTOPILOT_CHANGE_SYNC_MS", "0"),
            ("CI_RESPONDER_POLL_MS", "0"),
        ],
    )
    .await;
    let db = database.pool().await;
    seed(&db).await;

    let mut check = Check::new(&server, GROUP);
    let steps: Vec<(&str, &str, Value)> = vec![
        ("POST", "/api/commands", command("workstream.openChange", json!({ "workstreamId": "ws_unknown" }))),
        ("POST", "/api/commands", command("workstream.openChange", json!({ "workstreamId": "ws_close" }))),
        ("POST", "/api/commands", command("workstream.openChange", json!({ "workstreamId": "ws_plain" }))),
        ("POST", "/api/commands", command("workstream.openChange", json!({ "workstreamId": "ws_local" }))),
        ("POST", "/api/commands", command("workstream.openChange", json!({ "workstreamId": "ws_nopr", "title": "Mine" }))),
        ("POST", "/api/commands", command("workstream.markReady", json!({ "workstreamId": "ws_unknown" }))),
        ("POST", "/api/commands", command("workstream.markReady", json!({ "workstreamId": "ws_plain" }))),
        ("POST", "/api/commands", command("workstream.markReady", json!({ "workstreamId": "ws_local" }))),
        ("POST", "/api/commands", command("workstream.markReady", json!({ "workstreamId": "ws_nopr" }))),
        ("POST", "/api/commands", command("workstream.markReady", json!({ "workstreamId": "ws_draft" }))),
        ("POST", "/api/commands", command("workstream.fixConflicts", json!({ "workstreamId": "ws_nopr" }))),
        ("POST", "/api/commands", command("workstream.fixConflicts", json!({ "workstreamId": "ws_draft" }))),
        ("POST", "/api/commands", command("workstream.fixConflicts", json!({ "workstreamId": "ws_conflict" }))),
        ("POST", "/api/commands", command("workstream.fixConflicts", json!({ "workstreamId": "ws_conflict" }))),
        ("POST", "/api/commands", command("workstream.unpushed.discard", json!({ "workstreamId": "ws_plain" }))),
        ("POST", "/api/commands", command("workstream.unpushed.retry", json!({ "workstreamId": "ws_unpushed" }))),
        ("POST", "/api/commands", command("workstream.unpushed.retry", json!({ "workstreamId": "ws_unpushed" }))),
        ("POST", "/api/commands", command("workstream.unpushed.discard", json!({ "workstreamId": "ws_unpushed" }))),
        ("POST", "/api/commands", command("workstream.unpushed.discard", json!({ "workstreamId": "ws_unpushed" }))),
        ("POST", "/api/commands", command("workstream.archive", json!({ "workstreamId": "ws_unknown" }))),
        ("POST", "/api/commands", command("workstream.archive", json!({ "workstreamId": "ws_close" }))),
        ("POST", "/api/workstreams/ws_plain/archive", Value::Null),
        ("POST", "/api/workstreams/ws_unknown/archive", Value::Null),
    ];
    for (method, path, body) in steps {
        let label = if body.is_null() { path.to_string() } else { format!("{} {}", body["type"].as_str().unwrap_or_default(), body["payload"]) };
        check.call(method, path, (!body.is_null()).then_some(body)).await;
        check.observe(&format!("{label} leaves"), None, (200, left(&db, &stub).await));
    }
    let failures = check.finish();

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}
