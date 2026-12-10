//! Harness profiles (accounts): their settings, and creating, importing
//! (a snapshot of a config folder on this control plane's machine),
//! editing and deleting one, and what a lease carries of one
//! (`profilePayload`). Port of `apps/plugin-host/src/domain/harness-profiles.ts`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use autopilot_contracts::harness::HarnessProfile;
use autopilot_contracts::harness_credentials::{refresh_token_login_file, HarnessCredentialSummary, REFRESH_TOKEN_REFUSAL};
use regex::Regex;
use autopilot_contracts::harnesses::{
    common_harness_settings, harness_catalog, harness_definition, HarnessSettingField, HarnessSettingFieldType, ProfileFiles,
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
use crate::profile_scope::current;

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

/// One of the acting profile's harness accounts; another profile's is `None`,
/// the same as one that does not exist.
async fn load(db: &PgPool, id: &str) -> sqlx::Result<Option<PgRow>> {
    sqlx::query("select * from harness_profiles where id = $1 and owner_profile_id = $2").bind(id).bind(current()).fetch_optional(db).await
}

/// The acting profile's account of `harness_id` named `name`, if any.
async fn named(db: &PgPool, harness_id: &str, name: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("select id from harness_profiles where harness_id = $1 and name = $2 and owner_profile_id = $3")
        .bind(harness_id)
        .bind(name)
        .bind(current())
        .fetch_optional(db)
        .await
}

/// Every account of the acting profile, oldest first, with its credentials' metadata.
pub async fn list_profiles(db: &PgPool) -> sqlx::Result<Vec<HarnessProfile>> {
    let rows = sqlx::query("select * from harness_profiles where owner_profile_id = $1 order by created_at asc, id asc").bind(current()).fetch_all(db).await?;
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
    if named(db, harness_id, &name).await?.is_some() {
        return Ok(Err(format!("A profile named \"{name}\" already exists for {}", spec.name)));
    }
    let layout = harness_definition(harness_id).and_then(|definition| definition.config_layout);
    let id = new_id("prof");
    sqlx::query(
        "insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config, settings, owner_profile_id)
         values ($1,$2,$3,null,$4,$5::jsonb,$6::jsonb,$7)",
    )
    .bind(&id)
    .bind(harness_id)
    .bind(&name)
    .bind(layout.as_ref().and_then(|layout| layout.config_dir_env.clone()))
    .bind(json!({ "files": {}, "subdir": layout.as_ref().and_then(|layout| layout.subdir.clone()) }))
    .bind(Value::Object(settings))
    .bind(current())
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

const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_FILES: usize = 400;
const MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024;

/// Never imported, whatever the harness's allowlist says.
static SECRET_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(credential|secret|token|password|api[_-]?key|\.env$|\.pem$|\.key$|auth\.json|cookie)").expect("static pattern"));

/// Text files worth capturing; binaries and caches are noise.
const TEXT_EXTENSIONS: &[&str] = &["", ".json", ".jsonc", ".md", ".toml", ".yaml", ".yml", ".txt", ".conf", ".ini", ".sh", ".zsh", ".js", ".mjs", ".cjs", ".ts"];
const SKIP_DIRS: &[&str] = &["node_modules", ".git", "cache", "downloads", "backups", "chrome", "paste-cache", "file-history", "projects", "sessions", "debug"];

/// `path.extname`, lower-cased: a leading dot names a file, not an extension.
fn extension(name: &str) -> String {
    let stem = name.trim_start_matches('.');
    stem.rfind('.').map(|at| stem[at..].to_lowercase()).unwrap_or_default()
}

#[derive(Default)]
struct Collected {
    files: Map<String, Value>,
    skipped: i64,
    bytes: u64,
}

impl Collected {
    fn full(&self) -> bool {
        self.files.len() >= MAX_FILES || self.bytes >= MAX_TOTAL_BYTES
    }
}

/// The allowlisted configuration under a harness's config folder, three levels deep at most.
fn collect(allow: &ProfileFiles, root: &Path, current: &Path, depth: usize, acc: &mut Collected) -> std::io::Result<()> {
    if depth > 3 {
        return Ok(());
    }
    for entry in std::fs::read_dir(current)? {
        if acc.full() {
            break;
        }
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let full = current.join(&name);
        let rel = full.strip_prefix(root).unwrap_or(&full).to_string_lossy().into_owned();
        let top = rel.split(std::path::MAIN_SEPARATOR).next().unwrap_or_default().to_string();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if SKIP_DIRS.contains(&name.as_str()) || depth > 0 && !allow.dirs.contains(&top) {
                continue;
            }
            collect(allow, root, &full, depth + 1, acc)?;
            continue;
        }
        if !kind.is_file() || SECRET_PATTERN.is_match(&rel) || !TEXT_EXTENSIONS.contains(&extension(&name).as_str()) {
            continue;
        }
        let included = if depth == 0 { allow.files.contains(&name) } else { allow.dirs.contains(&top) };
        if !included {
            continue;
        }
        match std::fs::metadata(&full).ok().filter(|info| info.len() <= MAX_FILE_BYTES).and_then(|info| std::fs::read(&full).ok().map(|bytes| (info.len(), bytes))) {
            Some((size, bytes)) => {
                acc.files.insert(rel, Value::String(String::from_utf8_lossy(&bytes).into_owned()));
                acc.bytes += size;
            }
            None => acc.skipped += 1,
        }
    }
    Ok(())
}

/// What an import found: the files, how many were skipped, and whether a cap cut it short.
fn read_config(harness_id: &str, source: &Path) -> Result<(Map<String, Value>, i64, bool), String> {
    let shown = source.display();
    let Ok(info) = std::fs::metadata(source) else { return Err(format!("No such file or directory: {shown}")) };
    let base = source.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    if info.is_dir() {
        let allow = harness_definition(harness_id).and_then(|definition| definition.config_layout).and_then(|layout| layout.profile_files);
        let Some(allow) = allow else { return Ok((Map::new(), 0, false)) };
        let mut collected = Collected::default();
        collect(&allow, source, source, 0, &mut collected).map_err(|err| err.to_string())?;
        let truncated = collected.full();
        return Ok((collected.files, collected.skipped, truncated));
    }
    if !info.is_file() {
        return Err(format!("{shown} is neither a file nor a directory"));
    }
    if refresh_token_login_file(&source.to_string_lossy()).is_some() {
        return Err(REFRESH_TOKEN_REFUSAL.into());
    }
    if SECRET_PATTERN.is_match(&base) {
        return Err(format!("{base} looks like a credential file and is not imported"));
    }
    if info.len() > MAX_FILE_BYTES {
        return Err(format!("{shown} is too large to import"));
    }
    let Ok(bytes) = std::fs::read(source) else { return Err(format!("Could not read {shown} as text")) };
    let mut files = Map::new();
    files.insert(base, Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    Ok((files, 0, false))
}

/// `harness.profile.import`: snapshot a config folder (or one file) on this
/// machine as a named profile; importing the same name again refreshes it.
pub async fn import_profile(db: &PgPool, harness_id: &str, path: &str, name: Option<&str>, settings: Option<&Map<String, Value>>) -> anyhow::Result<Result<Value, String>> {
    if !harness_catalog().iter().any(|spec| spec.id == harness_id) {
        return Ok(Err(format!("Unknown harness: {harness_id}")));
    }
    let source = crate::plugin_host::source::resolve(path);
    let (files, skipped, truncated) = {
        let (harness_id, source) = (harness_id.to_string(), source.clone());
        match tokio::task::spawn_blocking(move || read_config(&harness_id, &source)).await? {
            Ok(found) => found,
            Err(error) => return Ok(Err(error)),
        }
    };
    let layout = harness_definition(harness_id).and_then(|definition| definition.config_layout);
    if files.is_empty() {
        let expected = layout.as_ref().and_then(|layout| layout.profile_files.as_ref()).map(|allow| allow.files.join(", ")).unwrap_or_default();
        let expected = if expected.is_empty() { "the harness's config files".to_string() } else { expected };
        return Ok(Err(format!("No configuration files found in {} — expected one of {expected}", source.display())));
    }
    let base = source.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let name = js::truncate(name.map(js::trim).filter(|name| !name.is_empty()).unwrap_or(&base), 80);
    let settings = match resolve_settings(harness_id, settings) {
        Ok(settings) => settings,
        Err(error) => return Ok(Err(error)),
    };
    let existing = named(db, harness_id, &name).await?;
    let id = existing.clone().unwrap_or_else(|| new_id("prof"));
    let config = json!({ "files": files, "subdir": layout.as_ref().and_then(|layout| layout.subdir.clone()), "skipped": skipped });
    let config_dir_env = layout.as_ref().and_then(|layout| layout.config_dir_env.clone());
    let source_path = source.display().to_string();
    if existing.is_some() {
        sqlx::query("update harness_profiles set source_path = $2, config_dir_env = $3, config = $4::jsonb, settings = $5::jsonb where id = $1")
            .bind(&id)
            .bind(&source_path)
            .bind(&config_dir_env)
            .bind(&config)
            .bind(Value::Object(settings))
            .execute(db)
            .await?;
    } else {
        sqlx::query(
            "insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config, settings, owner_profile_id)
             values ($1,$2,$3,$4,$5,$6::jsonb,$7::jsonb,$8)",
        )
        .bind(&id)
        .bind(harness_id)
        .bind(&name)
        .bind(&source_path)
        .bind(&config_dir_env)
        .bind(&config)
        .bind(Value::Object(settings))
        .bind(current())
        .execute(db)
        .await?;
    }
    let row = load(db, &id).await?.ok_or(sqlx::Error::RowNotFound)?;
    let mut credentials = credential_summaries(db).await?;
    let profile = map_profile(&row, credentials.remove(&id).unwrap_or_default())?;
    Ok(Ok(json!({ "profile": profile, "skipped": skipped, "truncated": truncated })))
}

/// `false` when the acting profile has no such account.
pub async fn delete_profile(db: &PgPool, profile_id: &str) -> sqlx::Result<bool> {
    let deleted = sqlx::query("delete from harness_profiles where id = $1 and owner_profile_id = $2").bind(profile_id).bind(current()).execute(db).await?;
    Ok(deleted.rows_affected() > 0)
}

/// `profilePayload`: what a worker needs to materialise this account for a
/// run. Only the acting profile's: a lease is built acting as its work's
/// owner (`profile_scope::for_owner`), so it never carries another
/// profile's configuration.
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
