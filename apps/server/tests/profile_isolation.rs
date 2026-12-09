//! Cross-profile denial matrix: one profile can neither read, list, search,
//! report on, reach through an artifact or a PM, nor write another
//! profile's projects, tickets, notes, memory, workstreams and runs. Against
//! the real server and embedded database (`profile_scope`).
mod support;

use std::time::Duration;

use autopilot_contracts::profiles::DEFAULT_PROFILE_ID;
use serde_json::{json, Value};

const PROFILE: &str = "x-autopilot-profile";
const B: &str = "profile_bravo";

// Profile B's data. The default profile has the seed project `proj_notes`.
const B_PROJECT: &str = "proj_bbbbbbbbbb";
const B_TICKET: &str = "ptask_bbbbbbbbbb";
const B_NOTE: &str = "pnote_bbbbbbbbbb";
const B_MEMORY: &str = "mem_bbbbbbbbbb";
const B_WORKSTREAM: &str = "ws_bbbbbbbbbb";
const B_TASK: &str = "task_bbbbbbbbbb";
const B_RUN: &str = "run_bbbbbbbbbb";
const B_CONVERSATION: &str = "pconv_bbbbbbbbbb";
const B_TOKEN: &str = "bravo-run-tool-token";
/// A word only profile B's rows contain, to find it anywhere in an answer.
const B_SECRET: &str = "Zanzibar";

const A_PROJECT: &str = "proj_notes";
const A_WORKSTREAM: &str = "ws_aaaaaaaaaa";
const A_TASK: &str = "task_aaaaaaaaaa";
const A_RUN: &str = "run_aaaaaaaaaa";
const A_SECRET: &str = "Quixotic";

async fn seed(pool: &sqlx::PgPool) {
    sqlx::raw_sql(&format!(
        "insert into profiles (id, name) values ('{B}', 'Bravo');
         insert into projects (id, name, slug, owner_profile_id) values ('{B_PROJECT}', '{B_SECRET} project', 'bravo', '{B}');
         insert into project_tasks (id, project_id, title) values ('{B_TICKET}', '{B_PROJECT}', '{B_SECRET} ticket');
         insert into project_notes (id, project_id, title, body) values ('{B_NOTE}', '{B_PROJECT}', '{B_SECRET} note', '{B_SECRET} body');
         insert into memories (id, project_id, title, statement) values ('{B_MEMORY}', '{B_PROJECT}', '{B_SECRET} memory', '{B_SECRET} is the codename');
         insert into workstreams (id, project_id, title, branch) values ('{B_WORKSTREAM}', '{B_PROJECT}', '{B_SECRET} work', 'agent/bravo');
         insert into tasks (id, workstream_id, title) values ('{B_TASK}', '{B_WORKSTREAM}', '{B_SECRET} task');
         insert into runs (id, task_id, workstream_id, adapter, status, input_tokens, output_tokens, cost_usd, finished_at)
           values ('{B_RUN}', '{B_TASK}', '{B_WORKSTREAM}', 'claude', 'running', 7777, 7777, 77.77, now());
         insert into planning_conversations (id, project_id, title) values ('{B_CONVERSATION}', '{B_PROJECT}', 'Bravo PM');
         insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token)
           values ('lease_bbbbbbbbbb', '{B_RUN}', 'rt_local', 1, now() + interval '1 hour', 'active', '{B_TOKEN}');
         insert into workstreams (id, project_id, title, branch) values ('{A_WORKSTREAM}', '{A_PROJECT}', '{A_SECRET} work', 'agent/alpha');
         insert into tasks (id, workstream_id, title) values ('{A_TASK}', '{A_WORKSTREAM}', '{A_SECRET} task');
         insert into runs (id, task_id, workstream_id, adapter, status, finished_at) values ('{A_RUN}', '{A_TASK}', '{A_WORKSTREAM}', 'claude', 'succeeded', now());"
    ))
    .execute(pool)
    .await
    .unwrap();
}

