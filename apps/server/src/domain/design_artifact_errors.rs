//! A design turn's output as the stage engine reads it: the questions it
//! stopped on, or its artifact repaired of the shape slips models make and
//! validated, with a readable account of what did not match. Port of
//! `apps/plugin-host/src/domain/design-artifact-errors.ts`.

use autopilot_contracts::design_review::{DesignArtifact, DesignQuestionsOutput};
use autopilot_contracts::js;
use autopilot_contracts::schema::{Contract, Issue, IssueCode, PathSegment};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::LazyLock;

const EXAMPLES: usize = 3;
const DETAIL_LINES: usize = 40;
const REPLY_LIMIT: usize = 4000;

/// `["options", 0, "annotations"]` reads as `options[0].annotations`.
fn issue_path(path: &[PathSegment]) -> String {
    let mut out = String::new();
    for part in path {
        match part {
            PathSegment::Index(index) => out.push_str(&format!("[{index}]")),
            PathSegment::Key(key) if out.is_empty() => out.push_str(key),
            PathSegment::Key(key) => out.push_str(&format!(".{key}")),
        }
    }
    if out.is_empty() { "the artifact".into() } else { out }
}

fn type_name(name: &str) -> String {
    match name {
        "array" => "a list",
        "object" => "an object",
        "string" => "text",
        "number" => "a number",
        "boolean" => "true or false",
        other => other,
    }
    .to_string()
}

fn capture<'a>(pattern: &Regex, text: &'a str) -> Option<&'a str> {
    pattern.captures(text).and_then(|captures| captures.get(1)).map(|found| found.as_str())
}

static RECEIVED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"received (\w+)").expect("pattern"));
static EXPECTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"expected (\w+)").expect("pattern"));
static BOUND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[<>]=?(\d+)").expect("pattern"));
static INVALID_INPUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^Invalid input:?\s*").expect("pattern"));

/// The values an enum or literal issue lists, read back from zod's sentence.
fn issue_values(message: &str) -> Vec<String> {
    let Some((_, listed)) = message.split_once("expected ") else { return Vec::new() };
    let listed = listed.strip_prefix("one of ").unwrap_or(listed);
    listed
        .split('|')
        .map(|value| match serde_json::from_str::<Value>(value) {
            Ok(Value::String(text)) => text,
            Ok(other) => js::to_string(Some(&other)).unwrap_or_else(|| "null".into()),
            Err(_) => value.to_string(),
        })
        .collect()
}

fn describe_issue(issue: &Issue) -> String {
    let message = issue.message.as_str();
    let received = capture(&RECEIVED, message);
    let origin = capture(&EXPECTED, message);
    let bound = capture(&BOUND, message).unwrap_or_default();
    match issue.code {
        IssueCode::InvalidType => {
            if received == Some("undefined") {
                return "is missing".into();
            }
            let expected = origin.unwrap_or_default();
            format!("should be {}{}", type_name(expected), received.map(|received| format!(", not {}", type_name(received))).unwrap_or_default())
        }
        IssueCode::TooSmall => {
            if origin == Some("string") && bound.parse::<f64>().unwrap_or(0.0) <= 1.0 {
                return "is empty".into();
            }
            format!("is too short (at least {bound}{})", if origin == Some("array") { " items" } else { "" })
        }
        IssueCode::TooBig => format!("is too long (at most {bound}{})", if origin == Some("array") { " items" } else { " characters" }),
        IssueCode::InvalidValue => {
            let values = issue_values(message);
            if values.is_empty() { message.to_string() } else { format!("must be one of {}", values.join(", ")) }
        }
        _ => {
            let replaced = INVALID_INPUT.replace(message, "is invalid: ").to_string();
            replaced.strip_suffix(": ").map(str::to_string).unwrap_or(replaced)
        }
    }
}

