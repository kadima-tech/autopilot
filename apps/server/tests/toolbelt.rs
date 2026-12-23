mod support;

use autopilot_contracts::harness_credentials::{seal_vault_key_for_recipient, sealed_box_public_key_for};
use autopilot_contracts::project_vault::{encrypt_project_vault_file, ProjectVaultFileRef};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use support::worker::{admit, Worker, RUNTIME};
use support::{start, start_with, Database, Server};

async fn seed(db: &PgPool) {
    let statements = [
        "insert into projects (id, name, slug) values ('proj_tb', 'Toolbelt', 'toolbelt'), ('proj_other', 'Other', 'other')".to_string(),
        "insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_tb', 'proj_tb', 'app', '/tmp/app.git', 'git@github.com:acme/app.git')".into(),
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values
           ('ptask_tb', 'proj_tb', 'Mine', 'x', 'backlog', 0, 'feature'), ('ptask_other', 'proj_other', 'Theirs', 'y', 'backlog', 0, 'feature')"
            .into(),
        r#"update projects set configuration = '{"playbook":{"test":"cargo test"}}'::jsonb where id = 'proj_tb'"#.into(),
    ];
    for statement in statements {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn seed_run(db: &PgPool, project: &str, run: &str, runtime: &str, incarnation: &str, token: &str) {
    let statements = [
        format!("insert into workstreams (id, project_id, title, branch) values ('ws_{run}', '{project}', 'Toolbelt', 'tb-{run}')"),
        format!("insert into tasks (id, workstream_id, title) values ('task_{run}', 'ws_{run}', 'Task')"),
        format!("insert into runs (id, task_id, workstream_id, adapter, status) values ('{run}', 'task_{run}', 'ws_{run}', 'scripted', 'running')"),
        format!(
            "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token, runtime_incarnation)
             values ('lease_{run}', '{run}', '{runtime}', 1, now() + interval '1 hour', 'active', '{token}', '{incarnation}')"
        ),
    ];
    for statement in statements {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn rpc(server: &Server, token: &str, method: &str, params: Value) -> (u16, Value) {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let response = server.http.post(format!("{}/api/mcp", server.base)).bearer_auth(token).json(&body).send().await.unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

async fn tool(server: &Server, token: &str, name: &str, arguments: Value) -> Result<Value, String> {
    let (status, answer) = rpc(server, token, "tools/call", json!({ "name": name, "arguments": arguments })).await;
    assert_eq!(status, 200, "{name}: {answer}");
    let result = &answer["result"];
    if result["isError"] == true {
        return Err(result["structuredContent"]["error"].as_str().unwrap_or_default().to_string());
    }
    Ok(result["structuredContent"].clone())
}

async fn tool_names(server: &Server, token: &str) -> Vec<String> {
    let (_, answer) = rpc(server, token, "tools/list", json!({})).await;
    answer["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap().to_string()).collect()
}

fn project_ids(listed: &Value) -> Vec<&str> {
    listed["projects"].as_array().unwrap().iter().map(|project| project["id"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_token_reaches_its_own_project_and_run() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;
    sqlx::query("insert into runtimes (id, name, token, status) values ('rt_tb', 'Builder', 'tok', 'online')").execute(&db).await.unwrap();
    seed_run(&db, "proj_tb", "run_tb", "rt_tb", "inc_tb", "tok-tb-run").await;

    let names = tool_names(&server, "tok-tb-run").await;
    assert!(names.iter().any(|name| name == "delegate") && names.iter().any(|name| name == "open_pull_request"), "{names:?}");
    assert!(names.iter().any(|name| name == "create_project"), "{names:?}");

    assert_eq!(project_ids(&tool(&server, "tok-tb-run", "list_projects", json!({})).await.unwrap()), ["proj_tb"]);
    let tickets = tool(&server, "tok-tb-run", "list_tickets", json!({ "projectId": "proj_tb" })).await.unwrap();
    assert_eq!(tickets["tickets"][0]["id"], "ptask_tb");
    let refused = tool(&server, "tok-tb-run", "list_tickets", json!({ "projectId": "proj_other" })).await.unwrap_err();
    assert!(refused.contains("no access to that project"), "{refused}");

    assert_eq!(tool(&server, "tok-tb-run", "read_playbook", json!({})).await.unwrap()["playbook"]["test"], "cargo test");
    let status = tool(&server, "tok-tb-run", "workstream_status", json!({})).await.unwrap();
    assert!(status["lines"].is_array(), "{status}");
    let other = tool(&server, "tok-tb-run", "workstream_status", json!({ "runId": "run_someone_else" })).await.unwrap_err();
    assert!(other.contains("only on its own run"), "{other}");

    let made = tool(&server, "tok-tb-run", "create_project", json!({ "name": "Spun off" })).await.unwrap();
    assert_eq!(made["name"], "Spun off", "{made}");

    let delegated = tool(&server, "tok-tb-run", "delegate", json!({ "title": "Write the docs", "objective": "Document the ap command", "needs": "macos,xcode>=16" })).await.unwrap();
    let workstream = delegated["workstreamId"].as_str().unwrap();
    let project: String = sqlx::query_scalar("select project_id from workstreams where id = $1").bind(workstream).fetch_one(&db).await.unwrap();
    assert_eq!(project, "proj_tb");
    let needs: Value = sqlx::query_scalar("select needs from runs where id = $1").bind(delegated["runId"].as_str().unwrap()).fetch_one(&db).await.unwrap();
    let needs: Vec<_> = needs.as_array().unwrap().iter().map(|need| (need["need"].as_str().unwrap(), need["strength"].as_str().unwrap(), need["origin"].as_str().unwrap())).collect();
    assert_eq!(needs, [("os=macos", "must", "agent"), ("toolchain.xcode>=16", "must", "agent")]);
    let refused = tool(&server, "tok-tb-run", "delegate", json!({ "title": "Sign it", "needs": "a fast Mac" })).await.unwrap_err();
    assert!(refused.contains("is not a need"), "{refused}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_token_dies_with_its_worker_process_and_never_reaches_an_older_processs_lease() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    worker.hello("inc_a").await;
    let first = worker.until(Some("hello.ok")).await;
    assert_eq!(first["toolbelt"]["url"].as_str().unwrap().trim_end_matches('/'), server.base.trim_end_matches('/'));
    let old = first["toolbelt"]["token"].as_str().unwrap().to_string();
    assert!(old.starts_with("apdev_"), "{old}");
    seed_run(&db, "proj_tb", "run_inc_a", RUNTIME, "inc_a", "tok-inc-a").await;

    assert_eq!(project_ids(&tool(&server, &old, "list_projects", json!({})).await.unwrap()), ["proj_tb"]);
    let needs_run = tool(&server, &old, "workstream_status", json!({})).await.unwrap_err();
    assert!(needs_run.contains("runId"), "{needs_run}");
    assert!(tool(&server, &old, "workstream_status", json!({ "runId": "run_inc_a" })).await.unwrap()["lines"].is_array());

    worker.hello("inc_b").await;
    let second = worker.until(Some("hello.ok")).await;
    let new = second["toolbelt"]["token"].as_str().unwrap().to_string();
    assert_ne!(new, old);
    let (status, _) = rpc(&server, &old, "tools/list", json!({})).await;
    assert_eq!(status, 401, "the replaced process's token is revoked");

    seed_run(&db, "proj_other", "run_left_over", RUNTIME, "inc_a", "tok-left-over").await;
    let reached = tool(&server, &new, "list_projects", json!({})).await.unwrap();
    assert!(!project_ids(&reached).contains(&"proj_other"), "a lease the older process took is not the new one's: {reached}");
    let refused = tool(&server, &new, "workstream_status", json!({ "runId": "run_left_over" })).await.unwrap_err();
    assert!(refused.contains("does not hold that run"), "{refused}");
}

const BROKER_SECRET: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
const VAULT_KEY: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA";
const ENV_FILE: &[u8] = b"API_KEY=sk-test-123\n";

async fn seed_vault_file(db: &PgPool) {
    let reference = ProjectVaultFileRef { project_id: "proj_tb", repo_id: "repo_tb", path: ".env" };
    let ciphertext = serde_json::to_value(encrypt_project_vault_file(VAULT_KEY, ENV_FILE, reference).unwrap()).unwrap();
    let digest: String = Sha256::digest(ENV_FILE).iter().map(|byte| format!("{byte:02x}")).collect();
    sqlx::query("insert into credential_vaults (id, recovery_wrap) values ('vault_tb', '{}'::jsonb) on conflict do nothing").execute(db).await.unwrap();
    sqlx::query(
        "insert into project_vault_files (id, project_id, repo_id, rel_path, vault_id, ciphertext, size, sha256, mode)
         values ('pvf_tb', 'proj_tb', 'repo_tb', '.env', 'vault_tb', $1, $2, $3, 384)",
    )
    .bind(&ciphertext)
    .bind(ENV_FILE.len() as i32)
    .bind(&digest)
    .execute(db)
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_token_delegates_and_reads_vault_plaintext_through_the_brokers_key() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, &[("AUTOPILOT_BROKER_SECRET_KEY", BROKER_SECRET)]).await;
    let db = database.pool().await;
    seed(&db).await;
    seed_vault_file(&db).await;
    let (status, created) = server.call("POST", "/api/mcp/clients", Some(&json!({ "name": "Laptop", "projectId": "proj_tb" }))).await;
    assert_eq!(status, 201, "{created}");
    let token = created["token"].as_str().unwrap().to_string();

    let names = tool_names(&server, &token).await;
    for tool_name in ["delegate", "read_vault_file", "create_project", "read_playbook", "list_vault_files"] {
        assert!(names.iter().any(|name| name == tool_name), "{tool_name} is not listed for a user token: {names:?}");
    }
    assert_eq!(tool(&server, &token, "read_playbook", json!({ "projectId": "proj_tb" })).await.unwrap()["playbook"]["test"], "cargo test");
    assert!(tool(&server, &token, "read_playbook", json!({ "projectId": "proj_other" })).await.unwrap_err().contains("no access"));

    let delegated = tool(&server, &token, "delegate", json!({ "projectId": "proj_tb", "title": "Write the docs" })).await.unwrap();
    let project: String = sqlx::query_scalar("select project_id from workstreams where id = $1").bind(delegated["workstreamId"].as_str().unwrap()).fetch_one(&db).await.unwrap();
    assert_eq!(project, "proj_tb");

    let unsealed = tool(&server, &token, "read_vault_file", json!({ "projectId": "proj_tb", "path": ".env" })).await.unwrap_err();
    assert!(unsealed.contains("cannot open the vault"), "{unsealed}");
    let public = sealed_box_public_key_for(BROKER_SECRET).unwrap();
    let sealed = serde_json::to_value(seal_vault_key_for_recipient(VAULT_KEY, &public, None).unwrap()).unwrap();
    sqlx::query("insert into broker_vault_keys (id, envelope) values ('broker_install', $1)").bind(&sealed).execute(&db).await.unwrap();
    let file = tool(&server, &token, "read_vault_file", json!({ "projectId": "proj_tb", "path": ".env" })).await.unwrap();
    assert_eq!(STANDARD.decode(file["content"].as_str().unwrap()).unwrap(), ENV_FILE);
    assert!(file.get("ciphertext").is_none(), "{file}");
}
