//! The plugin's own data: JSON values in named collections. No other
//! plugin's data, and no table of Autopilot's, is reachable through it.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::bindings::autopilot::plugin::host;
use crate::Result;

fn decode<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|err| err.to_string())
}

pub fn get<T: DeserializeOwned>(collection: &str, key: &str) -> Result<Option<T>> {
    host::storage_get(collection, key)?.as_deref().map(decode).transpose()
}

pub fn put<T: Serialize + ?Sized>(collection: &str, key: &str, value: &T) -> Result<()> {
    host::storage_put(collection, key, &serde_json::to_string(value).map_err(|err| err.to_string())?)
}

pub fn delete(collection: &str, key: &str) -> Result<()> {
    host::storage_delete(collection, key)
}

/// Every entry of a collection, as `(key, value)`.
pub fn list(collection: &str) -> Result<Vec<(String, Value)>> {
    let entries: Vec<Value> = decode(&host::storage_list(collection)?)?;
    Ok(entries
        .into_iter()
        .map(|entry| (entry.get("key").and_then(Value::as_str).unwrap_or_default().to_string(), entry.get("value").cloned().unwrap_or(Value::Null)))
        .collect())
}
