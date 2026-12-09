//! The last single routes moved off the TypeScript API answer as recorded
//! (`tests/support/parity.rs`; `docs/server.md` says how a group is
//! recorded): the update poll, `app.update` and the running build, against a
//! throwaway checkout and its remote; minting a subscription token with the
//! vendor's endpoint stubbed here, through every refusal, the cache, a
//! refresh, a crash left in flight and a refresh lease another process holds;
//! and tool approvals with the rows and events each leaves.

mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use autopilot_contracts::harness_credentials::{
    decrypt_harness_credential, encrypt_harness_credential, sealed_box_public_key_for, seal_vault_key_for_recipient, CredentialCiphertext,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use support::parity::{command, rows_json, Check};
use support::{start_in, Database, Server};

/// The broker secret `support::start_in` gives the server, and a vault key sealed to it.
const BROKER_SECRET: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
const VAULT_KEY: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA";

#[tokio::test(flavor = "multi_thread")]
async fn the_last_routes_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let home = tempfile::tempdir().unwrap();
    let checkout = updatable_checkout(home.path());
    let vendor = Vendor::start().await;
    let home_text = home.path().to_string_lossy().to_string();
    let server = start_in(&checkout, &database.data_dir(), &database.url, &[("HOME", &home_text)]).await;
    let db = database.pool().await;

    let mut failures = Vec::new();
    failures.extend(app_update(&server, &db, &checkout, &database.data_dir()).await);
    failures.extend(broker_mint(&server, &db, &vendor).await);
    failures.extend(tool_approvals(&server, &db).await);

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

async fn run(db: &sqlx::PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn left(check: &mut Check<'_>, db: &sqlx::PgPool, label: &str, queries: &[(&str, &str)]) {
    let mut rows = serde_json::Map::new();
    for (name, sql) in queries {
        rows.insert(name.to_string(), rows_json(db, sql).await);
    }
    check.observe(label, None, (200, Value::Object(rows)));
}

/* ------------------------------------------------------------------ */
/* Updates                                                             */
/* ------------------------------------------------------------------ */

/// git with a fixed identity and clock, so every commit has the same id in every run.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Parity")
        .env("GIT_AUTHOR_EMAIL", "parity@localhost")
        .env("GIT_COMMITTER_NAME", "Parity")
        .env("GIT_COMMITTER_EMAIL", "parity@localhost")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00+00:00")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00+00:00")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("running git");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// A checkout one commit into `main`, whose `origin` has two more.
fn updatable_checkout(home: &Path) -> PathBuf {
    let remote = home.join("remote.git");
    let author = home.join("author");
    let checkout = home.join("checkout");
    git(home, &["init", "--quiet", "--bare", "--initial-branch=main", remote.to_str().unwrap()]);
    git(home, &["init", "--quiet", "--initial-branch=main", author.to_str().unwrap()]);
    for (file, subject) in [("README.md", "Start"), ("one.txt", "Add the first feature"), ("two.txt", "Add the second feature")] {
        std::fs::write(author.join(file), subject).unwrap();
        git(&author, &["add", file]);
        git(&author, &["commit", "--quiet", "-m", subject]);
    }
    git(&author, &["push", "--quiet", remote.to_str().unwrap(), "main"]);
    git(home, &["clone", "--quiet", remote.to_str().unwrap(), checkout.to_str().unwrap()]);
    git(&checkout, &["reset", "--quiet", "--hard", "HEAD~2"]);
    checkout
}

async fn app_update(server: &Server, db: &sqlx::PgPool, checkout: &Path, data_dir: &Path) -> Vec<String> {
    let mut check = Check::new(server, "app-update");
    let settings = |on: bool| async move { server.call("PUT", "/api/settings", Some(&json!({ "autoUpdate": on }))).await };
    let restart = data_dir.join("restart.request");
    let request = |check: &mut Check<'_>, label: &str| {
        let text = std::fs::read_to_string(&restart).unwrap_or_default();
        let _ = std::fs::remove_file(&restart);
        let mut written: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if written.get("requestedAt").is_some() {
            written["requestedAt"] = json!("<written>");
        }
        check.observe(label, None, (200, json!({ "request": written, "head": git(checkout, &["rev-parse", "HEAD"]) })));
    };

    check.same("GET", "/api/version", None).await;
    settings(false).await;
    check.same("GET", "/api/updates", None).await;
    run(db, &[
        "insert into projects (id, name, slug) values ('proj_update', 'Update', 'update')",
        "insert into planning_conversations (id, project_id, title) values ('pconv_update', 'proj_update', 'Busy')",
        "insert into chat_turns (id, surface, chat_id, conversation_id, status, adapter) values ('turn_busy', 'planning', 'pconv_update', 'pconv_update', 'running', 'scripted')",
    ])
    .await;
    check.same("POST", "/api/commands", Some(command("app.update", json!({})))).await;
    settings(true).await;
    check.same("GET", "/api/updates", None).await;
    request(&mut check, "nothing applied while a run is active");
    run(db, &["delete from chat_turns where id = 'turn_busy'"]).await;
    check.same("GET", "/api/updates", None).await;
    request(&mut check, "the automatic update");
    check.same("GET", "/api/version", None).await;
    check.same("GET", "/api/updates", None).await;
    check.same("POST", "/api/commands", Some(command("app.update", json!({})))).await;
    request(&mut check, "an update with nothing new");
    git(checkout, &["remote", "set-url", "origin", "/nonexistent/autopilot-remote.git"]);
    check.same("GET", "/api/updates", None).await;
    check.same("POST", "/api/commands", Some(command("app.update", json!({})))).await;
    settings(false).await;
    check.finish()
}

