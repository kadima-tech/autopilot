//! Harness profiles (accounts): their settings, and creating, editing and
//! deleting one, and what a lease carries of one (`profilePayload`). Port of
//! `apps/api/src/domain/harness-profiles.ts` except importing a profile from
//! a config folder (`harness.profile.import`), which reads the TypeScript
//! API's own machine and stays there.

use std::collections::HashMap;

use autopilot_contracts::harness::HarnessProfile;
use autopilot_contracts::harness_credentials::HarnessCredentialSummary;
use autopilot_contracts::harnesses::{
    common_harness_settings, harness_catalog, harness_definition, HarnessSettingField, HarnessSettingFieldType,
};
use autopilot_contracts::js;
use autopilot_contracts::schema::js_to_number;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::iso;
use crate::domain::harness_credentials::credential_summaries;
use crate::domain::ids::new_id;

/// The fields a harness accepts: common ones plus its own.
pub fn setting_fields(harness_id: &str) -> Vec<HarnessSettingField> {
    let own = harness_catalog().into_iter().find(|spec| spec.id == harness_id).and_then(|spec| spec.settings);
    common_harness_settings().into_iter().chain(own.unwrap_or_default()).collect()
}

/// Approval fields that moved to the platform; an old profile still carries
/// them, so saving drops them instead of refusing.
const REMOVED_SETTINGS: &[&str] = &["approvalPolicy", "skipPermissions", "alwaysApprove"];

/// Interactive presets a headless run cannot use; an old profile's value
/// falls back to the field's default.
fn removed_setting_value(key: &str, value: &str) -> bool {
    key == "permissionMode" && matches!(value, "manual" | "auto")
}

/// Validate and coerce settings against the harness's own fields. Unknown
/// keys are refused: a typo would otherwise silently do nothing.
pub fn resolve_settings(harness_id: &str, input: Option<&Map<String, Value>>) -> Result<Map<String, Value>, String> {
    let fields = setting_fields(harness_id);
    let mut settings = Map::new();
    for field in &fields {
        let raw = input.and_then(|input| input.get(&field.key));
        let raw = match raw {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.is_empty() => None,
            Some(value) => Some(value),
        };
        let Some(raw) = raw else {
            if let Some(default) = &field.default {
                settings.insert(field.key.clone(), default.clone());
            }
            continue;
        };
        match field.kind {
            HarnessSettingFieldType::Boolean => {
                let on = *raw == Value::Bool(true) || raw.as_str() == Some("true");
                settings.insert(field.key.clone(), Value::Bool(on));
            }
            HarnessSettingFieldType::Number => {
                let number = js_to_number(Some(raw));
                if number.is_nan() {
                    return Err(format!("{} must be a number", field.label));
                }
                settings.insert(field.key.clone(), js::number_value(number));
            }
            _ => {
                let text = js::to_string(Some(raw)).unwrap_or_default();
                if let (HarnessSettingFieldType::Select, Some(options)) = (&field.kind, &field.options) {
                    if !options.contains(&text) {
                        if removed_setting_value(&field.key, &text) {
                            if let Some(default) = &field.default {
                                settings.insert(field.key.clone(), default.clone());
                            }
                            continue;
                        }
                        return Err(format!("{} must be one of: {}", field.label, options.join(", ")));
                    }
                }
                settings.insert(field.key.clone(), Value::String(text));
            }
        }
    }
    for key in input.into_iter().flat_map(Map::keys) {
        if !REMOVED_SETTINGS.contains(&key.as_str()) && !fields.iter().any(|field| field.key == *key) {
            let known: Vec<&str> = fields.iter().map(|field| field.key.as_str()).collect();
            return Err(format!("Unknown setting \"{key}\" for this harness (known: {})", known.join(", ")));
        }
    }
    Ok(settings)
}

fn map_profile(row: &PgRow, credentials: Vec<HarnessCredentialSummary>) -> sqlx::Result<HarnessProfile> {
    let config: Value = row.try_get("config")?;
    let settings: Value = row.try_get("settings")?;
    Ok(HarnessProfile {
        id: row.try_get("id")?,
        harness_id: row.try_get("harness_id")?,
        name: row.try_get("name")?,
        source_path: row.try_get("source_path")?,
        config_dir_env: row.try_get("config_dir_env")?,
        file_count: config.get("files").and_then(Value::as_object).map_or(0, |files| files.len() as i64),
        settings: match settings {
            Value::Object(map) => map,
            _ => Map::new(),
        },
        credentials,
        credential_status: None,
        credential_detail: None,
        account: None,
        created_at: iso(row.try_get::<DateTime<Utc>, _>("created_at")?),
    })
}

async fn load(db: &PgPool, id: &str) -> sqlx::Result<Option<PgRow>> {
    sqlx::query("select * from harness_profiles where id = $1").bind(id).fetch_optional(db).await
}

