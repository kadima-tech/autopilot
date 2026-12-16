//! `verification/delivery`: a merge is recorded once, and a Done ticket stays Done.

mod support;

use std::sync::Arc;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::http_stub::serve;
use support::parity::{command, rows_json};
use support::{lock_waiters, seed, start, start_with, Database, Server};

fn gitlab_merged(method: &str, target: &str, _body: &str) -> (u16, String) {
    match (method, target.split('?').next().unwrap_or(target)) {
        ("GET", "/api/v4/user") => (200, json!({ "id": 7, "username": "stub-user" }).to_string()),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/14") => (
            200,
            json!({
                "iid": 14, "web_url": "https://gitlab.example.test/acme/app/-/merge_requests/14", "state": "merged",
                "merge_status": "can_be_merged", "draft": false, "title": "Work", "source_branch": "feature-14",
                "sha": "head14", "diff_refs": { "base_sha": "base000" }, "merge_commit_sha": "merge14",
            })
            .to_string(),
        ),
        _ => (404, json!({ "message": "404 Not found" }).to_string()),
    }
}

async fn seed_merged(db: &PgPool) {
    seed(db, &[
        "insert into projects (id, name, slug) values ('proj_merge', 'Merge', 'merge')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_merge', 'proj_merge', 'app', '/nonexistent/repo_merge.git', 'https://gitlab.example.test/acme/app.git', 'main', 0)",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order) values ('pt_merge', 'proj_merge', 'Ship it', 'Ship', 'in_review', 0)",
        "insert into workstreams (id, project_id, title, branch, base_branch, repo_id, status, pr_number, pr_url, archived, workspace_mode, project_task_id) values
           ('ws_merge', 'proj_merge', 'Ship it', 'feature-14', 'main', 'repo_merge', 'ready_to_merge', 14, 'https://gitlab.example.test/acme/app/-/merge_requests/14', false, 'forge', 'pt_merge')",
    ])
    .await;
}

fn send(server: &Arc<Server>, body: Value) -> tokio::task::JoinHandle<(u16, Value)> {
    let server = server.clone();
    tokio::spawn(async move { server.call("POST", "/api/commands", Some(&body)).await })
}

#[tokio::test(flavor = "multi_thread")]
async fn two_recorders_of_one_merge_record_it_once() {
    let Some(database) = Database::open().await else { return };
    let stub = serve(gitlab_merged).await;
    let scratch = tempfile::tempdir().unwrap();
    let path = support::failing_clis(scratch.path());
    let gitlab = stub.url();
    let server = Arc::new(
        start_with(
            &database.data_dir(),
            &database.url,
            &[("PATH", &path), ("GITLAB_HOST", &gitlab), ("GITLAB_TOKEN", "stub-token"), ("GL_TOKEN", ""), ("GITHUB_TOKEN", ""), ("GH_TOKEN", ""), ("AUTOPILOT_CHANGE_SYNC_MS", "0")],
        )
        .await,
    );
    let db = database.pool().await;
    seed_merged(&db).await;

    let mut held = db.begin().await.unwrap();
    sqlx::query("select pg_advisory_xact_lock(hashtextextended('ws_merge', 0))").execute(&mut *held).await.unwrap();
    let first = send(&server, command("workstream.integrate", json!({ "workstreamId": "ws_merge" })));
    let second = send(&server, command("workstream.integrate", json!({ "workstreamId": "ws_merge" })));
    lock_waiters(&db, "pg_advisory_xact_lock", 2).await;
    held.commit().await.unwrap();
    let answers = [first.await.unwrap(), second.await.unwrap()];

    let recorded = rows_json(
        &db,
        "select (select count(*) from events where workstream_id = 'ws_merge' and type = 'workstream.integrated') as integrated,
                (select status from workstreams where id = 'ws_merge') as workstream,
                (select status from project_tasks where id = 'pt_merge') as ticket",
    )
    .await;
    assert_eq!(recorded, json!([{ "integrated": 1, "workstream": "done", "ticket": "done" }]), "{answers:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_in_review_does_not_move_a_done_ticket_back() {
    let Some(database) = Database::open().await else { return };
    let _server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db, &[
        "insert into projects (id, name, slug) values ('proj_board', 'Board', 'board')",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order) values ('pt_board', 'proj_board', 'Ship it', 'Ship', 'in_progress', 0)",
    ])
    .await;

    let mut held = db.begin().await.unwrap();
    sqlx::query("select id from project_tasks where id = 'pt_board' for update").execute(&mut *held).await.unwrap();
    let pool = db.clone();
    let review = tokio::spawn(async move { autopilot_server::domain::change_request::advance_project_task_for_delivery(&pool, Some("pt_board"), "in_review").await.unwrap() });
    lock_waiters(&db, "update project_tasks", 1).await;
    sqlx::query("update project_tasks set status = 'done' where id = 'pt_board'").execute(&mut *held).await.unwrap();
    held.commit().await.unwrap();
    let moved = review.await.unwrap();

    let status: String = sqlx::query_scalar("select status from project_tasks where id = 'pt_board'").fetch_one(&db).await.unwrap();
    assert_eq!(status, "done", "the merge's Done stands (moved: {moved})");
}
