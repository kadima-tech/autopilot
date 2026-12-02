//! The workstream event store's write path: appending with the projection.
//!
//! Two recorded groups hold the writes that moved with it to their
//! TypeScript answers (`workstream-unarchive`, `access-grant-setup`). The
//! projection itself is compared live: the same events are appended to one
//! workstream through the TypeScript `EventStore` and to another through
//! `store::append_workstream`, and after every step both must have folded to
//! the same rows. A Rust append must also wait for the advisory lock a
//! TypeScript append holds, and reach `/api/stream` as TypeScript's own does.
//!
//! Needs the checkout's `node_modules` (`pnpm install`).

mod support;

use std::process::Stdio;
use std::time::{Duration, Instant};

use autopilot_server::domain::projector::{attention_id, lock_workstream, PROJECTION_EVENT_FILTER};
use autopilot_server::domain::store::append_workstream;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};

use support::parity::{command, rows_json, Check};
use support::{repo_root, start, Database, Server, Side, TOKEN};

#[tokio::test(flavor = "multi_thread")]
async fn workstream_event_writes_match_typescript() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    sqlx::query("insert into projects (id, name, slug) values ('proj_events', 'Events', 'events-parity')").execute(&db).await.unwrap();

    let mut failures = Vec::new();
    failures.extend(unarchive(&server, &db).await);
    failures.extend(access_grant_setup(&server, &db).await);
    failures.extend(projection(&database.url, &db).await);
    lock_is_shared(&database.url, &db).await;
    stream(&server, &db).await;

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s):\n{}", failures.len(), failures.join("\n"));
}