fn as_profile(profile: &str) -> Vec<(&'static str, &str)> {
    if profile == DEFAULT_PROFILE_ID {
        Vec::new()
    } else {
        vec![(PROFILE, profile)]
    }
}

/// `path` answered for `profile`, as text.
async fn get(server: &support::Server, profile: &str, path: &str) -> (u16, String) {
    let (status, body) = server.call_with("GET", path, None, &as_profile(profile)).await;
    (status, body.to_string())
}

async fn command(server: &support::Server, profile: &str, kind: &str, payload: Value) -> (u16, Value) {
    server.call_with("POST", "/api/commands", Some(&json!({ "type": kind, "payload": payload })), &as_profile(profile)).await
}

/// The stream as `profile` opens it, up to and including its snapshot.
async fn stream_until_snapshot(server: &support::Server, profile: &str) -> String {
    let mut request = server.http.get(format!("{}/api/stream", server.base)).bearer_auth(support::TOKEN);
    for (name, value) in as_profile(profile) {
        request = request.header(name, value);
    }
    let mut response = request.send().await.unwrap();
    assert_eq!(response.status(), 200);
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !text.contains("\"kind\":\"snapshot\"") {
        let chunk = tokio::time::timeout_at(deadline, response.chunk()).await.expect("the snapshot in time").unwrap().expect("an open stream");
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    text
}

#[tokio::test]
async fn one_profile_cannot_reach_another_profiles_data() {
    let Some(db) = support::Database::open().await else { return };
    let server = support::start(&db.data_dir(), &db.url).await;
    let pool = db.pool().await;
    seed(&pool).await;

    // Children took their project's or workstream's profile (the triggers).
    for (table, id) in [("project_tasks", B_TICKET), ("project_notes", B_NOTE), ("memories", B_MEMORY), ("workstreams", B_WORKSTREAM), ("tasks", B_TASK), ("runs", B_RUN)] {
        let owner: String = sqlx::query_scalar(&format!("select owner_profile_id from {table} where id = $1")).bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(owner, B, "{table} inherits its parent's profile");
    }
    let owner: String = sqlx::query_scalar("select owner_profile_id from runs where id = $1").bind(A_RUN).fetch_one(&pool).await.unwrap();
    assert_eq!(owner, DEFAULT_PROFILE_ID);

    // Addressed reads, per data path: another profile's id answers as a missing one.
    let addressed = |project: &str, ticket: &str, workstream: &str, run: &str, conversation: Option<&str>| {
        let mut paths = vec![
            ("project", format!("/api/projects/{project}")),
            ("notes", format!("/api/projects/{project}/notes")),
            ("memory", format!("/api/projects/{project}/memories")),
            ("memory search", format!("/api/projects/{project}/memories?q=codename")),
            ("ticket", format!("/api/project-tasks/{ticket}")),
            ("ticket list of a project", format!("/api/project-tasks?projectId={project}")),
            ("workstream", format!("/api/workstreams/{workstream}")),
            ("run events", format!("/api/workstreams/{workstream}/events")),
            ("run artifact (diff)", format!("/api/runs/{run}/diff")),
            ("run record", format!("/api/debug/runs/{run}")),
            ("search (references)", format!("/api/references?ids={workstream},{run}")),
            ("report (usage)", format!("/api/usage?projectId={project}")),
            ("PM context (planning)", format!("/api/projects/{project}/planning")),
            ("workstream chat", format!("/api/chat/workstream/{workstream}")),
        ];
        if let Some(conversation) = conversation {
            paths.push(("PM conversation", format!("/api/chat/planning/{conversation}")));
        }
        paths
    };
    let mut failures = Vec::new();
    for (path_kind, path) in addressed(B_PROJECT, B_TICKET, B_WORKSTREAM, B_RUN, Some(B_CONVERSATION)) {
        let (status, body) = get(&server, DEFAULT_PROFILE_ID, &path).await;
        if status != 404 || body.contains(B_SECRET) {
            failures.push(format!("default → B {path_kind} {path}: {status} {body}"));
        }
        // The owner reaches it: the denial is about the profile, not the route.
        let (status, body) = get(&server, B, &path).await;
        if status == 404 && body.contains(profile_not_found()) {
            failures.push(format!("B → B {path_kind} {path}: refused its own data"));
        }
    }
    for (path_kind, path) in addressed(A_PROJECT, "ptask_aaaaaaaaaa", A_WORKSTREAM, A_RUN, None) {
        let (status, body) = get(&server, B, &path).await;
        let leaks = body.contains(A_SECRET) || body.contains("Autopilot Notes");
        if path_kind != "ticket" && (status != 404 || leaks) {
            failures.push(format!("B → default {path_kind} {path}: {status} {body}"));
        }
    }

    // Lists, search, reports and the snapshot: nothing of the other profile, not even a count.
    for path in ["/api/snapshot", "/api/projects", "/api/workstreams", "/api/workstreams?archived=1", "/api/project-tasks", "/api/usage", "/api/note-captures", "/api/investigations", "/api/design/reviews", "/api/debug/leases", "/api/supervisor"] {
        let (status, body) = get(&server, DEFAULT_PROFILE_ID, path).await;
        if status != 200 || body.contains(B_SECRET) || body.contains(B_PROJECT) || body.contains(B_WORKSTREAM) || body.contains("7777") {
            failures.push(format!("default list {path}: {status} {body}"));
        }
        if path == "/api/supervisor" {
            continue;
        }
        let (status, body) = get(&server, B, path).await;
        if status != 200 || body.contains(A_SECRET) || body.contains(A_PROJECT) || body.contains(A_WORKSTREAM) {
            failures.push(format!("B list {path}: {status} {body}"));
        }
    }
    let (_, snapshot) = server.call_with("GET", "/api/snapshot", None, &as_profile(B)).await;
    assert_eq!(snapshot["projects"].as_array().map(|projects| projects.iter().map(|p| p["id"].clone()).collect::<Vec<_>>()), Some(vec![json!(B_PROJECT)]));
    assert_eq!(snapshot["workstreams"].as_array().map(|list| list.iter().map(|w| w["id"].clone()).collect::<Vec<_>>()), Some(vec![json!(B_WORKSTREAM)]));
    let (_, usage) = server.call_with("GET", "/api/usage", None, &as_profile(B)).await;
    assert_eq!(usage["usage"]["totals"]["inputTokens"], json!(7777), "B's report counts B's run: {usage}");

    // The PM's context names only its own profile's other projects.
    let context = autopilot_server::domain::planning_context::context(&pool, A_PROJECT, None).await.unwrap().unwrap_or_else(|err| panic!("{}", err.0));
    if context.to_string().contains(B_SECRET) {
        failures.push(format!("default PM context names B's project: {context}"));
    }
    let context = autopilot_server::domain::planning_context::context(&pool, B_PROJECT, None).await.unwrap().unwrap_or_else(|err| panic!("{}", err.0));
    if context.to_string().contains("Autopilot Notes") || context.to_string().contains(A_SECRET) {
        failures.push(format!("B's PM context names the default profile's project: {context}"));
    }

    // The Head of Product and voice chats are the default profile's.
    for path in ["/api/supervisor", "/api/chat/supervisor/supervisor", "/api/voice/turns"] {
        let (status, _) = get(&server, B, path).await;
        if status != 403 {
            failures.push(format!("B {path}: {status}, expected the default-profile refusal"));
        }
    }

    // Writes: refused, and nothing changed.
    let writes = [
        ("project.update", json!({ "projectId": B_PROJECT, "name": "Renamed" })),
        ("projectNote.create", json!({ "projectId": B_PROJECT, "title": "Planted", "body": "Planted" })),
        ("workstream.archive", json!({ "workstreamId": B_WORKSTREAM })),
        ("run.cancel", json!({ "runId": B_RUN })),
        ("project.reorder", json!({ "projectIds": [B_PROJECT, A_PROJECT] })),
    ];
    for (kind, payload) in writes {
        let (status, body) = command(&server, DEFAULT_PROFILE_ID, kind, payload).await;
        if status != 404 {
            failures.push(format!("default write {kind} on B: {status} {body}"));
        }
    }
    let (status, body) = command(&server, B, "projectNote.create", json!({ "projectId": A_PROJECT, "title": "Planted", "body": "Planted" })).await;
    if status != 404 {
        failures.push(format!("B write projectNote.create on default: {status} {body}"));
    }
    let untouched: (String, bool, i64, String) = sqlx::query_as(
        "select p.name, w.archived, (select count(*) from project_notes where title = 'Planted'), r.status
           from projects p, workstreams w, runs r where p.id = $1 and w.id = $2 and r.id = $3",
    )
    .bind(B_PROJECT)
    .bind(B_WORKSTREAM)
    .bind(B_RUN)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(untouched, (format!("{B_SECRET} project"), false, 0, "running".into()), "a refused write changed nothing");

    // A run's tool token acts as its run's profile.
    let run_token = [("authorization", format!("Bearer {B_TOKEN}"))];
    let headers: Vec<(&str, &str)> = run_token.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let (status, body) = server.call_with("POST", "/api/agent/tools/memory", Some(&json!({ "projectId": A_PROJECT, "query": "notes" })), &headers).await;
    if status != 404 {
        failures.push(format!("B's run token naming the default project: {status} {body}"));
    }

    // A project the acting profile creates is its own, and another profile's name is no conflict.
    let (status, created) = command(&server, B, "project.create", json!({ "name": "Autopilot Notes" })).await;
    assert_eq!(status, 200, "{created}");
    let created_id = created["result"]["projectId"].as_str().or(created["projectId"].as_str()).map(str::to_owned).unwrap_or_else(|| panic!("{created}"));
    let (owner, slug): (String, String) = sqlx::query_as("select owner_profile_id, slug from projects where id = $1").bind(&created_id).fetch_one(&pool).await.unwrap();
    assert_eq!(owner, B);
    let seed_slug: String = sqlx::query_scalar("select slug from projects where id = $1").bind(A_PROJECT).fetch_one(&pool).await.unwrap();
    assert_ne!(slug, seed_slug);

    // An unknown or disabled profile acts as nobody.
    let (status, _) = server.call_with("GET", "/api/snapshot", None, &[(PROFILE, "profile_nobody")]).await;
    assert_eq!(status, 403);
    sqlx::query("update profiles set status = 'disabled' where id = $1").bind(B).execute(&pool).await.unwrap();
    let (status, _) = server.call_with("GET", "/api/snapshot", None, &as_profile(B)).await;
    assert_eq!(status, 403);
    sqlx::query("update profiles set status = 'active' where id = $1").bind(B).execute(&pool).await.unwrap();

    // The stream: each profile's replay and snapshot carry only its own data.
    let mine = stream_until_snapshot(&server, B).await;
    if mine.contains(A_PROJECT) || mine.contains(A_WORKSTREAM) {
        failures.push(format!("B's stream carries default data: {mine}"));
    }
    let theirs = stream_until_snapshot(&server, DEFAULT_PROFILE_ID).await;
    if theirs.contains(B_PROJECT) || theirs.contains(B_WORKSTREAM) || theirs.contains(&created_id) {
        failures.push(format!("the default stream carries B's data: {theirs}"));
    }

    assert!(failures.is_empty(), "cross-profile leaks:\n{}", failures.join("\n"));
    pool.close().await;
    drop(server);
    db.close().await;
}

fn profile_not_found() -> &'static str {
    "\"Not found\""
}
