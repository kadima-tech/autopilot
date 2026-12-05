//! The workspace probe, the reviewer's Verify step and a design review's
//! grounding pack, whichever side runs them: the TypeScript hub and plugins,
//! the Rust hub with the TypeScript plugins (which still runs `workstream.verify`
//! and the collector, through the mode the Rust hub decided), and both
//! switches at `rust`, where the probe's mode, the checkout provisioner, the
//! Verify step and the collector are this server's.
//!
//! A scripted worker that keeps its own checkouts answers the probe from
//! another machine (it takes leases over git and is told which finished
//! workstreams to release), prepares a checkout under a checkout lease for a
//! Verify step whose computer is offline, answers the probe again from this
//! machine, runs a step in the shared checkout, captures a screenshot the step
//! keeps on the run, and captures the product for a design review's pack in
//! the repository checkout recorded on its machine. The frames and rows must
//! be the same in all three. The `workstream-verify` group holds the Verify
//! step's refusals with no worker connected to the TypeScript command's
//! recorded answers.

mod support;

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::git::{commit, git};
use support::parity::{command, normalize, rows_json, Check};
use support::worker::{mask, Worker, KEY, RUNTIME, SETTLE};
use support::{repo_root, start_with, Database, Server, Side};

/// An 8×8 PNG with visible detail.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAYAAADED76LAAAAE0lEQVR4nGP49evXf3yYYWQoAACTt/tBUlHWlgAAAABJRU5ErkJggg==";

static CHECKOUT_LEASE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"co_[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap());
static ATTACHMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\batt_[0-9a-f]{10}\b").unwrap());

async fn exec(db: &PgPool, sql: &str) {
    sqlx::query(sql).execute(db).await.unwrap_or_else(|err| panic!("{err}: {sql}"));
}

/// A repository's mirror with a component, a token sheet and a workstream branch, at fixed commits.
fn mirror(data_dir: &std::path::Path) -> String {
    let work = data_dir.join("v-work");
    std::fs::create_dir_all(work.join("src/components")).unwrap();
    git(&work, &["init", "-q", "--initial-branch=main"]);
    commit(&work, "src/components/Button.tsx", "export const Button = () => <button className=\"btn primary\">Go</button>;\n", "button");
    commit(&work, "src/tokens.css", ":root {\n  --accent: #3366ff;\n  --space-2: 8px;\n}\n", "tokens");
    git(&work, &["checkout", "-q", "-b", "agent/v"]);
    commit(&work, "notes.txt", "work\n", "work");
    let repos = data_dir.join("repos");
    std::fs::create_dir_all(&repos).unwrap();
    let bare = repos.join("repo_v.git");
    git(&repos, &["clone", "-q", "--bare", work.to_str().unwrap(), bare.to_str().unwrap()]);
    bare.display().to_string()
}

