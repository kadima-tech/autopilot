//! One plugin's data: JSON values in named collections, in `plugin_storage`.
//! Port of `apps/plugin-host/src/plugins/storage.ts`. Every statement is bound to the
//! plugin id the host supplies, never one the plugin names.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

const MAX_VALUE_BYTES: usize = 256 * 1024;
const MAX_LIST: i64 = 1000;

fn named<'a>(what: &str, value: &'a str) -> Result<&'a str, String> {
    static NAME: OnceLock<Regex> = OnceLock::new();
    let name = NAME.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:-]{0,119}$").expect("valid pattern"));
    if name.is_match(value) {
        Ok(value)
    } else {
        Err(format!("A {what} name is 1-120 letters, digits, dots, colons, _ or -"))
    }
}

/// A stored value as the plugin put it; an old row stored as a JSON string is read as JSON.
fn parse(value: Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
        other => other,
    }
}

fn text(params: &Value, name: &str) -> String {
    match params.get(name) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// A plugin's `storage.*` request, answered for `plugin_id`.
pub async fn serve(db: &PgPool, plugin_id: &str, method: &str, params: &Value) -> Result<Value, String> {
    let (collection, key) = (text(params, "collection"), text(params, "key"));
    let fail = |err: sqlx::Error| err.to_string();
    match method {
        "storage.get" => {
            let value: Option<Value> = sqlx::query_scalar(
                "select value from plugin_storage where plugin_id = $1 and collection = $2 and key = $3",
            )
            .bind(plugin_id)
            .bind(named("collection", &collection)?)
            .bind(named("key", &key)?)
            .fetch_optional(db)
            .await
            .map_err(fail)?;
            Ok(value.map_or(Value::Null, parse))
        }
        "storage.put" => {
            let value = params.get("value").cloned().unwrap_or(Value::Null);
            if value.to_string().len() > MAX_VALUE_BYTES {
                return Err("A stored value can be at most 256 KB".into());
            }
            sqlx::query(
                "insert into plugin_storage (plugin_id, collection, key, value, updated_at)
                 values ($1, $2, $3, $4::jsonb, now())
                 on conflict (plugin_id, collection, key) do update set value = excluded.value, updated_at = now()",
            )
            .bind(plugin_id)
            .bind(named("collection", &collection)?)
            .bind(named("key", &key)?)
            .bind(&value)
            .execute(db)
            .await
            .map_err(fail)?;
            Ok(Value::Null)
        }
        "storage.delete" => {
            sqlx::query("delete from plugin_storage where plugin_id = $1 and collection = $2 and key = $3")
                .bind(plugin_id)
                .bind(named("collection", &collection)?)
                .bind(named("key", &key)?)
                .execute(db)
                .await
                .map_err(fail)?;
            Ok(Value::Null)
        }
        "storage.list" => {
            let rows: Vec<(String, Value)> = sqlx::query_as(&format!(
                "select key, value from plugin_storage where plugin_id = $1 and collection = $2 order by key limit {MAX_LIST}"
            ))
            .bind(plugin_id)
            .bind(named("collection", &collection)?)
            .fetch_all(db)
            .await
            .map_err(fail)?;
            Ok(Value::Array(rows.into_iter().map(|(key, value)| json!({ "key": key, "value": parse(value) })).collect()))
        }
        other => Err(format!("Plugins cannot call \"{other}\"")),
    }
}

/// Everything a plugin stored, removed when it is uninstalled.
pub async fn clear(db: &PgPool, plugin_id: &str) -> sqlx::Result<()> {
    sqlx::query("delete from plugin_storage where plugin_id = $1").bind(plugin_id).execute(db).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked_as_the_typescript_host_checks_them() {
        assert!(named("key", "proj_1").is_ok());
        assert!(named("key", "a.b:c-d_e").is_ok());
        assert_eq!(named("collection", "").unwrap_err(), "A collection name is 1-120 letters, digits, dots, colons, _ or -");
        assert!(named("key", ".hidden").is_err());
        assert!(named("key", &"x".repeat(121)).is_err());
        assert!(named("key", &"x".repeat(120)).is_ok());
    }
}