/* ------------------------------------------------------------------ */
/* The broker's mint                                                   */
/* ------------------------------------------------------------------ */

/// The vendor's token endpoint: each path answers one way, and every request it gets is kept.
struct Vendor {
    base: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl Vendor {
    async fn start() -> Vendor {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let kept = requests.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let kept = kept.clone();
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head, body) = loop {
                        let read = socket.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                        let text = String::from_utf8_lossy(&buffer).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head
                                .lines()
                                .find_map(|line| line.to_lowercase().strip_prefix("content-length:").map(|value| value.trim().parse::<usize>().unwrap_or(0)))
                                .unwrap_or(0);
                            if body.len() >= length {
                                break (head.to_string(), body.to_string());
                            }
                        }
                    };
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let form: serde_json::Map<String, Value> = url::form_urlencoded::parse(body.as_bytes()).map(|(k, v)| (k.into_owned(), json!(v))).collect();
                    let content_type = head.lines().find_map(|line| line.to_lowercase().strip_prefix("content-type:").map(|value| value.trim().to_string()));
                    kept.lock().unwrap().push(json!({ "path": path, "contentType": content_type, "form": form }));
                    let (status, answer) = match path.as_str() {
                        "/ok" => ("200 OK", json!({ "access_token": "at-fresh", "refresh_token": "rt-rotated", "expires_in": 3600, "id_token": id_token("pro") }).to_string()),
                        "/keep" => ("200 OK", json!({ "access_token": "at-kept", "expires_in": "7200.9" }).to_string()),
                        "/reused" => ("400 Bad Request", json!({ "error": { "code": "refresh_token_reused", "message": "already used" } }).to_string()),
                        "/busy" => ("503 Service Unavailable", "upstream busy".to_string()),
                        "/empty" => ("200 OK", json!({ "token_type": "bearer" }).to_string()),
                        _ => ("404 Not Found", String::new()),
                    };
                    let response = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len());
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Vendor { base, requests }
    }

    fn take(&self) -> Value {
        Value::Array(std::mem::take(&mut *self.requests.lock().unwrap()))
    }
}

