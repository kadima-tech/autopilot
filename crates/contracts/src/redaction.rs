//! Redaction: credentials never reach a log, an error or an export.
//!
//! One implementation for every boundary a secret could cross by accident:
//!
//! - [`redact_secrets`] for command output a person reads (investigations):
//!   known values, credential shapes, `Bearer …` and `password=…`-style
//!   assignments.
//! - [`redact_credentials`] for a run's own output (events, logs, errors):
//!   known values, credential shapes, `Authorization:` headers and
//!   `Bearer …`, but not assignments,
//!   which would also eat ordinary text such as `max_tokens: 4096`.
//! - [`redact_value`] for a record leaving the control plane (an export, a
//!   debug dump): a field whose name says it holds a secret loses its value,
//!   and every other string is passed through [`redact_credentials`].

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

/// What a redacted secret reads as.
pub const REDACTED: &str = "[redacted]";

/// Known values shorter than this are not redacted: they would match
/// ordinary words.
const MIN_KNOWN: usize = 6;

/// How deep [`redact_value`] walks.
const MAX_DEPTH: usize = 12;

struct Patterns {
    shapes: Vec<Regex>,
    header: Regex,
    bearer: Regex,
    assignment: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        shapes: [
            r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
            r"\bgh[pousr]_[A-Za-z0-9_]{8,}",
            r"\bgithub_pat_[A-Za-z0-9_]+",
            r"\bglpat-[A-Za-z0-9_-]{8,}",
            r"\bsk-[A-Za-z0-9_-]{20,}\b",
            r"\bxai-[A-Za-z0-9_-]{20,}\b",
            r"\bxox[abprs]-[A-Za-z0-9-]{10,}\b",
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
        ]
        .iter()
        .map(|source| Regex::new(source).expect("a valid secret pattern"))
        .collect(),
        header: Regex::new(r"(?i)(authorization:\s*(?:bearer|basic)\s+)\S+").expect("a valid secret pattern"),
        bearer: Regex::new(r"\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{6,}").expect("a valid secret pattern"),
        assignment: Regex::new(
            r#"(?i)\b((?:[A-Za-z0-9_]*(?:password|passwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key)[A-Za-z0-9_]*)["']?\s*[=:]\s*["']?)([^\s"',;]{3,})"#,
        )
        .expect("a valid secret pattern"),
    })
}

/// Known values first, longest first, so a value that contains another is
/// redacted whole.
fn redact_known(text: &str, known: &[String]) -> String {
    let mut known: Vec<&String> = known.iter().filter(|value| value.encode_utf16().count() >= MIN_KNOWN).collect();
    known.sort_by_key(|value| std::cmp::Reverse(value.encode_utf16().count()));
    known.dedup();
    known.into_iter().fold(text.to_owned(), |out, value| out.replace(value.as_str(), REDACTED))
}

/// Credentials in a run's output, log or error: the values this process
/// knows are secret, anything shaped like a credential, an
/// `Authorization:` header's value, and `Bearer …`.
pub fn redact_credentials(text: &str, known: &[String]) -> String {
    let p = patterns();
    let mut out = redact_known(text, known);
    for pattern in &p.shapes {
        out = pattern.replace_all(&out, REDACTED).into_owned();
    }
    out = p.header.replace_all(&out, |caps: &regex::Captures| format!("{}{REDACTED}", &caps[1])).into_owned();
    p.bearer.replace_all(&out, |caps: &regex::Captures| format!("{} {REDACTED}", &caps[1])).into_owned()
}

/// Secrets in command output a person reads: [`redact_credentials`] and
/// `password=…`-style assignments.
pub fn redact_secrets(text: &str, known: &[String]) -> String {
    let out = redact_credentials(text, known);
    patterns().assignment.replace_all(&out, |caps: &regex::Captures| format!("{}{REDACTED}", &caps[1])).into_owned()
}

