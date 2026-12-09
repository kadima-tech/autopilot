//! Reading an agent tool's input as the TypeScript service's zod schemas
//! did, and failing with what a thrown `ZodError` says (its issues as
//! indented JSON), which the planning routes answer with.
//!
//! A contract's issues carry their code, path and message; zod's extra
//! fields (`expected`, `values`, `origin`, `minimum`, `maximum`,
//! `inclusive`) are read back out of the message, which zod writes from them.

use autopilot_contracts::schema::{Issue, PathSegment};
use autopilot_contracts::{js, Contract};
use serde_json::{json, Map, Value};

/// A thrown `ZodError`.
#[derive(Debug)]
pub struct ZodError(pub String);

impl std::fmt::Display for ZodError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ZodError {}

fn path_json(path: &[PathSegment]) -> Value {
    Value::Array(
        path.iter()
            .map(|segment| match segment {
                PathSegment::Key(key) => json!(key),
                PathSegment::Index(index) => json!(index),
            })
            .collect(),
    )
}

/// One string bound zod reports, as its issue object.
pub fn string_bound(path: &[&str], bound: &str, limit: usize) -> Value {
    let (code, word, sign) = if bound == "maximum" { ("too_big", "Too big", "<=") } else { ("too_small", "Too small", ">=") };
    let mut issue = Map::new();
    issue.insert("origin".into(), json!("string"));
    issue.insert("code".into(), json!(code));
    issue.insert(bound.into(), json!(limit));
    issue.insert("inclusive".into(), json!(true));
    issue.insert("path".into(), json!(path));
    issue.insert("message".into(), json!(format!("{word}: expected string to have {sign}{limit} characters")));
    Value::Object(issue)
}

fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn invalid_type(path: &[&str], expected: &str, value: Option<&Value>) -> Value {
    let mut issue = Map::new();
    issue.insert("expected".into(), json!(expected));
    issue.insert("code".into(), json!("invalid_type"));
    issue.insert("path".into(), json!(path));
    issue.insert("message".into(), json!(format!("Invalid input: expected {expected}, received {}", received(value))));
    Value::Object(issue)
}

/// A thrown `ZodError` for these issues.
pub fn zod_error(issues: Vec<Value>) -> anyhow::Error {
    anyhow::Error::new(ZodError(js::stringify_pretty(&Value::Array(issues))))
}

/// Fields of one input object, read in schema order; each failure is kept.
pub struct Fields<'a> {
    object: Option<&'a Map<String, Value>>,
    pub issues: Vec<Value>,
}

impl<'a> Fields<'a> {
    pub fn new(value: Option<&'a Value>) -> Fields<'a> {
        Fields { object: value.and_then(Value::as_object), issues: Vec::new() }
    }

    pub fn raw(&self, key: &str) -> Option<&'a Value> {
        self.object.and_then(|object| object.get(key))
    }

    /// `z.string().trim().min(min).max(max)`, optional when `optional`.
    pub fn text(&mut self, key: &str, trim: bool, min: usize, max: usize, optional: bool) -> Option<String> {
        let value = self.raw(key);
        let text = match value {
            None if optional => return None,
            Some(Value::String(text)) => text,
            other => {
                self.issues.push(invalid_type(&[key], "string", other));
                return None;
            }
        };
        let text = if trim { js::trim(text).to_string() } else { text.clone() };
        let length = js::length(&text);
        if length < min {
            self.issues.push(string_bound(&[key], "minimum", min));
        }
        if length > max {
            self.issues.push(string_bound(&[key], "maximum", max));
        }
        Some(text)
    }

    /// As [`Self::text`], with `default` when absent.
    pub fn text_or(&mut self, key: &str, trim: bool, min: usize, max: usize, default: &str) -> String {
        if self.raw(key).is_none() {
            return default.to_string();
        }
        self.text(key, trim, min, max, false).unwrap_or_default()
    }