/// A Codex id token naming the plan where the harness's definition looks for it.
fn id_token(plan: &str) -> String {
    use base64::Engine;
    let encode = |value: Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string());
    let claims = json!({ "https://api.openai.com/auth": { "chatgpt_plan_type": plan, "chatgpt_account_id": "acct-parity" } });
    format!("{}.{}.signature", encode(json!({ "alg": "none" })), encode(claims))
}

fn sealed_refresh(token: &str) -> Value {
    serde_json::to_value(encrypt_harness_credential(VAULT_KEY, token, None).unwrap()).unwrap()
}

/// The refresh tokens the broker holds now, opened with the vault key.
async fn held_tokens(db: &sqlx::PgPool) -> Value {
    let rows: Vec<(String, Option<Value>, Option<Value>)> =
        sqlx::query_as("select id, ciphertext, access_ciphertext from broker_accounts order by id").fetch_all(db).await.unwrap();
    let open = |value: Option<Value>| {
        value.and_then(|value| serde_json::from_value::<CredentialCiphertext>(value).ok()).map(|sealed| decrypt_harness_credential(VAULT_KEY, &sealed).unwrap())
    };
    Value::Array(rows.into_iter().map(|(id, refresh, access)| json!({ "id": id, "refresh": open(refresh), "access": open(access) })).collect())
}

async fn mint(check: &mut Check<'_>, bearer: Option<&str>, body: Value) -> Value {
    let mut request = check.server.http.post(format!("{}/api/broker/mint", check.server.base)).json(&body);
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let answer: Value = response.json().await.unwrap_or(Value::Null);
    let label = format!("POST /api/broker/mint as {}", bearer.unwrap_or("nobody"));
    check.observe(&label, Some(body), (status, answer.clone()));
    answer
}

const ACCOUNTS: (&str, &str) = (
    "accounts",
    "select id, status, status_reason, plan_type, generation, access_expires_at is not null as cached,
            last_refresh_at is not null as refreshed, last_mint_at is not null as minted
       from broker_accounts order by id",
);
const ATTEMPTS: (&str, &str) = (
    "attempts",
    "select account_id, generation_before, generation_after, outcome, error_code, error_detail, retry_safe, committed_at is not null as committed
       from broker_refresh_attempts order by account_id, started_at",
);
const REFRESH_LEASES: (&str, &str) = ("refresh leases", "select account_id, owner_id, generation from broker_refresh_leases order by account_id");
const AUDIT: (&str, &str) = (
    "audit",
    "select action, subject_kind, subject_id, subject_label, actor_id, detail from settings_audit where action like 'broker.%' order by created_at, subject_id",
);

