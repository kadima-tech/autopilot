//! What a worker reports about its own machine, written into its
//! `runtimes.capabilities` without touching the rest of the report: an
//! OpenShell install's sandbox, a model refresh's catalogs, which account
//! credentials it could open, and the allowance it read for each account.
//! Port of `recordSandbox`, `recordModelCatalogs`,
//! `recordCredentialReadiness` and `recordProfileUsage` in
//! `apps/api/src/domain/worker-hub.ts`.

use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::domain::harness_instances::safe_usage;
use crate::domain::model_selection::merge_model_catalog_with_last_known;

async fn capabilities(db: &PgPool, runtime_id: &str) -> sqlx::Result<Map<String, Value>> {
    let stored: Option<Value> = sqlx::query_scalar("select capabilities from runtimes where id = $1").bind(runtime_id).fetch_optional(db).await?.flatten();
    Ok(match stored.map(|value| crate::db::stored_json(&value)) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    })
}

async fn save(db: &PgPool, runtime_id: &str, capabilities: Map<String, Value>) -> sqlx::Result<()> {
    sqlx::query("update runtimes set capabilities = $2::jsonb where id = $1").bind(runtime_id).bind(Value::Object(capabilities)).execute(db).await?;
    Ok(())
}

/// Tell open clients the runtimes changed (the `runtime` hint).
pub async fn announce(db: &PgPool) -> sqlx::Result<()> {
    let mut conn = db.acquire().await?;
    crate::stream::publish_hint(&mut conn, StreamHintKind::Runtime).await
}

/// Replace just the reported sandbox capability.
pub async fn record_sandbox(db: &PgPool, runtime_id: &str, sandbox: &Value) -> sqlx::Result<()> {
    let mut caps = capabilities(db, runtime_id).await?;
    caps.insert("sandbox".into(), sandbox.clone());
    save(db, runtime_id, caps).await
}

/// Replace just the refreshed model catalogs, keeping a last usable list.
pub async fn record_model_catalogs(db: &PgPool, runtime_id: &str, catalogs: &Map<String, Value>) -> sqlx::Result<()> {
    let mut caps = capabilities(db, runtime_id).await?;
    let harnesses: Vec<Value> = caps
        .get("harnesses")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|harness| {
            let id = js::to_string(harness.get("id").filter(|id| !id.is_null())).unwrap_or_default();
            let (Some(catalog), Value::Object(mut fields)) = (catalogs.get(&id).filter(|catalog| js::truthy(Some(catalog))), harness.clone()) else { return harness };
            let previous = fields.get("models").cloned().unwrap_or(Value::Null);
            fields.insert("models".into(), merge_model_catalog_with_last_known(&previous, catalog));
            Value::Object(fields)
        })
        .collect();
    caps.insert("harnesses".into(), Value::Array(harnesses));
    save(db, runtime_id, caps).await
}

/// Which profile credentials this runtime could decrypt, never their values.
pub async fn record_credential_readiness(db: &PgPool, runtime_id: &str, reports: &[Value]) -> sqlx::Result<()> {
    if reports.is_empty() {
        return Ok(());
    }
    let mut caps = capabilities(db, runtime_id).await?;
    let mut next = caps.get("credentialProfiles").and_then(Value::as_object).cloned().unwrap_or_default();
    let checked_at = js::now_iso();
    for report in reports {
        let Some(profile_id) = report.get("profileId").and_then(Value::as_str).filter(|id| !id.is_empty()) else { continue };
        let detail = report.get("detail").and_then(Value::as_str).map(|detail| Value::String(js::truncate(detail, 500)));
        next.insert(
            profile_id.to_string(),
            serde_json::json!({ "ready": report.get("ready") == Some(&Value::Bool(true)), "detail": detail, "checkedAt": checked_at }),
        );
    }
    caps.insert("credentialProfiles".into(), Value::Object(next));
    save(db, runtime_id, caps).await
}

/// The allowance this runtime read for each configured account, never a credential.
pub async fn record_profile_usage(db: &PgPool, runtime_id: &str, reports: &[Value]) -> anyhow::Result<()> {
    if reports.is_empty() {
        return Ok(());
    }
    let mut caps = capabilities(db, runtime_id).await?;
    let mut next = caps.get("profileUsage").and_then(Value::as_object).cloned().unwrap_or_default();
    for report in reports {
        let Some(profile_id) = report.get("profileId").and_then(Value::as_str).filter(|id| !id.is_empty()) else { continue };
        next.insert(profile_id.to_string(), serde_json::to_value(safe_usage(report.get("usage")))?);
    }
    caps.insert("profileUsage".into(), Value::Object(next));
    save(db, runtime_id, caps).await?;
    Ok(())
}
