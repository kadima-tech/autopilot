//! A zod-compatible schema runtime.
//!
//! `packages/contracts` validates untrusted JSON with zod 4. This module is the
//! Rust side of the same rules: it validates and normalises a
//! [`serde_json::Value`] (trimming, lower-casing, applying defaults, dropping
//! unknown keys) and reports [`Issue`]s with zod's own codes, paths and
//! messages, so the API can answer a bad request with the same sentence
//! whichever implementation served it.
//!
//! Contract types get their schema from `#[contract]`; [`parse`] runs it and
//! deserialises the normalised value into the typed struct. The shared
//! conformance fixture (`packages/contracts/src/fixtures/conformance.json`) holds
//! both implementations to the same verdicts.

use std::fmt;
use std::sync::Arc;

use regex::Regex;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};

/// A type with a zod-compatible schema. Implemented by `#[contract]`.
pub trait Contract: DeserializeOwned {
    fn schema() -> &'static Schema;
}

/// Validate and normalise `value`, then read it as `T`.
pub fn parse<T: Contract>(value: &Value) -> Result<T, ContractError> {
    let normalized = T::schema().parse(value)?;
    serde_json::from_value(normalized)
        .map_err(|err| ContractError::single(IssueCode::Custom, Vec::new(), err.to_string()))
}

/// Like [`parse`], for a value that may be absent (a missing payload is `{}`, as in zod's `payload ?? {}`).
pub fn parse_or_empty<T: Contract>(value: Option<&Value>) -> Result<T, ContractError> {
    match value {
        Some(value) if !value.is_null() => parse(value),
        _ => parse(&Value::Object(Map::new())),
    }
}

/// `safeParse(...).success ? data : null`.
pub fn parse_opt<T: Contract>(value: &Value) -> Option<T> {
    parse(value).ok()
}

/* ------------------------------------------------------------------ */
/* Issues                                                              */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueCode {
    InvalidType,
    TooSmall,
    TooBig,
    InvalidFormat,
    InvalidValue,
    InvalidUnion,
    InvalidKey,
    Custom,
}

impl IssueCode {
    pub fn as_str(self) -> &'static str {
        match self {
            IssueCode::InvalidType => "invalid_type",
            IssueCode::TooSmall => "too_small",
            IssueCode::TooBig => "too_big",
            IssueCode::InvalidFormat => "invalid_format",
            IssueCode::InvalidValue => "invalid_value",
            IssueCode::InvalidUnion => "invalid_union",
            IssueCode::InvalidKey => "invalid_key",
            IssueCode::Custom => "custom",
        }
    }
}

/// One segment of an issue path: an object key or an array index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum PathSegment {
    Key(String),
    Index(usize),
}

impl From<&str> for PathSegment {
    fn from(value: &str) -> Self {
        PathSegment::Key(value.to_string())
    }
}

impl From<usize> for PathSegment {
    fn from(value: usize) -> Self {
        PathSegment::Index(value)
    }
}

/// One validation failure, as zod reports it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Issue {
    pub code: IssueCode,
    pub path: Vec<PathSegment>,
    pub message: String,
    /// zod aborts the rest of a schema after a type-level failure (a wrong
    /// type, a bad enum value, a failed union) but not after a failed check (a
    /// length, a bound, a pattern), so a refinement still runs after the latter.
    #[serde(skip)]
    pub fatal: bool,
}

impl Issue {
    pub fn custom(path: Vec<PathSegment>, message: impl Into<String>) -> Self {
        Issue {
            code: IssueCode::Custom,
            path,
            message: message.into(),
            fatal: false,
        }
    }
}

/// Every issue a value failed with, in zod's order. `issues[0].message` is what
/// the API answers with.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractError {
    pub issues: Vec<Issue>,
}

impl ContractError {
    pub fn single(code: IssueCode, path: Vec<PathSegment>, message: impl Into<String>) -> Self {
        ContractError {
            issues: vec![Issue {
                code,
                path,
                message: message.into(),
                fatal: true,
            }],
        }
    }

    /// The first issue's message, which is what a 400 response carries.
    pub fn message(&self) -> &str {
        self.issues
            .first()
            .map(|issue| issue.message.as_str())
            .unwrap_or("invalid input")
    }
}

impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ContractError {}

/* ------------------------------------------------------------------ */
/* Schemas                                                             */
/* ------------------------------------------------------------------ */

type Refinement = Arc<dyn Fn(&Value) -> Vec<Issue> + Send + Sync>;

/// A length or value bound with zod's optional custom message.
#[derive(Debug, Clone)]
#[doc(hidden)]
pub struct Bound<T> {
    value: T,
    message: Option<String>,
}