/// Every profile, oldest first, with its credentials' metadata.
pub async fn list_profiles(db: &PgPool) -> sqlx::Result<Vec<HarnessProfile>> {
    let rows = sqlx::query("select * from harness_profiles order by created_at asc, id asc").fetch_all(db).await?;
    let mut credentials = credential_summaries(db).await?;
    rows.iter()
        .map(|row| {
            let id: String = row.try_get("id")?;
            map_profile(row, credentials.remove(&id).unwrap_or_default())
        })
        .collect()
}

/// A profile with no files: the machine's ambient config with explicit settings.
pub async fn create_profile(
    db: &PgPool,
    harness_id: &str,
    name: &str,
    settings: Option<&Map<String, Value>>,
) -> sqlx::Result<Result<HarnessProfile, String>> {
    let Some(spec) = harness_catalog().into_iter().find(|spec| spec.id == harness_id) else {
        return Ok(Err(format!("Unknown harness: {harness_id}")));
    };
    let settings = match resolve_settings(harness_id, settings) {
        Ok(settings) => settings,
        Err(error) => return Ok(Err(error)),
    };
    let name = js::truncate(js::trim(name), 80);
    if name.is_empty() {
        return Ok(Err("A profile name is required".to_string()));
    }
    let existing: Option<String> = sqlx::query_scalar("select id from harness_profiles where harness_id = $1 and name = $2")
        .bind(harness_id)
        .bind(&name)
        .fetch_optional(db)
        .await?;
    if existing.is_some() {
        return Ok(Err(format!("A profile named \"{name}\" already exists for {}", spec.name)));
    }
    let layout = harness_definition(harness_id).and_then(|definition| definition.config_layout);
    let id = new_id("prof");
    sqlx::query(
        "insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config, settings)
         values ($1,$2,$3,null,$4,$5::jsonb,$6::jsonb)",
    )
    .bind(&id)
    .bind(harness_id)
    .bind(&name)
    .bind(layout.as_ref().and_then(|layout| layout.config_dir_env.clone()))
    .bind(json!({ "files": {}, "subdir": layout.as_ref().and_then(|layout| layout.subdir.clone()) }))
    .bind(Value::Object(settings))
    .execute(db)
    .await?;
    let row = load(db, &id).await?.ok_or(sqlx::Error::RowNotFound)?;
    Ok(Ok(map_profile(&row, Vec::new())?))
}

pub async fn update_settings(db: &PgPool, profile_id: &str, settings: &Map<String, Value>) -> sqlx::Result<Result<HarnessProfile, String>> {
    let Some(row) = load(db, profile_id).await? else { return Ok(Err("Unknown profile".to_string())) };
    let harness_id: String = row.try_get("harness_id")?;
    let settings = match resolve_settings(&harness_id, Some(settings)) {
        Ok(settings) => settings,
        Err(error) => return Ok(Err(error)),
    };
    sqlx::query("update harness_profiles set settings = $2::jsonb where id = $1")
        .bind(profile_id)
        .bind(Value::Object(settings))
        .execute(db)
        .await?;
    let row = load(db, profile_id).await?.ok_or(sqlx::Error::RowNotFound)?;
    let mut credentials: HashMap<_, _> = credential_summaries(db).await?;
    Ok(Ok(map_profile(&row, credentials.remove(profile_id).unwrap_or_default())?))
}

/// `false` when there is no such profile.
pub async fn delete_profile(db: &PgPool, profile_id: &str) -> sqlx::Result<bool> {
    let deleted = sqlx::query("delete from harness_profiles where id = $1").bind(profile_id).execute(db).await?;
    Ok(deleted.rows_affected() > 0)
}

/// `profilePayload`: what a worker needs to materialise this profile for a run.
pub async fn profile_payload(db: &PgPool, profile_id: &str) -> sqlx::Result<Option<Value>> {
    let Some(row) = load(db, profile_id).await? else { return Ok(None) };
    let config = row.try_get::<Option<Value>, _>("config")?.map(|value| crate::db::stored_json(&value)).unwrap_or(Value::Null);
    let settings = row.try_get::<Option<Value>, _>("settings")?.map(|value| crate::db::stored_json(&value));
    Ok(Some(json!({
        "configDirEnv": row.try_get::<Option<String>, _>("config_dir_env")?,
        "subdir": config.get("subdir").filter(|value| !value.is_null()).cloned().unwrap_or(Value::Null),
        "files": config.get("files").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!({})),
        "settings": settings.filter(|value| !value.is_null()).unwrap_or_else(|| json!({})),
        "harnessId": row.try_get::<String, _>("harness_id")?,
        "sourcePath": row.try_get::<Option<String>, _>("source_path")?,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_coerced_and_unknown_keys_refused() {
        crate::plugins::register_builtin_harnesses();
        let input = json!({ "openshell": "true", "model": 5, "approvalPolicy": "x" });
        let settings = resolve_settings("claude", input.as_object()).unwrap();
        assert_eq!(settings["openshell"], json!(true));
        assert_eq!(settings["model"], json!("5"));
        assert!(!settings.contains_key("approvalPolicy"));
        let typo = json!({ "modle": "x" });
        assert!(resolve_settings("claude", typo.as_object()).unwrap_err().starts_with("Unknown setting \"modle\""));
    }
}
