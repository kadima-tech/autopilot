//! A worker writes a named credential from the project credential store into
//! a file of its checkout only after the user approves that exact transfer:
//! the approval names the credential, the file and the run; an unapproved or
//! declined request sends nothing to the worker; an approved one is sent once,
//! sealed to the run's computer; and the value is in no answer, event,
//! approval, audit entry or frame the control plane writes in the clear.

mod support;

use autopilot_contracts::harness_credentials::{create_vault_key, open_sealed_value, sealed_box_public_key_for, SealedBoxEnvelope};
use autopilot_contracts::runtime_identity::runtime_fingerprint;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::command;
use support::worker::{Worker, SETTLE};
use support::{start, Database, Server};

const VALUE: &str = "tok_live_SECRET_9f8e7d6c5b4a";
const RUN_TOKEN: &str = "tok-cred-run";
const RUNTIME: &str = "rt_cred";

async fn tool(server: &Server, path: &str, body: Value) -> (u16, Value) {
    server.call_with("POST", &format!("/api/agent/tools/credential-file{path}"), Some(&body), &[("authorization", &format!("Bearer {RUN_TOKEN}"))]).await
}

async fn resolve(server: &Server, approval: &str, decision: &str) {
    let (status, answer) = server.call("POST", "/api/commands", Some(&command("approval.resolve", json!({ "approvalId": approval, "decision": decision })))).await;
    assert_eq!(status, 200, "{answer}");
}