async fn broker_mint(server: &Server, db: &sqlx::PgPool, vendor: &Vendor) -> Vec<String> {
    let mut check = Check::new(server, "broker-mint");
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    run(db, &[
        "insert into projects (id, name, slug) values ('proj_broker', 'Broker', 'broker')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_broker', 'proj_broker', 'Broker', 'broker')",
        "insert into tasks (id, workstream_id, title) values ('task_broker', 'ws_broker', 'Task')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_broker', 'task_broker', 'ws_broker', 'codex', 'running'),
           ('run_broker_done', 'task_broker', 'ws_broker', 'codex', 'completed')",
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values
           ('rt_broker', 'Builder', 'tok', 'online', 'rtfp-broker', 'approved', '{}'::jsonb),
           ('rt_pending', 'Stranger', 'tok', 'online', 'rtfp-pending', 'pending', '{}'::jsonb)",
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{}'::jsonb) on conflict do nothing",
        "insert into planning_conversations (id, project_id, title) values ('pconv_broker', 'proj_broker', 'Plan')",
    ])
    .await;
    let accounts: [(&str, &str, &str, Option<&str>); 11] = [
        ("brk_ok", "/ok", "active", None),
        ("brk_keep", "/keep", "active", None),
        ("brk_reused", "/reused", "active", None),
        ("brk_busy", "/busy", "active", None),
        ("brk_empty", "/empty", "active", None),
        ("brk_down", "", "active", None),
        ("brk_crash", "/ok", "active", None),
        ("brk_held", "/ok", "active", None),
        ("brk_revoked", "/ok", "revoked", Some("revoked")),
        ("brk_reconnect", "/ok", "needs_reconnect", Some("refresh_token_reused")),
        ("brk_gen", "/ok", "active", None),
    ];
    for (id, path, status, reason) in accounts {
        let endpoint = if path.is_empty() { format!("http://127.0.0.1:{closed}/token") } else { format!("{}{path}", vendor.base) };
        let ciphertext = (status != "revoked").then(|| sealed_refresh(&format!("rt-{id}")));
        sqlx::query(
            "insert into broker_accounts (id, harness_id, display_name, account_id, plan_type, status, status_reason, vault_id, ciphertext,
                    token_endpoint, client_id, oauth_scope, generation)
             values ($1, 'codex', $2, $3, $4, $5, $6, 'vault_install', $7, $8, 'app_parity', $9, $10)",
        )
        .bind(id)
        .bind(format!("Account {id}"))
        .bind(format!("user-{id}"))
        .bind((id == "brk_keep").then_some("plus"))
        .bind(status)
        .bind(reason)
        .bind(ciphertext)
        .bind(endpoint)
        .bind((id != "brk_keep").then_some("openid offline_access"))
        .bind(if id == "brk_gen" { 3 } else { 1 })
        .execute(db)
        .await
        .unwrap();
    }
    run(db, &[
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, broker_token, broker_account_id, broker_generation) values
           ('lease_ok', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-ok', 'brk_ok', 1),
           ('lease_reused', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-reused', 'brk_reused', 1),
           ('lease_busy', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-busy', 'brk_busy', 1),
           ('lease_empty', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-empty', 'brk_empty', 1),
           ('lease_down', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-down', 'brk_down', 1),
           ('lease_crash', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-crash', 'brk_crash', 1),
           ('lease_held', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-held', 'brk_held', 1),
           ('lease_revoked', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-revoked', 'brk_revoked', 1),
           ('lease_reconnect', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-reconnect', 'brk_reconnect', 1),
           ('lease_gen', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-gen', 'brk_gen', 1),
           ('lease_missing', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-missing', 'brk_nobody', 1),
           ('lease_expired', 'run_broker', 'rt_broker', 1, now() - interval '1 minute', 'active', 'cap-expired', 'brk_ok', 1),
           ('lease_pending', 'run_broker', 'rt_pending', 1, now() + interval '1 hour', 'active', 'cap-pending', 'brk_ok', 1),
           ('lease_done', 'run_broker_done', 'rt_broker', 1, now() + interval '1 hour', 'active', 'cap-done', 'brk_ok', 1),
           ('lease_released', 'run_broker', 'rt_broker', 1, now() + interval '1 hour', 'completed', 'cap-released', 'brk_ok', 1)",
        "insert into chat_turns (id, surface, chat_id, conversation_id, status, adapter, runtime_id, lease_id, token, expires_at, broker_token, broker_account_id, broker_generation)
           values ('turn_broker', 'planning', 'pconv_broker', 'pconv_broker', 'running', 'codex', 'rt_broker', 'lease_turn', 'tok-turn', now() + interval '1 hour', 'cap-turn', 'brk_keep', 1)",
        "insert into node_turns (id, project_id, agent, status, adapter, runtime_id, lease_id, lease_expires_at, title, broker_token, broker_account_id, broker_generation)
           values ('node_broker', 'proj_broker', 'review', 'running', 'codex', 'rt_broker', 'lease_node', now() + interval '1 hour', 'Review', 'cap-node', 'brk_keep', 1)",
        "insert into broker_refresh_attempts (id, account_id, owner_id, generation_before, outcome) values ('brtry_crashed', 'brk_crash', 'broker_owner_gone', 1, 'in_flight')",
        "insert into broker_refresh_leases (account_id, owner_id, generation, expires_at) values ('brk_held', 'broker_owner_elsewhere', 1, now() + interval '1 hour')",
    ])
    .await;

    // Who may mint: the capability, its lease, run and runtime.
    mint(&mut check, None, json!({})).await;
    mint(&mut check, Some("cap-unknown"), json!({})).await;
    mint(&mut check, None, json!({ "token": "x".repeat(201) })).await;
    for token in ["cap-expired", "cap-pending", "cap-done", "cap-released"] {
        mint(&mut check, Some(token), json!({})).await;
    }
    // The account behind the capability.
    for token in ["cap-missing", "cap-revoked", "cap-reconnect", "cap-gen"] {
        mint(&mut check, Some(token), json!({})).await;
    }
    // The vault key: missing, then sealed to another broker, then sealed to this one.
    mint(&mut check, None, json!({ "token": "  cap-ok  " })).await;
    let elsewhere = sealed_box_public_key_for("ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8").unwrap();
    let wrong = serde_json::to_value(seal_vault_key_for_recipient(VAULT_KEY, &elsewhere, None).unwrap()).unwrap();
    sqlx::query("insert into broker_vault_keys (id, envelope) values ('broker_install', $1)").bind(&wrong).execute(db).await.unwrap();
    mint(&mut check, Some("cap-ok"), json!({})).await;
    let public = sealed_box_public_key_for(BROKER_SECRET).unwrap();
    let sealed = serde_json::to_value(seal_vault_key_for_recipient(VAULT_KEY, &public, None).unwrap()).unwrap();
    sqlx::query("update broker_vault_keys set envelope = $1 where id = 'broker_install'").bind(&sealed).execute(db).await.unwrap();
    check.observe("no vendor call yet", None, (200, vendor.take()));

    // A refresh, the cache, a forced refresh with the rotated token, and the turns' capabilities.
    mint(&mut check, Some("cap-ok"), json!({})).await;
    mint(&mut check, None, json!({ "token": "cap-ok" })).await;
    mint(&mut check, Some("cap-ok"), json!({ "forceRefresh": true })).await;
    mint(&mut check, Some("cap-turn"), json!({})).await;
    mint(&mut check, Some("cap-node"), json!({ "forceRefresh": "yes" })).await;
    check.observe("the vendor calls", None, (200, vendor.take()));

    // Refusals that end the lineage, and a crash left in flight.
    for token in ["cap-reused", "cap-reused", "cap-busy", "cap-empty", "cap-down", "cap-crash"] {
        mint(&mut check, Some(token), json!({})).await;
    }
    // Another process holds the refresh lease and never finishes: wait, then give up rather than race it.
    mint(&mut check, Some("cap-held"), json!({})).await;
    check.observe("the failed vendor calls", None, (200, vendor.take()));
    check.observe("the tokens held", None, (200, held_tokens(db).await));
    left(&mut check, db, "broker rows", &[ACCOUNTS, ATTEMPTS, REFRESH_LEASES, AUDIT]).await;
    check.finish()
}

/* ------------------------------------------------------------------ */
/* Tool approvals                                                      */
/* ------------------------------------------------------------------ */

async fn approval(check: &mut Check<'_>, token: Option<&str>, body: Value) -> Value {
    call(check, "POST", "/api/agent/tools/approval", token, Some(body)).await
}

async fn approval_status(check: &mut Check<'_>, token: Option<&str>, id: &str) -> Value {
    call(check, "GET", &format!("/api/agent/tools/approval/{id}"), token, None).await
}

async fn call(check: &mut Check<'_>, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> Value {
    let mut request = check.server.http.request(method.parse().unwrap(), format!("{}{path}", check.server.base));
    if let Some(body) = &body {
        request = request.json(body);
    }
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let answer: Value = response.json().await.unwrap_or(Value::Null);
    let label = format!("{method} {} as {}", support::parity::masked_path(path), token.unwrap_or("nobody"));
    check.observe(&label, body, (status, answer.clone()));
    answer
}

fn bash(command: &str) -> Value {
    json!({ "tool": "Bash", "input": { "command": command, "description": "Check" } })
}

const APPROVALS: (&str, &str) = (
    "approvals",
    "select workstream_id, review_id, task_id, run_id, action, scope, status, note from approvals where action = 'tool' order by requested_at, id",
);
const APPROVAL_EVENTS: (&str, &str) = (
    "events",
    "select workstream_id, run_id, chat_surface, chat_id, turn_id, type, payload, actor_id from events
      where type = 'approval.requested' and payload->>'action' = 'tool' order by seq",
);

async fn tool_approvals(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "tool-approvals");
    run(db, &[
        "insert into projects (id, name, slug, configuration) values ('proj_approve', 'Approve', 'approve',
           '{\"playbook\": {\"test\": \"pnpm test --run\", \"build\": \"bazel build //...\", \"recorded\": {\"build\": {\"by\": \"agent\", \"runId\": \"run_x\", \"at\": \"2026-01-01T00:00:00.000Z\"}}}}'::jsonb)",
        "insert into tool_approval_rules (project_id, rule) values ('proj_approve', 'bash:make')",
        // The project's own repository: a write to it keeps the recorded rules; one to any other is refused (`unlinked_repositories.rs`).
        "insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_approve', 'proj_approve', 'app', '/tmp/app.git', 'git@github.com:acme/app.git')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_approve', 'proj_approve', 'Approve', 'approve')",
        "insert into tasks (id, workstream_id, title) values ('task_approve', 'ws_approve', 'Task')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_approve', 'task_approve', 'ws_approve', 'scripted', 'running'),
           ('run_approve_done', 'task_approve', 'ws_approve', 'scripted', 'completed')",
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values
           ('rt_approve', 'Builder', 'tok', 'online', 'rtfp-approve', 'approved', '{}'::jsonb)",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values
           ('lease_approve', 'run_approve', 'rt_approve', 1, now() + interval '1 hour', 'active', 'tok-approve'),
           ('lease_approve_done', 'run_approve_done', 'rt_approve', 1, now() + interval '1 hour', 'active', 'tok-approve-done')",
        "insert into planning_conversations (id, project_id, title) values ('pconv_approve', 'proj_approve', 'Plan')",
        r#"insert into design_reviews (id, project_id, intent, title, brief, mode, status, stage) values
           ('rev_approve', 'proj_approve', 'new_feature', 'Review', 'Brief', 'html-prototype', 'in_progress', 'directions')"#,
        "insert into chat_turns (id, surface, chat_id, conversation_id, review_id, status, adapter, token) values
           ('turn_plan', 'planning', 'pconv_approve', 'pconv_approve', null, 'running', 'scripted', 'tok-plan'),
           ('turn_design', 'design', 'rev_approve', null, 'rev_approve', 'running', 'scripted', 'tok-design'),
           ('turn_design_done', 'design', 'rev_approve', null, 'rev_approve', 'completed', 'scripted', 'tok-design-done')",
    ])
    .await;
    let live = Some("tok-approve");

    // Who may ask.
    approval(&mut check, None, bash("ls")).await;
    approval(&mut check, Some("tok-nobody"), bash("ls")).await;
    approval(&mut check, Some("tok-approve-done"), bash("ls")).await;
    approval(&mut check, Some("tok-design-done"), bash("ls")).await;
    approval(&mut check, live, json!({ "tool": "   ", "input": {} })).await;
    approval(&mut check, None, json!({ "token": " tok-approve ", "tool": 7 })).await;

    // The policy: defaults, the operator's playbook, remembered rules; an agent-recorded entry grants nothing.
    approval(&mut check, live, bash("git status && pnpm test --run 2>&1")).await;
    approval(&mut check, live, bash("make build")).await;
    approval(&mut check, live, bash("cargo build --release")).await;
    let terraform = approval(&mut check, live, bash("terraform plan -out plan")).await;
    approval(&mut check, live, bash("bazel build //app")).await;

    // Asking once per rule, and what each decision answers.
    let docker = approval(&mut check, live, bash("docker compose up -d")).await;
    approval(&mut check, live, bash("docker compose ps")).await;
    let docker_id = docker["result"]["approvalId"].as_str().unwrap_or_default().to_string();
    approval_status(&mut check, live, &docker_id).await;
    sqlx::query("update approvals set status = 'denied', note = '  not on this machine ' where id = $1").bind(&docker_id).execute(db).await.unwrap();
    approval_status(&mut check, live, &docker_id).await;
    approval(&mut check, live, bash("docker compose down")).await;
    let terraform_id = terraform["result"]["approvalId"].as_str().unwrap_or_default().to_string();
    sqlx::query("update approvals set status = 'approved', note = '' where id = $1").bind(&terraform_id).execute(db).await.unwrap();
    approval_status(&mut check, live, &terraform_id).await;
    approval(&mut check, live, bash("terraform plan")).await;
    sqlx::query("update approvals set status = 'approved', note = 'auto-approved' where id = $1").bind(&terraform_id).execute(db).await.unwrap();
    approval(&mut check, live, bash("terraform plan -destroy")).await;
    let unsafe_call = approval(&mut check, live, bash("echo $(whoami) > out.txt")).await;
    sqlx::query("update approvals set status = 'denied', note = null where id = $1")
        .bind(unsafe_call["result"]["approvalId"].as_str().unwrap_or_default())
        .execute(db)
        .await
        .unwrap();
    approval_status(&mut check, live, unsafe_call["result"]["approvalId"].as_str().unwrap_or_default()).await;
    approval(&mut check, live, json!({ "tool": "WebFetch", "input": { "url": "https://example.test/docs", "prompt": "read" } })).await;
    approval(&mut check, live, json!({ "tool": "Read", "input": ["not", "an", "object"] })).await;

    // GitHub: the platform's own operations are refused, the destructive ones always ask.
    approval(&mut check, live, bash("gh pr create --title Fix --body Done")).await;
    approval(&mut check, live, bash("gh repo delete acme/app --yes")).await;
    run(db, &["update projects set configuration = configuration || '{\"autoApproveTools\": true}'::jsonb where id = 'proj_approve'"]).await;
    approval(&mut check, live, bash("helm install app ./chart")).await;
    approval(&mut check, live, bash("git push --force origin main")).await;
    run(db, &["update projects set configuration = configuration - 'autoApproveTools' where id = 'proj_approve'"]).await;

    // A planning turn and a design turn ask in their own conversations.
    let planned = approval(&mut check, Some("tok-plan"), bash("kubectl get pods")).await;
    approval(&mut check, Some("tok-design"), bash("kubectl get pods")).await;
    approval_status(&mut check, Some("tok-plan"), planned["result"]["approvalId"].as_str().unwrap_or_default()).await;

    // Reading a decision: only the asking run's, with its token.
    approval_status(&mut check, live, "apv_missing").await;
    approval_status(&mut check, Some("tok-plan"), &docker_id).await;
    approval_status(&mut check, None, &docker_id).await;
    approval_status(&mut check, Some("tok-approve-done"), &docker_id).await;

    check.same("GET", "/api/agent/tools", None).await;
    left(&mut check, db, "approval rows", &[APPROVALS, APPROVAL_EVENTS]).await;
    check.finish()
}
