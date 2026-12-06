//! Install-wide settings. Port of the read half of `apps/plugin-host/src/domain/app-settings.ts`.

use autopilot_contracts::harness_settings::{effective_project_configuration, parse_harness_defaults};
use autopilot_contracts::views::AppSettings;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};

/// A string the TypeScript API stored double-encoded is read as its JSON.
fn parse_value(value: Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
        other => other,
    }
}

fn harness_order(value: &Value) -> Option<Vec<String>> {
    let entries = value.as_array()?;
    let mut order: Vec<String> = Vec::new();
    for entry in entries {
        let text = autopilot_contracts::js::trim(entry.as_str()?);
        if !text.is_empty() && !order.iter().any(|seen| seen == text) {
            order.push(text.to_string());
        }
    }
    Some(order)
}

pub async fn load_app_settings(db: &PgPool) -> sqlx::Result<AppSettings> {
    let rows = sqlx::query("select key, value from app_settings").fetch_all(db).await?;
    let mut settings = AppSettings { auto_update: true, harness_fallback_order: None, harness_defaults: None, jev: None };
    for row in rows {
        let key: String = row.get("key");
        let value = parse_value(row.get("value"));
        match key.as_str() {
            "autoUpdate" => {
                if let Some(on) = value.as_bool() {
                    settings.auto_update = on;
                }
            }
            "harnessDefaults" => {
                if let Ok(parsed) = parse_harness_defaults(&value) {
                    settings.harness_defaults = Some(parsed);
                }
            }
            "harnessFallbackOrder" => {
                if let Some(order) = harness_order(&value).filter(|order| !order.is_empty()) {
                    settings.harness_fallback_order = Some(order);
                }
            }
            _ => {}
        }
    }
    Ok(settings)
}

/// The settings as a client reads them: the stored preferences and whether
/// an install-wide Jev key is available.
pub async fn app_settings_view(db: &PgPool) -> sqlx::Result<AppSettings> {
    let mut settings = load_app_settings(db).await?;
    settings.jev = Some(crate::domain::jev_routing::install_jev_view(db).await);
    Ok(settings)
}

/// Validate and store the settings a client changed, then answer with the
/// settings as a client reads them. Port of `saveAppSettings`.
pub async fn save_app_settings(
    db: &PgPool,
    input: &autopilot_contracts::commands::AppSettingsUpdate,
) -> anyhow::Result<Result<AppSettings, String>> {
    if let Some(key) = &input.jev_api_key {
        if let Err(message) = crate::domain::jev_routing::save_install_jev_api_key(db, key.as_deref()).await {
            return Ok(Err(message.to_string()));
        }
        let only_key = input.auto_update.is_none() && input.harness_fallback_order.is_none() && input.harness_defaults.is_none();
        if only_key {
            return Ok(Ok(app_settings_view(db).await?));
        }
    }
    let mut entries: Vec<(&str, Value)> = Vec::new();
    if let Some(on) = input.auto_update {
        entries.push(("autoUpdate", Value::Bool(on)));
    }
    if let Some(order) = &input.harness_fallback_order {
        let value = Value::from(order.clone());
        let Some(order) = harness_order(&value) else {
            return Ok(Err("harnessFallbackOrder must be a list of harness ids".into()));
        };
        entries.push(("harnessFallbackOrder", Value::from(order)));
    }
    if let Some(defaults) = &input.harness_defaults {
        match parse_harness_defaults(&Value::Object(defaults.clone())) {
            Ok(parsed) => entries.push(("harnessDefaults", serde_json::to_value(parsed)?)),
            Err(message) => return Ok(Err(message)),
        }
    }
    if entries.is_empty() {
        return Ok(Err("No settings provided".into()));
    }
    for (key, value) in entries {
        sqlx::query(
            "insert into app_settings (key, value, updated_at) values ($1,$2::jsonb,now())
             on conflict (key) do update set value = excluded.value, updated_at = now()",
        )
        .bind(key)
        .bind(value)
        .execute(db)
        .await?;
    }
    Ok(Ok(app_settings_view(db).await?))
}

/// A project's configuration with its harness settings resolved against the
/// global defaults. Every surface that reads a project's harness setup goes
/// through here, so no reader sees the stored overrides alone.
pub async fn effective_configuration(db: &PgPool, stored: &Value) -> sqlx::Result<Map<String, Value>> {
    let settings = load_app_settings(db).await?;
    Ok(effective_project_configuration(settings.harness_defaults.as_ref(), stored).configuration)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_fallback_order_is_trimmed_and_deduplicated() {
        assert_eq!(harness_order(&json!([" claude ", "codex", "claude", ""])), Some(vec!["claude".into(), "codex".into()]));
        assert_eq!(harness_order(&json!(["claude", 1])), None, "every entry must be a string");
        assert_eq!(harness_order(&json!("claude")), None);
    }

    #[test]
    fn double_encoded_values_are_read_as_json() {
        assert_eq!(parse_value(json!("true")), json!(true));
        assert_eq!(parse_value(json!("not json")), json!("not json"));
    }
}