/// Every place the control plane stores what a run, an approval or the audit says.
async fn stored_text(db: &PgPool) -> String {
    let mut text = String::new();
    for sql in [
        "select coalesce(string_agg(type || ' ' || payload::text, E'\\n'), '') from events",
        "select coalesce(string_agg(action || ' ' || scope::text || ' ' || coalesce(note, ''), E'\\n'), '') from approvals",
        "select coalesce(string_agg(action || ' ' || subject_label || ' ' || coalesce(detail::text, ''), E'\\n'), '') from settings_audit",
    ] {
        text += &sqlx::query_scalar::<_, String>(sql).fetch_one(db).await.unwrap();
        text.push('\n');
    }
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_reaches_the_file_only_after_the_user_approves_that_write() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;

    let secret = create_vault_key().unwrap();
    let public: &'static str = Box::leak(sealed_box_public_key_for(&secret).unwrap().into_boxed_str());
    let fingerprint = runtime_fingerprint(public).unwrap();
    for statement in [
        "insert into projects (id, name, slug) values ('proj_cred', 'Payments', 'payments')".to_string(),
        format!("insert into project_integrations (id, project_id, provider, name, enabled, config) values ('int_cred', 'proj_cred', 'config', 'CM_IDIN_MERCHANT_TOKEN', true, '{{\"value\":\"{VALUE}\",\"setBy\":\"local-user\"}}'::jsonb)"),
        "insert into workstreams (id, project_id, title, branch) values ('ws_cred', 'proj_cred', 'Add the iDIN merchant', 'idin')".to_string(),
        "insert into tasks (id, workstream_id, title) values ('task_cred', 'ws_cred', 'Task')".to_string(),
        "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_cred', 'task_cred', 'ws_cred', 'scripted', 'running')".to_string(),
        format!("insert into runtimes (id, name, token, status, public_key, fingerprint, approval_state, capabilities) values ('{RUNTIME}', 'Build Mac', 'tok', 'offline', '{public}', '{fingerprint}', 'approved', '{{}}'::jsonb)"),
        format!("insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values ('lease_cred', 'run_cred', '{RUNTIME}', 1, now() + interval '1 hour', 'active', '{RUN_TOKEN}')"),
    ] {
        sqlx::query(&statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let capabilities = json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["git"], "credentialFiles": true });
    let mut worker = Worker::connect_as(&server, RUNTIME, public, capabilities).await;
    worker.hello_listing("inc_cred", Some(&["run_cred"]), Some(&["lease_cred"])).await;
    worker.until(Some("hello.ok")).await;
    worker.listen(SETTLE).await;
    worker.received.clear();
    let mut answers: Vec<Value> = Vec::new();

    // A credential the store does not hold, or a path outside the checkout, is refused before anyone is asked.
    let (status, missing) = tool(&server, "", json!({ "name": "NOT_STORED", "path": "secrets/token" })).await;
    assert_eq!(status, 400, "{missing}");
    assert!(missing["needsYou"].as_str().unwrap().contains("NOT_STORED"), "{missing}");
    // A name that says "token" is still a refusal of the request, not of the run's token.
    let (status, named) = tool(&server, "", json!({ "name": "MISSING_TOKEN", "path": "secrets/token" })).await;
    assert_eq!(status, 400, "{named}");
    for path in ["../outside", "/etc/passwd", ".git/config"] {
        let (status, refused) = tool(&server, "", json!({ "name": "CM_IDIN_MERCHANT_TOKEN", "path": path })).await;
        assert_eq!(status, 400, "{path}: {refused}");
        answers.push(refused);
    }
    let asked: i64 = sqlx::query_scalar("select count(*) from approvals").fetch_one(&db).await.unwrap();
    assert_eq!(asked, 0, "nothing was asked");

    // The request: an approval naming the credential, the file and the run, asked again only once.
    let request = json!({ "name": "CM_IDIN_MERCHANT_TOKEN", "path": "secrets/idin.token", "reason": "Encrypt it into secrets.enc.yaml" });
    let (status, first) = tool(&server, "", request.clone()).await;
    assert_eq!(status, 200, "{first}");
    let declined_id = first["result"]["approvalId"].as_str().unwrap().to_string();
    let (_, again) = tool(&server, "", request.clone()).await;
    assert_eq!(again["result"]["approvalId"], declined_id.as_str(), "a pending request is not asked twice");
    let event: Value = sqlx::query_scalar("select payload from events where type = 'approval.requested' and workstream_id = 'ws_cred'").fetch_one(&db).await.unwrap();
    assert_eq!(event["action"], "credential_file");
    assert_eq!(event["title"], "Write a credential into a file");
    let detail = event["detail"].as_str().unwrap();
    assert!(detail.contains("Credential: CM_IDIN_MERCHANT_TOKEN"), "{detail}");
    assert!(detail.contains("Into file: secrets/idin.token"), "{detail}");
    assert!(detail.contains("Asked by: Add the iDIN merchant · run_cred on Parity worker"), "the computer as it named itself: {detail}");
    assert_eq!(event["scope"]["approveLabel"], "Write it once");
    assert_eq!(event["scope"]["declineLabel"], "Don't write");
    assert_eq!(event["scope"]["alwaysAsk"], true);
    answers.extend([first, again]);

    // Unapproved: nothing is written and nothing reaches the worker.
    let (status, early) = tool(&server, &format!("/{declined_id}/write"), json!({})).await;
    assert_eq!(status, 400, "{early}");
    assert!(early["error"].as_str().unwrap().contains("not approved"), "{early}");
    // Cannot be remembered: each write asks again.
    let (_, remembered) = server
        .call("POST", "/api/commands", Some(&command("approval.resolve", json!({ "approvalId": declined_id, "decision": "approved", "remember": true }))))
        .await;
    assert_eq!(remembered["ok"], false, "{remembered}");

    // Declined: nothing is written, and the decline is audited.
    resolve(&server, &declined_id, "denied").await;
    let (_, status_answer) = tool(&server, &format!("/{declined_id}/status"), json!({})).await;
    assert_eq!(status_answer["result"]["decision"], "declined", "{status_answer}");
    let (status, refused) = tool(&server, &format!("/{declined_id}/write"), json!({})).await;
    assert_eq!(status, 400, "{refused}");
    worker.listen(SETTLE).await;
    assert!(worker.received.iter().all(|frame| frame["type"] != "credential.file.write"), "{:?}", worker.received);
    answers.extend([early, status_answer, refused]);

    // Approved: written once, sealed to this computer, and audited with who approved it.
    let (_, second) = tool(&server, "", request.clone()).await;
    let approval_id = second["result"]["approvalId"].as_str().unwrap().to_string();
    assert_ne!(approval_id, declined_id, "a declined request is not reused");
    resolve(&server, &approval_id, "approved").await;
    let (_, approved) = tool(&server, &format!("/{approval_id}/status"), json!({})).await;
    assert_eq!(approved["result"]["decision"], "approved", "{approved}");
    let writing = {
        let base = server.base.clone();
        let http = server.http.clone();
        let approval_id = approval_id.clone();
        tokio::spawn(async move {
            let response = http.post(format!("{base}/api/agent/tools/credential-file/{approval_id}/write")).bearer_auth(RUN_TOKEN).json(&json!({})).send().await.unwrap();
            (response.status().as_u16(), response.json::<Value>().await.unwrap())
        })
    };
    let frame = worker.until(Some("credential.file.write")).await;
    assert!(!frame.to_string().contains(VALUE), "the frame carries the value sealed, never in the clear: {frame}");
    assert_eq!((frame["runId"].as_str(), frame["path"].as_str(), frame["credential"].as_str()), (Some("run_cred"), Some("secrets/idin.token"), Some("CM_IDIN_MERCHANT_TOKEN")));
    let sealed: SealedBoxEnvelope = serde_json::from_value(frame["sealed"].clone()).unwrap();
    assert_eq!(open_sealed_value(&sealed, &secret).unwrap(), VALUE.as_bytes(), "only this computer's key opens it");
    let request_id = frame["requestId"].as_str().unwrap();
    worker.send(json!({ "type": "workspace.exec.result", "requestId": request_id, "ok": true, "detail": "Wrote CM_IDIN_MERCHANT_TOKEN (28 bytes) into secrets/idin.token." })).await;
    let (status, written) = writing.await.unwrap();
    assert_eq!(status, 200, "{written}");
    assert_eq!(written["result"]["written"], true);
    assert_eq!(written["result"]["path"], "secrets/idin.token");

    // Once: the approval is spent.
    let (status, twice) = tool(&server, &format!("/{approval_id}/write"), json!({})).await;
    assert_eq!(status, 400, "{twice}");
    assert!(twice["error"].as_str().unwrap().contains("already used"), "{twice}");
    worker.listen(SETTLE).await;
    assert_eq!(worker.received.iter().filter(|frame| frame["type"] == "credential.file.write").count(), 1, "sent once");
    answers.extend([second, approved, written, twice]);

    // The access/audit view lists the transfer and the decline.
    let (status, settings) = server.call("GET", "/api/vault/settings", None).await;
    assert_eq!(status, 200, "{settings}");
    let audit = settings["audit"].as_array().unwrap();
    let entry = |action: &str| audit.iter().find(|entry| entry["action"] == action).cloned().unwrap_or_else(|| panic!("no {action} in {audit:?}"));
    let write = entry("credential.file.write");
    assert_eq!(write["subjectKind"], "credential");
    assert_eq!(write["subjectLabel"], "CM_IDIN_MERCHANT_TOKEN → secrets/idin.token");
    assert_eq!(write["detail"]["runId"], "run_cred");
    assert_eq!(write["detail"]["approvedBy"], write["actorId"]);
    assert_eq!(entry("credential.file.decline")["detail"]["approvalId"], declined_id.as_str());
    let note: i64 = sqlx::query_scalar("select count(*) from events where type = 'run.progress' and payload->>'message' like 'Wrote credential CM_IDIN_MERCHANT_TOKEN into secrets/idin.token%'")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(note, 1, "the run's activity says what was written, by name");

    // No leak: no answer, event, approval or audit entry holds the value.
    for answer in &answers {
        assert!(!answer.to_string().contains(VALUE), "an answer leaked the value: {answer}");
    }
    assert!(!settings.to_string().contains(VALUE), "the settings view leaked the value");
    let stored = stored_text(&db).await;
    assert!(stored.contains("credential.file.write") && stored.contains("approval.requested"), "the check reads real rows: {stored}");
    assert!(!stored.contains(VALUE), "a stored row leaked the value: {stored}");

    drop(worker);
    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_write_to_an_older_worker_writes_nothing_and_is_audited_as_failed() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let secret = create_vault_key().unwrap();
    let public: &'static str = Box::leak(sealed_box_public_key_for(&secret).unwrap().into_boxed_str());
    let fingerprint = runtime_fingerprint(public).unwrap();
    for statement in [
        "insert into projects (id, name, slug) values ('proj_cred', 'Payments', 'payments')".to_string(),
        format!("insert into app_settings (key, value) values ('config:SHARED_TOKEN', '{{\"value\":\"{VALUE}\"}}'::jsonb)"),
        "insert into workstreams (id, project_id, title, branch) values ('ws_cred', 'proj_cred', 'Rotate', 'rotate')".to_string(),
        "insert into tasks (id, workstream_id, title) values ('task_cred', 'ws_cred', 'Task')".to_string(),
        "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_cred', 'task_cred', 'ws_cred', 'scripted', 'running')".to_string(),
        format!("insert into runtimes (id, name, token, status, public_key, fingerprint, approval_state, capabilities) values ('{RUNTIME}', 'Old Mac', 'tok', 'offline', '{public}', '{fingerprint}', 'approved', '{{}}'::jsonb)"),
        format!("insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values ('lease_cred', 'run_cred', '{RUNTIME}', 1, now() + interval '1 hour', 'active', '{RUN_TOKEN}')"),
    ] {
        sqlx::query(&statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    // No `credentialFiles`: a worker from before this request existed.
    let mut worker = Worker::connect_as(&server, RUNTIME, public, json!({ "protocol": 2, "adapters": ["scripted"], "workspaces": ["git"] })).await;
    worker.hello_listing("inc_old", Some(&["run_cred"]), Some(&["lease_cred"])).await;
    worker.until(Some("hello.ok")).await;

    // The shared account value is a credential the project's work can ask for.
    let (status, asked) = tool(&server, "", json!({ "name": "SHARED_TOKEN", "path": "token.txt" })).await;
    assert_eq!(status, 200, "{asked}");
    let approval_id = asked["result"]["approvalId"].as_str().unwrap().to_string();
    resolve(&server, &approval_id, "approved").await;
    let (status, refused) = tool(&server, &format!("/{approval_id}/write"), json!({})).await;
    assert_eq!(status, 400, "{refused}");
    assert!(refused["error"].as_str().unwrap().contains("too old"), "{refused}");
    assert!(!refused.to_string().contains(VALUE));
    worker.listen(SETTLE).await;
    assert!(worker.received.iter().all(|frame| frame["type"] != "credential.file.write"), "{:?}", worker.received);
    let failed: Value = sqlx::query_scalar("select detail from settings_audit where action = 'credential.file.fail'").fetch_one(&db).await.unwrap();
    assert!(failed["error"].as_str().unwrap().contains("too old"), "{failed}");
    let (_, spent) = tool(&server, &format!("/{approval_id}/write"), json!({})).await;
    assert!(spent["error"].as_str().unwrap().contains("already used"), "a failed write still spent its approval: {spent}");
    assert!(!stored_text(&db).await.contains(VALUE));

    drop(worker);
    drop(server);
    db.close().await;
    database.close().await;
}
