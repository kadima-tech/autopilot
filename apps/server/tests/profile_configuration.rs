//! Per-profile harness configuration and credential isolation: two profiles
//! on one runner keep their own harness accounts, credentials, subscription
//! accounts, harness and model defaults, fallback order and account-scope
//! values; neither can read, change or run on the other's; and what leaves
//! the control plane for debugging carries no secret. Against the real
//! server and embedded database.
mod support;

use autopilot_contracts::profiles::DEFAULT_PROFILE_ID;
use serde_json::{json, Value};

const PROFILE: &str = "x-autopilot-profile";
const B: &str = "profile_bravo";
const B_PROJECT: &str = "proj_bbbbbbbbbb";
const B_WORKSTREAM: &str = "ws_bbbbbbbbbb";
const B_TASK: &str = "task_bbbbbbbbbb";
const B_RUN: &str = "run_bbbbbbbbbb";
const B_TOOL_TOKEN: &str = "bravo-run-tool-token-0123456789";
const B_KEY: &str = "sk-ant-api03-BRAVOBRAVOBRAVOBRAVOBRAVO";

async fn seed(pool: &sqlx::PgPool) {
    sqlx::raw_sql(&format!(
        "insert into profiles (id, name) values ('{B}', 'Bravo');
         insert into projects (id, name, slug, owner_profile_id) values ('{B_PROJECT}', 'Bravo project', 'bravo', '{B}');
         insert into workstreams (id, project_id, title, branch) values ('{B_WORKSTREAM}', '{B_PROJECT}', 'Bravo work', 'agent/bravo');
         insert into tasks (id, workstream_id, title) values ('{B_TASK}', '{B_WORKSTREAM}', 'Bravo task');
         insert into runs (id, task_id, workstream_id, adapter, status) values ('{B_RUN}', '{B_TASK}', '{B_WORKSTREAM}', 'claude', 'running');
         insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token, git)
           values ('lease_bbbbbbbbbb', '{B_RUN}', 'rt_local', 1, now() + interval '1 hour', 'active', '{B_TOOL_TOKEN}',
                   '{{\"credential\": {{\"envVar\": \"ANTHROPIC_API_KEY\", \"ciphertext\": {{\"nonce\": \"n\", \"data\": \"d\"}}}}, \"note\": \"used {B_KEY}\"}}'::jsonb);"
    ))
    .execute(pool)
    .await
    .unwrap();
    let wrap = json!({ "v": 1, "alg": autopilot_contracts::harness_credentials::RECOVERY_AEAD_ALGORITHM, "salt": "salt_x", "nonce": "nonce_x", "ciphertext": "wrapped_x" });
    sqlx::query("insert into credential_vaults (id, recovery_wrap) values ('vault_install', $1) on conflict (id) do nothing").bind(wrap).execute(pool).await.unwrap();
}

fn as_profile(profile: &str) -> Vec<(&'static str, &str)> {
    if profile == DEFAULT_PROFILE_ID {
        Vec::new()
    } else {
        vec![(PROFILE, profile)]
    }
}

async fn command(server: &support::Server, profile: &str, kind: &str, payload: Value) -> (u16, Value) {
    server.call_with("POST", "/api/commands", Some(&json!({ "type": kind, "payload": payload })), &as_profile(profile)).await
}

async fn get(server: &support::Server, profile: &str, path: &str) -> (u16, Value) {
    server.call_with("GET", path, None, &as_profile(profile)).await
}

/// The id of a harness account `profile` just created.
async fn create_account(server: &support::Server, profile: &str, name: &str) -> String {
    let (status, body) = command(server, profile, "harness.profile.create", json!({ "harnessId": "claude", "name": name })).await;
    assert_eq!(status, 200, "{profile} creates its {name} account: {body}");
    let id = body.pointer("/result/profile/id").or_else(|| body.pointer("/profile/id")).and_then(Value::as_str);
    id.unwrap_or_else(|| panic!("an account id in {body}")).to_owned()
}

fn account_ids(body: &Value) -> Vec<String> {
    body["accounts"].as_array().into_iter().flatten().filter_map(|account| account["profileId"].as_str().map(str::to_owned)).collect()
}

