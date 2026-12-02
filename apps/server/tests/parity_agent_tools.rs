//! The run-scoped agent tools (`/api/agent/tools/*`) answer as recorded,
//! with the rows and events each leaves, including every refusal: a missing,
//! expired or finished run's token, a tool the lease was not granted, and bad
//! payloads (`tests/support/parity.rs`; `docs/server.md` says how a group is
//! recorded).

mod support;

use serde_json::{json, Value};

use support::parity::{masked_path, rows_json, Check};
use support::{start, Database, Side};

const LIVE: &str = "tok-live-run";
/// An 8×8 gradient and an 8×8 flat frame.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAYAAADED76LAAAAXElEQVR4nBXKMQEDQQgAsFPySlCCEpSgBCUYasOQLe+9/H0ESdEMy3ufQJAUzbDfhRAIkqIZNi6kQJAUzbB5oQSCpGiGrQstECRFM2xfGIEgKZph58IKBEnRDMsfqJeKwfY2fP4AAAAASUVORK5CYII=";
const BLANK_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAYAAADED76LAAAAE0lEQVR4nGP49evXf3yYYWQoAACTt/tBUlHWlgAAAABJRU5ErkJggg==";

/// Generated ids inside text (an approval's detail names its grant) and attachment URLs, masked.
fn scrub(value: &Value) -> Value {
    match value {
        Value::String(text) if text.starts_with("/api/attachments/") => json!(masked_path(text)),
        Value::String(text) => {
            let mut out = String::new();
            let mut rest = text.as_str();
            'scan: while !rest.is_empty() {
                for prefix in ["gnt_", "apv_", "att_", "memcand_"] {
                    if let Some(tail) = rest.strip_prefix(prefix) {
                        if tail.len() >= 10 && tail[..10].chars().all(|c| c.is_ascii_hexdigit()) {
                            out.push_str("<generated>");
                            rest = &tail[10..];
                            continue 'scan;
                        }
                    }
                }
                let next = rest.chars().next().unwrap();
                out.push(next);
                rest = &rest[next.len_utf8()..];
            }
            json!(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(scrub).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), scrub(v))).collect()),
        other => other.clone(),
    }
}

/// One tool call with the run token as a bearer header (or none), recorded under its path.
async fn tool(check: &mut Check<'_>, path: &str, token: Option<&str>, body: Value) -> Value {
    let mut request = check.server.http.post(format!("{}{path}", check.server.base)).json(&body);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if check.side() == Side::TypeScript {
        request = request.header("x-autopilot-legacy", "1");
    }
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    let answer = scrub(&serde_json::from_str(&text).unwrap_or(Value::String(text)));
    let label = format!("POST {} as {}", masked_path(path), token.unwrap_or("nobody"));
    check.observe(&label, Some(scrub(&body)), (status, answer.clone()));
    answer
}

async fn left(check: &mut Check<'_>, db: &sqlx::PgPool, label: &str, queries: &[(&str, &str)]) {
    let mut rows = serde_json::Map::new();
    for (name, sql) in queries {
        rows.insert(name.to_string(), rows_json(db, sql).await);
    }
    check.observe(label, None, (200, scrub(&Value::Object(rows))));
}

const EVENTS: (&str, &str) = ("events", "select run_id, type, actor_id, payload from events where workstream_id = 'ws_tools' order by seq");