#[derive(Debug, Clone)]
#[doc(hidden)]
pub enum StringCheck {
    Trim,
    Lowercase,
    Min(Bound<usize>),
    Max(Bound<usize>),
    Regex {
        regex: Regex,
        display: String,
        message: Option<String>,
    },
    StartsWith(String),
}

#[derive(Debug, Clone)]
#[doc(hidden)]
pub enum NumberCheck {
    Min(Bound<f64>),
    Max(Bound<f64>),
    Positive,
}

#[derive(Clone)]
pub struct Field {
    name: String,
    schema: Schema,
}

impl Field {
    pub fn new(name: impl Into<String>, schema: Schema) -> Self {
        Field {
            name: name.into(),
            schema,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

/// A zod schema, as data.
#[derive(Clone)]
pub enum Schema {
    String(Vec<StringCheck>),
    Number {
        int: bool,
        checks: Vec<NumberCheck>,
    },
    Boolean,
    Unknown,
    Literal(Value),
    Enum(Vec<String>),
    Array {
        item: Box<Schema>,
        min: Option<Bound<usize>>,
        max: Option<Bound<usize>>,
    },
    Record {
        key: Option<Box<Schema>>,
        value: Box<Schema>,
    },
    Object(Vec<Field>),
    /// `z.looseObject`: unknown keys are kept, after the declared ones.
    LooseObject(Vec<Field>),
    Optional(Box<Schema>),
    Nullable(Box<Schema>),
    Default(Box<Schema>, Value),
    DiscriminatedUnion {
        key: String,
        variants: Vec<(String, &'static Schema)>,
    },
    Union(Vec<Schema>),
    Refine(Box<Schema>, Refinement),
    /// `z.coerce.number()`: `Number(input)` before the number checks.
    Coerce(Box<Schema>),
    Ref(&'static Schema),
}

impl fmt::Debug for Schema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Schema::String(_) => f.write_str("string"),
            Schema::Number { int: true, .. } => f.write_str("int"),
            Schema::Number { .. } => f.write_str("number"),
            Schema::Boolean => f.write_str("boolean"),
            Schema::Unknown => f.write_str("unknown"),
            Schema::Literal(value) => write!(f, "literal({value})"),
            Schema::Enum(values) => write!(f, "enum({values:?})"),
            Schema::Array { item, .. } => write!(f, "array({item:?})"),
            Schema::Record { value, .. } => write!(f, "record({value:?})"),
            Schema::LooseObject(fields) => write!(f, "loose{:?}", Schema::Object(fields.clone())),
            Schema::Object(fields) => {
                let mut map = f.debug_map();
                for field in fields {
                    map.entry(&field.name, &field.schema);
                }
                map.finish()
            }
            Schema::Optional(inner) => write!(f, "optional({inner:?})"),
            Schema::Nullable(inner) => write!(f, "nullable({inner:?})"),
            Schema::Default(inner, value) => write!(f, "default({inner:?}, {value})"),
            Schema::DiscriminatedUnion { key, variants } => {
                write!(
                    f,
                    "discriminatedUnion({key}, {:?})",
                    variants.iter().map(|(tag, _)| tag).collect::<Vec<_>>()
                )
            }
            Schema::Union(members) => write!(f, "union({members:?})"),
            Schema::Refine(inner, _) => write!(f, "refine({inner:?})"),
            Schema::Coerce(inner) => write!(f, "coerce({inner:?})"),
            Schema::Ref(inner) => inner.fmt(f),
        }
    }
}

/// `Number.MAX_SAFE_INTEGER`, the bound zod puts on `.int()`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

impl Schema {
    /* -------- constructors (zod's `z.*`) -------- */

    pub fn string() -> Self {
        Schema::String(Vec::new())
    }

    pub fn number() -> Self {
        Schema::Number {
            int: false,
            checks: Vec::new(),
        }
    }

    pub fn int() -> Self {
        Schema::Number {
            int: true,
            checks: Vec::new(),
        }
    }

    pub fn boolean() -> Self {
        Schema::Boolean
    }

    pub fn unknown() -> Self {
        Schema::Unknown
    }

    pub fn literal(value: Value) -> Self {
        Schema::Literal(value)
    }

    pub fn enumeration<S: AsRef<str>>(values: &[S]) -> Self {
        Schema::Enum(
            values
                .iter()
                .map(|value| value.as_ref().to_string())
                .collect(),
        )
    }

    pub fn array(item: Schema) -> Self {
        Schema::Array {
            item: Box::new(item),
            min: None,
            max: None,
        }
    }

    pub fn record(value: Schema) -> Self {
        Schema::Record {
            key: None,
            value: Box::new(value),
        }
    }

    /// `z.record(keySchema, value)`: every key is validated (and normalised) too.
    pub fn record_keyed(key: Schema, value: Schema) -> Self {
        Schema::Record {
            key: Some(Box::new(key)),
            value: Box::new(value),
        }
    }

    pub fn loose_object(fields: Vec<Field>) -> Self {
        Schema::LooseObject(fields)
    }

    pub fn object(fields: Vec<Field>) -> Self {
        Schema::Object(fields)
    }

    pub fn optional(inner: Schema) -> Self {
        Schema::Optional(Box::new(inner))
    }

    pub fn nullable(inner: Schema) -> Self {
        Schema::Nullable(Box::new(inner))
    }

    pub fn with_default(inner: Schema, value: Value) -> Self {
        Schema::Default(Box::new(inner), js_numbers(value))
    }

    pub fn reference(schema: &'static Schema) -> Self {
        Schema::Ref(schema)
    }

    pub fn union(members: Vec<Schema>) -> Self {
        Schema::Union(members)
    }

    /// `z.discriminatedUnion(key, ...)`: each variant is an object schema
    /// without the key, which this union checks and writes first.
    pub fn discriminated_union<S: Into<String>>(
        key: &str,
        variants: Vec<(S, &'static Schema)>,
    ) -> Self {
        Schema::DiscriminatedUnion {
            key: key.to_string(),
            variants: variants
                .into_iter()
                .map(|(tag, schema)| (tag.into(), schema))
                .collect(),
        }
    }

    /// `z.coerce.number()` (or `.int()` on it): the input goes through
    /// JavaScript's `Number()` first.
    pub fn coerce(inner: Schema) -> Self {
        Schema::Coerce(Box::new(inner))
    }

    pub fn refine(inner: Schema, check: fn(&Value) -> Vec<Issue>) -> Self {
        Schema::Refine(Box::new(inner), Arc::new(check))
    }

    /// One variant of a discriminated union on its own: the variant's object
    /// with the discriminator as a literal first field (`MemoryAssessSchema`
    /// beside `MemoryToolSchema`).
    pub fn with_tag(key: &str, tag: &str, variant: &'static Schema) -> Self {
        let mut fields = vec![Field::new(
            key,
            Schema::literal(Value::String(tag.to_string())),
        )];
        fields.extend(Schema::object_fields(variant));
        Schema::Object(fields)
    }

    /// The fields of an object schema, for `flatten` (zod's `.extend`).
    pub fn object_fields(schema: &Schema) -> Vec<Field> {
        match schema {
            Schema::Object(fields) | Schema::LooseObject(fields) => fields.clone(),
            Schema::Ref(inner) => Schema::object_fields(inner),
            Schema::Refine(inner, _) => Schema::object_fields(inner),
            _ => panic!("only an object contract can be flattened"),
        }
    }

    /* -------- checks (zod's chained methods) -------- */

    fn push_string(mut self, check: StringCheck) -> Self {
        match &mut self {
            Schema::String(checks) => checks.push(check),
            _ => panic!("string rule on a non-string schema"),
        }
        self
    }

    fn push_number(mut self, check: NumberCheck) -> Self {
        match &mut self {
            Schema::Number { checks, .. } => checks.push(check),
            _ => panic!("number rule on a non-number schema"),
        }
        self
    }

    pub fn trim(self) -> Self {
        self.push_string(StringCheck::Trim)
    }

    pub fn lowercase(self) -> Self {
        self.push_string(StringCheck::Lowercase)
    }

    pub fn starts_with(self, prefix: &str) -> Self {
        self.push_string(StringCheck::StartsWith(prefix.to_string()))
    }

    /// `.regex(/pattern/flags)`. The pattern is shared with the TypeScript
    /// source, so the message quotes it exactly as zod does.
    pub fn regex(self, pattern: &str, flags: &str, message: Option<&str>) -> Self {
        let compiled = if flags.contains('i') {
            format!("(?i){pattern}")
        } else {
            pattern.to_string()
        };
        let regex = Regex::new(&compiled).expect("contract regex compiles");
        self.push_string(StringCheck::Regex {
            regex,
            display: format!("/{pattern}/{flags}"),
            message: message.map(str::to_string),
        })
    }

    pub fn positive(self) -> Self {
        self.push_number(NumberCheck::Positive)
    }

    pub fn nonnegative(self) -> Self {
        self.push_number(NumberCheck::Min(Bound {
            value: 0.0,
            message: None,
        }))
    }

    pub fn min<B: IntoBound>(self, value: B) -> Self {
        value.apply_min(self, None)
    }

    pub fn min_msg<B: IntoBound>(self, value: B, message: &str) -> Self {
        value.apply_min(self, Some(message.to_string()))
    }

    pub fn max<B: IntoBound>(self, value: B) -> Self {
        value.apply_max(self, None)
    }

    pub fn max_msg<B: IntoBound>(self, value: B, message: &str) -> Self {
        value.apply_max(self, Some(message.to_string()))
    }

    /* -------- parsing -------- */

    /// Validate and normalise `value`.
    pub fn parse(&self, value: &Value) -> Result<Value, ContractError> {
        let mut issues = Vec::new();
        let mut path = Vec::new();
        let output = self.run(Some(value), &mut path, &mut issues);
        if issues.is_empty() {
            Ok(output.unwrap_or(Value::Null))
        } else {
            Err(ContractError { issues })
        }
    }

    /// `None` input is an absent key (`undefined`); a `None` output omits it.
    fn run(
        &self,
        input: Option<&Value>,
        path: &mut Vec<PathSegment>,
        issues: &mut Vec<Issue>,
    ) -> Option<Value> {
        match self {
            Schema::Ref(inner) => inner.run(input, path, issues),
            Schema::Optional(inner) => match input {
                None => None,
                Some(value) => inner.run(Some(value), path, issues),
            },
            Schema::Nullable(inner) => match input {
                Some(Value::Null) => Some(Value::Null),
                other => inner.run(other, path, issues),
            },
            Schema::Default(inner, default) => match input {
                None => Some(default.clone()),
                Some(value) => inner.run(Some(value), path, issues),
            },
            Schema::Unknown => match input {
                None => {
                    issues.push(Issue {
                        code: IssueCode::InvalidType,
                        path: path.clone(),
                        message: "Invalid input: expected nonoptional, received undefined"
                            .to_string(),
                        fatal: true,
                    });
                    None
                }
                Some(value) => Some(value.clone()),
            },
            Schema::Boolean => match input {
                Some(Value::Bool(value)) => Some(Value::Bool(*value)),
                other => {
                    invalid_type(issues, path, "boolean", other);
                    None
                }
            },
            Schema::String(checks) => {
                let Some(Value::String(text)) = input else {
                    invalid_type(issues, path, "string", input);
                    let (min, max) = string_bounds(checks);
                    length_checks_after_abort(input, min, max, path, issues);
                    return None;
                };
                Some(Value::String(run_string(text, checks, path, issues)))
            }
            Schema::Number { int, checks } => run_number(input, *int, checks, path, issues),
            Schema::Literal(expected) => {
                if input == Some(expected) {
                    Some(expected.clone())
                } else {
                    issues.push(Issue {
                        code: IssueCode::InvalidValue,
                        fatal: true,
                        path: path.clone(),
                        message: format!("Invalid input: expected {}", js_literal(expected)),
                    });
                    None
                }
            }
            Schema::Enum(values) => match input {
                Some(Value::String(text)) if values.iter().any(|value| value == text) => {
                    Some(Value::String(text.clone()))
                }
                _ => {
                    let message = if values.len() == 1 {
                        format!("Invalid input: expected {}", js_string(&values[0]))
                    } else {
                        format!(
                            "Invalid option: expected one of {}",
                            values
                                .iter()
                                .map(|value| js_string(value))
                                .collect::<Vec<_>>()
                                .join("|")
                        )
                    };
                    issues.push(Issue {
                        code: IssueCode::InvalidValue,
                        path: path.clone(),
                        message,
                        fatal: true,
                    });
                    None
                }
            },
            Schema::Array { item, min, max } => {
                let Some(Value::Array(items)) = input else {
                    invalid_type(issues, path, "array", input);
                    length_checks_after_abort(input, min.as_ref(), max.as_ref(), path, issues);
                    return None;
                };
                // zod checks the upper bound before reading the elements and
                // stops there, so an oversized array costs nothing to reject.
                if let Some(max) = max {
                    if items.len() > max.value {
                        issues.push(Issue {
                            code: IssueCode::TooBig,
                            fatal: true,
                            path: path.clone(),
                            message: max.message.clone().unwrap_or_else(|| {
                                format!("Too big: expected array to have <={} items", max.value)
                            }),
                        });
                        return None;
                    }
                }
                let mut output = Vec::with_capacity(items.len());
                for (index, value) in items.iter().enumerate() {
                    path.push(PathSegment::Index(index));
                    let parsed = item.run(Some(value), path, issues);
                    path.pop();
                    output.push(parsed.unwrap_or(Value::Null));
                }
                if let Some(min) = min {
                    if items.len() < min.value {
                        issues.push(Issue {
                            code: IssueCode::TooSmall,
                            fatal: false,
                            path: path.clone(),
                            message: min.message.clone().unwrap_or_else(|| {
                                format!("Too small: expected array to have >={} items", min.value)
                            }),
                        });
                    }
                }
                Some(Value::Array(output))
            }
            Schema::Record {
                key: key_schema,
                value: value_schema,
            } => {
                let Some(Value::Object(map)) = input else {
                    invalid_type(issues, path, "record", input);
                    return None;
                };
                let mut output = Map::new();
                for (key, value) in map {
                    path.push(PathSegment::Key(key.clone()));
                    let mut key = key.clone();
                    if let Some(key_schema) = key_schema {
                        let mut key_issues = Vec::new();
                        match key_schema.run(
                            Some(&Value::String(key.clone())),
                            &mut Vec::new(),
                            &mut key_issues,
                        ) {
                            Some(Value::String(normalized)) if key_issues.is_empty() => {
                                key = normalized
                            }
                            _ => {
                                issues.push(Issue {
                                    code: IssueCode::InvalidKey,
                                    fatal: true,
                                    path: path.clone(),
                                    message: "Invalid key in record".to_string(),
                                });
                                path.pop();
                                continue;
                            }
                        }
                    }
                    if let Some(parsed) = value_schema.run(Some(value), path, issues) {
                        output.insert(key, parsed);
                    }
                    path.pop();
                }
                Some(Value::Object(output))
            }
            Schema::LooseObject(fields) => {
                let Some(Value::Object(map)) = input else {
                    invalid_type(issues, path, "object", input);
                    return None;
                };
                let mut output = run_fields(fields, map, path, issues);
                for (key, value) in map {
                    if !fields.iter().any(|field| field.name == *key) {
                        output.insert(key.clone(), value.clone());
                    }
                }
                Some(Value::Object(output))
            }
            Schema::Object(fields) => {
                let Some(Value::Object(map)) = input else {
                    invalid_type(issues, path, "object", input);
                    return None;
                };
                Some(Value::Object(run_fields(fields, map, path, issues)))
            }
            Schema::DiscriminatedUnion { key, variants } => {
                let Some(Value::Object(map)) = input else {
                    invalid_type(issues, path, "object", input);
                    return None;
                };
                let tag = map.get(key).and_then(Value::as_str);
                let Some((tag, variant)) =
                    variants.iter().find(|(name, _)| Some(name.as_str()) == tag)
                else {
                    let mut at = path.clone();
                    at.push(PathSegment::Key(key.clone()));
                    let expected = variants
                        .iter()
                        .map(|(name, _)| format!("'{name}'"))
                        .collect::<Vec<_>>()
                        .join(" | ");
                    issues.push(Issue {
                        code: IssueCode::InvalidUnion,
                        fatal: true,
                        path: at,
                        message: format!("Invalid discriminator value. Expected {expected}"),
                    });
                    return None;
                };
                let mut output = Map::new();
                output.insert(key.clone(), Value::String(tag.clone()));
                if let Some(Value::Object(rest)) =
                    variant.run(Some(&Value::Object(map.clone())), path, issues)
                {
                    output.extend(rest);
                }
                Some(Value::Object(output))
            }
            Schema::Union(members) => {
                for member in members {
                    let mut attempt = Vec::new();
                    let parsed = member.run(input, path, &mut attempt);
                    if attempt.is_empty() {
                        return parsed;
                    }
                }
                issues.push(Issue {
                    code: IssueCode::InvalidUnion,
                    path: path.clone(),
                    message: "Invalid input".to_string(),
                    fatal: true,
                });
                None
            }
            Schema::Coerce(inner) => {
                let number = js_to_number(input);
                if !number.is_finite() {
                    let received = if number.is_nan() { "NaN" } else { "Infinity" };
                    issues.push(Issue {
                        code: IssueCode::InvalidType,
                        fatal: true,
                        path: path.clone(),
                        message: format!("Invalid input: expected number, received {received}"),
                    });
                    return None;
                }
                inner.run(Some(&json_number(number)), path, issues)
            }
            Schema::Refine(inner, check) => {
                let before = issues.len();
                let output = inner.run(input, path, issues);
                // Like zod, a refinement still runs after failed checks, but not
                // after a type-level failure.
                if !issues[before..].iter().any(|issue| issue.fatal) {
                    if let Some(value) = &output {
                        for mut issue in check(value) {
                            let mut full = path.clone();
                            full.append(&mut issue.path);
                            issue.path = full;
                            issues.push(issue);
                        }
                    }
                }
                output
            }
        }
    }
}

fn run_fields(
    fields: &[Field],
    map: &Map<String, Value>,
    path: &mut Vec<PathSegment>,
    issues: &mut Vec<Issue>,
) -> Map<String, Value> {
    let mut output = Map::new();
    for field in fields {
        path.push(PathSegment::Key(field.name.clone()));
        if let Some(value) = field.schema.run(map.get(&field.name), path, issues) {
            output.insert(field.name.clone(), value);
        }
        path.pop();
    }
    output
}

fn run_string(
    text: &str,
    checks: &[StringCheck],
    path: &[PathSegment],
    issues: &mut Vec<Issue>,
) -> String {
    let mut value = text.to_string();
    for check in checks {
        match check {
            StringCheck::Trim => value = js_trim(&value).to_string(),
            StringCheck::Lowercase => value = value.to_lowercase(),
            StringCheck::Min(bound) => {
                if value.chars().count() < bound.value {
                    issues.push(Issue {
                        code: IssueCode::TooSmall,
                        fatal: false,
                        path: path.to_vec(),
                        message: bound.message.clone().unwrap_or_else(|| {
                            format!(
                                "Too small: expected string to have >={} characters",
                                bound.value
                            )
                        }),
                    });
                }
            }
            StringCheck::Max(bound) => {
                if value.chars().count() > bound.value {
                    issues.push(Issue {
                        code: IssueCode::TooBig,
                        fatal: false,
                        path: path.to_vec(),
                        message: bound.message.clone().unwrap_or_else(|| {
                            format!(
                                "Too big: expected string to have <={} characters",
                                bound.value
                            )
                        }),
                    });
                }
            }
            StringCheck::Regex {
                regex,
                display,
                message,
            } => {
                if !regex.is_match(&value) {
                    issues.push(Issue {
                        code: IssueCode::InvalidFormat,
                        fatal: false,
                        path: path.to_vec(),
                        message: message.clone().unwrap_or_else(|| {
                            format!("Invalid string: must match pattern {display}")
                        }),
                    });
                }
            }
            StringCheck::StartsWith(prefix) => {
                if !value.starts_with(prefix.as_str()) {
                    issues.push(Issue {
                        code: IssueCode::InvalidFormat,
                        fatal: false,
                        path: path.to_vec(),
                        message: format!("Invalid string: must start with {}", js_string(prefix)),
                    });
                }
            }
        }
    }
    value
}

fn string_bounds(checks: &[StringCheck]) -> (Option<&Bound<usize>>, Option<&Bound<usize>>) {
    let min = checks.iter().find_map(|check| match check {
        StringCheck::Min(bound) => Some(bound),
        _ => None,
    });
    let max = checks.iter().find_map(|check| match check {
        StringCheck::Max(bound) => Some(bound),
        _ => None,
    });
    (min, max)
}

/// zod's length checks carry a `when` guard instead of stopping at a failed
/// type check: they still run on whatever raw input has a `length`, worded by
/// that input's own type ("expected string to have …" on an array schema).
fn length_checks_after_abort(
    input: Option<&Value>,
    min: Option<&Bound<usize>>,
    max: Option<&Bound<usize>>,
    path: &[PathSegment],
    issues: &mut Vec<Issue>,
) {
    let (length, origin, unit) = match input {
        Some(Value::String(text)) => (text.chars().count(), "string", "characters"),
        Some(Value::Array(items)) => (items.len(), "array", "items"),
        _ => return,
    };
    if let Some(min) = min {
        if length < min.value {
            issues.push(Issue {
                code: IssueCode::TooSmall,
                fatal: false,
                path: path.to_vec(),
                message: min.message.clone().unwrap_or_else(|| {
                    format!(
                        "Too small: expected {origin} to have >={} {unit}",
                        min.value
                    )
                }),
            });
        }
    }
    if let Some(max) = max {
        if length > max.value {
            issues.push(Issue {
                code: IssueCode::TooBig,
                fatal: false,
                path: path.to_vec(),
                message: max.message.clone().unwrap_or_else(|| {
                    format!("Too big: expected {origin} to have <={} {unit}", max.value)
                }),
            });
        }
    }
}

fn run_number(
    input: Option<&Value>,
    int: bool,
    checks: &[NumberCheck],
    path: &[PathSegment],
    issues: &mut Vec<Issue>,
) -> Option<Value> {
    let Some(Value::Number(number)) = input else {
        invalid_type(issues, path, "number", input);
        return None;
    };
    let value = number.as_f64().unwrap_or(f64::NAN);
    if int {
        if value.fract() != 0.0 || !value.is_finite() {
            issues.push(Issue {
                code: IssueCode::InvalidType,
                path: path.to_vec(),
                message: "Invalid input: expected int, received number".to_string(),
                fatal: true,
            });
            return None;
        }
        // Out of the safe range is reported but does not stop the bounds below.
        if value > MAX_SAFE_INTEGER {
            issues.push(Issue {
                code: IssueCode::TooBig,
                path: path.to_vec(),
                message: "Too big: expected int to be <=9007199254740991".to_string(),
                fatal: false,
            });
        } else if value < -MAX_SAFE_INTEGER {
            issues.push(Issue {
                code: IssueCode::TooSmall,
                path: path.to_vec(),
                message: "Too small: expected int to be >=-9007199254740991".to_string(),
                fatal: false,
            });
        }
    }
    for check in checks {
        match check {
            NumberCheck::Min(bound) if value < bound.value => issues.push(Issue {
                code: IssueCode::TooSmall,
                fatal: false,
                path: path.to_vec(),
                message: bound.message.clone().unwrap_or_else(|| {
                    format!(
                        "Too small: expected number to be >={}",
                        js_number(bound.value)
                    )
                }),
            }),
            NumberCheck::Max(bound) if value > bound.value => issues.push(Issue {
                code: IssueCode::TooBig,
                fatal: false,
                path: path.to_vec(),
                message: bound.message.clone().unwrap_or_else(|| {
                    format!(
                        "Too big: expected number to be <={}",
                        js_number(bound.value)
                    )
                }),
            }),
            NumberCheck::Positive if value <= 0.0 => issues.push(Issue {
                code: IssueCode::TooSmall,
                path: path.to_vec(),
                message: "Too small: expected number to be >0".to_string(),
                fatal: false,
            }),
            _ => {}
        }
    }
    Some(Value::Number(number.clone()))
}

/// Bounds for strings and arrays are lengths; for numbers they are values.
pub trait IntoBound {
    fn apply_min(self, schema: Schema, message: Option<String>) -> Schema;
    fn apply_max(self, schema: Schema, message: Option<String>) -> Schema;
}

impl IntoBound for usize {
    fn apply_min(self, schema: Schema, message: Option<String>) -> Schema {
        match schema {
            Schema::String(mut checks) => {
                checks.push(StringCheck::Min(Bound {
                    value: self,
                    message,
                }));
                Schema::String(checks)
            }
            Schema::Array { item, max, .. } => Schema::Array {
                item,
                min: Some(Bound {
                    value: self,
                    message,
                }),
                max,
            },
            Schema::Number { .. } => (self as f64).apply_min(schema, message),
            _ => panic!("min on a schema without a length"),
        }
    }

    fn apply_max(self, schema: Schema, message: Option<String>) -> Schema {
        match schema {
            Schema::String(mut checks) => {
                checks.push(StringCheck::Max(Bound {
                    value: self,
                    message,
                }));
                Schema::String(checks)
            }
            Schema::Array { item, min, .. } => Schema::Array {
                item,
                min,
                max: Some(Bound {
                    value: self,
                    message,
                }),
            },
            Schema::Number { .. } => (self as f64).apply_max(schema, message),
            _ => panic!("max on a schema without a length"),
        }
    }
}

impl IntoBound for f64 {
    fn apply_min(self, schema: Schema, message: Option<String>) -> Schema {
        schema.push_number(NumberCheck::Min(Bound {
            value: self,
            message,
        }))
    }

    fn apply_max(self, schema: Schema, message: Option<String>) -> Schema {
        schema.push_number(NumberCheck::Max(Bound {
            value: self,
            message,
        }))
    }
}

/* ------------------------------------------------------------------ */
/* JavaScript semantics                                                */
/* ------------------------------------------------------------------ */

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

fn invalid_type(
    issues: &mut Vec<Issue>,
    path: &[PathSegment],
    expected: &str,
    input: Option<&Value>,
) {
    issues.push(Issue {
        code: IssueCode::InvalidType,
        fatal: true,
        path: path.to_vec(),
        message: format!(
            "Invalid input: expected {expected}, received {}",
            received(input)
        ),
    });
}

/// `Number(value)` for a JSON value (`undefined` is a missing key).
pub fn js_to_number(value: Option<&Value>) -> f64 {
    match value {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(Value::Number(number)) => number.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(text)) => js_string_to_number(text),
        Some(Value::Array(items)) => match items.as_slice() {
            [] => 0.0,
            [single] if !single.is_array() && !single.is_object() => js_to_number(Some(single)),
            _ => f64::NAN,
        },
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// `Number(text)`: whitespace-trimmed, empty is 0, `0x`/`0o`/`0b` prefixes,
/// `Infinity`, otherwise the whole string must be a decimal literal.
pub fn js_string_to_number(text: &str) -> f64 {
    let text = js_trim(text);
    if text.is_empty() {
        return 0.0;
    }
    let radix = |digits: &str, radix: u32| {
        u64::from_str_radix(digits, radix)
            .map(|value| value as f64)
            .unwrap_or(f64::NAN)
    };
    let lower = text.to_ascii_lowercase();
    if let Some(digits) = lower.strip_prefix("0x") {
        return radix(digits, 16);
    }
    if let Some(digits) = lower.strip_prefix("0o") {
        return radix(digits, 8);
    }
    if let Some(digits) = lower.strip_prefix("0b") {
        return radix(digits, 2);
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Rust also accepts `inf` and `nan`; JavaScript does not.
    let decimal = text
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
    if !decimal {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// Integral floats as JavaScript writes them (`0`, not `0.0`), throughout a value.
fn js_numbers(value: Value) -> Value {
    match value {
        Value::Number(number) if number.is_f64() => {
            json_number(number.as_f64().unwrap_or(f64::NAN))
        }
        Value::Array(items) => Value::Array(items.into_iter().map(js_numbers).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, item)| (key, js_numbers(item)))
                .collect(),
        ),
        other => other,
    }
}

fn json_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() <= MAX_SAFE_INTEGER {
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

/// `String.prototype.length`: UTF-16 code units, not bytes or scalars.
pub fn js_length(value: &str) -> usize {
    value.encode_utf16().count()
}

/// Whitespace as `String.prototype.trim` defines it (ECMAScript WhiteSpace and
/// LineTerminator), which differs from Rust's `char::is_whitespace` on U+FEFF
/// and U+0085.
pub fn js_is_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{FEFF}'
            | '\u{000A}'
            | '\u{000D}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

/// `String.prototype.trim`.
pub fn js_trim(value: &str) -> &str {
    value.trim_matches(js_is_whitespace)
}

/// A number as JavaScript prints it (`1`, `0.5`, `1e+21`).
pub fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn js_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

fn js_literal(value: &Value) -> String {
    match value {
        Value::String(text) => js_string(text),
        Value::Number(number) => js_number(number.as_f64().unwrap_or(f64::NAN)),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn first(schema: &Schema, value: Value) -> (Vec<PathSegment>, String) {
        let err = schema.parse(&value).expect_err("should fail");
        (err.issues[0].path.clone(), err.issues[0].message.clone())
    }

    #[test]
    fn trims_before_checking_length_and_counts_code_points() {
        // zod 4 measures string bounds in code points, not UTF-16 units.
        let schema = Schema::string().trim().min(1).max(3);
        assert_eq!(
            first(&schema, json!("   ")).1,
            "Too small: expected string to have >=1 characters"
        );
        assert_eq!(schema.parse(&json!("  ab ")).unwrap(), json!("ab"));
        assert!(Schema::string().max(3).parse(&json!("😀😀😀")).is_ok());
        assert_eq!(
            first(&Schema::string().max(3), json!("😀😀😀😀")).1,
            "Too big: expected string to have <=3 characters"
        );
    }

    #[test]
    fn objects_strip_unknown_keys_apply_defaults_and_keep_shape_order() {
        let schema = Schema::object(vec![
            Field::new("b", Schema::string()),
            Field::new("a", Schema::with_default(Schema::string(), json!("d"))),
            Field::new("c", Schema::optional(Schema::string())),
        ]);
        let out = schema.parse(&json!({ "z": 1, "b": "x" })).unwrap();
        assert_eq!(serde_json::to_string(&out).unwrap(), r#"{"b":"x","a":"d"}"#);
        assert_eq!(
            first(&schema, json!({})),
            (
                vec!["b".into()],
                "Invalid input: expected string, received undefined".into()
            )
        );
    }

    #[test]
    fn oversized_arrays_report_only_the_bound() {
        let schema = Schema::array(Schema::string().min(2)).max(1);
        let err = schema.parse(&json!(["a", "b"])).unwrap_err();
        assert_eq!(err.issues.len(), 1);
        assert_eq!(
            err.issues[0].message,
            "Too big: expected array to have <=1 items"
        );
    }

    #[test]
    fn enums_and_literals_quote_like_zod() {
        assert_eq!(
            first(&Schema::enumeration(&["a", "b"]), json!("c")).1,
            r#"Invalid option: expected one of "a"|"b""#
        );
        assert_eq!(
            first(&Schema::enumeration(&["x"]), json!("c")).1,
            r#"Invalid input: expected "x""#
        );
        assert_eq!(
            first(&Schema::literal(json!(true)), json!(false)).1,
            "Invalid input: expected true"
        );
    }

    #[test]
    fn integers_abort_on_fractions() {
        let schema = Schema::int().min(1.0).max(8.0);
        let err = schema.parse(&json!(0.5)).unwrap_err();
        assert_eq!(err.issues.len(), 1);
        assert_eq!(
            err.issues[0].message,
            "Invalid input: expected int, received number"
        );
        assert_eq!(
            first(&schema, json!(9)).1,
            "Too big: expected number to be <=8"
        );
    }
}