/// `artifactValidationMessage`: one summary sentence with a few distinct
/// examples, then one line per problem, never zod's JSON.
pub fn artifact_validation_message(issues: &[Issue]) -> String {
    static INDEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\d+\]").expect("pattern"));
    let lines: Vec<String> = issues.iter().map(|issue| format!("{} {}", issue_path(&issue.path), describe_issue(issue))).collect();
    let mut seen = HashSet::new();
    let mut examples: Vec<&str> = Vec::new();
    for (index, issue) in issues.iter().enumerate() {
        let shape = format!("{} {}", INDEX.replace_all(&issue_path(&issue.path), "[]"), describe_issue(issue));
        if seen.contains(&shape) || examples.len() >= EXAMPLES {
            continue;
        }
        seen.insert(shape);
        examples.push(&lines[index]);
    }
    let count = if issues.len() == 1 { "1 problem".to_string() } else { format!("{} problems", issues.len()) };
    let summary = format!("The design agent's output didn't match the expected format: {count}, e.g. {}.", examples.join("; "));
    let mut details: Vec<String> = lines.iter().take(DETAIL_LINES).cloned().collect();
    if lines.len() > DETAIL_LINES {
        details.push(format!("…and {} more.", lines.len() - DETAIL_LINES));
    }
    format!("{summary}\n\n{}", details.iter().map(|line| format!("- {line}")).collect::<Vec<_>>().join("\n"))
}

/// `parseHarnessQuestions`: the questions a turn stopped on, `None` when it
/// produced an artifact. No output file with a final reply is one free-text
/// question; an invalid questions file is refused like an artifact.
pub fn parse_harness_questions(raw: Option<&Value>, reply: Option<&str>) -> Result<Option<Vec<Value>>, String> {
    let raw = raw.filter(|raw| !raw.is_null());
    let Some(raw) = raw else {
        let text = js::trim(reply.unwrap_or_default());
        if text.is_empty() {
            return Ok(None);
        }
        let prompt = if js::length(text) > REPLY_LIMIT { format!("{}…", js::slice(text, 0, REPLY_LIMIT)) } else { text.to_string() };
        return Ok(Some(vec![json!({ "id": "reply", "prompt": prompt })]));
    };
    let Value::Object(map) = raw else { return Ok(None) };
    if !map.contains_key("questions") || map.contains_key("body") {
        return Ok(None);
    }
    let parsed = DesignQuestionsOutput::schema().parse(raw).map_err(|err| artifact_validation_message(&err.issues))?;
    let mut ids = HashSet::new();
    let questions = parsed["questions"].as_array().cloned().unwrap_or_default();
    Ok(Some(
        questions
            .into_iter()
            .enumerate()
            .map(|(index, mut question)| {
                let own = question["id"].as_str().unwrap_or_default().to_string();
                let id = if ids.contains(&own) { format!("{own}-{}", index + 1) } else { own };
                ids.insert(id.clone());
                question["id"] = json!(id);
                question
            })
            .collect(),
    ))
}

/// The platform attaches these after validation.
const PLATFORM_KEYS: [&str; 2] = ["grounding", "currentState"];

fn note_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) if items.iter().all(Value::is_string) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"),
        other => js::stringify(other),
    }
}