async fn seed(db: &sqlx::PgPool) {
    for statement in [
        "insert into projects (id, name, slug, configuration) values ('proj_tools', 'Tools', 'tools', '{\"playbook\": {\"test\": \"pnpm test\"}}'::jsonb)",
        "insert into repos (id, project_id, name, mirror_path, remote_url, sort_order) values
           ('repo_api', 'proj_tools', 'api', '/tmp/api', 'https://example.test/api.git', 0),
           ('repo_web', 'proj_tools', 'Web', '/tmp/web', null, 1)",
        "insert into project_tasks (id, project_id, title, discovery) values ('ptask_tools', 'proj_tools', 'Choose', '{
           \"status\": \"option_chosen\", \"constraints\": [\"no downtime\"],
           \"options\": [{\"title\": \"Resolve mode\", \"changes\": \"the runner\", \"manualSteps\": [], \"repositories\": [\"api\"], \"size\": \"small\", \"risk\": \"\", \"violates\": []},
                         {\"title\": \"Rewrite\", \"changes\": \"everything\", \"manualSteps\": [\"merge\"], \"repositories\": [], \"size\": \"large\", \"risk\": \"slow\", \"violates\": [\"no downtime\"]}],
           \"choice\": {\"option\": 1, \"title\": \"Resolve mode\", \"text\": \"and test it\", \"decidedBy\": \"local-user\", \"decidedAt\": \"2026-01-01T00:00:00.000Z\"}}'::jsonb)",
        "insert into workstreams (id, project_id, project_task_id, title, branch, repo_id, head_sha) values
           ('ws_tools', 'proj_tools', 'ptask_tools', 'Tools', 'tools', 'repo_api', '0123456789abcdef')",
        "insert into tasks (id, workstream_id, title) values ('task_tools', 'ws_tools', 'Task')",
        "insert into runs (id, task_id, workstream_id, adapter, status, error, created_at) values
           ('run_prev', 'task_tools', 'ws_tools', 'scripted', 'failed', 'the tests failed', now() - interval '2 hours'),
           ('run_done', 'task_tools', 'ws_tools', 'scripted', 'completed', null, now() - interval '1 hour'),
           ('run_live', 'task_tools', 'ws_tools', 'scripted', 'running', null, now()),
           ('run_pinned', 'task_tools', 'ws_tools', 'scripted', 'running', null, now())",
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values
           ('rt_tools', 'Builder', 'tok', 'online', 'rtfp-tools', 'approved', '{}'::jsonb)",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values
           ('lease_live', 'run_live', 'rt_tools', 1, now() + interval '1 hour', 'active', 'tok-live-run'),
           ('lease_expired', 'run_live', 'rt_tools', 1, now() - interval '1 minute', 'active', 'tok-expired'),
           ('lease_done', 'run_done', 'rt_tools', 1, now() + interval '1 hour', 'active', 'tok-done'),
           ('lease_pinned', 'run_pinned', 'rt_tools', 1, now() + interval '1 hour', 'active', 'tok-pinned')",
        "insert into tool_leases (lease_id, tool_key, tool_id, version, scope_kind, scope_id) values ('lease_pinned', 'image.add', 'tool_image', 1, 'role', 'engineering')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// Who may call: the token checks every tool shares, and a lease's pinned tools.
async fn refusals(check: &mut Check<'_>) {
    for token in [None, Some("tok-unknown"), Some("tok-expired"), Some("tok-done"), Some("tok-pinned")] {
        tool(check, "/api/agent/tools/status", token, json!({})).await;
    }
    tool(check, "/api/agent/tools/status", None, json!({ "token": "  tok-done  " })).await;
    tool(check, "/api/agent/tools/attach-image", Some("tok-done"), json!({ "data": PNG })).await;
    tool(check, "/api/agent/tools/access/read", Some("tok-expired"), json!({ "environment": "Prod" })).await;
    tool(check, "/api/agent/tools/discovery/status", None, json!({ "approvalId": "apv_x" })).await;
    tool(check, "/api/agent/tools/investigate/status", Some("tok-pinned"), json!({ "approvalId": "apv_x" })).await;
    tool(check, "/api/agent/tools", Some(LIVE), json!({ "tool": "teleport" })).await;
}

async fn memory(check: &mut Check<'_>, db: &sqlx::PgPool) {
    let candidate = json!({ "statement": "The API tests need a running Postgres.", "evidence": "pnpm test failed without it", "tags": ["tests"] });
    tool(check, "/api/agent/tools/memory-candidate", Some(LIVE), candidate.clone()).await;
    tool(check, "/api/agent/tools/memory", Some(LIVE), candidate.clone()).await;
    tool(check, "/api/agent/tools/memory-candidate", None, json!({ "statement": "Builds are cached per lockfile.", "token": LIVE })).await;
    tool(check, "/api/agent/tools/memory-candidate", Some(LIVE), json!({ "statement": "short" })).await;
    tool(check, "/api/agent/tools/memory-candidate", Some(LIVE), json!({ "statement": "line\u{0001} with a control character in it" })).await;
    tool(check, "/api/agent/tools/memory-candidate", Some("tok-done"), candidate.clone()).await;
    tool(check, "/api/agent/tools/memory-candidate", None, candidate).await;
    left(check, db, "memory candidates", &[("candidates", "select project_id, session_kind, session_id, task_id, run_id, author_kind, author_id, statement, evidence, tags, status from memory_candidates order by statement")]).await;
}

async fn status(check: &mut Check<'_>) {
    tool(check, "/api/agent/tools/status", Some(LIVE), json!({})).await;
}

async fn playbook(check: &mut Check<'_>, db: &sqlx::PgPool) {
    tool(check, "/api/agent/tools/playbook", Some(LIVE), json!({ "field": "test", "command": "cargo test", "note": "needs Postgres" })).await;
    tool(check, "/api/agent/tools/playbook", Some(LIVE), json!({ "field": "run", "command": "pnpm dev" })).await;
    tool(check, "/api/agent/tools/playbook", Some(LIVE), json!({ "field": "rules", "command": "be kind" })).await;
    tool(check, "/api/agent/tools/playbook", Some(LIVE), json!({ "field": "capture", "command": "shot" })).await;
    tool(check, "/api/agent/tools/playbook", Some(LIVE), json!({ "field": "build" })).await;
    tool(check, "/api/agent/tools/playbook", Some(LIVE), json!({ "field": "build", "command": "x".repeat(2001) })).await;
    let masked_at = "select jsonb_set(configuration, '{playbook,recorded}', (select coalesce(jsonb_object_agg(key, value - 'at'), '{}'::jsonb) from jsonb_each(configuration->'playbook'->'recorded'))) as configuration from projects where id = 'proj_tools'";
    left(check, db, "playbook", &[("project", masked_at)]).await;
}

async fn repo_switch(check: &mut Check<'_>, db: &sqlx::PgPool) {
    tool(check, "/api/agent/tools/repo-switch", Some(LIVE), json!({})).await;
    tool(check, "/api/agent/tools/repo-switch", Some(LIVE), json!({ "repo": "mobile" })).await;
    tool(check, "/api/agent/tools/repo-switch", Some(LIVE), json!({ "repo": "api" })).await;
    tool(check, "/api/agent/tools/repo-switch", Some(LIVE), json!({ "repo": " web ", "reason": "  the ticket is about the web app  " })).await;
    tool(check, "/api/agent/tools/repo-switch", Some(LIVE), json!({ "repo": "web" })).await;
    left(check, db, "repo switch", &[("run", "select repo_switch - 'requestedAt' as repo_switch from runs where id = 'run_live'"), EVENTS]).await;
    sqlx::query("update runs set repo_switch = null where id = 'run_live'").execute(db).await.unwrap();
}

async fn images(check: &mut Check<'_>, db: &sqlx::PgPool) {
    tool(check, "/api/agent/tools/attach-image", Some(LIVE), json!({ "name": "after.png", "data": PNG, "caption": "  The board after  ", "source": "capture" })).await;
    tool(check, "/api/agent/tools/image", Some(LIVE), json!({ "name": "again.png", "data": format!("data:image/png;base64,{PNG}") })).await;
    tool(check, "/api/agent/tools/screenshot", Some(LIVE), json!({ "data": BLANK_PNG })).await;
    tool(check, "/api/agent/tools/attach-image", Some(LIVE), json!({ "name": "vector.svg", "mimeType": "image/svg+xml", "data": PNG })).await;
    tool(check, "/api/agent/tools/attach-image", Some(LIVE), json!({ "name": "  ", "mimeType": "IMAGE/JPEG", "data": "not base64!" })).await;
    tool(check, "/api/agent/tools/attach-image", Some(LIVE), json!({ "mimeType": "image/gif", "data": "R0lGODlhAQABAAAAACw=" })).await;
    tool(check, "/api/agent/tools/attach-image", Some(LIVE), json!({})).await;
    tool(check, "/api/agent/tools/attach-image", Some(LIVE), json!({ "unavailable": "   " })).await;
    tool(check, "/api/agent/tools/image", Some(LIVE), json!({ "unavailable": "  No display on this worker.  " })).await;
    tool(check, "/api/agent/tools", Some(LIVE), json!({ "name": "screenshot", "unavailable": "Locked screen." })).await;
    tool(check, "/api/agent/tools", Some(LIVE), json!({ "tool": "publish_image", "data": PNG })).await;
    left(check, db, "images", &[("attachments", "select workstream_id, task_id, run_id, name, mime_type, size, storage, sha256 from attachments order by name"), EVENTS]).await;
}

async fn access(check: &mut Check<'_>, db: &sqlx::PgPool) {
    let propose = json!({
        "environment": " Acme / Storefront / Production ",
        "kind": "cloud project",
        "identity": "autopilot-reader",
        "setupMode": "pull_request",
        "steps": [{ "owner": "Repository maintainer", "text": "Merge the IAM pull request" }, { "text": "  " }, "junk", { "text": "Grant read on the bucket" }],
        "discovery": "Access is managed in Terraform.",
    });
    tool(check, "/api/agent/tools/access/propose", Some(LIVE), json!({ "environment": "", "kind": "db", "identity": "bot" })).await;
    tool(check, "/api/agent/tools/access/propose", Some(LIVE), json!({ "environment": "Prod", "kind": "db" })).await;
    tool(check, "/api/agent/tools/access/propose", Some(LIVE), json!({ "environment": "!!!", "kind": "db", "identity": "bot" })).await;
    tool(check, "/api/agent/tools/access/propose", Some(LIVE), propose.clone()).await;
    tool(check, "/api/agent/tools/access/propose", Some(LIVE), propose).await;
    tool(check, "/api/agent/tools/access/read", Some(LIVE), json!({ "environment": "acme storefront production" })).await;
    tool(check, "/api/agent/tools/access/read", Some(LIVE), json!({ "environment": "Elsewhere" })).await;
    tool(check, "/api/agent/tools/access/write", Some(LIVE), json!({ "environment": "Acme / Storefront / Production" })).await;
    tool(check, "/api/agent/tools/access/write", Some(LIVE), json!({ "environment": "Acme / Storefront / Production", "target": "bucket", "operation": "delete it" })).await;
    sqlx::query("update access_grants set state = 'setup_pending', approved_by = 'local-user', approved_at = now()").execute(db).await.unwrap();
    tool(check, "/api/agent/tools/access/read", Some(LIVE), json!({ "environment": "Acme / Storefront / Production" })).await;
    tool(check, "/api/agent/tools/access/read", Some(LIVE), json!({ "environment": "Acme / Storefront / Production" })).await;
    let ciphertext = json!({ "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "A".repeat(32), "ciphertext": "c2VjcmV0" });
    sqlx::query("insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{}'::jsonb) on conflict do nothing").execute(db).await.unwrap();
    sqlx::query("update access_grants set state = 'ready', ciphertext = null, vault_id = 'vault_install'").execute(db).await.unwrap();
    tool(check, "/api/agent/tools/access/read", Some(LIVE), json!({ "environment": "Acme / Storefront / Production" })).await;
    sqlx::query("update access_grants set ciphertext = $1").bind(&ciphertext).execute(db).await.unwrap();
    tool(check, "/api/agent/tools/access/read", Some(LIVE), json!({ "environment": "Acme / Storefront / Production" })).await;
    for statement in [
        "insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope) values ('vault_install', 'runtime', 'rt_tools', 'rtfp-tools', '{}'::jsonb)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let grant_id: String = sqlx::query_scalar("select id from access_grants limit 1").fetch_one(db).await.unwrap();
    tool(check, "/api/agent/tools/access/read", Some(LIVE), json!({ "grantId": grant_id })).await;
    tool(check, "/api/agent/tools/access/write", Some(LIVE), json!({ "grantId": grant_id, "target": "  bucket  ", "operation": "rotate the key" })).await;
    let approval_id: String =
        sqlx::query_scalar("select id from approvals where action = 'access_write' order by requested_at desc limit 1").fetch_one(db).await.unwrap();
    let path = |op: &str| format!("/api/agent/tools/access/write/{approval_id}/{op}");
    tool(check, &path("status"), Some(LIVE), json!({})).await;
    tool(check, &path("authorize"), Some(LIVE), json!({})).await;
    tool(check, &path("complete"), Some(LIVE), json!({ "result": "done" })).await;
    sqlx::query("update approvals set status = 'approved', note = 'go ahead' where id = $1").bind(&approval_id).execute(db).await.unwrap();
    tool(check, &path("status"), Some(LIVE), json!({})).await;
    tool(check, &path("authorize"), Some(LIVE), json!({})).await;
    tool(check, &path("authorize"), Some(LIVE), json!({})).await;
    tool(check, &path("status"), Some(LIVE), json!({})).await;
    tool(check, &path("complete"), Some(LIVE), json!({})).await;
    tool(check, "/api/agent/tools/access/write/apv_unknown/status", Some(LIVE), json!({})).await;
    tool(check, "/api/agent/tools/access/write/apv_unknown/complete", Some(LIVE), json!({})).await;
    left(check, db, "access", &[
        ("grants", "select project_id, environment, environment_key, kind, identity, state, setup_mode, setup, last_used_at is not null as used from access_grants"),
        ("approvals", "select workstream_id, task_id, run_id, action, scope - 'performedAt' as scope, scope ? 'performedAt' as performed, status from approvals order by requested_at, action"),
        EVENTS,
    ])
    .await;
    sqlx::query("delete from events where workstream_id = 'ws_tools'").execute(db).await.unwrap();
}

async fn decisions(check: &mut Check<'_>, db: &sqlx::PgPool) {
    sqlx::query("delete from approvals").execute(db).await.unwrap();
    sqlx::query(
        "insert into approvals (id, workstream_id, task_id, run_id, action, scope, status, note) values
           ('apv_access_wait', 'ws_tools', 'task_tools', 'run_live', 'discovery_access', '{\"projectTaskId\": \"ptask_tools\"}', 'pending', null),
           ('apv_access_yes', 'ws_tools', 'task_tools', 'run_live', 'discovery_access', '{\"projectTaskId\": \"ptask_tools\"}', 'approved', null),
           ('apv_access_said', 'ws_tools', 'task_tools', 'run_live', 'discovery_access', '{\"projectTaskId\": \"ptask_tools\"}', 'approved', '  use the staging DB  '),
           ('apv_access_no', 'ws_tools', 'task_tools', 'run_live', 'discovery_access', '{}', 'denied', 'not now'),
           ('apv_choice_wait', 'ws_tools', 'task_tools', 'run_live', 'discovery_choice', '{\"projectTaskId\": \"ptask_tools\"}', 'pending', null),
           ('apv_choice_yes', 'ws_tools', 'task_tools', 'run_live', 'discovery_choice', '{\"projectTaskId\": \"ptask_tools\"}', 'approved', null),
           ('apv_choice_none', 'ws_tools', 'task_tools', 'run_live', 'discovery_choice', '{}', 'approved', null),
           ('apv_choice_no', 'ws_tools', 'task_tools', 'run_live', 'discovery_choice', '{\"projectTaskId\": \"ptask_tools\"}', 'denied', ''),
           ('apv_other_run', 'ws_tools', 'task_tools', 'run_done', 'discovery_access', '{}', 'pending', null),
           ('apv_target', 'ws_tools', 'task_tools', 'run_live', 'investigate_target', '{}', 'approved', null),
           ('apv_command', 'ws_tools', 'task_tools', 'run_live', 'investigate_command', '{}', 'pending', null),
           ('apv_write', 'ws_tools', 'task_tools', 'run_live', 'access_write', '{}', 'approved', null),
           ('apv_other', 'ws_tools', 'task_tools', 'run_live', 'tool', '{}', 'approved', null),
           ('apv_declined', 'ws_tools', 'task_tools', 'run_live', 'investigate_command', '{}', 'denied', ' read the logs instead '),
           ('apv_declined_bare', 'ws_tools', 'task_tools', 'run_live', 'investigate_target', '{}', 'denied', null)",
    )
    .execute(db)
    .await
    .unwrap();
    for id in ["apv_access_wait", "apv_access_yes", "apv_access_said", "apv_access_no", "apv_choice_wait", "apv_choice_yes", "apv_choice_none", "apv_choice_no", "apv_other_run", "apv_target"] {
        tool(check, "/api/agent/tools/discovery/status", Some(LIVE), json!({ "approvalId": id })).await;
    }
    tool(check, "/api/agent/tools/discovery/status", Some(LIVE), json!({})).await;
    for id in ["apv_target", "apv_command", "apv_write", "apv_other", "apv_declined", "apv_declined_bare", "apv_access_wait"] {
        tool(check, "/api/agent/tools/investigate/status", Some(LIVE), json!({ "approvalId": id })).await;
    }
    tool(check, "/api/agent/tools/investigate/status", Some(LIVE), json!({})).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_tools_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    let mut failures = Vec::new();
    let mut check = Check::new(&server, "agent-tools-refusals");
    refusals(&mut check).await;
    failures.extend(check.finish());
    let mut check = Check::new(&server, "agent-tools-memory");
    memory(&mut check, &db).await;
    failures.extend(check.finish());
    let mut check = Check::new(&server, "agent-tools-status");
    status(&mut check).await;
    failures.extend(check.finish());
    let mut check = Check::new(&server, "agent-tools-playbook");
    playbook(&mut check, &db).await;
    failures.extend(check.finish());
    let mut check = Check::new(&server, "agent-tools-repo-switch");
    repo_switch(&mut check, &db).await;
    failures.extend(check.finish());
    let mut check = Check::new(&server, "agent-tools-images");
    images(&mut check, &db).await;
    failures.extend(check.finish());
    let mut check = Check::new(&server, "agent-tools-access");
    access(&mut check, &db).await;
    failures.extend(check.finish());
    let mut check = Check::new(&server, "agent-tools-decisions");
    decisions(&mut check, &db).await;
    failures.extend(check.finish());

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}
