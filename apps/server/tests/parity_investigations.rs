//! The agent's investigation tool (`POST /api/agent/tools/investigate/:op`)
//! and the watching bar answer the same as the TypeScript `Investigations`
//! they replace, whichever side holds the workers' sockets
//! (`AUTOPILOT_WORKER_HUB`).
//!
//! With no worker online, the `investigate-tools` group holds every operation
//! to answers recorded from the TypeScript tool: requests of each kind and
//! their refusals, proposals, the control plane's reads, the gate (rules,
//! approvals asked, consumed and refused, deny rules, logins, a live
//! system's write and its missing credential), watches, the repeat report's
//! note, the user's computer, with the rows and events each leaves.
//!
//! A scripted worker then answers `investigate.exec` under each hub value and
//! the transcripts must match: reads and commands relayed with their output
//! redacted, the project's hook deciding, and watches streaming lines that
//! `output` pages, stopped by the user, by the agent and when their run
//! ends, and one whose computer disconnects.

mod support;

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{normalize, rows_json, Check};
use support::worker::{admit, wait_for, Worker, KEY, RUNTIME, SETTLE};
use support::{start_with, Database, Server, TOKEN};

/// Ids this module generates, and a worker request's id (a UUID, or a watch's `req_…`).
static GENERATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(itg|iwt|call|req|irl|gnt)_[0-9a-f]{10}\b").unwrap());
/// When the seed ran, as the control plane's reads print it.
static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z\b").unwrap());

fn scrub(value: &Value) -> Value {
    let scrubbed = match value {
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), if key == "requestId" { json!("<request>") } else { scrub(value) })).collect()),
        Value::Array(items) => Value::Array(items.iter().map(scrub).collect()),
        Value::String(text) => json!(TIME.replace_all(&GENERATED.replace_all(text, "<$1>"), "<time>")),
        other => other.clone(),
    };
    normalize(&scrubbed, true)
}