async fn seed(db: &PgPool, data_dir: &std::path::Path) {
    let mirror_path = mirror(data_dir);
    let configuration = json!({ "playbook": { "test": "npm test", "run": "npm start", "capture": "shot --out {out} --screen {route}" } });
    sqlx::query("insert into projects (id, name, slug, configuration) values ('proj_v', 'Verify', 'verify', $1), ('proj_bare', 'Bare', 'bare', '{}'::jsonb)")
        .bind(&configuration)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("insert into repos (id, project_id, name, mirror_path, default_branch) values ('repo_v', 'proj_v', 'web', $1, 'main')")
        .bind(&mirror_path)
        .execute(db)
        .await
        .unwrap();
    for statement in [
        "insert into runtimes (id, name, token, status) values ('rt_gone', 'Gone box', 'tok', 'offline')",
        "insert into workstreams (id, project_id, repo_id, title, branch, base_branch, workspace_mode, repo_ready) values
           ('ws_v', 'proj_v', 'repo_v', 'Verify', 'agent/v', 'main', 'mirror', true),
           ('ws_live', 'proj_v', 'repo_v', 'Live', 'agent/live', 'main', 'mirror', true),
           ('ws_fresh', 'proj_v', null, 'Fresh', 'agent/fresh', 'main', null, false),
           ('ws_bare', 'proj_bare', null, 'Bare', 'agent/bare', 'main', null, false)",
        "insert into workstreams (id, project_id, repo_id, title, branch, base_branch, workspace_mode, repo_ready, unpushed_runtime_id, unpushed_sha) values
           ('ws_held', 'proj_v', 'repo_v', 'Held', 'agent/held', 'main', 'mirror', true, 'rt_gone', 'abcdef1234567890')",
        "insert into workstreams (id, project_id, title, branch, archived, updated_at) values
           ('ws_old', 'proj_v', 'Old', 'agent/old', true, '2026-01-01T00:00:00Z'), ('ws_older', 'proj_v', 'Older', 'agent/older', true, '2025-12-01T00:00:00Z')",
        "insert into workstreams (id, project_id, title, branch, status, updated_at) values ('ws_merged', 'proj_v', 'Merged', 'agent/merged', 'done', '2026-02-01T00:00:00Z')",
        "insert into tasks (id, workstream_id, title) values ('task_v', 'ws_v', 'T'), ('task_live', 'ws_live', 'T')",
        "insert into runs (id, task_id, workstream_id, adapter, status, runtime_id) values
           ('run_v', 'task_v', 'ws_v', 'scripted', 'completed', 'rt_gone'), ('run_live', 'task_live', 'ws_live', 'scripted', 'running', 'rt_gone')",
        "insert into project_tasks (id, project_id, title, objective, kind, status, sort_order) values ('ptask_v', 'proj_v', 'Search', 'Find things.', 'feature', 'backlog', 0)",
        "insert into repo_local_sources (repo_id, machine_id, path) values ('repo_v', 'machine-parity', '/checkouts/web')",
    ] {
        exec(db, statement).await;
    }
}

fn verify(workstream: &str, action: &str, route: Option<&str>) -> Value {
    let mut payload = json!({ "workstreamId": workstream, "action": action });
    if let Some(route) = route {
        payload["route"] = json!(route);
    }
    command("workstream.verify", payload)
}

/// The Verify step's refusals with no worker connected, held to the TypeScript command's answers.
async fn refusals(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "workstream-verify");
    for body in [
        verify("ws_missing", "test", None),
        verify("ws_bare", "test", None),
        verify("ws_v", "fake", None),
        verify("ws_live", "test", None),
        verify("ws_held", "test", None),
        verify("ws_fresh", "test", None),
        verify("ws_v", "test", None),
    ] {
        check.call("POST", "/api/commands", Some(body)).await;
        // Only this server serves the status; it reads what either side's command wrote.
        let path = "/api/workstreams/ws_v/verify-status";
        let status = server.call(Side::Rust, "GET", path, None).await;
        check.observe(&format!("GET {path}"), None, status);
    }
    check.finish()
}

struct Transcript {
    base: String,
    data_dir: String,
    /// The commit the control plane runs from, which a grounding pack compares with its own.
    running: String,
    steps: Vec<Value>,
}

impl Transcript {
    fn scrub(&self, value: &Value) -> Value {
        let masked = mask(value, &self.base, &self.data_dir);
        normalize(&self.text(&masked), true)
    }

    fn text(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => {
                let text = ATTACHMENT.replace_all(&CHECKOUT_LEASE.replace_all(text, "<checkout-lease>"), "att_<generated>").replace(&self.running, "<running>").replace(&self.running[..7], "<running>");
                json!(text)
            }
            Value::Array(items) => Value::Array(items.iter().map(|item| self.text(item)).collect()),
            Value::Object(map) => Value::Object(
                map.iter().map(|(key, value)| (key.clone(), if key == "requestId" { json!("<request>") } else { self.text(value) })).collect(),
            ),
            other => other.clone(),
        }
    }

    fn step(&mut self, name: &str, worker: &mut Worker, answer: Value) {
        let received: Vec<Value> = std::mem::take(&mut worker.received);
        let step = self.scrub(&json!({ "step": name, "answer": answer, "worker": received }));
        self.steps.push(step);
    }
}

