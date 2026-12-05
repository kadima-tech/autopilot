//! A workstream's Verify steps, the step runs they start, the reviewer's
//! Verify activity and the virtual desktop answer the same as the TypeScript
//! handlers they replace, whichever side holds the workers' sockets
//! (`AUTOPILOT_WORKER_HUB`).
//!
//! The steps and their refusals, and a live run of each kind of step (one
//! that fails, one that passes, a service stopped with `DELETE`, a command
//! that cannot start, and paging its output), are held to recordings made
//! from the TypeScript handlers (`verify-steps`, `step-runs`). The Verify
//! activity of a `workstream.verify` a scripted worker answers, and a
//! scripted worker relaying a kept desktop's state, frame and input and the
//! agent's desktop tool, are compared between the two hub values. A Verify
//! step's checkout lease token gets the same git access on `/api/git` from
//! this server as from the TypeScript endpoint.

mod support;

use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine;
use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::git::{commit, git, git_command};
use support::parity::{Check, command, compare_transcripts, normalize, typescript_transcript};
use support::worker::{admit, Worker, KEY, RUNTIME, SETTLE};
use support::{start_with, Database, Server, TOKEN};

/// An 8×8 PNG.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAYAAADED76LAAAAE0lEQVR4nGP49evXf3yYYWQoAACTt/tBUlHWlgAAAABJRU5ErkJggg==";
const RUN_TOKEN: &str = "tok-desktop-run";

static STEP_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"step_[0-9a-f]{16}").unwrap());

/// What differs between two runs by design: step and request ids, and the server's port and data directory.
struct Scrub {
    base: String,
    data_dir: String,
}

impl Scrub {
    fn text(&self, text: &str) -> String {
        STEP_ID.replace_all(&text.replace(&self.data_dir, "<data>").replace(&self.base, "<server>"), "<step>").into_owned()
    }

    fn value(&self, value: &Value) -> Value {
        let scrubbed = match value {
            Value::Object(map) => Value::Object(
                map.iter().map(|(key, value)| (key.clone(), if key == "requestId" { json!("<generated>") } else { self.value(value) })).collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(|item| self.value(item)).collect()),
            Value::String(text) => json!(self.text(text)),
            other => other.clone(),
        };
        normalize(&scrubbed, true)
    }
}

