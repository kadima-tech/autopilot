//! The Jev routing key and a project's routing settings. Port of the
//! credential and settings half of `apps/api/src/domain/jev-routing.ts`;
//! routing a task through Jev is still in the TypeScript API.

use autopilot_contracts::commands::ProjectRoutingSave;
use autopilot_contracts::js;
use autopilot_contracts::schema::js_string_to_number;
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::views::{project_harness_policy, InstallJevView, JevKeySource, JevRoutingView, ProjectRoutingView};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::domain::app_settings::effective_configuration;
use crate::domain::ids::new_id;
use crate::domain::projects::stored_configuration;

/// The `app_settings` key the install-wide key is saved under.
const INSTALL_KEY: &str = "jev:apiKey";
const MAX_KEY_CHARS: usize = 512;

const DEFAULT_JEV_ENDPOINT: &str = "https://thejevai.com/v1/systemone";
const DEFAULT_JEV_MODEL: &str = "typesafe/jev-1.14";
const DEFAULT_JEV_TIMEOUT_MS: i64 = 2_500;
const MIN_TIMEOUT_MS: f64 = 250.0;
const MAX_TIMEOUT_MS: f64 = 10_000.0;

/// The endpoint, model and timeout in force (`JEV_API_URL`, `JEV_MODEL`,
/// `JEV_TIMEOUT_MS`), without any credential.
fn resolve_jev_config() -> (String, String, i64) {
    let env = |name: &str| std::env::var(name).ok();
    let endpoint = env("JEV_API_URL").map_or_else(|| DEFAULT_JEV_ENDPOINT.to_string(), |value| js::trim(&value).to_string());
    let model = env("JEV_MODEL").map_or_else(|| DEFAULT_JEV_MODEL.to_string(), |value| js::trim(&value).to_string());
    let timeout = env("JEV_TIMEOUT_MS").map(|value| js_string_to_number(&value)).filter(|value| value.is_finite() && *value > 0.0);
    let timeout_ms = timeout.map_or(DEFAULT_JEV_TIMEOUT_MS, |value| value.round().clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS) as i64);
    let lower = endpoint.to_ascii_lowercase();
    let endpoint = if lower.starts_with("http://") || lower.starts_with("https://") { endpoint } else { DEFAULT_JEV_ENDPOINT.to_string() };
    let model = if model.is_empty() { DEFAULT_JEV_MODEL.to_string() } else { model };
    (endpoint, model, timeout_ms)
}

/// How a project's model routing is configured; never the key itself.
pub async fn project_routing_view(db: &PgPool, project_id: &str, configuration: &Value) -> ProjectRoutingView {
    let (endpoint, model, timeout_ms) = resolve_jev_config();
    let credential = load_jev_credential(db, project_id).await;
    ProjectRoutingView {
        auto_route_models: project_harness_policy(configuration).auto_route_models,
        jev: JevRoutingView { configured: credential.is_some(), source: credential.map(|credential| credential.source), model, endpoint, timeout_ms },
    }
}

/// Store or revoke a project's Jev key; an empty or missing key revokes it.
async fn save_jev_api_key(db: &PgPool, project_id: &str, api_key: Option<&str>) -> Result<(), &'static str> {
    let key = clean(api_key.map(|key| Value::String(key.to_string())).as_ref());
    let saved = if key.is_empty() {
        sqlx::query("delete from project_integrations where project_id = $1 and provider = 'jev'").bind(project_id).execute(db).await
    } else {
        sqlx::query(
            "insert into project_integrations (id, project_id, provider, name, enabled, config)
             values ($1,$2,'jev','Jev',true,$3::jsonb)
             on conflict (project_id, provider, name)
             do update set enabled = true, config = excluded.config, updated_at = now()",
        )
        .bind(new_id("int"))
        .bind(project_id)
        .bind(json!({ "apiKey": key }))
        .execute(db)
        .await
    };
    saved.map(|_| ()).map_err(|_| SAVE_FAILED)
}

/// `project.routing.save`: the model-routing switch and/or the project's Jev key.
pub async fn save_project_routing(db: &PgPool, input: &ProjectRoutingSave) -> anyhow::Result<Result<Value, String>> {
    let project_id = input.project_id.as_str();
    let Some(mut configuration) = stored_configuration(db, project_id).await? else { return Ok(Err("Unknown project".into())) };
    if let Some(auto) = input.auto_route_models {
        configuration.insert("autoRouteModels".to_string(), Value::Bool(auto));
        sqlx::query("update projects set configuration = $2::jsonb, updated_at = now() where id = $1")
            .bind(project_id)
            .bind(Value::Object(configuration.clone()))
            .execute(db)
            .await?;
    }
    if let Some(key) = &input.jev_api_key {
        if let Err(error) = save_jev_api_key(db, project_id, key.as_deref()).await {
            return Ok(Err(error.to_string()));
        }
    }
    crate::stream::publish_hint(&mut *db.acquire().await?, StreamHintKind::Projects).await?;
    let effective = Value::Object(effective_configuration(db, &Value::Object(configuration)).await?);
    Ok(Ok(json!({ "routing": project_routing_view(db, project_id, &effective).await })))
}

