//! Reading untyped JSON the way the probes need: provider responses and
//! harness config files are not contracts.

use std::path::Path;

use base64::Engine;
use serde_json::{Map, Value};

const MAX_JSON_FILE_BYTES: u64 = 2 * 1024 * 1024;

pub fn record_of(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// A trimmed, non-empty string, else `None`.
pub fn text(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?.trim();
    (!raw.is_empty()).then(|| raw.to_owned())
}

/// A finite number, also from a numeric string.
pub fn num(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64().filter(|n| n.is_finite()),
        Value::String(raw) if !raw.trim().is_empty() => {
            let parsed = js_number(raw)?;
            parsed.is_finite().then_some(parsed)
        }
        _ => None,
    }
}

/// `Number(text)` for the numeric strings providers send.
fn js_number(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|n| n as f64);
    }
    raw.parse::<f64>().ok()
}

/// Look up `key` in an object value.
pub fn field<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value?.as_object()?.get(key)
}

/// The decoded claims of a JWT, without verifying its signature.
pub fn jwt_payload(token: &str) -> Option<Map<String, Value>> {
    let part = token.split('.').nth(1).filter(|part| !part.is_empty())?;
    let cleaned: String = part.chars().filter(|ch| !ch.is_whitespace() && *ch != '=').collect();
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(cleaned.replace('+', "-").replace('/', "_"))
        .ok()?;
    match serde_json::from_slice(&bytes).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// Parsed JSON from a regular file of at most 2 MiB; `None` when missing or invalid.
pub async fn read_json_file(file: &Path) -> Option<Value> {
    let meta = tokio::fs::metadata(file).await.ok()?;
    if !meta.is_file() || meta.len() > MAX_JSON_FILE_BYTES {
        return None;
    }
    serde_json::from_slice(&tokio::fs::read(file).await.ok()?).ok()
}

/// The first `{ … }` of a text that may carry a diagnostic before its JSON.
pub fn parse_json_output(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str(trimmed) {
        return Some(value);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str(&trimmed[start..=end]).ok()
}

/// A JSON line from a harness stream, when it is an object.
pub fn parse_json_line(line: &str) -> Option<Value> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

/// `String(value ?? fallback)` for an event field.
pub fn str_of(value: Option<&Value>) -> String {
    autopilot_contracts::js::to_string(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_read_from_strings_too() {
        assert_eq!(num(Some(&json!("42.5"))), Some(42.5));
        assert_eq!(num(Some(&json!(7))), Some(7.0));
        assert_eq!(num(Some(&json!(""))), None);
        assert_eq!(num(Some(&json!("x"))), None);
    }

    #[test]
    fn jwt_claims_decode_without_verification() {
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"email":"a@b.c"}"#);
        let token = format!("h.{claims}.s");
        assert_eq!(jwt_payload(&token).unwrap()["email"], json!("a@b.c"));
        assert!(jwt_payload("nope").is_none());
    }

    #[test]
    fn json_output_skips_a_leading_diagnostic() {
        assert_eq!(parse_json_output("warning: x\n{\"a\":1}\n"), Some(json!({ "a": 1 })));
        assert_eq!(parse_json_output(""), None);
    }
}