async fn seed(db: &PgPool, data_dir: &std::path::Path) {
    let configuration = json!({
        "playbook": { "test": "sh -c \"echo seven; exit 3\"", "build": "echo built", "run": "sleep 30", "runReal": "autopilot-no-such-program --flag" },
        "virtualDesktop": { "enabled": true, "kind": "container" },
    });
    sqlx::query("insert into projects (id, name, slug, configuration) values ('proj_verify', 'Verify', 'verify', $1)").bind(&configuration).execute(db).await.unwrap();
    for statement in [
        "insert into runtimes (id, name, token) values ('rt_named', 'Named computer', 'tok')",
        "insert into workstreams (id, project_id, title, branch) values
           ('ws_verify', 'proj_verify', 'Verify', 'agent/verify'), ('ws_gone', 'proj_verify', 'Gone', 'agent/gone'),
           ('ws_nodesk', 'proj_verify', 'No desktop', 'agent/nodesk'), ('ws_desktop', 'proj_verify', 'Desktop', 'agent/desktop')",
        "insert into workstreams (id, project_id, title, branch, workspace_mode) values ('ws_forge', 'proj_verify', 'Forge', 'agent/forge', 'forge')",
        "insert into tasks (id, workstream_id, title) values ('task_verify', 'ws_verify', 'T'), ('task_forge', 'ws_forge', 'T'), ('task_desktop', 'ws_desktop', 'T')",
        "insert into runs (id, task_id, workstream_id, adapter, status, runtime_id) values
           ('run_verify', 'task_verify', 'ws_verify', 'scripted', 'completed', 'rt_parity'),
           ('run_forge', 'task_forge', 'ws_forge', 'scripted', 'completed', 'rt_named')",
        r#"insert into events (workstream_id, run_id, type, payload) values
           ('ws_verify', 'run_verify', 'tool.call', '{"name": "Bash", "args": {"command": "echo  built"}, "ok": true, "exitCode": 0, "phase": "completed"}'),
           ('ws_verify', 'run_verify', 'tool.call', '{"name": "Bash", "args": {"cmd": "sh -c \"echo seven; exit 3\""}, "ok": false, "exitCode": 3, "phase": "completed"}'),
           ('ws_verify', 'run_verify', 'tool.call', '{"name": "Bash", "args": {"command": "sleep 30"}, "phase": "started"}')"#,
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    std::fs::create_dir_all(data_dir.join("worktrees/ws_verify/home")).unwrap();
}

/// One request to the side under test, observed scrubbed; answers the body as sent.
async fn call(check: &mut Check<'_>, scrub: &Scrub, method: &str, path: &str) -> Value {
    let (status, body) = check.server.call(check.side(), method, path, None).await;
    check.observe(&format!("{method} {}", scrub.text(path)), None, (status, scrub.value(&body)));
    body
}

/// Read a step run until it is no longer running or stopping, and observe that read.
async fn settled(check: &mut Check<'_>, scrub: &Scrub, id: &str) -> Value {
    let path = format!("/api/step-runs/{id}");
    for _ in 0..200 {
        let (status, body) = check.server.call(check.side(), "GET", &path, None).await;
        if !matches!(body.pointer("/run/status").and_then(Value::as_str), Some("running" | "stopping")) {
            check.observe(&format!("GET {} once settled", scrub.text(&path)), None, (status, scrub.value(&body)));
            return body;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("step run {id} did not settle");
}

fn run_id(answer: &Value) -> String {
    answer.pointer("/run/id").and_then(Value::as_str).unwrap_or_else(|| panic!("no run in {answer}")).to_string()
}

async fn verify_steps(server: &Server, scrub: &Scrub) -> Vec<String> {
    let mut check = Check::new(server, "verify-steps");
    for ws in ["ws_verify", "ws_gone", "ws_forge", "ws_missing"] {
        call(&mut check, scrub, "GET", &format!("/api/workstreams/{ws}/verify-steps")).await;
    }
    for (ws, step) in [("ws_verify", "nope"), ("ws_verify", "fake"), ("ws_gone", "test"), ("ws_forge", "test"), ("ws_missing", "test")] {
        call(&mut check, scrub, "POST", &format!("/api/workstreams/{ws}/verify-steps/{step}/run")).await;
    }
    call(&mut check, scrub, "GET", "/api/step-runs/step_0123456789abcdef").await;
    call(&mut check, scrub, "DELETE", "/api/step-runs/step_0123456789abcdef").await;
    check.finish()
}

async fn step_runs(server: &Server, scrub: &Scrub) -> Vec<String> {
    let mut check = Check::new(server, "step-runs");
    let start = |step: &str| format!("/api/workstreams/ws_verify/verify-steps/{step}/run");

    let failing = run_id(&call(&mut check, scrub, "POST", &start("test")).await);
    let finished = settled(&mut check, scrub, &failing).await;
    let next = finished["next"].as_u64().expect("an offset");
    for after in [next.to_string(), "4".into(), " 6abc".into(), "-3".into(), "soon".into()] {
        call(&mut check, scrub, "GET", &format!("/api/step-runs/{failing}?after={}", after.replace(' ', "%20"))).await;
    }

    let passing = run_id(&call(&mut check, scrub, "POST", &start("build")).await);
    settled(&mut check, scrub, &passing).await;

    let service = run_id(&call(&mut check, scrub, "POST", &start("run")).await);
    call(&mut check, scrub, "GET", &format!("/api/step-runs/{service}")).await;
    call(&mut check, scrub, "DELETE", &format!("/api/step-runs/{service}")).await;
    settled(&mut check, scrub, &service).await;
    call(&mut check, scrub, "DELETE", &format!("/api/step-runs/{service}")).await;

    let missing = run_id(&call(&mut check, scrub, "POST", &start("real")).await);
    settled(&mut check, scrub, &missing).await;
    check.finish()
}

/// A request on the default route (no `x-autopilot-legacy`), as clients send it: status, type and body.
async fn request(server: &Server, method: &str, path: &str, body: Option<Value>, token: &str) -> Value {
    let mut request = server.http.request(method.parse().unwrap(), format!("{}{path}", server.base)).bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let header = |name: &str| response.headers().get(name).and_then(|value| value.to_str().ok()).map(str::to_string);
    let (kind, cache) = (header("content-type"), header("cache-control"));
    let bytes = response.bytes().await.unwrap();
    let body = if kind.as_deref() == Some("image/png") {
        json!({ "png": base64::engine::general_purpose::STANDARD.encode(&bytes) })
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    let kind = kind.map(|kind| kind.split(';').next().unwrap_or_default().to_string());
    json!({ "status": status, "type": kind, "cache": cache, "body": body })
}

/// The steps of one live transcript.
struct Transcript {
    scrub: Scrub,
    steps: Vec<Value>,
}

impl Transcript {
    fn step(&mut self, name: &str, answer: Value, worker: &mut Worker) {
        let received: Vec<Value> = std::mem::take(&mut worker.received);
        self.steps.push(self.scrub.value(&json!({ "step": name, "answer": answer, "worker": received })));
    }
}

/// A request the worker answers: it waits for the `kind` frame, then sends `reply` with that frame's request id.
async fn relayed(server: &Server, worker: &mut Worker, kind: &str, http: (&str, &str, Option<Value>, &str), reply: Value) -> Value {
    let (method, path, body, token) = http;
    let answering = async {
        let frame = worker.until(Some(kind)).await;
        let mut reply = reply;
        reply["requestId"] = frame["requestId"].clone();
        worker.send(reply).await;
    };
    let (answer, ()) = tokio::join!(request(server, method, path, body, token), answering);
    answer
}

/// A request no worker frame answers; the worker listens a while to show none was sent.
async fn unrelayed(server: &Server, worker: &mut Worker, http: (&str, &str, Option<Value>, &str)) -> Value {
    let (method, path, body, token) = http;
    let answer = request(server, method, path, body, token).await;
    worker.listen(SETTLE).await;
    answer
}

async fn verify_status(server: &Server) -> Value {
    request(server, "GET", "/api/workstreams/ws_verify/verify-status", None, TOKEN).await
}

/// The reviewer's Verify step on a computer that ran the work, and what `verify-status` says meanwhile.
async fn verify_activity(server: &Server, worker: &mut Worker, t: &mut Transcript) {
    t.step("idle", verify_status(server).await, worker);
    let verify = command("workstream.verify", json!({ "workstreamId": "ws_verify", "action": "test" }));
    let running = request(server, "POST", "/api/commands", Some(verify.clone()), TOKEN);
    let script = async {
        let exec = worker.until(Some("workspace.exec")).await;
        let started = verify_status(server).await;
        worker.send(json!({ "type": "workspace.exec.progress", "requestId": exec["requestId"], "detail": "Prepared agent/verify at abc1234" })).await;
        let mut progressed = verify_status(server).await;
        for _ in 0..100 {
            if progressed.pointer("/body/detail").is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            progressed = verify_status(server).await;
        }
        let second = request(server, "POST", "/api/commands", Some(verify.clone()), TOKEN).await;
        worker.send(json!({ "type": "workspace.exec.result", "requestId": exec["requestId"], "ok": true, "detail": "Finished successfully.", "output": "12 passing", "checkout": "existing" })).await;
        json!({ "started": started, "progressed": progressed, "second": second })
    };
    let (finished, during) = tokio::join!(running, script);
    t.step("a Verify step runs on the computer that ran the work", json!({ "during": during, "finished": finished }), worker);
    t.step("idle again", verify_status(server).await, worker);
}

/// A scripted worker relays a kept desktop's state, frame and input, and the agent's desktop tool.
async fn desktop(server: &Server, db: &PgPool, worker: &mut Worker, t: &mut Transcript) {
    for statement in [
        "insert into runs (id, task_id, workstream_id, adapter, status, runtime_id) values ('run_desktop', 'task_desktop', 'ws_desktop', 'scripted', 'running', 'rt_parity')",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values ('lease_desktop', 'run_desktop', 'rt_parity', 1, now() + interval '1 hour', 'active', 'tok-desktop-run')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let view = "/api/workstreams/ws_desktop/desktop";
    let ok = |detail: &str, output: Value| json!({ "type": "workspace.exec.result", "ok": true, "detail": detail, "output": output });

    let answer = relayed(server, worker, "desktop.exec", ("GET", view, None, TOKEN), ok("Suspended", json!("{\"state\":\"suspended\"}"))).await;
    t.step("its state", answer, worker);
    let answer = relayed(server, worker, "desktop.exec", ("POST", &format!("{view}/resume"), None, TOKEN), ok("Opened", json!("{\"state\":\"weird\"}"))).await;
    t.step("resumed, with a state the viewer does not know", answer, worker);
    let events = json!({ "events": [{ "type": "pointer", "x": 4, "y": 2, "buttons": 1 }, { "type": "text", "text": "hi" }] });
    let answer = relayed(server, worker, "desktop.exec", ("POST", &format!("{view}/input"), Some(events), TOKEN), ok("Sent", Value::Null)).await;
    t.step("input", answer, worker);
    for (name, body) in [("no events", json!({})), ("an unknown event", json!({ "events": [{ "type": "drag" }] }))] {
        let answer = unrelayed(server, worker, ("POST", &format!("{view}/input"), Some(body), TOKEN)).await;
        t.step(&format!("input refused: {name}"), answer, worker);
    }
    let shot = json!({ "type": "workspace.exec.result", "ok": true, "detail": "Frame", "screenshot": { "name": "frame.png", "mimeType": "image/png", "data": PNG } });
    let answer = relayed(server, worker, "desktop.exec", ("GET", &format!("{view}/frame"), None, TOKEN), shot).await;
    t.step("a frame", answer, worker);
    let answer = relayed(server, worker, "desktop.exec", ("GET", &format!("{view}/frame"), None, TOKEN), ok("Frame", Value::Null)).await;
    t.step("a frame with no picture", answer, worker);
    let failed = json!({ "type": "workspace.exec.result", "ok": false, "detail": "The desktop could not be suspended" });
    let answer = relayed(server, worker, "desktop.exec", ("POST", &format!("{view}/suspend"), None, TOKEN), failed).await;
    t.step("a refused suspend", answer, worker);
    for (name, path) in [("no run used one", "/api/workstreams/ws_nodesk/desktop"), ("an unknown workstream", "/api/workstreams/ws_missing/desktop")] {
        let answer = unrelayed(server, worker, ("GET", path, None, TOKEN)).await;
        t.step(name, answer, worker);
    }

    let tool = |op: &str| format!("/api/agent/tools/desktop/{op}");
    let captured = json!({ "type": "workspace.exec.result", "ok": true, "detail": "Captured", "screenshot": { "name": "s.png", "mimeType": "image/png", "data": PNG }, "exitCode": 0 });
    let answer = relayed(server, worker, "desktop.exec", ("POST", &tool("screenshot"), Some(json!({})), RUN_TOKEN), captured).await;
    t.step("the agent takes a screenshot", answer, worker);
    let body = json!({ "command": "ls -la", "timeoutSeconds": 5, "extra": true });
    let answer = relayed(server, worker, "desktop.exec", ("POST", &tool("exec"), Some(body), RUN_TOKEN), json!({ "type": "workspace.exec.result", "ok": false, "detail": "exit 2" })).await;
    t.step("the agent's command fails", answer, worker);
    let body = json!({ "x": 10, "y": 20, "double": null, "text": "dropped" });
    let answer = relayed(server, worker, "desktop.exec", ("POST", &tool("click"), Some(body), RUN_TOKEN), ok("Clicked", Value::Null)).await;
    t.step("the agent clicks", answer, worker);
    for (name, op, token) in [("an unknown operation", "teleport", RUN_TOKEN), ("a viewer operation", "frame", RUN_TOKEN), ("no token", "status", ""), ("an unknown token", "status", "tok-unknown")] {
        let answer = unrelayed(server, worker, ("POST", &tool(op), Some(json!({})), token)).await;
        t.step(&format!("the agent is refused: {name}"), answer, worker);
    }

    sqlx::query("update projects set configuration = jsonb_set(configuration, '{virtualDesktop,kind}', '\"macos\"') where id = 'proj_verify'").execute(db).await.unwrap();
    let answer = unrelayed(server, worker, ("POST", &tool("start"), Some(json!({})), RUN_TOKEN)).await;
    t.step("a kind the worker does not run", answer, worker);
    let answer = relayed(server, worker, "desktop.exec", ("GET", view, None, TOKEN), ok("Running", json!("{\"state\":\"running\"}"))).await;
    t.step("a kept desktop opens whatever kind the project asks for now", answer, worker);
    sqlx::query("update projects set configuration = jsonb_set(configuration, '{virtualDesktop,enabled}', 'false') where id = 'proj_verify'").execute(db).await.unwrap();
    let answer = unrelayed(server, worker, ("POST", &tool("start"), Some(json!({})), RUN_TOKEN)).await;
    t.step("turned off", answer, worker);

    let asking = request(server, "GET", view, None, TOKEN);
    let dropping = async {
        worker.until(Some("desktop.exec")).await;
        worker.socket = None;
    };
    let (answer, ()) = tokio::join!(asking, dropping);
    t.step("the computer disconnects while it is asked", answer, worker);
    let answer = request(server, "GET", view, None, TOKEN).await;
    t.step("the computer is offline", answer, worker);
}

/// What git can do on `/api/git` with a Verify step's checkout lease token, answered by one side.
fn checkout_lease_git(server: &Server, work: &std::path::Path, legacy: bool) -> Value {
    let run = |token: &str, repo: &str, args: &[&str]| {
        let auth = format!("http.extraHeader=Authorization: Bearer {token}");
        let url = format!("{}/api/git/{repo}.git", server.base);
        let mut all = vec!["-c", auth.as_str()];
        if legacy {
            all.extend(["-c", "http.extraHeader=x-autopilot-legacy: 1"]);
        }
        all.extend(args.iter().map(|arg| if *arg == "URL" { url.as_str() } else { arg }));
        let output = git_command(work, &all).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        json!({ "ok": output.status.success(), "out": String::from_utf8_lossy(&output.stdout).trim(), "forbidden": stderr.contains("403") })
    };
    json!({
        "refs": run("tok-co-live", "repo_co", &["ls-remote", "URL"]),
        "fetch the branch": run("tok-co-live", "repo_co", &["fetch", "-q", "URL", "+refs/heads/agent/verify:refs/remotes/co/verify"])["ok"],
        "fetch another branch": run("tok-co-live", "repo_co", &["fetch", "-q", "URL", "+refs/heads/secret:refs/remotes/co/secret"])["ok"],
        "push": run("tok-co-live", "repo_co", &["push", "-q", "URL", "HEAD:refs/heads/agent/verify"]),
        "another repository": run("tok-co-live", "repo_other", &["ls-remote", "URL"])["ok"],
        "an expired lease": run("tok-co-old", "repo_co", &["ls-remote", "URL"])["ok"],
    })
}

async fn checkout_leases(server: &Server, db: &PgPool, data_dir: &std::path::Path) -> Value {
    let repos = data_dir.join("repos");
    std::fs::create_dir_all(&repos).unwrap();
    let work = data_dir.join("co-work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "--initial-branch=main"]);
    commit(&work, "a.txt", "a\n", "first");
    for repo in ["repo_co", "repo_other"] {
        let bare = repos.join(format!("{repo}.git"));
        git(&repos, &["init", "-q", "--bare", "--initial-branch=main", bare.to_str().unwrap()]);
        git(&work, &["push", "-q", bare.to_str().unwrap(), "HEAD:refs/heads/agent/verify", "HEAD:refs/heads/secret"]);
    }
    commit(&work, "b.txt", "b\n", "second");
    sqlx::query(
        "insert into checkout_leases (id, token, runtime_id, workstream_id, repo_id, read_refs, expires_at) values
           ('co_live', 'tok-co-live', 'rt_parity', 'ws_verify', 'repo_co', '[\"refs/heads/agent/verify\"]', now() + interval '1 hour'),
           ('co_old', 'tok-co-old', 'rt_parity', 'ws_verify', 'repo_co', '[\"refs/heads/agent/verify\"]', now() - interval '1 minute')",
    )
    .execute(db)
    .await
    .unwrap();
    let rust = checkout_lease_git(server, &work, false);
    if support::typescript_runs() {
        let typescript = checkout_lease_git(server, &work, true);
        assert_eq!(rust, typescript, "a checkout lease's git access differs from the TypeScript endpoint's");
    }
    rust
}

/// Both groups held to their recordings, then the live transcript.
async fn transcript(hub: &str) -> (Vec<String>, Vec<Value>) {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", hub)]).await;
    let db = database.pool().await;
    seed(&db, &data_dir).await;
    let scrub = Scrub { base: server.base.clone(), data_dir: data_dir.display().to_string() };

    let mut failures = verify_steps(&server, &scrub).await;
    failures.extend(step_runs(&server, &scrub).await);

    let capabilities = json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["shared"], "desktop": true, "desktopKinds": ["container"] });
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, capabilities).await;
    admit(&server, &mut worker).await;
    let mut t = Transcript { scrub, steps: Vec::new() };
    let leases = checkout_leases(&server, &db, &data_dir).await;
    t.step("a checkout lease's token on /api/git", leases, &mut worker);
    verify_activity(&server, &mut worker, &mut t).await;
    desktop(&server, &db, &mut worker, &mut t).await;

    drop(server);
    db.close().await;
    database.close().await;
    (failures, t.steps)
}

#[tokio::test(flavor = "multi_thread")]
async fn verify_steps_and_desktops_answer_the_same_whichever_side_holds_the_sockets() {
    if Database::open().await.is_none() {
        return;
    }
    let mut failures = Vec::new();
    let typescript = typescript_transcript("verify-desktop", || async {
        let (ts_failures, steps) = transcript("typescript").await;
        failures.extend(ts_failures.into_iter().map(|f| format!("[hub typescript] {f}")));
        steps
    })
    .await;
    let (rust_failures, rust) = transcript("rust").await;
    failures.extend(rust_failures.into_iter().map(|f| format!("[hub rust] {f}")));
    assert!(failures.is_empty(), "{} step(s) differ from the recording:\n{}", failures.len(), failures.join("\n"));
    compare_transcripts("verify-desktop", &typescript, &[("rust", rust)]);
}