async fn seed(db: &sqlx::PgPool, statements: &[impl AsRef<str>]) {
    for statement in statements {
        let statement = statement.as_ref();
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// What a write left on a workstream: its projected columns, events and attention items.
async fn workstream_rows(db: &sqlx::PgPool, id: &str) -> Value {
    json!({
        "workstream": rows_json(db, &format!(
            "select status, stats, archived, pr_url, pr_number, repo_ready,
                    version = coalesce((select max(seq) from events where workstream_id = w.id and {PROJECTION_EVENT_FILTER}), 0) as folded
               from workstreams w where id = '{id}'"
        )).await,
        "events": rows_json(db, &format!(
            "select type, payload, actor_id, run_id, chat_surface, chat_id, turn_id from events where workstream_id = '{id}' order by seq"
        )).await,
        "attention": rows_json(db, &format!(
            "select id, run_id, dedupe_key, kind, severity, title, detail, action, approval_id from attention_items where workstream_id = '{id}' order by dedupe_key"
        )).await,
    })
}

/// Restoring an archived workstream, through its route and the command.
async fn unarchive(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "workstream-unarchive");
    seed(db, &["insert into workstreams (id, project_id, title, branch) values ('ws_unarchive', 'proj_events', 'Restore me', 'restore-me')"]).await;
    check.same("POST", "/api/workstreams/ws_unarchive/archive", None).await;
    check.same("POST", "/api/workstreams/ws_unarchive/unarchive", None).await;
    check.observe("after the route", None, (200, workstream_rows(db, "ws_unarchive").await));
    check.same("POST", "/api/workstreams/ws_unarchive/unarchive", None).await;
    check.same("POST", "/api/workstreams/ws_missing/unarchive", None).await;
    check.same("POST", "/api/workstreams/ws_unarchive/archive", None).await;
    check.same("POST", "/api/commands", Some(command("workstream.unarchive", json!({ "workstreamId": "ws_unarchive" })))).await;
    check.same("POST", "/api/commands", Some(command("workstream.unarchive", json!({ "workstreamId": "ws_missing" })))).await;
    check.same("POST", "/api/commands", Some(command("workstream.unarchive", json!({})))).await;
    check.observe("after the command", None, (200, workstream_rows(db, "ws_unarchive").await));
    check.finish()
}

/// Storing a grant's credential and completing its setup steps; the last
/// step makes the grant ready and closes its "Verify setup" approvals.
async fn access_grant_setup(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "access-grant-setup");
    seed(db, &[
        "insert into workstreams (id, project_id, title, branch) values ('ws_setup', 'proj_events', 'Read the logs', 'setup')",
        r#"insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, setup_mode, setup, created_at) values
             ('gnt_setup', 'proj_events', 'Acme / Production', 'acme-production', 'cloud project', 'autopilot-reader', 'setup_pending', 'both',
              '[{"id": "step_1", "owner": "Maintainer", "text": "Merge the PR", "kind": "manual", "done": false},
                {"id": "step_2", "text": "No owner", "kind": "odd", "done": false},
                {"id": "credential", "owner": "Environment administrator", "text": "Store it", "kind": "credential", "done": false}]'::jsonb,
              now() - interval '1 day'),
             ('gnt_waiting', 'proj_events', 'Staging', 'staging', 'cluster', 'autopilot-staging', 'awaiting_identity', 'manual', '[]'::jsonb, now())"#,
        r#"insert into approvals (id, workstream_id, run_id, action, scope, status, requested_at) values
             ('apv_verify', 'ws_setup', 'run_setup', 'access_followup', '{"grantId": "gnt_setup", "next": "verify_setup"}', 'pending', now() - interval '1 hour'),
             ('apv_verify_text', 'ws_setup', 'run_setup', 'access_followup', to_jsonb('{"grantId": "gnt_setup", "next": "verify_setup"}'::text), 'pending', now() - interval '50 minutes'),
             ('apv_reconsider', 'ws_setup', 'run_setup', 'access_followup', '{"grantId": "gnt_setup", "next": "reconsider_identity"}', 'pending', now() - interval '40 minutes'),
             ('apv_other', 'ws_setup', 'run_setup', 'access_followup', '{"grantId": "gnt_waiting", "next": "verify_setup"}', 'pending', now() - interval '30 minutes')"#,
        r#"insert into events (workstream_id, run_id, type, payload, actor_id, chat_surface, chat_id, turn_id) values
             ('ws_setup', 'run_setup', 'approval.requested', '{"approvalId": "apv_verify", "runId": "run_setup", "action": "access_followup", "title": "Verify setup", "detail": "", "severity": "normal", "scope": {}}', 'worker', 'workstream', 'ws_setup', 'run_setup')"#,
    ])
    .await;
    let ciphertext = |text: &str| json!({ "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "ciphertext": text });
    check.same("POST", "/api/access-grants/gnt_missing/steps/step_1/complete", None).await;
    check.same("POST", "/api/access-grants/gnt_waiting/steps/step_1/complete", None).await;
    check.same("POST", "/api/access-grants/gnt_setup/steps/nope/complete", None).await;
    check.same("POST", "/api/access-grants/gnt_setup/steps/credential/complete", None).await;
    check.same("POST", "/api/access-grants/gnt_setup/steps/step_1/complete", None).await;
    check.same("POST", "/api/access-grants/gnt_setup/steps/step_2/complete", None).await;
    check.same("POST", "/api/access-grants/gnt_missing/credential", Some(json!({ "ciphertext": ciphertext("Y2lwaGVy") }))).await;
    check.same("POST", "/api/access-grants/gnt_waiting/credential", Some(json!({ "ciphertext": ciphertext("Y2lwaGVy") }))).await;
    check.same("POST", "/api/access-grants/gnt_setup/credential", Some(json!({ "ciphertext": "plaintext-secret" }))).await;
    check.same("POST", "/api/access-grants/gnt_setup/credential", None).await;
    check.same("POST", "/api/access-grants/gnt_setup/credential", Some(json!({ "ciphertext": ciphertext("Y2lwaGVy") }))).await;
    let wrap = r#"{"v": 1, "alg": "hkdf-sha256+xchacha20poly1305-ietf", "salt": "c2FsdA", "nonce": "bm9uY2U", "ciphertext": "Y2lwaGVy"}"#;
    seed(db, &[&format!("insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{wrap}'::jsonb)")]).await;
    check.same("POST", "/api/access-grants/gnt_setup/credential", Some(json!({ "ciphertext": ciphertext("Y2lwaGVy") }))).await;
    check.same("POST", "/api/access-grants/gnt_setup/credential", Some(json!({ "ciphertext": ciphertext("cm90YXRlZA") }))).await;
    check.same("POST", "/api/access-grants/gnt_setup/steps/step_1/complete", None).await;
    check.observe(
        "grant",
        None,
        (200, rows_json(db, "select state, setup, ciphertext, vault_id from access_grants where id = 'gnt_setup'").await),
    );
    check.observe(
        "approvals",
        None,
        (200, rows_json(db, "select id, status, note, resolved_by, resolved_at is not null as resolved from approvals where workstream_id = 'ws_setup' order by id").await),
    );
    check.observe("workstream", None, (200, workstream_rows(db, "ws_setup").await));
    check.observe(
        "audit",
        None,
        (200, rows_json(db, "select action, subject_kind, subject_id, subject_label, actor_id, detail from settings_audit where action like 'access.%' order by created_at, action").await),
    );
    check.finish()
}

/// The TypeScript `EventStore`, appending what it is sent line by line.
struct TypeScriptStore {
    _child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

impl TypeScriptStore {
    async fn open(url: &str) -> TypeScriptStore {
        let mut child = tokio::process::Command::new("node")
            .args(["--import", "tsx", "apps/server/tests/support/workstream-events.mjs", url])
            .current_dir(repo_root())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready = tokio::time::timeout(Duration::from_secs(60), output.next_line()).await.unwrap().unwrap();
        assert_eq!(ready.as_deref(), Some("ready"));
        TypeScriptStore { _child: child, input, output }
    }

    async fn send(&mut self, workstream_id: &str, events: &[Value]) {
        let line = json!({ "workstreamId": workstream_id, "events": events, "actorId": "worker" }).to_string() + "\n";
        self.input.write_all(line.as_bytes()).await.unwrap();
        self.input.flush().await.unwrap();
    }

    async fn answer(&mut self) -> String {
        tokio::time::timeout(Duration::from_secs(30), self.output.next_line()).await.unwrap().unwrap().unwrap()
    }
}

async fn rust_append(db: &sqlx::PgPool, workstream_id: &str, events: &[Value]) {
    let inputs: Vec<(&str, Value)> = events.iter().map(|event| (event["type"].as_str().unwrap(), event["payload"].clone())).collect();
    let mut tx = db.begin().await.unwrap();
    append_workstream(&mut tx, workstream_id, &inputs, "worker").await.unwrap();
    tx.commit().await.unwrap();
}

/// Everything the projection writes for one workstream, with its ids made comparable.
async fn projected(db: &sqlx::PgPool, id: &str, prefix: &str) -> Value {
    let rows = json!({
        "workstream": rows_json(db, &format!(
            "select status, stats, pr_url, pr_number, pr_provider, archived, head_sha, pr_status, unpushed_runtime_id, unpushed_sha,
                    unpushed_refused, branch_base_sha, repo_ready, workspace_mode, ci_status,
                    version = coalesce((select max(seq) from events where workstream_id = w.id and {PROJECTION_EVENT_FILTER}), 0) as folded
               from workstreams w where id = '{id}'"
        )).await,
        "runs": rows_json(db, &format!("select id, status from runs where workstream_id = '{id}' order by id")).await,
        "attention": rows_json(db, &format!(
            "select id, run_id, dedupe_key, kind, severity, title, detail, action, approval_id from attention_items where workstream_id = '{id}' order by dedupe_key"
        )).await,
        "events": rows_json(db, &format!(
            "select type, payload, actor_id, run_id, chat_surface, chat_id, turn_id from events where workstream_id = '{id}' order by seq"
        )).await,
    });
    // Both languages derive an item's id from its dedupe key, which carries the prefix.
    let mut rows = rows;
    for item in rows["attention"].as_array_mut().unwrap() {
        assert_eq!(item["id"].as_str().unwrap(), attention_id(item["dedupe_key"].as_str().unwrap()), "{item}");
        item.as_object_mut().unwrap().remove("id");
    }
    serde_json::from_str(&rows.to_string().replace(prefix, "P")).unwrap()
}

/// Each scenario's steps, written for one prefix (`P`): ids carry it so the two workstreams never share a key.
fn scenarios(p: &str) -> Vec<(&'static str, Vec<Vec<Value>>)> {
    let e = |kind: &str, payload: Value| json!({ "type": kind, "payload": payload });
    let r = |n: u8| format!("{p}_r{n}");
    let queued = |n: u8, task: &str| e("run.queued", json!({ "runId": r(n), "taskId": format!("{p}_{task}"), "adapter": "claude", "model": "sonnet" }));
    let lifecycle = vec![
        vec![e("workstream.created", json!({ "projectId": "proj_events", "title": "T", "branch": "b", "baseBranch": "main", "repoId": "repo_1" }))],
        vec![e("workstream.workspace.chosen", json!({ "mode": "forge" })), queued(1, "t1")],
        vec![
            e("run.leased", json!({ "runId": r(1), "runtimeId": "rt_1", "epoch": 1, "branch": "b", "worktree": "" })),
            e("run.started", json!({ "runId": r(1), "adapter": "claude", "model": "sonnet" })),
        ],
        vec![
            e("run.progress", json!({ "runId": r(1), "message": "half", "step": 2, "total": 5 })),
            e("run.progress", json!({ "runId": r(1), "message": "no step" })),
            e("run.progress", json!({ "runId": r(1), "message": "fraction", "step": 2.5 })),
        ],
        vec![e("agent.message", json!({ "runId": r(1), "text": "hello" })), e("tool.call", json!({ "runId": r(1), "name": "Bash" }))],
        vec![
            e("approval.requested", json!({ "approvalId": format!("{p}_apv_tool"), "runId": r(1), "action": "tool", "title": "Run rm", "detail": "rm -rf", "severity": "urgent" })),
            e("approval.requested", json!({ "approvalId": format!("{p}_apv_plan"), "runId": r(1), "action": "plan", "title": "Approve plan" })),
        ],
        vec![e("approval.resolved", json!({ "approvalId": format!("{p}_apv_plan"), "decision": "approved" }))],
        vec![
            e("file.changed", json!({ "runId": r(1), "path": "a.rs", "additions": 3, "deletions": 1 })),
            e("file.changed", json!({ "runId": r(1), "path": "b.rs", "additions": 2 })),
            e("file.changed", json!({ "runId": r(1), "path": "a.rs", "additions": 5, "deletions": 2 })),
            e("git.commit", json!({ "runId": r(1), "sha": format!("{p}c1"), "subject": "s", "branch": "b" })),
            e("git.commit", json!({ "runId": r(1), "sha": format!("{p}c1"), "subject": "s", "branch": "b" })),
            e("test.result", json!({ "runId": r(1), "name": "a", "status": "passed" })),
            e("test.result", json!({ "runId": r(1), "name": "b", "status": "failed" })),
            e("test.result", json!({ "runId": r(1), "name": "c", "status": "skipped" })),
        ],
        vec![e("run.completed", json!({ "runId": r(1), "summary": "done", "diffstat": { "files": 9, "additions": 90, "deletions": 9 } }))],
        vec![
            e("workstream.workspace.prepared", json!({ "branchBaseSha": format!("{p}base") })),
            e("git.pushed", json!({ "runId": r(1), "sha": format!("{p}head") })),
            e("change.observed", json!({ "status": { "url": "https://forge/pr/7", "number": 7, "provider": "github", "state": "open" } })),
            e("ci.observed", json!({ "state": "success", "status": "completed", "conclusion": "success", "verifiedAt": "2026-11-01T00:00:00.000Z" })),
        ],
        vec![
            queued(2, "t1"),
            e("run.leased", json!({ "runId": r(2), "runtimeId": "rt_1", "epoch": 2, "branch": "b", "worktree": "/w" })),
            e("run.failed", json!({ "runId": r(2), "error": "boom" })),
        ],
        vec![e("attention.resolved", json!({ "dedupeKey": format!("run-failed:{}", r(2)) }))],
        vec![queued(3, "t2"), e("run.stalled", json!({ "runId": r(3) }))],
        vec![e("run.resumed", json!({ "runId": r(3) })), e("run.interrupted", json!({ "runId": r(3), "reason": "Worker restarted" }))],
        vec![e("run.interrupted", json!({ "runId": r(3), "reason": "Kept", "leaseKept": true }))],
        vec![e("run.stalled", json!({ "runId": r(3), "reason": "Resume this run from its checkpoint" }))],
        vec![e("run.status.baselined", json!({ "runId": r(3), "status": "cancelled" })), e("run.stop.requested", json!({ "runId": r(3) }))],
        vec![queued(4, "t2"), e("run.paused", json!({ "runId": r(4), "limit": "  weekly limit ", "autoContinue": false }))],
        vec![
            e("run.continued", json!({ "runId": r(4), "nextRunId": r(5) })),
            queued(5, "t2"),
            e("run.paused", json!({ "runId": r(5), "autoContinue": true })),
        ],
        vec![e("workstream.unpushed.held", json!({ "runtimeId": "rt_2", "runtimeName": "Laptop", "sha": format!("{p}unpushed1") }))],
        vec![e("workstream.unpushed.held", json!({ "runtimeId": "rt_2", "runtimeName": "Laptop", "sha": format!("{p}unpushed2"), "refused": { "kind": "workflow_scope" } }))],
        vec![e("workstream.unpushed.cleared", json!({ "reason": "discarded" }))],
        vec![e("discovery.recorded", json!({ "projectTaskId": format!("{p}_pt"), "status": "split_proposed" }))],
        vec![e("discovery.recorded", json!({ "projectTaskId": format!("{p}_pt"), "status": "blocked", "approvalId": format!("{p}_apv_access") }))],
        vec![e("discovery.recorded", json!({ "projectTaskId": format!("{p}_pt"), "status": "needs_human" }))],
        vec![e("discovery.decided", json!({ "projectTaskId": format!("{p}_pt"), "decision": "split" }))],
        vec![e("discovery.recorded", json!({ "projectTaskId": format!("{p}_pt"), "status": "options_proposed" }))],
        vec![e("attention.resolved", json!({ "dedupeKey": format!("discovery:{p}_pt") }))],
        vec![e("discovery.recorded", json!({ "projectTaskId": format!("{p}_pt"), "status": "blocked" }))],
        vec![e("discovery.recorded", json!({ "projectTaskId": format!("{p}_pt"), "status": "proceed" }))],
        vec![e("change.opened", json!({ "provider": "gitlab", "number": 12, "url": "https://forge/mr/12", "head": "b", "base": "main" }))],
        vec![e("workstream.archived", json!({ "reason": "archived by user" }))],
        vec![e("workstream.unarchived", json!({}))],
        vec![e("workstream.workspace.failed", json!({ "error": "x" }))],
        vec![e("run.cancelled", json!({ "runId": r(5), "reason": "stop" }))],
        vec![e("user.message", json!({ "text": "hi" }))],
    ];
    let imported = vec![
        vec![e("workstream.imported", json!({
            "source": "conductor", "workspaceId": "w1", "branch": "b", "baseBranch": "main", "status": "in_progress",
            "stats": { "filesChanged": 4, "additions": 10, "deletions": 2 },
        }))],
        vec![e("workstream.state.baselined", json!({
            "headSha": "h1", "prStatus": { "number": "5", "url": "" },
            "unpushed": { "runtimeId": "rt_3", "runtimeName": "Box", "sha": format!("{p}held"), "refused": "credential" },
            "branchBaseSha": null, "repoReady": true, "workspaceMode": "mirror",
        }))],
        vec![e("workstream.workspace.chosen", json!({ "mode": "forge" }))],
        vec![e("workstream.imported", json!({ "source": "conductor", "workspaceId": "w1", "branch": "b", "baseBranch": "main", "status": "backlog" }))],
        vec![e("workstream.state.baselined", json!({ "headSha": null, "prStatus": null, "unpushed": null, "branchBaseSha": "base", "repoReady": false, "workspaceMode": null }))],
        vec![e("workstream.integrated", json!({ "branch": "b" }))],
    ];
    let unready = vec![
        vec![e("workstream.created", json!({ "projectId": "proj_events", "title": "T", "branch": "b", "baseBranch": "main", "repoId": "repo_1" }))],
        vec![e("workstream.workspace.chosen", json!({ "mode": "forge" }))],
        vec![e("workstream.workspace.failed", json!({}))],
        vec![e("workstream.workspace.prepared", json!({ "branchBaseSha": "" }))],
        vec![e("run.queued", json!({ "runId": format!("{p}_unseeded"), "taskId": format!("{p}_t9"), "adapter": "claude", "model": "m" })), e("run.cancelled", json!({ "runId": format!("{p}_unseeded") }))],
    ];
    vec![("lifecycle", lifecycle), ("imported", imported), ("unready", unready)]
}

/// The same events appended through each language fold to the same rows, step by step.
async fn projection(url: &str, db: &sqlx::PgPool) -> Vec<String> {
    let mut ts = TypeScriptStore::open(url).await;
    let mut failures = Vec::new();
    for ((name, typescript), (_, rust)) in scenarios("alpha").into_iter().zip(scenarios("bravo")) {
        for p in ["alpha", "bravo"] {
            let ws = format!("ws_{p}_{name}");
            seed(db, &[
                &format!("insert into workstreams (id, project_id, title, branch) values ('{ws}', 'proj_events', 'Projection', '{ws}')"),
                &format!("insert into tasks (id, workstream_id, title) values ('{p}_t1', '{ws}', 'One'), ('{p}_t2', '{ws}', 'Two') on conflict do nothing"),
            ])
            .await;
            if name == "lifecycle" {
                for n in 1..=5 {
                    let task = if n <= 2 { "t1" } else { "t2" };
                    seed(db, &[&format!("insert into runs (id, task_id, workstream_id, adapter) values ('{p}_r{n}', '{p}_{task}', '{ws}', 'claude')")]).await;
                }
            }
        }
        for (step, (ts_events, rust_events)) in typescript.iter().zip(&rust).enumerate() {
            ts.send(&format!("ws_alpha_{name}"), ts_events).await;
            let answer = ts.answer().await;
            assert_eq!(answer, "ok", "{name} step {step}");
            rust_append(db, &format!("ws_bravo_{name}"), rust_events).await;
            let expected = projected(db, &format!("ws_alpha_{name}"), "alpha").await;
            let actual = projected(db, &format!("ws_bravo_{name}"), "bravo").await;
            if expected != actual {
                failures.push(format!("projection {name} step {step}\n  typescript {expected}\n  rust       {actual}"));
            }
        }
    }
    failures
}

/// A TypeScript append waits while a Rust transaction holds the workstream's lock.
async fn lock_is_shared(url: &str, db: &sqlx::PgPool) {
    seed(db, &["insert into workstreams (id, project_id, title, branch) values ('ws_locked', 'proj_events', 'Locked', 'locked')"]).await;
    let mut ts = TypeScriptStore::open(url).await;
    let mut tx = db.begin().await.unwrap();
    lock_workstream(&mut tx, "ws_locked").await.unwrap();
    ts.send("ws_locked", &[json!({ "type": "workstream.archived", "payload": {} })]).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(1500), ts.answer()).await.is_err(),
        "a TypeScript append went ahead while Rust held the workstream's lock"
    );
    tx.commit().await.unwrap();
    assert_eq!(ts.answer().await, "ok");
}