#[tokio::test]
async fn each_profile_keeps_its_own_harness_configuration_and_credentials() {
    let Some(db) = support::Database::open().await else { return };
    let server = support::start(&db.data_dir(), &db.url).await;
    let pool = db.pool().await;
    seed(&pool).await;

    // Harness accounts: the same name in two profiles, each its own row.
    let alpha = create_account(&server, DEFAULT_PROFILE_ID, "Work").await;
    let bravo = create_account(&server, B, "Work").await;
    assert_ne!(alpha, bravo);
    let (_, again) = command(&server, B, "harness.profile.create", json!({ "harnessId": "claude", "name": "Work" })).await;
    assert!(again.to_string().contains("already exists"), "a name is unique within its profile: {again}");
    let owner: String = sqlx::query_scalar("select owner_profile_id from harness_profiles where id = $1").bind(&bravo).fetch_one(&pool).await.unwrap();
    assert_eq!(owner, B);

    // Each lists only its own accounts.
    let (_, listed) = get(&server, DEFAULT_PROFILE_ID, "/api/accounts").await;
    assert_eq!(account_ids(&listed), std::slice::from_ref(&alpha), "{listed}");
    let (_, listed) = get(&server, B, "/api/accounts").await;
    assert_eq!(account_ids(&listed), std::slice::from_ref(&bravo), "{listed}");
    let (_, harnesses) = get(&server, B, "/api/harnesses").await;
    assert!(!harnesses.to_string().contains(&alpha), "the harness view lists no other profile's account: {harnesses}");

    // Neither can change or remove the other's account; the refusal reads as a missing one.
    let (status, _) = command(&server, B, "harness.profile.update", json!({ "profileId": alpha, "settings": { "model": "opus" } })).await;
    assert_eq!(status, 404);
    let (status, _) = command(&server, B, "harness.profile.delete", json!({ "profileId": alpha })).await;
    assert_eq!(status, 404);
    let kept: i64 = sqlx::query_scalar("select count(*) from harness_profiles where id = $1").bind(&alpha).fetch_one(&pool).await.unwrap();
    assert_eq!(kept, 1, "a refused delete removes nothing");

    // A credential belongs to its account's profile, and is listed only there.
    sqlx::query(
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext)
         values ('cred_bbbbbbbbbb', $1, 'claude', 'claude_code_oauth_token', 'vault_install', $2::jsonb)",
    )
    .bind(&bravo)
    .bind(json!({ "v": 1, "alg": autopilot_contracts::harness_credentials::CREDENTIAL_AEAD_ALGORITHM, "nonce": "nonce_bravo", "ciphertext": "sealed_bravo" }))
    .execute(&pool)
    .await
    .unwrap();
    let owner: String = sqlx::query_scalar("select owner_profile_id from harness_credentials where id = 'cred_bbbbbbbbbb'").fetch_one(&pool).await.unwrap();
    assert_eq!(owner, B, "a credential takes its account's profile");
    let (_, vault) = get(&server, DEFAULT_PROFILE_ID, "/api/vault/settings").await;
    assert!(!vault.to_string().contains("cred_bbbbbbbbbb"), "{vault}");
    let (_, vault) = get(&server, B, "/api/vault/settings").await;
    assert!(vault.to_string().contains("cred_bbbbbbbbbb"), "{vault}");
    // Revoking (deleting) one profile's account leaves the other's credential alone.
    let (status, _) = command(&server, DEFAULT_PROFILE_ID, "harness.profile.delete", json!({ "profileId": alpha })).await;
    assert_eq!(status, 200);
    let left: i64 = sqlx::query_scalar("select count(*) from harness_credentials where id = 'cred_bbbbbbbbbb'").fetch_one(&pool).await.unwrap();
    assert_eq!(left, 1);

    // Harness and model defaults and the fallback order are each profile's own.
    let (status, body) = server
        .call_with("PUT", "/api/settings", Some(&json!({ "harnessDefaults": { "defaultHarness": "codex" }, "harnessFallbackOrder": ["codex", "claude"] })), &[])
        .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) =
        server.call_with("PUT", "/api/settings", Some(&json!({ "harnessDefaults": { "defaultHarness": "claude", "harnessModels": { "claude": "sonnet" } } })), &as_profile(B)).await;
    assert_eq!(status, 200, "{body}");
    let (_, alpha_settings) = get(&server, DEFAULT_PROFILE_ID, "/api/settings").await;
    let (_, bravo_settings) = get(&server, B, "/api/settings").await;
    assert_eq!(alpha_settings.pointer("/harnessDefaults/defaultHarness"), Some(&json!("codex")), "{alpha_settings}");
    assert_eq!(alpha_settings["harnessFallbackOrder"], json!(["codex", "claude"]));
    assert_eq!(bravo_settings.pointer("/harnessDefaults/defaultHarness"), Some(&json!("claude")), "{bravo_settings}");
    assert_eq!(bravo_settings.pointer("/harnessDefaults/harnessModels/claude"), Some(&json!("sonnet")));
    assert!(alpha_settings.pointer("/harnessDefaults/harnessModels").is_none_or(|models| models.get("claude").is_none()), "{alpha_settings}");
    assert!(bravo_settings.get("harnessFallbackOrder").is_none_or(Value::is_null), "B never set one: {bravo_settings}");
    let shared: i64 = sqlx::query_scalar("select count(*) from app_settings where key in ('harnessDefaults', 'harnessFallbackOrder')").fetch_one(&pool).await.unwrap();
    assert_eq!(shared, 0, "no harness configuration is install-wide");
    // A project's effective configuration resolves against its own profile's defaults.
    let (_, project) = get(&server, B, &format!("/api/projects/{B_PROJECT}")).await;
    assert!(!project.to_string().contains("\"codex\""), "B's project never inherits the default profile's harness: {project}");

    // What leaves for debugging carries no secret: the lease's tool token,
    // its credential's ciphertext and a key quoted in its payload.
    let (status, leases) = get(&server, B, "/api/debug/leases").await;
    assert_eq!(status, 200);
    let text = leases.to_string();
    assert!(text.contains("lease_bbbbbbbbbb"), "{text}");
    assert!(!text.contains(B_TOOL_TOKEN) && !text.contains(B_KEY) && !text.contains("\"nonce\""), "{text}");
    assert!(text.contains("[redacted]"));
    let (_, leases) = get(&server, DEFAULT_PROFILE_ID, "/api/debug/leases").await;
    assert!(!leases.to_string().contains("lease_bbbbbbbbbb"), "another profile's lease is not listed");
}