async fn post(server: &Server, body: &Value) -> Value {
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(body)).await;
    json!({ "status": status, "body": answer })
}

async fn status(server: &Server, workstream: &str) -> Value {
    server.call(Side::Rust, "GET", &format!("/api/workstreams/{workstream}/verify-status"), None).await.1
}

async fn leases(db: &PgPool) -> Value {
    rows_json(db, "select id, runtime_id, workstream_id, repo_id, read_refs, expires_at > now() as live from checkout_leases order by id").await
}

/// A command the worker answers: it waits for `workspace.exec`, sends `progress` lines, then the result with that request's id.
async fn answered(server: &Server, db: &PgPool, worker: &mut Worker, body: &Value, progress: &[&str], result: Value) -> Value {
    let mut running = Box::pin(post(server, body));
    let exec = tokio::select! {
        exec = worker.until(Some("workspace.exec")) => exec,
        answer = &mut running => panic!("{body} was answered without asking the worker: {answer}"),
    };
    let script = async {
        let during = json!({ "status": status(server, exec["workstreamId"].as_str().unwrap_or_default()).await, "leases": leases(db).await });
        for line in progress {
            worker.send(json!({ "type": "workspace.exec.progress", "requestId": exec["requestId"], "detail": line })).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let progressed = status(server, exec["workstreamId"].as_str().unwrap_or_default()).await;
        let mut result = result;
        result["type"] = json!("workspace.exec.result");
        result["requestId"] = exec["requestId"].clone();
        worker.send(result).await;
        json!({ "during": during, "progressed": progressed })
    };
    let (answer, during) = tokio::join!(running, script);
    worker.listen(SETTLE).await;
    json!({ "answer": answer, "during": during, "after": { "status": status(server, "ws_v").await, "leases": leases(db).await } })
}

async fn live(server: &Server, db: &PgPool, t: &mut Transcript) {
    let capabilities = json!({
        "protocol": 2, "adapters": ["scripted", "claude"], "maxConcurrent": 2, "workspaces": ["git", "shared"],
        "checkoutOnDemand": true, "desktop": true, "desktopKinds": ["container"],
        // A design review starts only where a harness is installed.
        "harnesses": [{ "id": "claude", "adapter": "claude", "status": "ready" }],
    });
    let mut worker = Worker::connect_as(server, RUNTIME, KEY, capabilities).await;
    worker.hello("inc_probe").await;
    let ok = worker.until(Some("hello.ok")).await;
    let (code, approved) = server.call(Side::Rust, "POST", &format!("/api/runtimes/{RUNTIME}/approve"), None).await;
    assert_eq!(code, 200, "{approved}");
    worker.until(Some("plugins.update")).await;
    worker.received.clear();
    let probe = ok["workspaceProbe"].as_str().expect("a workspace probe path").to_string();
    t.step("the probe path", &mut worker, json!(probe.clone()));

    worker.send(json!({ "type": "workspace.probe", "installId": "another-machine" })).await;
    worker.until(Some("workspaces.release")).await;
    t.step("from another machine it takes leases over git and releases finished work", &mut worker, Value::Null);

    let prepared = answered(
        server,
        db,
        &mut worker,
        &verify("ws_v", "test", None),
        &["Fetching agent/v", "Prepared agent/v at 1234567"],
        json!({ "ok": true, "detail": "Finished successfully.", "output": "12 passing", "checkout": "prepared" }),
    )
    .await;
    t.step("it prepares a checkout under a lease for work whose computer is offline", &mut worker, prepared);

    let install_id = std::fs::read_to_string(&probe).unwrap().trim().to_string();
    worker.send(json!({ "type": "workspace.probe", "installId": install_id })).await;
    worker.listen(SETTLE).await;
    t.step("from this machine it shares the data directory and releases nothing", &mut worker, Value::Null);

    let failing = answered(
        server,
        db,
        &mut worker,
        &verify("ws_v", "run", None),
        &[],
        json!({ "ok": false, "detail": "The command exited with 1.", "output": "boom\nfailed", "checkout": "existing" }),
    )
    .await;
    t.step("a failing step in the shared checkout", &mut worker, failing);

    let shot = json!({ "name": "shot.png", "mimeType": "image/png", "data": PNG });
    let captured = answered(
        server,
        db,
        &mut worker,
        &verify("ws_v", "capture", Some("/settings")),
        &[],
        json!({ "ok": true, "detail": "Captured.", "output": "", "checkout": "existing", "screenshot": shot }),
    )
    .await;
    let images = rows_json(db, "select type, payload from events where workstream_id = 'ws_v' and type = 'agent.image' order by seq").await;
    t.step("a capture is kept on the latest run", &mut worker, json!({ "captured": captured, "images": images }));

    let busy = answered(
        server,
        db,
        &mut worker,
        &verify("ws_v", "test", None),
        &[],
        json!({ "ok": false, "detail": "Another step holds the checkout.", "checkout": "busy" }),
    )
    .await;
    t.step("a busy checkout skips the step", &mut worker, busy);

    let start = command("design.review.start", json!({ "projectId": "proj_v", "projectTaskId": "ptask_v", "title": "Search", "brief": "Find faster.", "mode": "annotated-spec" }));
    let running = post(server, &start);
    let script = async {
        let exec = worker.until(Some("workspace.exec")).await;
        worker.send(json!({ "type": "workspace.exec.result", "requestId": exec["requestId"], "ok": true, "detail": "Captured.", "screenshot": shot })).await;
    };
    let (answer, ()) = tokio::join!(running, script);
    worker.listen(SETTLE).await;
    let left = json!({
        "answer": answer["status"],
        "grounding": rows_json(db, "select title, grounding from design_reviews order by title").await,
        "attachments": rows_json(db, "select name, mime_type, size, workstream_id, run_id from attachments where workstream_id is null order by name").await,
    });
    t.step("a design review's pack captures the product in the checkout recorded on the worker's machine", &mut worker, left);
}

async fn transcript(envs: &[(&str, &str)], record_refusals: bool) -> (Vec<String>, Vec<Value>) {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let mut all = vec![("GITHUB_TOKEN", ""), ("GH_TOKEN", ""), ("AUTOPILOT_WORKBENCH_URL", ""), ("AUTOPILOT_CHROME_PATH", "")];
    all.extend_from_slice(envs);
    let server = start_with(&data_dir, &database.url, &all).await;
    let db = database.pool().await;
    seed(&db, &data_dir).await;
    let failures = if record_refusals { refusals(&server).await } else { Vec::new() };
    let running = git(&repo_root(), &["rev-parse", "HEAD"]);
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), running, steps: Vec::new() };
    live(&server, &db, &mut t).await;
    drop(server);
    db.close().await;
    database.close().await;
    (failures, t.steps)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_probe_verify_and_grounding_are_the_same_whichever_side_runs_them() {
    if Database::open().await.is_none() {
        return;
    }
    let (_, typescript) = transcript(&[], false).await;
    let (_, linked) = transcript(&[("AUTOPILOT_WORKER_HUB", "rust")], false).await;
    let (failures, rust) = transcript(&[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust")], true).await;
    assert!(failures.is_empty(), "{} step(s) differ from the recording:\n{}", failures.len(), failures.join("\n"));
    for (name, other) in [("rust hub, typescript plugins", &linked), ("rust", &rust)] {
        for (index, (a, b)) in typescript.iter().zip(other.iter()).enumerate() {
            assert_eq!(a, b, "live step {index} differs between the typescript side and {name}:\n  typescript {a}\n  {name} {b}");
        }
        assert_eq!(typescript.len(), other.len());
    }
}
