//! A project MCP server granted to the PM reaches its turn once the user has
//! signed in: the lease lists it with the stored token, and follows the grant
//! and the sign-in as they change.

mod support;

use autopilot_contracts::harness_credentials::{open_sealed_value, sealed_box_public_key};
use autopilot_contracts::project_mcps::project_mcp_oauth_key;
use autopilot_server::domain::configuration::store_project_value;
use autopilot_server::domain::mcp_oauth::forget_mcp_oauth;
use autopilot_server::domain::project_mcps::lease_project_mcp;
use serde_json::{json, Value};
use support::Database;

fn names(lease: &Option<Value>) -> Vec<String> {
    let servers = lease.as_ref().and_then(|lease| lease["servers"].as_array()).cloned().unwrap_or_default();
    servers.iter().filter_map(|server| server["name"].as_str().map(str::to_string)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_in_server_granted_to_the_pm_is_leased_to_its_turn() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    // No server starts here to lay down the schema, so the test does.
    autopilot_server::db::apply_schema(&db).await.unwrap();
    sqlx::query("insert into projects (id, name, slug) values ('proj_pm', 'P', 'proj-pm')").execute(&db).await.unwrap();
    sqlx::query(
        "insert into project_mcp_servers (id, project_id, name, transport, url, auth, access, oauth_connected)
         values ('pmcp_posthog', 'proj_pm', 'PostHog', 'http', 'https://mcp.example/mcp', 'oauth', '[\"pm\"]'::jsonb, false)",
    )
    .execute(&db)
    .await
    .unwrap();
    let secret = [7u8; 32];
    let key = sealed_box_public_key(&secret);
    let pm = ["pm", "claude"];

    // Granted but not signed in: nothing to attach yet.
    assert!(names(&lease_project_mcp(&db, Some("proj_pm"), &pm, Some(&key)).await.unwrap()).is_empty());

    // The user signs in: the next lease carries the server and its token.
    let record = json!({ "client": { "clientId": "c" }, "accessToken": "tok-1", "expiresAt": chrono::Utc::now().timestamp_millis() + 3_600_000 });
    let mut conn = db.acquire().await.unwrap();
    store_project_value(&mut conn, "proj_pm", &project_mcp_oauth_key("pmcp_posthog"), &record.to_string(), "oauth").await.unwrap();
    sqlx::query("update project_mcp_servers set oauth_connected = true where id = 'pmcp_posthog'").execute(&db).await.unwrap();
    let lease = lease_project_mcp(&db, Some("proj_pm"), &pm, Some(&key)).await.unwrap();
    assert_eq!(names(&lease), ["PostHog"]);
    let sealed = serde_json::from_value(lease.unwrap()["secrets"].clone()).unwrap();
    let secrets: Value = serde_json::from_slice(&open_sealed_value(&sealed, &base64_secret(&secret)).unwrap()).unwrap();
    assert_eq!(secrets["AUTOPILOT_MCP_1_OAUTH_TOKEN"], "tok-1");

    // A grant to another agent only leaves the PM without it.
    sqlx::query("update project_mcp_servers set access = '[\"claude\"]'::jsonb").execute(&db).await.unwrap();
    assert!(names(&lease_project_mcp(&db, Some("proj_pm"), &["pm"], Some(&key)).await.unwrap()).is_empty());
    sqlx::query("update project_mcp_servers set access = '[\"pm\"]'::jsonb").execute(&db).await.unwrap();
    assert_eq!(names(&lease_project_mcp(&db, Some("proj_pm"), &pm, Some(&key)).await.unwrap()), ["PostHog"]);

    // Signing out removes it again.
    forget_mcp_oauth(&mut conn, "proj_pm", "pmcp_posthog").await.unwrap();
    assert!(names(&lease_project_mcp(&db, Some("proj_pm"), &pm, Some(&key)).await.unwrap()).is_empty());
}

fn base64_secret(secret: &[u8; 32]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret)
}