/// `{ spec: "…", acceptance: ["…"] }` or `["…"]` become `{ id, target, note }` entries.
fn normalize_annotations(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Array(map.iter().map(|(key, note)| json!({ "id": key, "target": key, "note": note_text(note) })).collect()),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .enumerate()
                .map(|(index, entry)| match entry {
                    Value::String(text) => json!({ "id": format!("a{}", index + 1), "target": "spec", "note": text }),
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// A string or nothing where a list belongs becomes the list it meant.
fn listify(map: &mut Map<String, Value>, key: &str) {
    match map.get(key) {
        None | Some(Value::Null) => {
            map.insert(key.into(), json!([]));
        }
        Some(Value::String(text)) => {
            let text = text.clone();
            map.insert(key.into(), json!([text]));
        }
        _ => {}
    }
}

fn normalize_impact(value: &Value) -> Value {
    let Value::Object(map) = value else { return value.clone() };
    let mut out = map.clone();
    for key in ["reuse", "change", "add"] {
        listify(&mut out, key);
    }
    Value::Object(out)
}

fn normalize_entry(entry: &Value, extra: impl Fn(&mut Map<String, Value>)) -> Value {
    let Value::Object(map) = entry else { return entry.clone() };
    let mut out = map.clone();
    if let Some(annotations) = out.get("annotations").cloned() {
        out.insert("annotations".into(), normalize_annotations(&annotations));
    }
    if let Some(impact) = out.get("impact").cloned() {
        out.insert("impact".into(), normalize_impact(&impact));
    }
    extra(&mut out);
    Value::Object(out)
}

/// `normalizeHarnessArtifact`: repairs the unambiguous shape slips so they
/// don't fail the run. Missing content is never invented.
fn normalize_harness_artifact(raw: &Value) -> Value {
    let Value::Object(map) = raw else { return raw.clone() };
    let kept: Map<String, Value> = map.iter().filter(|(key, _)| !PLATFORM_KEYS.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect();
    let mut out = match normalize_entry(&Value::Object(kept), |_| {}) {
        Value::Object(out) => out,
        _ => unreachable!("an object stays an object"),
    };
    if let Some(Value::Array(directions)) = out.get("directions").cloned() {
        let directions = directions.iter().map(|direction| normalize_entry(direction, |entry| listify(entry, "tradeoffs"))).collect();
        out.insert("directions".into(), Value::Array(directions));
    }
    if let Some(Value::Array(options)) = out.get("options").cloned() {
        out.insert("options".into(), Value::Array(options.iter().map(|option| normalize_entry(option, |_| {})).collect()));
    }
    Value::Object(out)
}

/// `parseHarnessArtifact`: the artifact after repairing shape slips, or why it was refused.
pub fn parse_harness_artifact(raw: &Value) -> Result<Value, String> {
    DesignArtifact::schema().parse(&normalize_harness_artifact(raw)).map_err(|err| artifact_validation_message(&err.issues))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issues_read_as_sentences() {
        let error = parse_harness_artifact(&json!({ "kind": "spec", "format": "pdf", "title": "", "directions": [{ "id": "a" }] })).unwrap_err();
        assert!(error.starts_with("The design agent's output didn't match the expected format: "), "{error}");
        assert!(error.contains("- format must be one of markdown, html"), "{error}");
        assert!(error.contains("- title is empty"), "{error}");
        assert!(error.contains("- body is missing"), "{error}");
        assert!(error.contains("- directions[0].name is missing"), "{error}");
    }

    #[test]
    fn slips_are_repaired() {
        let parsed = parse_harness_artifact(&json!({
            "kind": "directions", "format": "markdown", "title": "T", "body": "B", "grounding": { "x": 1 },
            "directions": [{ "id": "d1", "name": "N", "summary": "S", "bestFor": "B", "tradeoffs": "one", "impact": { "reuse": "Button" } }],
            "annotations": { "flow": ["a", "b"] },
        }))
        .unwrap();
        assert_eq!(parsed["directions"][0]["tradeoffs"], json!(["one"]));
        assert_eq!(parsed["directions"][0]["impact"], json!({ "reuse": ["Button"], "change": [], "add": [] }));
        assert_eq!(parsed["annotations"], json!([{ "id": "flow", "target": "flow", "note": "a\nb" }]));
        assert!(parsed.get("grounding").is_none());
    }

    #[test]
    fn questions_and_replies() {
        assert_eq!(parse_harness_questions(None, Some("  Which?  ")).unwrap(), Some(vec![json!({ "id": "reply", "prompt": "Which?" })]));
        assert_eq!(parse_harness_questions(None, Some(" ")).unwrap(), None);
        assert_eq!(parse_harness_questions(Some(&json!({ "body": "x", "questions": [] })), None).unwrap(), None);
        let asked = parse_harness_questions(Some(&json!({ "questions": [{ "id": "q", "prompt": "A" }, { "id": "q", "prompt": "B" }] })), None).unwrap().unwrap();
        assert_eq!(asked[1]["id"], "q-2");
        assert!(parse_harness_questions(Some(&json!({ "questions": [] })), None).unwrap_err().contains("questions is too short (at least 1 items)"));
    }
}