/// A key and where it came from. The key never leaves the server.
pub struct JevCredential {
    pub api_key: String,
    pub source: JevKeySource,
    pub integration_id: Option<String>,
}

fn clean(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(|text| js::truncate(js::trim(text), MAX_KEY_CHARS)).unwrap_or_default()
}

/// `config.apiKey ?? config.api_key`, from a config object or its JSON text.
fn key_from_config(value: Option<Value>) -> String {
    let config = match value {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Some(other) => other,
        None => Value::Null,
    };
    let Some(config) = config.as_object() else { return String::new() };
    clean(config.get("apiKey").filter(|value| !value.is_null()).or_else(|| config.get("api_key")))
}

/// The key saved for the whole install, if any. A failed read is "none".
async fn install_key(db: &PgPool) -> String {
    let row: Result<Option<Value>, _> =
        sqlx::query_scalar("select value from app_settings where key = $1").bind(INSTALL_KEY).fetch_optional(db).await;
    key_from_config(row.ok().flatten())
}

/// The project's key wins, then the one saved for the whole install, then
/// `JEV_API_KEY`. An empty `project_id` is a caller that spans projects.
pub async fn load_jev_credential(db: &PgPool, project_id: &str) -> Option<JevCredential> {
    if !project_id.is_empty() {
        // A credential read must not be why a task cannot start: a failure is "no key".
        let row: Option<(String, Value)> = sqlx::query_as(
            "select id, config from project_integrations
              where project_id = $1 and provider = 'jev' and enabled = true
              order by created_at asc limit 1",
        )
        .bind(project_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
        if let Some((id, config)) = row {
            let api_key = key_from_config(Some(config));
            if !api_key.is_empty() {
                return Some(JevCredential { api_key, source: JevKeySource::Project, integration_id: Some(id) });
            }
        }
    }
    let saved = install_key(db).await;
    if !saved.is_empty() {
        return Some(JevCredential { api_key: saved, source: JevKeySource::Install, integration_id: None });
    }
    let from_env = clean(std::env::var("JEV_API_KEY").ok().map(Value::String).as_ref());
    (!from_env.is_empty()).then_some(JevCredential { api_key: from_env, source: JevKeySource::Environment, integration_id: None })
}

/// What a failed save says; the key itself is never echoed.
const SAVE_FAILED: &str = "Could not save the Jev API key.";

/// Store or revoke the install-wide key. An empty or missing key revokes it.
pub async fn save_install_jev_api_key(db: &PgPool, api_key: Option<&str>) -> Result<(), &'static str> {
    let key = clean(api_key.map(|key| Value::String(key.to_string())).as_ref());
    let saved = if key.is_empty() {
        sqlx::query("delete from app_settings where key = $1").bind(INSTALL_KEY).execute(db).await
    } else {
        sqlx::query(
            "insert into app_settings (key, value, updated_at) values ($1,$2::jsonb,now())
             on conflict (key) do update set value = excluded.value, updated_at = now()",
        )
        .bind(INSTALL_KEY)
        .bind(serde_json::json!({ "apiKey": key }))
        .execute(db)
        .await
    };
    saved.map(|_| ()).map_err(|_| SAVE_FAILED)
}

/// `AppSettings.jev`: whether a key is available to callers that span projects. Never the key.
pub async fn install_jev_view(db: &PgPool) -> InstallJevView {
    let credential = load_jev_credential(db, "").await;
    InstallJevView {
        configured: credential.is_some(),
        source: credential.map(|credential| credential.source).filter(|source| *source != JevKeySource::Project),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_key_is_read_from_either_spelling_and_trimmed() {
        assert_eq!(key_from_config(Some(json!({ "apiKey": "  k1 " }))), "k1");
        assert_eq!(key_from_config(Some(json!({ "api_key": "k2" }))), "k2");
        assert_eq!(key_from_config(Some(json!({ "apiKey": 5, "api_key": "k3" }))), "", "a present apiKey wins, as `??` does");
        assert_eq!(key_from_config(Some(json!("{\"apiKey\":\"k4\"}"))), "k4");
        assert_eq!(key_from_config(None), "");
    }
}