/// A Rust append reaches a client holding `/api/stream` as TypeScript's own:
/// each row as `kind: "event"`, then the refreshed workstream.
async fn stream(server: &Server, db: &sqlx::PgPool) {
    let mut response = server.http.get(format!("{}/api/stream", server.base)).bearer_auth(TOKEN).send().await.expect("opening the stream");
    assert_eq!(response.status(), 200);
    let (sender, mut messages) = tokio::sync::mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let mut buffer = String::new();
        while let Ok(Some(chunk)) = response.chunk().await {
            buffer.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(end) = buffer.find("\n\n") {
                let frame: String = buffer.drain(..end + 2).collect();
                for line in frame.lines() {
                    if let Some(message) = line.strip_prefix("data: ").and_then(|data| serde_json::from_str::<Value>(data).ok()) {
                        let _ = sender.send(message);
                    }
                }
            }
        }
    });
    let mut wait_for = async |what: &str, matches: &dyn Fn(&Value) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match tokio::time::timeout(deadline.saturating_duration_since(Instant::now()), messages.recv()).await {
                Ok(Some(message)) if matches(&message) => return message,
                Ok(Some(_)) => continue,
                _ => panic!("the stream never delivered {what}"),
            }
        }
    };
    wait_for("the snapshot", &|message| message["kind"] == "snapshot").await;

    seed(db, &["insert into workstreams (id, project_id, title, branch, archived) values ('ws_stream', 'proj_events', 'Stream', 'stream', true)"]).await;
    let restored = server.call(Side::Rust, "POST", "/api/workstreams/ws_stream/unarchive", None).await;
    assert_eq!(restored.0, 200, "{}", restored.1);
    let event = wait_for("the unarchived row", &|message| message["kind"] == "event" && message["event"]["workstreamId"] == "ws_stream").await;
    assert_eq!(event["event"]["type"], "workstream.unarchived");
    assert_eq!(event["event"]["payload"], json!({ "reason": "restored by user" }));
    assert!(event["seq"].as_i64().is_some_and(|seq| seq > 0) && event["seq"] == event["event"]["seq"]);
    let view = wait_for("the refreshed workstream", &|message| message["kind"] == "workstream" && message["workstream"]["id"] == "ws_stream").await;
    assert_eq!(view["workstream"]["archived"], false);
}