async fn seed(db: &PgPool) {
    // The TypeScript API seeds `rt_local` with the platform it boots on; pin it so a recording made anywhere matches.
    wait_for(db, "select count(*) = 1 from runtimes where id = 'rt_local'").await;
    sqlx::query("update runtimes set os = 'darwin', arch = 'arm64' where id = 'rt_local'").execute(db).await.unwrap();
    for statement in [
        "insert into projects (id, name, slug, configuration) values ('proj_rec', 'Recorded', 'recorded', '{}'::jsonb), ('proj_live', 'Live', 'live', '{}'::jsonb)",
        "insert into runtimes (id, name, token, status, approval_state, machine_id, os, arch, host, last_seen, capabilities) values
           ('rt_home', 'Home Mac', 'tok', 'offline', 'approved', 'machine-home', 'darwin', 'arm64', 'home.local', now(),
            '{\"commit\": \"0123456789abcdef0123\", \"protocol\": 2, \"investigate\": true, \"workspaces\": [\"shared\", \"git\"], \"harnesses\": [{\"id\": \"codex\", \"installed\": true, \"version\": \"1.2\"}]}'::jsonb),
           ('rt_build', 'Build box', 'tok', 'offline', 'approved', 'machine-build', 'linux', 'x64', null, null, '{}'::jsonb),
           ('rt_new', 'New laptop', 'tok', 'offline', 'pending', null, null, null, null, null, '{}'::jsonb)",
        "insert into project_tasks (id, project_id, title, objective, status, discovery) values
           ('ptask_rec', 'proj_rec', 'Capture fails', 'It fails', 'in_progress',
            '{\"status\": \"discovering\", \"workstreamId\": \"ws_rec\", \"updatedAt\": \"2026-01-01T00:00:00.000Z\"}'::jsonb)",
        "insert into workstreams (id, project_id, project_task_id, title, branch) values
           ('ws_rec', 'proj_rec', 'ptask_rec', 'Recorded', 'agent/rec'), ('ws_live', 'proj_live', null, 'Live', 'agent/live')",
        "insert into tasks (id, workstream_id, title) values ('task_rec', 'ws_rec', 'T'), ('task_live', 'ws_live', 'T')",
        "insert into runs (id, task_id, workstream_id, adapter, status, runtime_id) values
           ('run_rec', 'task_rec', 'ws_rec', 'scripted', 'running', 'rt_build'),
           ('run_live', 'task_live', 'ws_live', 'scripted', 'running', 'rt_parity')",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values
           ('lease_rec', 'run_rec', 'rt_build', 1, now() + interval '1 hour', 'active', 'tok-rec')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, sort_order) values
           ('repo_rec', 'proj_rec', 'web', '/tmp/web', 'https://example.com/web.git', 0),
           ('repo_bare', 'proj_rec', 'api', '/tmp/api', null, 1)",
        "insert into repo_local_sources (repo_id, machine_id, path) values ('repo_rec', 'machine-home', '/Users/me/web'), ('repo_rec', 'machine-gone', '/srv/web')",
        r#"insert into events (workstream_id, run_id, type, payload) values
           ('ws_rec', 'run_rec', 'tool.call', '{"name": "Bash", "args": {"command": "make test"}, "ok": false, "output": "boom\n  failed   here", "phase": "completed"}'),
           ('ws_rec', 'run_rec', 'tool.call', '{"name": "Bash", "args": {"command": "ls"}, "ok": true, "phase": "completed"}')"#,
        "insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, setup, approved_by) values
           ('gnt_ready', 'proj_rec', 'Production', 'production', 'postgres', 'autopilot-reader', 'ready', '[]'::jsonb, 'local-user'),
           ('gnt_stage', 'proj_rec', 'Staging', 'staging', 'postgres', 'autopilot-stage', 'awaiting_identity', '[]'::jsonb, null)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn sql(db: &PgPool, statement: &str) {
    sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
}

/// One call of the tool with the recorded run's token, observed scrubbed.
async fn tool(check: &mut Check<'_>, op: &str, body: Value) -> Value {
    call(check, &format!("/api/agent/tools/investigate/{op}"), Some(body), Some("tok-rec")).await
}

async fn call(check: &mut Check<'_>, path: &str, body: Option<Value>, token: Option<&str>) -> Value {
    let auth = token.map(|token| format!("Bearer {token}"));
    let headers: Vec<(&str, &str)> = auth.iter().map(|auth| ("authorization", auth.as_str())).collect();
    let method = if path.ends_with("/watches") { "GET" } else { "POST" };
    let (status, answer) = check.server.call_with(check.side(), method, path, body.as_ref(), &headers).await;
    check.observe(&format!("{method} {}", GENERATED.replace_all(path, "<$1>")), body.as_ref().map(scrub), (status, scrub(&answer)));
    answer
}

async fn observe_rows(check: &mut Check<'_>, db: &PgPool, step: &str) {
    let rows = json!({
        "targets": rows_json(db, "select name, name_key, kind, runtime_id, scope, details, reach, state, approved_by, approved_at is not null as approved, last_used_for, approval_id is not null as asked from investigation_targets where project_id = 'proj_rec' order by name, runtime_id").await,
        "approvals": rows_json(db, "select action, status, scope from approvals where run_id = 'run_rec' order by requested_at, action, scope::text").await,
        "events": rows_json(db, "select type, actor_id, payload from events where workstream_id = 'ws_rec' and type <> 'workstream.created' order by seq").await,
        "ticket": rows_json(db, "select discovery->'asked' as asked, investigation - 'updatedAt' as investigation from project_tasks where id = 'ptask_rec'").await,
        "grants": rows_json(db, "select id, state, last_used_at is not null as used from access_grants where project_id = 'proj_rec' order by id").await,
        "audit": rows_json(db, "select action, subject_kind, subject_label, actor_id, detail from settings_audit where subject_kind = 'investigation_target' order by created_at, subject_label").await,
    });
    check.observe(step, None, (200, scrub(&rows)));
}

fn id(answer: &Value, key: &str) -> String {
    answer["result"][key].as_str().unwrap_or_else(|| panic!("no {key} in {answer}")).to_string()
}

/// Every operation with no worker online, held to the TypeScript tool's recorded answers.
async fn tools_group(server: &Server, db: &PgPool) -> Vec<String> {
    let mut check = Check::new(server, "investigate-tools");
    call(&mut check, "/api/agent/tools/investigate/targets", Some(json!({})), None).await;
    tool(&mut check, "targets", json!({})).await;
    tool(&mut check, "nope", json!({})).await;

    // Requests of every kind, and their refusals.
    tool(&mut check, "request", json!({})).await;
    tool(&mut check, "request", json!({ "target": "MyApp" })).await;
    tool(&mut check, "request", json!({ "target": "MyApp", "scope": "Why", "computer": "nowhere" })).await;
    tool(&mut check, "request", json!({ "target": "MyApp", "scope": "Why it crashes" })).await;
    let app = json!({
        "target": "MyApp (dev)", "scope": "See the crash", "computer": "Home Mac", "logs": ["~/Library/Logs/MyApp/*.log", " ", 7],
        "dataDir": "~/Library/Application Support/MyApp", "process": "MyApp", "port": "8080",
    });
    tool(&mut check, "request", app.clone()).await;
    tool(&mut check, "request", app).await;
    tool(&mut check, "request", json!({ "kind": "computer", "name": "Build box", "scope": "Disk", "computer": "rt_build", "logs": "/var/log/syslog" })).await;
    tool(&mut check, "request", json!({ "kind": "login", "login": "ftp" })).await;
    tool(&mut check, "request", json!({ "kind": "login", "target": "GCloud login", "scope": "Read logs" })).await;
    tool(&mut check, "request", json!({ "kind": "control-plane" })).await;
    tool(&mut check, "request", json!({ "kind": "control-plane", "scope": "Which computers run" })).await;
    tool(&mut check, "request", json!({ "kind": "control-plane", "scope": "Again" })).await;
    tool(&mut check, "request", json!({ "kind": "system", "target": "Prod DB", "scope": "Rows", "grant": "nothing" })).await;
    tool(&mut check, "request", json!({ "kind": "system", "target": "Stage DB", "scope": "Rows", "grant": "Staging" })).await;
    tool(&mut check, "request", json!({ "kind": "system", "target": "Prod DB", "scope": "Rows", "grant": "gnt_ready", "env": "lower" })).await;
    tool(&mut check, "request", json!({ "kind": "system", "target": "Prod DB", "scope": "Rows", "grant": "Production", "env": "DATABASE_URL" })).await;
    tool(&mut check, "request", json!({ "kind": "system", "name": "Prod DB", "scope": "Rows again", "grantId": "gnt_ready" })).await;
    tool(&mut check, "propose", json!({})).await;
    tool(&mut check, "propose", json!({ "environment": "Acme / Billing", "kind": "database", "identity": "autopilot-billing", "setupMode": "manual", "steps": [{ "owner": "DBA", "text": "Create the role" }] })).await;
    tool(&mut check, "propose", json!({ "environment": "Acme / Billing", "kind": "database", "identity": "autopilot-billing" })).await;
    tool(&mut check, "propose", json!({ "environment": "Production", "kind": "postgres", "identity": "autopilot-reader" })).await;
    observe_rows(&mut check, db, "after the requests").await;

    // The repeat report's note, before the run has looked.
    tool(&mut check, "note", json!({ "why": "x" })).await;
    sql(db, "update project_tasks set investigation = '{\"status\": \"investigating\", \"earlier\": [\"#12 Capture fails\"], \"workstreamId\": \"ws_rec\", \"updatedAt\": \"2026-01-01T00:00:00.000Z\"}'::jsonb where id = 'ptask_rec'").await;
    tool(&mut check, "note", json!({})).await;
    tool(&mut check, "note", json!({ "why": 5 })).await;
    tool(&mut check, "note", json!({ "why": "x", "evidence": ["ok", "  "] })).await;
    tool(&mut check, "note", json!({ "why": "x", "evidence": "one" })).await;
    tool(&mut check, "note", json!({ "why": "Because", "missingAccess": null })).await;
    tool(&mut check, "note", json!({ "why": "Because" })).await;
    tool(&mut check, "note", json!({ "missingAccess": " The VPN " })).await;
    tool(&mut check, "note", json!({ "why": "Because" })).await;
    sql(db, "update project_tasks set investigation = jsonb_set(investigation, '{status}', '\"investigating\"') where id = 'ptask_rec'").await;

    // The user approves some targets.
    sql(db, "update investigation_targets set state = 'approved', approved_by = 'local-user', approved_at = now() where name in ('MyApp (dev)', 'Autopilot control plane', 'Build box')").await;

    // The control plane answers reads only.
    for view in ["runtimes", "Checkouts", "tool-errors", "secrets"] {
        tool(&mut check, "read", json!({ "target": "Autopilot control plane", "path": view })).await;
    }
    tool(&mut check, "run", json!({ "target": "autopilot control plane", "command": "ls" })).await;
    tool(&mut check, "watch", json!({ "target": "Autopilot control plane", "path": "/tmp/x" })).await;

    // Targets that cannot be used.
    tool(&mut check, "run", json!({ "command": "ls" })).await;
    tool(&mut check, "run", json!({ "target": "Nothing", "command": "ls" })).await;
    tool(&mut check, "read", json!({ "target": "MyApp", "path": "/tmp" })).await;
    tool(&mut check, "read", json!({ "target": "MyApp (dev)", "path": "x", "computer": "Build box" })).await;
    tool(&mut check, "read", json!({ "target": "MyApp (dev)", "path": "x", "computer": "Mars" })).await;
    tool(&mut check, "read", json!({ "target": "MyApp (dev)" })).await;
    tool(&mut check, "run", json!({ "target": "MyApp (dev)" })).await;

    // Allowed, but the computer is offline.
    tool(&mut check, "read", json!({ "target": "MyApp (dev)", "path": "~/Library/Logs/MyApp/today.log", "lines": "20" })).await;
    tool(&mut check, "read", json!({ "target": "myapp-dev", "path": "crash.log" })).await;

    // A command outside the target asks, once; an approval is used once.
    let asked = tool(&mut check, "run", json!({ "target": "MyApp (dev)", "command": "ls -la /tmp" })).await;
    let approval = id(&asked, "approvalId");
    tool(&mut check, "run", json!({ "target": "MyApp (dev)", "command": "ls -la /tmp" })).await;
    tool(&mut check, "run", json!({ "target": "MyApp (dev)", "command": "ls -la /tmp", "approvalId": approval })).await;
    sql(db, &format!("update approvals set status = 'approved' where id = '{approval}'")).await;
    tool(&mut check, "run", json!({ "target": "MyApp (dev)", "command": "ls -la /tmp", "approvalId": approval })).await;
    tool(&mut check, "run", json!({ "target": "MyApp (dev)", "command": "ls -la /tmp", "approvalId": approval })).await;
    let asked = tool(&mut check, "read", json!({ "target": "MyApp (dev)", "path": "/etc/hosts" })).await;
    let declined = id(&asked, "approvalId");
    sql(db, &format!("update approvals set status = 'denied', note = 'Read the app log instead' where id = '{declined}'")).await;
    tool(&mut check, "read", json!({ "target": "MyApp (dev)", "path": "/etc/hosts", "approvalId": declined })).await;
    tool(&mut check, "run", json!({ "target": "MyApp (dev)", "command": "curl -s http://localhost:8080 | head -5 > out.txt" })).await;

    // A deny rule always wins; a login asks first; bypass mode is noted once.
    sql(db, "insert into investigation_rules (id, level, behavior, pattern, project_id, source, created_by) values
               ('irl_deny', 'project', 'deny', 'Run(rm:*)', 'proj_rec', 'settings', 'local-user'),
               ('irl_allow', 'project', 'allow', 'Run(uptime)', 'proj_rec', 'settings', 'local-user')").await;
    tool(&mut check, "run", json!({ "target": "MyApp (dev)", "command": "rm -rf /tmp/x" })).await;
    tool(&mut check, "run", json!({ "target": "MyApp (dev)", "command": "gcloud logging read x" })).await;
    tool(&mut check, "run", json!({ "target": "MyApp (dev)", "command": "uptime" })).await;
    sql(db, "update projects set configuration = '{\"investigateMode\": \"bypass\"}'::jsonb where id = 'proj_rec'").await;
    tool(&mut check, "run", json!({ "target": "Build box", "command": "df -h" })).await;
    tool(&mut check, "run", json!({ "target": "Build box", "command": "du -sh /var" })).await;
    sql(db, "update projects set configuration = '{}'::jsonb where id = 'proj_rec'").await;

    // A live system: reads need its credential, a write asks every time.
    tool(&mut check, "run", json!({ "target": "Prod DB", "command": "psql \"$DATABASE_URL\" -c \"select 1\"" })).await;
    let write = tool(&mut check, "run", json!({ "target": "Prod DB", "command": "psql \"$DATABASE_URL\" -c \"delete from users\"" })).await;
    tool(&mut check, "run", json!({ "target": "Prod DB", "command": "psql \"$DATABASE_URL\" -c \"delete from users\"" })).await;
    let write_id = id(&write, "approvalId");
    tool(&mut check, "run", json!({ "target": "Prod DB", "command": "psql \"$DATABASE_URL\" -c \"delete from users\"", "approvalId": write_id })).await;
    sql(db, &format!("update approvals set status = 'approved' where id = '{write_id}'")).await;
    tool(&mut check, "run", json!({ "target": "Prod DB", "command": "psql \"$DATABASE_URL\" -c \"delete from users\"", "approvalId": write_id })).await;
    tool(&mut check, "run", json!({ "target": "Prod DB", "command": "psql \"$DATABASE_URL\" -c \"delete from users\"", "approvalId": write_id })).await;
    sql(db, "update access_grants set state = 'revoked' where id = 'gnt_ready'").await;
    tool(&mut check, "run", json!({ "target": "Prod DB", "command": "psql \"$DATABASE_URL\" -c \"delete from orders\"" })).await;
    tool(&mut check, "run", json!({ "target": "Prod DB", "command": "psql \"$DATABASE_URL\" -c \"select 2\"" })).await;

    // Watches.
    tool(&mut check, "watch", json!({ "target": "MyApp (dev)" })).await;
    tool(&mut check, "watch", json!({ "target": "MyApp (dev)", "path": "~/Library/Logs/MyApp/today.log" })).await;
    tool(&mut check, "watch", json!({ "target": "MyApp (dev)", "command": "tail -f /var/log/system.log" })).await;
    tool(&mut check, "output", json!({ "watchId": "iwt_0123456789" })).await;
    tool(&mut check, "stop", json!({ "watchId": "iwt_0123456789" })).await;
    tool(&mut check, "stop", json!({})).await;
    call(&mut check, "/api/workstreams/ws_rec/investigations/watches", None, None).await;
    call(&mut check, "/api/investigations/watches/iwt_0123456789/stop", None, None).await;

    // The note, now that the run has looked.
    tool(&mut check, "note", json!({ "why": " The cache outlived the fix ", "evidence": ["today.log: crash at 10:02"] })).await;
    tool(&mut check, "note", json!({ "why": "Again" })).await;

    // The user's computer: where a request goes when it names none.
    sql(db, "insert into app_settings (key, value) values ('client.user_machine', '{\"machineId\": \"machine-home\"}'::jsonb)").await;
    tool(&mut check, "targets", json!({})).await;
    tool(&mut check, "request", json!({ "target": "Notes app", "scope": "Sync" })).await;
    tool(&mut check, "request", json!({ "kind": "login", "login": "aws login" })).await;
    sql(db, "update app_settings set value = '{\"machineId\": \"machine-gone\"}'::jsonb where key = 'client.user_machine'").await;
    tool(&mut check, "request", json!({ "target": "Notes app", "scope": "Sync" })).await;
    tool(&mut check, "run", json!({ "target": "Prod DB", "command": "psql -c \"select 3\"" })).await;
    sql(db, "delete from app_settings where key = 'client.user_machine'").await;
    observe_rows(&mut check, db, "after the calls").await;
    check.finish()
}

/// A request to the default route, as a harness sends it: status and body.
async fn request(server: &Server, path: &str, body: Option<Value>, token: &str) -> Value {
    let method = if body.is_some() { reqwest::Method::POST } else { reqwest::Method::GET };
    let mut request = server.http.request(method, format!("{}{path}", server.base)).bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    json!({ "status": status, "body": body })
}

async fn live(server: &Server, op: &str, body: Value) -> Value {
    request(server, &format!("/api/agent/tools/investigate/{op}"), Some(body), "tok-live").await
}

/// The steps of one live transcript.
struct Transcript {
    steps: Vec<Value>,
}

impl Transcript {
    fn step(&mut self, name: &str, answer: Value, worker: &mut Worker) {
        let received: Vec<Value> = std::mem::take(&mut worker.received);
        self.steps.push(scrub(&json!({ "step": name, "answer": answer, "worker": received })));
    }
}

/// A call the worker answers: it waits for `investigate.exec`, then sends `reply` with that request's id.
async fn relayed(server: &Server, worker: &mut Worker, op: &str, body: Value, reply: Value) -> Value {
    let answering = async {
        let frame = worker.until(Some("investigate.exec")).await;
        let mut reply = reply;
        reply["type"] = json!("workspace.exec.result");
        reply["requestId"] = frame["requestId"].clone();
        worker.send(reply).await;
    };
    let (answer, ()) = tokio::join!(live(server, op, body), answering);
    answer
}

async fn watch_output(server: &Server, watch: &str, since: u64, until_stopped: bool) -> Value {
    for _ in 0..100 {
        let answer = live(server, "output", json!({ "watchId": watch, "since": since })).await;
        if !until_stopped || answer["body"]["result"]["state"] == "stopped" {
            // A stopped watch records its call just after; the next step must not overtake it.
            tokio::time::sleep(SETTLE).await;
            return answer;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("watch {watch} never stopped");
}

async fn live_rows(db: &PgPool) -> Value {
    json!({
        "events": rows_json(db, "select type, actor_id, payload from events where workstream_id = 'ws_live' and type <> 'workstream.created' order by seq").await,
        "targets": rows_json(db, "select name, last_used_for from investigation_targets where project_id = 'proj_live' order by name").await,
        "approvals": rows_json(db, "select action, status, scope->>'command' as command from approvals where run_id = 'run_live' order by requested_at, action, command").await,
    })
}

/// A scripted worker answers the tool's commands and streams a watch.
async fn live_transcript(server: &Server, db: &PgPool, worker: &mut Worker, t: &mut Transcript) {
    sql(db, "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values ('lease_live', 'run_live', 'rt_parity', 1, now() + interval '1 hour', 'active', 'tok-live')").await;
    t.step("targets", live(server, "targets", json!({})).await, worker);
    let asked = live(server, "request", json!({ "target": "Server", "scope": "Logs", "computer": RUNTIME, "logs": ["/var/log/app/*.log"] })).await;
    t.step("a target is requested", asked, worker);
    sql(db, "update investigation_targets set state = 'approved', approved_by = 'local-user', approved_at = now() where project_id = 'proj_live'").await;

    let reply = json!({ "ok": true, "detail": "Finished.", "output": "line one\nAuthorization: Bearer sk-live-0123456789abcdef\npassword=hunter22", "exitCode": 0 });
    let answer = relayed(server, worker, "read", json!({ "target": "Server", "path": "/var/log/app/today.log", "lines": 50 }), reply).await;
    t.step("a read is relayed and its output redacted", answer, worker);

    sql(db, "insert into investigation_rules (id, level, behavior, pattern, project_id, source, created_by) values ('irl_live', 'project', 'allow', 'Read(/etc/**)', 'proj_live', 'settings', 'local-user')").await;
    let answer = relayed(server, worker, "run", json!({ "target": "Server", "command": "cat /etc/hosts" }), json!({ "ok": false, "detail": "exit 1", "exitCode": 1 })).await;
    t.step("a command a rule allows runs and fails", answer, worker);
    let asked = live(server, "read", json!({ "target": "Server", "path": "http://localhost:3000/health" })).await;
    let approval = asked["body"]["result"]["approvalId"].as_str().expect("an approval").to_string();
    worker.listen(SETTLE).await;
    t.step("a URL asks first", asked, worker);
    sql(db, &format!("update approvals set status = 'approved' where id = '{approval}'")).await;
    let reply = json!({ "ok": true, "detail": "Finished.", "output": "" });
    let answer = relayed(server, worker, "read", json!({ "target": "Server", "path": "http://localhost:3000/health", "approvalId": approval }), reply).await;
    t.step("the approved URL is fetched once", answer, worker);

    sql(db, "update projects set configuration = '{\"investigateHook\": \"./decide.sh\"}'::jsonb where id = 'proj_live'").await;
    let answer = relayed(server, worker, "run", json!({ "target": "Server", "command": "uname -a" }), json!({ "ok": false, "detail": "exit 2", "exitCode": 2 })).await;
    t.step("the hook denies", answer, worker);
    let hooked = async {
        let hook = worker.until(Some("investigate.exec")).await;
        worker.send(json!({ "type": "workspace.exec.result", "requestId": hook["requestId"], "ok": true, "detail": "ok", "exitCode": 0 })).await;
        worker.received.clear();
        let command = worker.until(Some("investigate.exec")).await;
        worker.send(json!({ "type": "workspace.exec.result", "requestId": command["requestId"], "ok": true, "detail": "Finished.", "output": "Linux", "exitCode": 0 })).await;
        vec![hook, command]
    };
    let (answer, frames) = tokio::join!(live(server, "run", json!({ "target": "Server", "command": "uname -a" })), hooked);
    worker.received = frames;
    t.step("the hook allows", answer, worker);
    sql(db, "update projects set configuration = '{}'::jsonb where id = 'proj_live'").await;

    // A watch streams lines that `output` pages; the user stops it.
    let started = live(server, "watch", json!({ "target": "Server", "path": "/var/log/app/today.log", "label": "App log", "seconds": 30 })).await;
    let watch = started["body"]["result"]["watchId"].as_str().expect("a watch").to_string();
    let exec = worker.until(Some("investigate.exec")).await;
    t.step("a watch starts", started, worker);
    for line in ["first line", "token=abcdef0123456789 second"] {
        worker.send(json!({ "type": "workspace.exec.progress", "requestId": exec["requestId"], "detail": line })).await;
    }
    let mut lines = live(server, "output", json!({ "watchId": watch })).await;
    for _ in 0..100 {
        if lines["body"]["result"]["next"] == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        lines = live(server, "output", json!({ "watchId": watch })).await;
    }
    t.step("the watch's lines", lines, worker);
    t.step("from a later line", live(server, "output", json!({ "watchId": watch, "since": 1 })).await, worker);
    t.step("the watching bar", request(server, "/api/workstreams/ws_live/investigations/watches", None, TOKEN).await, worker);
    t.step("another workstream's bar", request(server, "/api/workstreams/ws_none/investigations/watches", None, TOKEN).await, worker);
    let stopped = request(server, &format!("/api/investigations/watches/{watch}/stop"), Some(json!({})), TOKEN).await;
    worker.until(Some("investigate.stop")).await;
    t.step("the user stops it", stopped, worker);
    worker.send(json!({ "type": "workspace.exec.result", "requestId": exec["requestId"], "ok": true, "detail": "Stopped." })).await;
    t.step("its output once stopped", watch_output(server, &watch, 0, true).await, worker);
    t.step("stopping it again", live(server, "stop", json!({ "watchId": watch })).await, worker);
    t.step("the bar is empty", request(server, "/api/workstreams/ws_live/investigations/watches", None, TOKEN).await, worker);

    // A watch the agent stops, one that ends with its command, and one whose run ended.
    let started = live(server, "watch", json!({ "target": "Server", "path": "/var/log/app/other.log" })).await;
    let watch = started["body"]["result"]["watchId"].as_str().expect("a watch").to_string();
    let exec = worker.until(Some("investigate.exec")).await;
    t.step("a second watch", started, worker);
    let stopped = live(server, "stop", json!({ "watchId": watch })).await;
    worker.until(Some("investigate.stop")).await;
    t.step("the agent stops it", stopped, worker);
    worker.send(json!({ "type": "workspace.exec.result", "requestId": exec["requestId"], "ok": false, "detail": "Stopped." })).await;
    t.step("stopped by the agent", watch_output(server, &watch, 0, true).await, worker);

    let started = live(server, "watch", json!({ "target": "Server", "path": "/var/log/app/third.log", "seconds": 2 })).await;
    let watch = started["body"]["result"]["watchId"].as_str().expect("a watch").to_string();
    let exec = worker.until(Some("investigate.exec")).await;
    worker.send(json!({ "type": "workspace.exec.result", "requestId": exec["requestId"], "ok": true, "detail": "Finished." })).await;
    t.step("a watch whose command ends", json!({ "started": started, "output": watch_output(server, &watch, 0, true).await }), worker);

    let started = live(server, "watch", json!({ "target": "Server", "path": "/var/log/app/fourth.log" })).await;
    let watch = started["body"]["result"]["watchId"].as_str().expect("a watch").to_string();
    let exec = worker.until(Some("investigate.exec")).await;
    sql(db, "update runs set status = 'completed' where id = 'run_live'").await;
    let bar = request(server, "/api/workstreams/ws_live/investigations/watches", None, TOKEN).await;
    worker.until(Some("investigate.stop")).await;
    worker.send(json!({ "type": "workspace.exec.result", "requestId": exec["requestId"], "ok": true, "detail": "Stopped." })).await;
    sql(db, "update runs set status = 'running' where id = 'run_live'").await;
    let output = watch_output(server, &watch, 0, true).await;
    t.step("a watch whose run ended stops", json!({ "started": started, "bar": bar, "output": output }), worker);

    // A watch whose computer disconnects.
    let started = live(server, "watch", json!({ "target": "Server", "path": "/var/log/app/fifth.log" })).await;
    let watch = started["body"]["result"]["watchId"].as_str().expect("a watch").to_string();
    worker.until(Some("investigate.exec")).await;
    worker.socket = None;
    t.step("the computer disconnects during a watch", json!({ "started": started, "output": watch_output(server, &watch, 0, true).await }), worker);
    t.step("the computer is offline", live(server, "read", json!({ "target": "Server", "path": "/var/log/app/today.log" })).await, worker);
    tokio::time::sleep(SETTLE).await;
    t.step("what the run recorded", live_rows(db).await, worker);
}

async fn transcript(hub: &str) -> (Vec<String>, Vec<Value>) {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", hub)]).await;
    let db = database.pool().await;
    seed(&db).await;
    // The recorded group needs this server to hold the sockets, so it runs under `rust`.
    let failures = if hub == "rust" { tools_group(&server, &db).await } else { Vec::new() };

    let capabilities = json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["shared"], "investigate": true, "investigateLive": true });
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, capabilities).await;
    admit(&server, &mut worker).await;
    let mut t = Transcript { steps: Vec::new() };
    live_transcript(&server, &db, &mut worker, &mut t).await;

    drop(server);
    db.close().await;
    database.close().await;
    (failures, t.steps)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_investigation_tool_answers_the_same_whichever_side_holds_the_sockets() {
    if Database::open().await.is_none() {
        return;
    }
    let (_, typescript) = transcript("typescript").await;
    let (failures, rust) = transcript("rust").await;
    assert!(failures.is_empty(), "{} step(s) differ from the recording:\n{}", failures.len(), failures.join("\n"));
    for (index, (a, b)) in typescript.iter().zip(&rust).enumerate() {
        assert_eq!(a, b, "live step {index} differs between the hubs:\n  typescript {a}\n  rust       {b}");
    }
    assert_eq!(typescript.len(), rust.len());
}