    /// `z.boolean().default(default)`.
    pub fn flag(&mut self, key: &str, default: bool) -> bool {
        match self.raw(key) {
            None => default,
            Some(Value::Bool(flag)) => *flag,
            other => {
                self.issues.push(invalid_type(&[key], "boolean", other));
                default
            }
        }
    }

    /// A field the contracts define, its issues prefixed with the field's name.
    pub fn contract<T: Contract>(&mut self, key: &str) -> Option<T> {
        let value = self.raw(key).cloned().unwrap_or(Value::Null);
        match autopilot_contracts::parse::<T>(&value) {
            Ok(parsed) => Some(parsed),
            Err(err) => {
                self.nested(key, &err.issues);
                None
            }
        }
    }

    pub fn nested(&mut self, key: &str, issues: &[Issue]) {
        for issue in issues {
            let mut path = vec![PathSegment::Key(key.to_string())];
            path.extend(issue.path.iter().cloned());
            self.issues.push(issue_json(issue, &path));
        }
    }

    pub fn finish(self) -> anyhow::Result<()> {
        if self.issues.is_empty() {
            Ok(())
        } else {
            Err(zod_error(self.issues))
        }
    }
}

fn issue_json(issue: &Issue, path: &[PathSegment]) -> Value {
    let mut out = Map::new();
    let code = issue.code.as_str();
    let message = issue.message.as_str();
    match code {
        "invalid_type" => {
            if let Some(expected) = message.strip_prefix("Invalid input: expected ").and_then(|rest| rest.split(',').next()) {
                out.insert("expected".into(), json!(expected));
            }
            out.insert("code".into(), json!(code));
        }
        "invalid_value" => {
            out.insert("code".into(), json!(code));
            if let Some(options) = message.strip_prefix("Invalid option: expected one of ") {
                let values: Option<Vec<Value>> = options.split('|').map(|option| serde_json::from_str(option).ok()).collect();
                if let Some(values) = values {
                    out.insert("values".into(), Value::Array(values));
                }
            }
        }
        "too_big" | "too_small" => match bound_of(message) {
            Some((origin, limit, inclusive)) => {
                out.insert("origin".into(), json!(origin));
                out.insert("code".into(), json!(code));
                out.insert(if code == "too_big" { "maximum" } else { "minimum" }.into(), limit);
                out.insert("inclusive".into(), json!(inclusive));
            }
            None => {
                out.insert("code".into(), json!(code));
            }
        },
        _ => {
            out.insert("code".into(), json!(code));
        }
    }
    out.insert("path".into(), path_json(path));
    out.insert("message".into(), json!(message));
    Value::Object(out)
}

/// The origin, limit and inclusiveness a bound's message names: "Too big:
/// expected number to be <=8", "Too small: expected string to have >=1
/// characters", "… array to have <=20 items", "… number to be >0".
fn bound_of(message: &str) -> Option<(&str, Value, bool)> {
    let rest = message.split_once(": expected ")?.1;
    let (origin, rest) = rest.split_once(' ')?;
    let rest = rest.strip_prefix("to be ").or_else(|| rest.strip_prefix("to have "))?;
    let (inclusive, rest) = match rest.get(..2) {
        Some("<=" | ">=") => (true, &rest[2..]),
        _ => (false, rest.get(1..)?),
    };
    let number: f64 = rest.split(' ').next()?.parse().ok()?;
    let limit = if number.fract() == 0.0 && number.abs() < 9e15 { json!(number as i64) } else { json!(number) };
    Some((origin, limit, inclusive))
}

/// `Schema.parse(value)` of a whole input the contracts define.
pub fn parse<T: Contract>(value: Option<&Value>) -> anyhow::Result<T> {
    let value = value.cloned().unwrap_or(Value::Null);
    autopilot_contracts::parse::<T>(&value).map_err(|err| zod_error(err.issues.iter().map(|issue| issue_json(issue, &issue.path)).collect()))
}