/// The lower-case words of a field name: `tool_token`, `toolToken` and
/// `tool-token` are all `["tool", "token"]`.
fn field_words(key: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut previous_lower = false;
    for c in key.chars() {
        if c == '_' || c == '-' || c == '.' {
            words.push(String::new());
            previous_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && previous_lower || words.is_empty() {
            words.push(String::new());
        }
        previous_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        if let Some(word) = words.last_mut() {
            word.push(c.to_ascii_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

/// Whether a record's field holds a secret by its name: its last word is
/// a token, a secret, a password, a ciphertext, a credential, an
/// authorization or a cookie, or it is an API, private or access key. A
/// count, prefix, hash, endpoint or expiry of one (`input_tokens`,
/// `token_prefix`, `access_expires_at`) is not.
pub fn is_secret_field(key: &str) -> bool {
    const SECRET: &[&str] = &["token", "secret", "password", "passwd", "ciphertext", "credential", "authorization", "cookie"];
    const KEYS: &[&str] = &["api", "private", "access", "secret"];
    let words = field_words(key);
    match words.as_slice() {
        [] => false,
        [.., before, last] if last == "key" => KEYS.contains(&before.as_str()),
        [.., last] => SECRET.contains(&last.as_str()) || last == "apikey",
    }
}

/// A record as it may leave the control plane: secret fields emptied, every
/// other string passed through [`redact_credentials`].
pub fn redact_value(value: &Value, known: &[String]) -> Value {
    walk(value, known, 0)
}

fn walk(value: &Value, known: &[String], depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::String(REDACTED.into());
    }
    match value {
        Value::String(text) => Value::String(redact_credentials(text, known)),
        Value::Array(items) => Value::Array(items.iter().map(|item| walk(item, known, depth + 1)).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| {
                    let kept = match item {
                        Value::Null | Value::Bool(_) | Value::Number(_) => item.clone(),
                        _ if is_secret_field(key) => Value::String(REDACTED.into()),
                        _ => walk(item, known, depth + 1),
                    };
                    (key.clone(), kept)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credential_shapes_and_known_values_are_redacted() {
        let known = vec!["hunter2-profile-key".to_string(), "abc".to_string()];
        let text = "key sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAA and xai-BBBBBBBBBBBBBBBBBBBBBBBB, value hunter2-profile-key, abc stays, Authorization: Bearer abcdefgh12345";
        let out = redact_credentials(text, &known);
        assert!(!out.contains("sk-ant"), "{out}");
        assert!(!out.contains("xai-B"), "{out}");
        assert!(!out.contains("hunter2"), "{out}");
        assert!(out.contains("abc stays"), "a short known value is left alone: {out}");
        assert!(out.ends_with("Bearer [redacted]"), "{out}");
        assert_eq!(redact_credentials(&out, &known), out, "a second pass changes nothing");
    }

    #[test]
    fn what_a_vendor_echoes_back_is_redacted() {
        assert_eq!(redact_credentials("Authorization: Bearer xyz", &[]), "Authorization: Bearer [redacted]");
        assert_eq!(redact_credentials("github_pat_11ABC_x is set", &[]), "[redacted] is set");
        assert_eq!(redact_credentials("fetch with ghs_12345678 failed", &[]), "fetch with [redacted] failed");
        assert_eq!(redact_credentials("Use a Bearer token", &[]), "Use a Bearer token", "prose about a credential is not one");
    }

    #[test]
    fn run_output_keeps_ordinary_assignments() {
        assert_eq!(redact_credentials("max_tokens: 4096", &[]), "max_tokens: 4096");
        assert_eq!(redact_secrets("password=correcthorse", &[]), "password=[redacted]");
    }

    #[test]
    fn secret_fields_are_known_by_name() {
        for secret in ["token", "tool_token", "broker_token", "ciphertext", "access_ciphertext", "apiKey", "api_key", "refreshToken", "password", "clientSecret", "authorization"] {
            assert!(is_secret_field(secret), "{secret}");
        }
        for plain in ["input_tokens", "output_tokens", "token_prefix", "token_hash", "token_endpoint", "access_expires_at", "tokenCount", "kind", "envVar", "credential_rejected_at", "id"] {
            assert!(!is_secret_field(plain), "{plain}");
        }
    }

    #[test]
    fn a_record_loses_its_secret_fields_and_credential_shapes() {
        let record = json!({
            "id": "lease_1",
            "tool_token": "a1b2c3d4e5f6",
            "broker_token": null,
            "input_tokens": 12,
            "nested": [{ "ciphertext": { "nonce": "x" }, "note": "used ghp_ABCDEFGHIJKLMNOPQRSTUV1234" }],
        });
        let out = redact_value(&record, &[]);
        assert_eq!(out["id"], "lease_1");
        assert_eq!(out["tool_token"], REDACTED);
        assert_eq!(out["broker_token"], Value::Null, "an absent secret stays absent");
        assert_eq!(out["input_tokens"], 12);
        assert_eq!(out["nested"][0]["ciphertext"], REDACTED);
        assert_eq!(out["nested"][0]["note"], "used [redacted]");
    }
}
