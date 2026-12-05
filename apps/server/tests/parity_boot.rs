//! What the TypeScript hub relayed for this server, held to its recording: a
//! cancelled run reaches the worker holding it (with `keepWork` after a
//! steering stop), finished workstreams reach every `git` computer. And a
//! fresh start: the schema, the tool catalog and the demo project seeded as
//! the TypeScript API seeded them, a worker admitted, and a route that does
//! not exist answered as Fastify answered it.

mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, compare_transcript};
use support::worker::{wait_for, Transcript, Worker, KEY, RUNTIME, SETTLE};
use support::{start, Database};

/// A run the worker holds, as a grant would have left it.
async fn running(db: &PgPool, id: &str) {
    for statement in [
        format!("insert into workstreams (id, project_id, title, branch) values ('ws_{id}', 'proj_link', '{id}', '{id}')"),
        format!("insert into tasks (id, workstream_id, title) values ('task_{id}', 'ws_{id}', 'Task')"),
        format!("insert into runs (id, task_id, workstream_id, adapter, status, runtime_id) values ('{id}', 'task_{id}', 'ws_{id}', 'scripted', 'running', '{RUNTIME}')"),
        format!("insert into leases (id, run_id, runtime_id, epoch, expires_at, status) values ('lease_{id}', '{id}', '{RUNTIME}', 1, now() + interval '1 hour', 'active')"),
    ] {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// One worker on the git transport.
async fn transcript() -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start(&data_dir, &database.url).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_link', 'Link', 'link')").execute(&db).await.unwrap();
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };

    let capabilities = json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["shared", "git"] });
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, capabilities).await;
    worker.hello("inc_link").await;
    worker.until(Some("hello.ok")).await;
    let (status, answer) = server.call("POST", &format!("/api/runtimes/{RUNTIME}/approve"), None).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("plugins.update")).await;
    worker.send(json!({ "type": "workspace.probe", "installId": "another computer" })).await;
    worker.listen(SETTLE).await;
    worker.received.clear();

    running(&db, "run_plain").await;
    let (status, answer) = server.call("POST", "/api/commands", Some(&command("run.cancel", json!({ "runId": "run_plain" })))).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("cancel")).await;
    t.step("a cancelled run", &mut worker, Value::Null);

    running(&db, "run_steered").await;
    sqlx::query("insert into run_steering_interrupts (run_id) values ('run_steered')").execute(&db).await.unwrap();
    let (status, answer) = server.call("POST", "/api/commands", Some(&command("run.cancel", json!({ "runId": "run_steered" })))).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("cancel")).await;
    t.step("a run a steering message stopped keeps its work", &mut worker, Value::Null);

    // What archiving or integrating a workstream announces in its transaction.
    let released = json!({ "kind": "runtime-control", "action": "release-workspaces", "workstreamIds": ["ws_run_plain"] });
    sqlx::query("select pg_notify('autopilot_stream', $1)").bind(released.to_string()).execute(&db).await.unwrap();
    worker.until(Some("workspaces.release")).await;
    t.step("a finished workstream's checkout", &mut worker, Value::Null);

    drop(server);
    database.close().await;
    t.steps
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hub_relays_cancellations_and_releases_as_the_typescript_hub_did() {
    if Database::open().await.is_none() {
        return;
    }
    compare_transcript("hub-relays", &transcript().await);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_server_boots_seeded_and_answers_an_unknown_route_as_fastify_did() {
    let Some(database) = Database::open().await else { return };
    let data_dir = database.data_dir();
    let server = start(&data_dir, &database.url).await;
    let db = database.pool().await;

    let seeded: i64 = sqlx::query_scalar("select count(*) from tool_definitions where created_by = 'system:seed'").fetch_one(&db).await.unwrap();
    assert_eq!(seeded as usize, autopilot_contracts::database::builtin_tool_seed().tools.len());
    wait_for(&db, "select count(*) = 1 from schema_markers where id = 'chat_store.workstream_backfill'").await;
    // Seeded with the demo project, as the TypeScript API seeds a fresh install.
    let (status, projects) = server.call("GET", "/api/projects", None).await;
    assert_eq!((status, &projects["projects"][0]["id"]), (200, &json!("proj_notes")), "{projects}");

    let (status, refused) = server.call("POST", "/api/not-served-here", None).await;
    assert_eq!(status, 404);
    assert_eq!(refused, json!({ "message": "Route POST:/api/not-served-here not found", "error": "Not Found", "statusCode": 404 }));

    let mut worker = Worker::connect(&server).await;
    worker.hello("inc_alone").await;
    let ok = worker.until(Some("hello.ok")).await;
    assert_eq!(ok["heartbeatMs"], json!(5000));
    // This server writes its own workspace probe, so a worker can still show it shares the disk.
    let probe = ok["workspaceProbe"].as_str().unwrap_or_else(|| panic!("a workspace probe in {ok}"));
    assert_eq!(std::path::Path::new(probe), data_dir.join("install-id"));

    drop(server);
    database.close().await;
}

/// What a fresh install was seeded with: the demo project, its repository and
/// the commit in its mirror, and the local runtime.
async fn seeded() -> Value {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start(&data_dir, &database.url).await;
    let db = database.pool().await;
    let one = |sql: &'static str| {
        let db = db.clone();
        async move { sqlx::query_scalar::<_, Value>(&format!("select coalesce(jsonb_agg(to_jsonb(t)), '[]'::jsonb) from ({sql}) t")).fetch_one(&db).await.unwrap() }
    };
    let mirror = data_dir.join("repos/repo_notes.git");
    let log = support::git::git(&data_dir, &["--git-dir", mirror.to_str().unwrap(), "log", "--format=%s %T", "main"]);
    let seeded = json!({
        "projects": one("select id, name, slug from projects").await,
        "repos": one("select id, project_id, name, mirror_path, remote_url, default_branch from repos").await,
        "runtimes": one("select id, name, host, os, arch, capabilities, status, token from runtimes").await,
        // The commit's subject and tree: its id carries the time it was made.
        "mirror": log,
    });
    let base = server.base.clone();
    drop(server);
    database.close().await;
    let mut seeded = support::worker::mask(&seeded, &base, &data_dir.display().to_string());
    // The local runtime is this machine, as `process.platform` and `process.arch` named it.
    use autopilot_contracts::computers::{process_arch, process_platform};
    let runtime = &mut seeded["runtimes"][0];
    assert_eq!((&runtime["os"], &runtime["arch"]), (&json!(process_platform(std::env::consts::OS)), &json!(process_arch())), "{runtime}");
    runtime["os"] = json!("<this machine>");
    runtime["arch"] = json!("<this machine>");
    seeded
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_install_is_seeded_as_the_typescript_api_seeded_it() {
    if Database::open().await.is_none() {
        return;
    }
    let seeded = seeded().await;
    assert_eq!(seeded["projects"][0]["id"], json!("proj_notes"), "{seeded:#}");
    compare_transcript("seed", &[seeded]);
}
