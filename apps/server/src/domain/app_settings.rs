//! The settings a client reads and saves: the install's preferences
//! (`app_settings`) and the acting profile's harness configuration
//! (`profile_settings`).

use autopilot_contracts::harness_settings::{effective_project_configuration, parse_harness_defaults};
use autopilot_contracts::views::AppSettings;
use autopilot_contracts::workstream_permissions::parse_workstream_permissions;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};

use crate::domain::profile_settings;
use crate::profile_scope::current;

/// A double-encoded string is read as its JSON.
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

/// The settings in force for the acting profile: the install's preferences
/// (`app_settings`) and the profile's own harness configuration
/// (`profile_settings`). Another profile's defaults never apply.
pub async fn load_app_settings(db: &PgPool) -> sqlx::Result<AppSettings> {
    let install = sqlx::query("select key, value from app_settings").fetch_all(db).await?;
    let mut settings = AppSettings { auto_update: true, harness_fallback_order: None, harness_defaults: None, workstream_permissions: None, jev: None };
    for row in install {
        let key: String = row.get("key");
        if key == "autoUpdate" {
            if let Some(on) = parse_value(row.get("value")).as_bool() {
                settings.auto_update = on;
            }
        }
    }
    for (key, value) in profile_settings::all(db, &current()).await? {
        let value = parse_value(value);
        match key.as_str() {
            profile_settings::HARNESS_DEFAULTS => {
                if let Ok(parsed) = parse_harness_defaults(&value) {
                    settings.harness_defaults = Some(parsed);
                }
            }
            profile_settings::HARNESS_FALLBACK_ORDER => {
                if let Some(order) = harness_order(&value).filter(|order| !order.is_empty()) {
                    settings.harness_fallback_order = Some(order);
                }
            }
            profile_settings::WORKSTREAM_PERMISSIONS => {
                settings.workstream_permissions = parse_workstream_permissions(&value).ok().filter(|stored| !stored.is_empty());
            }
            _ => {}
        }
    }
    Ok(settings)
}

pub async fn app_settings_view(db: &PgPool) -> sqlx::Result<AppSettings> {
    let mut settings = load_app_settings(db).await?;
    settings.jev = Some(crate::domain::jev_routing::install_jev_view(db).await);
    Ok(settings)
}

pub async fn save_app_settings(
    db: &PgPool,
    input: &autopilot_contracts::commands::AppSettingsUpdate,
) -> anyhow::Result<Result<AppSettings, String>> {
    if let Some(key) = &input.jev_api_key {
        if let Err(message) = crate::domain::jev_routing::save_install_jev_api_key(db, key.as_deref()).await {
            return Ok(Err(message.to_string()));
        }
        let only_key = input.auto_update.is_none() && input.harness_fallback_order.is_none() && input.harness_defaults.is_none() && input.workstream_permissions.is_none();
        if only_key {
            return Ok(Ok(app_settings_view(db).await?));
        }
    }
    let mut install: Option<Value> = None;
    let mut profile: Vec<(&str, Value)> = Vec::new();
    if let Some(on) = input.auto_update {
        install = Some(Value::Bool(on));
    }
    if let Some(order) = &input.harness_fallback_order {
        let value = Value::from(order.clone());
        let Some(order) = harness_order(&value) else {
            return Ok(Err("harnessFallbackOrder must be a list of harness ids".into()));
        };
        profile.push((profile_settings::HARNESS_FALLBACK_ORDER, Value::from(order)));
    }
    if let Some(defaults) = &input.harness_defaults {
        match parse_harness_defaults(&Value::Object(defaults.clone())) {
            Ok(parsed) => profile.push((profile_settings::HARNESS_DEFAULTS, serde_json::to_value(parsed)?)),
            Err(message) => return Ok(Err(message)),
        }
    }
    if let Some(permissions) = &input.workstream_permissions {
        match parse_workstream_permissions(&Value::Object(permissions.clone())) {
            Ok(parsed) if parsed.is_empty() => profile_settings::remove(db, &current(), profile_settings::WORKSTREAM_PERMISSIONS).await?,
            Ok(parsed) => profile.push((profile_settings::WORKSTREAM_PERMISSIONS, serde_json::to_value(parsed)?)),
            Err(message) => return Ok(Err(message)),
        }
        if install.is_none() && profile.is_empty() {
            return Ok(Ok(app_settings_view(db).await?));
        }
    }
    if install.is_none() && profile.is_empty() {
        return Ok(Err("No settings provided".into()));
    }
    if let Some(on) = install {
        sqlx::query(
            "insert into app_settings (key, value, updated_at) values ('autoUpdate',$1::jsonb,now())
             on conflict (key) do update set value = excluded.value, updated_at = now()",
        )
        .bind(on)
        .execute(db)
        .await?;
    }
    let owner = current();
    for (key, value) in profile {
        profile_settings::put(db, &owner, key, &value).await?;
    }
    Ok(Ok(app_settings_view(db).await?))
}

/// A project's configuration with its harness settings resolved against the
/// acting profile's defaults. Every surface that reads a project's harness setup goes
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
