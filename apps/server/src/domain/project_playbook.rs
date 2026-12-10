use std::collections::HashMap;
use std::sync::LazyLock;

use autopilot_contracts::js;
use regex::Regex;
use serde_json::{json, Map, Value};

const PLAYBOOK_KEY: &str = "playbook";
const RECORDED_KEY: &str = "recorded";
const PLAYBOOK_COMMAND_FIELDS: &[&str] = &[
    "toolchains",
    "setup",
    "run",
    "runFake",
    "runReal",
    "build",
    "test",
    "capture",
];
const MAX_RECORDED_COMMAND: usize = autopilot_contracts::planning::PLAYBOOK_MAX_COMMAND;
const PM_FIELDS: &[&str] = &[
    "toolchains",
    "setup",
    "run",
    "runFake",
    "runReal",
    "build",
    "test",
    "capture",
    "rules",
];
const HISTORY_KEY: &str = "history";
const BASIS_KEY: &str = "basis";
const MAX_HISTORY: usize = 20;
const MAX_HISTORY_BEFORE: usize = 500;
const RECENT_CHANGES: usize = 5;
const MAX_RECORDED_NOTE: usize = 1_000;
const FIELDS: &[&str] = &[
    "toolchains", "setup", "run", "runFake", "runReal", "build", "test", "capture", "captureFallback", "captureSurface", "captureRoute", "rules",
    // The release runbook: read only into a release run's brief, never into the playbook prompt.
    "release",
];
const MAX_FIELD: usize = 20_000;

/// Trimmed and capped; a blank entry is absent.
pub fn project_playbook(configuration: &Value) -> HashMap<&'static str, String> {
    let parsed;
    let value = match configuration {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(value) => {
                parsed = value;
                &parsed
            }
            Err(_) => return HashMap::new(),
        },
        other => other,
    };
    let Some(raw) = value.get(PLAYBOOK_KEY).and_then(Value::as_object) else { return HashMap::new() };
    FIELDS
        .iter()
        .filter_map(|field| {
            let text = js::trim(raw.get(*field)?.as_str()?);
            (!text.is_empty()).then(|| (*field, js::truncate(text, MAX_FIELD)))
        })
        .collect()
}

pub struct RecordSource<'a> {
    pub by: &'a str,
    pub run_id: &'a str,
    pub workstream_id: &'a str,
    pub at: &'a str,
}

pub struct RecordedEntry {
    pub configuration: Value,
    pub field: String,
    pub replaced: bool,
}

/// An object, or JSON text of one; anything else is empty.
fn as_object(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::String(text)) => match serde_json::from_str(text) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

static SECRET_PATTERNS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"-----BEGIN [A-Z ]*PRIVATE KEY-----", "a private key"),
        (r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|\bgithub_pat_[A-Za-z0-9_]{20,}|\bglpat-[A-Za-z0-9_-]{20,}", "a forge token"),
        (r"\bsk-[A-Za-z0-9_-]{20,}|\bAKIA[0-9A-Z]{16}\b|\bxox[baprs]-[A-Za-z0-9-]{10,}", "an API key"),
        (r"://[^/\s:@]+:[^/\s@]+@", "a password inside a URL"),
        (r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{20,}", "a bearer token"),
        (r"\b[A-Fa-f0-9]{40,}\b", "a long hex secret"),
    ]
    .into_iter()
    .map(|(pattern, what)| (Regex::new(pattern).expect("secret pattern"), what))
    .collect()
});
static SECRET_ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b[A-Za-z0-9_]*(?:secret|token|passw(?:or)?d|api[_-]?key|credential|private[_-]?key)[A-Za-z0-9_]*\s*[=:]\s*["']?([A-Za-z0-9+/=_.\-]{12,})"#).expect("secret assignment pattern")
});

/// What a credential value looks like in `text`, or `None`: the playbook is read by every run and shown in settings.
pub fn secret_problem(text: &str) -> Option<String> {
    let found = SECRET_PATTERNS
        .iter()
        .find(|(pattern, _)| pattern.is_match(text))
        .map(|(_, what)| *what)
        .or_else(|| {
            SECRET_ASSIGNMENT
                .captures_iter(text)
                .any(|captured| captured[1].chars().any(|c| c.is_ascii_digit()))
                .then_some("a value assigned to a secret")
        })?;
    Some(format!("The playbook holds no credential values, and this looks like {found}. Name the variable or the credential store entry instead."))
}

fn push_history(
    playbook: &mut Map<String, Value>,
    field: &str,
    change: &str,
    by: &str,
    reference: &str,
    at: &str,
    before: Option<&str>,
    after: Option<&str>,
) {
    let mut entry = json!({ "field": field, "change": change, "by": by, "at": at });
    if !reference.is_empty() {
        entry["ref"] = json!(reference);
    }
    if let Some(before) = before
        .map(js::trim)
        .filter(|before| !before.is_empty() && secret_problem(before).is_none())
    {
        entry["before"] = json!(js::truncate(before, MAX_HISTORY_BEFORE));
    }
    if let Some(after) = after.map(js::trim).filter(|after| !after.is_empty() && secret_problem(after).is_none()) {
        entry["after"] = json!(js::truncate(after, MAX_HISTORY_BEFORE));
    }
    let mut history = match playbook.get(HISTORY_KEY) {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    history.push(entry);
    let excess = history.len().saturating_sub(MAX_HISTORY);
    history.drain(..excess);
    playbook.insert(HISTORY_KEY.into(), Value::Array(history));
}

pub fn entry_current(configuration: &Value, field: &str) -> String {
    entry_text(&as_object(as_object(Some(configuration)).get(PLAYBOOK_KEY)), field)
}

fn entry_text(playbook: &Map<String, Value>, field: &str) -> String {
    playbook
        .get(field)
        .and_then(Value::as_str)
        .map(|text| js::trim(text).to_string())
        .unwrap_or_default()
}

/// The configuration with one command entry an agent worked out, or why it is refused.
pub fn record_playbook_entry(configuration: Option<&Value>, input: &Map<String, Value>, source: &RecordSource) -> Result<RecordedEntry, String> {
    let field = js::trim(&js::to_string(input.get("field")).unwrap_or_default()).to_string();
    if !PLAYBOOK_COMMAND_FIELDS.contains(&field.as_str()) {
        return Err(format!("Unknown playbook entry \"{field}\". An agent can record: {}.", PLAYBOOK_COMMAND_FIELDS.join(", ")));
    }
    let command = js::trim(&js::to_string(input.get("command")).unwrap_or_default()).to_string();
    if command.is_empty() {
        return Err("Give the command to record (--command).".into());
    }
    if js::length(&command) > MAX_RECORDED_COMMAND {
        return Err(format!("The command is longer than {MAX_RECORDED_COMMAND} characters."));
    }
    if field == "capture" && !command.contains("{out}") {
        return Err("A capture command must contain {out}, the PNG it writes ({route} is the screen to show).".into());
    }
    let note = js::truncate(
        js::trim(&js::to_string(input.get("note")).unwrap_or_default()),
        MAX_RECORDED_NOTE,
    );
    if let Some(problem) = secret_problem(&command).or_else(|| secret_problem(&note)) {
        return Err(problem);
    }
    let mut next = as_object(configuration);
    let mut playbook = as_object(next.get(PLAYBOOK_KEY));
    let before = entry_text(&playbook, &field);
    let replaced = !before.is_empty();
    push_history(
        &mut playbook,
        &field,
        if replaced { "replaced" } else { "added" },
        source.by,
        source.run_id,
        source.at,
        Some(&before),
        Some(&command),
    );
    playbook.insert(field.clone(), json!(command));
    let mut record = json!({ "by": source.by, "runId": source.run_id, "workstreamId": source.workstream_id, "at": source.at });
    if !note.is_empty() {
        record["note"] = json!(note);
    }
    let mut recorded = as_object(playbook.get(RECORDED_KEY));
    recorded.insert(field.clone(), record);
    playbook.insert(RECORDED_KEY.into(), Value::Object(recorded));
    next.insert(PLAYBOOK_KEY.into(), Value::Object(playbook));
    Ok(RecordedEntry { configuration: Value::Object(next), field, replaced })
}

pub struct PmSource<'a> {
    pub turn_id: &'a str,
    pub at: &'a str,
    pub note: &'a str,
}

pub struct PmUpdate {
    pub configuration: Value,
    pub changed: Vec<String>,
}

fn pm_entries(entries: &Map<String, Value>) -> Result<Vec<(&'static str, String)>, String> {
    let mut out = Vec::new();
    for field in PM_FIELDS {
        let Some(text) = entries
            .get(*field)
            .and_then(Value::as_str)
            .map(|text| js::trim(text).to_string())
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        if *field == "capture" && !text.contains("{out}") {
            return Err("A capture command must contain {out}, the PNG it writes ({route} is the screen to show).".into());
        }
        if let Some(problem) = secret_problem(&text) {
            return Err(problem);
        }
        out.push((*field, text));
    }
    if out.is_empty() {
        return Err(format!(
            "Give at least one playbook entry to save: {}.",
            PM_FIELDS.join(", ")
        ));
    }
    Ok(out)
}

/// The entries the user wrote by hand that these would replace; an entry an agent or the PM recorded is not one.
pub fn pm_overwrites(
    configuration: Option<&Value>,
    entries: &Map<String, Value>,
) -> Result<Vec<String>, String> {
    let root = configuration.cloned().unwrap_or(Value::Null);
    let playbook = as_object(as_object(Some(&root)).get(PLAYBOOK_KEY));
    let records = playbook_records(&root);
    Ok(pm_entries(entries)?
        .into_iter()
        .filter(|(field, text)| {
            let current = entry_text(&playbook, field);
            !current.is_empty() && current != *text && !records.contains_key(*field)
        })
        .map(|(field, _)| field.to_string())
        .collect())
}

/// The first changed playbook text in a user's save that looks like a credential.
pub fn changed_secret_problem(previous: &Value, next: &Map<String, Value>) -> Option<String> {
    let before = as_object(as_object(Some(previous)).get(PLAYBOOK_KEY));
    let after = as_object(next.get(PLAYBOOK_KEY));
    FIELDS.iter().find_map(|field| {
        let now = entry_text(&after, field);
        if now == entry_text(&before, field) {
            return None;
        }
        secret_problem(&now).map(|problem| format!("{field}: {problem}"))
    })
}

/// Saves the given entries, marked as the PM's. `approved` names the hand-written entries the user agreed to replace.
pub fn apply_pm_update(
    configuration: Option<&Value>,
    entries: &Map<String, Value>,
    repositories: &[String],
    approved: &[String],
    source: &PmSource,
) -> Result<PmUpdate, String> {
    let blocked: Vec<String> = pm_overwrites(configuration, entries)?
        .into_iter()
        .filter(|field| !approved.contains(field))
        .collect();
    if !blocked.is_empty() {
        return Err(format!("The user wrote {} by hand, so replacing it needs their approval. Propose it again for them to approve.", blocked.join(", ")));
    }
    let mut next = as_object(configuration);
    let mut playbook = as_object(next.get(PLAYBOOK_KEY));
    let mut recorded = as_object(playbook.get(RECORDED_KEY));
    let mut changed = Vec::new();
    for (field, text) in pm_entries(entries)? {
        let before = entry_text(&playbook, field);
        if before == text {
            continue;
        }
        push_history(
            &mut playbook,
            field,
            if before.is_empty() {
                "added"
            } else {
                "replaced"
            },
            "pm",
            source.turn_id,
            source.at,
            Some(&before),
            Some(&text),
        );
        playbook.insert(field.into(), json!(text));
        let mut record =
            json!({ "by": "pm", "runId": source.turn_id, "workstreamId": "", "at": source.at });
        let note = js::truncate(js::trim(source.note), MAX_RECORDED_NOTE);
        if !note.is_empty() && secret_problem(&note).is_none() {
            record["note"] = json!(note);
        }
        recorded.insert(field.into(), record);
        changed.push(field.to_string());
    }
    let mut names = repositories.to_vec();
    names.sort();
    playbook.insert(
        BASIS_KEY.into(),
        json!({ "repositories": names, "at": source.at }),
    );
    if !recorded.is_empty() {
        playbook.insert(RECORDED_KEY.into(), Value::Object(recorded));
    }
    next.insert(PLAYBOOK_KEY.into(), Value::Object(playbook));
    Ok(PmUpdate {
        configuration: Value::Object(next),
        changed,
    })
}

/// What the PM reads about the playbook: the text of each entry, whether it exists, whether the project moved on since it was last worked out, and what changed lately.
pub fn playbook_state(configuration: &Value, repositories: &[String]) -> Value {
    let root = as_object(Some(configuration));
    let playbook = as_object(root.get(PLAYBOOK_KEY));
    let entries: Map<String, Value> = PM_FIELDS
        .iter()
        .map(|field| (field.to_string(), entry_text(&playbook, field)))
        .filter(|(_, text)| !text.is_empty())
        .map(|(field, text)| (field, json!(text)))
        .collect();
    let mut names = repositories.to_vec();
    names.sort();
    let mut reasons = Vec::new();
    let basis = playbook.get(BASIS_KEY).and_then(|basis| basis.get("repositories")).and_then(Value::as_array);
    if basis.is_none() && !entries.is_empty() {
        reasons.push("It was never checked against the project's repositories: confirm or correct each entry, then save it so the check is recorded.".to_string());
    }
    if let Some(basis) = basis {
        let known: Vec<&str> = basis.iter().filter_map(Value::as_str).collect();
        let added: Vec<&String> = names
            .iter()
            .filter(|name| !known.contains(&name.as_str()))
            .collect();
        let removed: Vec<&&str> = known
            .iter()
            .filter(|name| !names.iter().any(|current| current == **name))
            .collect();
        if !added.is_empty() {
            reasons.push(format!(
                "Repositories linked since it was written: {}.",
                added
                    .iter()
                    .map(|name| name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !removed.is_empty() {
            reasons.push(format!(
                "Repositories unlinked since it was written: {}.",
                removed
                    .iter()
                    .map(|name| **name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    let state = if entries.is_empty() {
        "missing"
    } else if reasons.is_empty() {
        "current"
    } else {
        "stale"
    };
    let history = playbook
        .get(HISTORY_KEY)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let recent: Vec<Value> = history[history.len().saturating_sub(RECENT_CHANGES)..].to_vec();
    let mut out = json!({ "state": state, "entries": entries, "recentChanges": recent });
    if !reasons.is_empty() {
        out["reasons"] = json!(reasons);
    }
    if let Some(instruction) = match state {
        "missing" => Some(MISSING_INSTRUCTION.to_string()),
        "stale" => Some(format!("{STALE_INSTRUCTION} {}", reasons.join(" "))),
        _ => None,
    } {
        out["instruction"] = json!(instruction);
    }
    out
}

const MISSING_INSTRUCTION: &str = "This project has no playbook. Before other planning work, work it out: read the repositories yourself, or start a read-only investigation (planning action start_investigation) to find the stack, how to run, build, test and screenshot it, the conventions, how secrets are handled, and cost and legal rules. Then save it with planning action save_playbook (entries toolchains, setup, run, runFake, runReal, build, test, capture, rules; only what you verified). Never put a credential value in it: name the variable or credential store entry instead.";
const STALE_INSTRUCTION: &str = "The project changed since its playbook was written. Refresh the entries this affects with planning action save_playbook, then tell the user what changed. Entries the user wrote by hand are not replaced without their approval.";

/// Prompt order.
pub const LABELS: &[(&str, &str)] = &[
    ("toolchains", "Toolchains"),
    ("setup", "Install dependencies"),
    ("run", "Run the application"),
    ("runFake", "Run with fake data"),
    ("runReal", "Run with real data"),
    ("build", "Build it"),
    ("test", "Run the tests"),
    ("capture", "Take a screenshot"),
    ("captureFallback", "Take a screenshot without a repainting window"),
    ("captureSurface", "The surface a screenshot shows"),
    ("captureRoute", "The screen or route a screenshot shows"),
    ("rules", "Rules for agents"),
];

/// An operator's save keeps an agent's mark on each entry whose text it did not change.
pub fn keep_playbook_records(previous: &Value, next: Map<String, Value>) -> Map<String, Value> {
    let mut out = next;
    let before_root = as_object(Some(previous));
    if !out.contains_key(PLAYBOOK_KEY) && !before_root.contains_key(PLAYBOOK_KEY) {
        return out;
    }
    let before = as_object(before_root.get(PLAYBOOK_KEY));
    let mut playbook = as_object(out.get(PLAYBOOK_KEY));
    let records = playbook_records(previous);
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(|text| js::trim(text).to_string()).unwrap_or_default();
    let mut kept = Map::new();
    for field in PM_FIELDS {
        let Some(record) = records.get(*field) else {
            continue;
        };
        let now = text(playbook.get(*field));
        if !now.is_empty() && now == text(before.get(*field)) {
            kept.insert((*field).to_string(), record.clone());
        }
    }
    playbook.shift_remove(RECORDED_KEY);
    playbook.shift_remove(HISTORY_KEY);
    playbook.shift_remove(BASIS_KEY);
    for key in [HISTORY_KEY, BASIS_KEY] {
        if let Some(stored) = before.get(key) {
            playbook.insert(key.into(), stored.clone());
        }
    }
    let at = js::now_iso();
    for field in PM_FIELDS {
        let (was, now) = (text(before.get(*field)), text(playbook.get(*field)));
        if was != now {
            let change = if now.is_empty() {
                "removed"
            } else if was.is_empty() {
                "added"
            } else {
                "replaced"
            };
            push_history(&mut playbook, field, change, "user", "", &at, Some(&was), Some(&now));
        }
    }
    if !kept.is_empty() {
        playbook.insert(RECORDED_KEY.into(), Value::Object(kept));
    }
    out.insert(PLAYBOOK_KEY.into(), Value::Object(playbook));
    out
}

/// By field, each `{ by: "agent", runId, workstreamId, at, note? }`.
pub fn playbook_records(configuration: &Value) -> Map<String, Value> {
    let root = as_object(Some(configuration));
    let raw = as_object(as_object(root.get(PLAYBOOK_KEY)).get(RECORDED_KEY));
    let mut out = Map::new();
    for field in PM_FIELDS {
        let record = as_object(raw.get(*field));
        let (Some(run_id), Some(at)) = (
            record.get("runId").and_then(Value::as_str),
            record.get("at").and_then(Value::as_str),
        ) else {
            continue;
        };
        let Some(by) = record
            .get("by")
            .and_then(Value::as_str)
            .filter(|by| matches!(*by, "agent" | "pm"))
        else {
            continue;
        };
        let mut entry = json!({
            "by": by,
            "runId": run_id,
            "workstreamId": record.get("workstreamId").and_then(Value::as_str).unwrap_or(""),
            "at": at,
        });
        if let Some(note) = record.get("note").and_then(Value::as_str).map(js::trim).filter(|note| !note.is_empty()) {
            entry["note"] = json!(js::truncate(note, MAX_RECORDED_NOTE));
        }
        out.insert((*field).to_string(), entry);
    }
    out
}

/// Empty when the project has none.
pub fn playbook_prompt(playbook: &HashMap<&'static str, String>, records: &Map<String, Value>) -> String {
    let lines: Vec<String> = LABELS
        .iter()
        .filter_map(|(key, label)| {
            let value = playbook.get(key)?;
            let note = records.get(*key).and_then(|record| record.get("note")).and_then(Value::as_str).filter(|note| !note.is_empty());
            Some(match note {
                Some(note) => format!("### {label}\n{value}\nNote: {note}"),
                None => format!("### {label}\n{value}"),
            })
        })
        .collect();
    if lines.is_empty() {
        String::new()
    } else {
        format!("\nProject playbook (how to work in this project; follow its rules):\n{}", lines.join("\n\n"))
    }
}

/// Names the entries the project still lacks.
pub fn playbook_record_prompt(playbook: &HashMap<&'static str, String>) -> String {
    let missing: Vec<&str> = ["run", "test", "capture"].into_iter().filter(|field| !playbook.contains_key(field)).collect();
    let state = if missing.is_empty() {
        "This project's playbook has run, test and capture entries. If one is wrong, or stops working, record the corrected command.".to_string()
    } else {
        format!("This project's playbook has no {} entry yet. When you work out how to do that here, record it.", missing.join(", "))
    };
    format!(
        r#"

## Keep the project playbook

The project playbook is what every run of this project starts with: how to run it, test it and take a screenshot. {a0}

    autopilot playbook set capture --command "<command that writes {{out}}>" --note "caveats, such as what the image does not show"
    autopilot playbook set test --command "<command>"
    autopilot playbook set run --command "<command>"

Entries: {a1}. A command runs without a shell in the project's checkout, so it is one program and its arguments (wrap a pipeline in a script and commit the script). A capture command writes one PNG to {{out}}, shows the screen named by {{route}} when it takes one, and must work with the screen locked or asleep. Record a command only after you ran it and it worked, and only once it works from the project's main branch: if it depends on a change in this run, say so in --note. The user sees which run recorded an entry and can change it."#,
        a0 = state,
        a1 = PLAYBOOK_COMMAND_FIELDS.join(", "),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_recorded_with_its_mark_and_refusals_read_as_typescript() {
        let source = RecordSource {
            by: "agent",
            run_id: "run_1",
            workstream_id: "ws_1",
            at: "2026-01-01T00:00:00.000Z",
        };
        let configuration =
            json!({ "playbook": { "test": "pnpm test", "rules": "be kind" }, "other": 1 });
        let input = json!({ "field": " test ", "command": " cargo test ", "note": "slow" });
        let recorded = record_playbook_entry(Some(&configuration), input.as_object().unwrap(), &source).unwrap();
        assert!(recorded.replaced);
        assert_eq!(
            recorded.configuration,
            json!({ "playbook": { "test": "cargo test", "rules": "be kind", "history": [{ "field": "test", "change": "replaced", "by": "agent", "ref": "run_1", "at": "2026-01-01T00:00:00.000Z", "before": "pnpm test", "after": "cargo test" }], "recorded": { "test": { "by": "agent", "runId": "run_1", "workstreamId": "ws_1", "at": "2026-01-01T00:00:00.000Z", "note": "slow" } } }, "other": 1 })
        );
        let refused = |input: Value| record_playbook_entry(None, input.as_object().unwrap(), &source).err().unwrap();
        assert_eq!(refused(json!({ "field": "rules", "command": "x" })), "Unknown playbook entry \"rules\". An agent can record: toolchains, setup, run, runFake, runReal, build, test, capture.");
        assert_eq!(refused(json!({ "field": "capture", "command": "shot" })), "A capture command must contain {out}, the PNG it writes ({route} is the screen to show).");
        assert_eq!(refused(json!({ "field": "run" })), "Give the command to record (--command).");
    }

    #[test]
    fn the_playbook_is_read_trimmed_and_blank_entries_are_absent() {
        let read = project_playbook(&json!({ "playbook": { "test": "  pnpm test ", "run": "  ", "build": 3, "other": "x" } }));
        assert_eq!(read, HashMap::from([("test", "pnpm test".to_string())]));
        assert_eq!(project_playbook(&json!("{\"playbook\":{\"run\":\"go\"}}")).get("run").map(String::as_str), Some("go"));
        assert!(project_playbook(&json!({ "playbook": ["run"] })).is_empty());
        assert!(project_playbook(&json!("not json")).is_empty());
    }

    fn pm_source() -> PmSource<'static> {
        PmSource {
            turn_id: "turn_1",
            at: "2026-02-01T00:00:00.000Z",
            note: "read the repository",
        }
    }

    fn entries(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn the_pm_creates_a_playbook_with_its_mark_and_history() {
        let saved = apply_pm_update(
            None,
            &entries(json!({ "run": "pnpm dev", "rules": "Use SOPS for secrets." })),
            &["web".into(), "api".into()],
            &[],
            &pm_source(),
        )
        .unwrap();
        assert_eq!(saved.changed, vec!["run", "rules"]);
        let playbook = &saved.configuration["playbook"];
        assert_eq!(playbook["run"], "pnpm dev");
        assert_eq!(playbook["recorded"]["run"]["by"], "pm");
        assert_eq!(playbook["recorded"]["rules"]["note"], "read the repository");
        assert_eq!(playbook["history"].as_array().unwrap().len(), 2);
        assert_eq!(playbook["basis"]["repositories"], json!(["api", "web"]));
        assert_eq!(
            project_playbook(&saved.configuration)
                .get("run")
                .map(String::as_str),
            Some("pnpm dev")
        );
    }

    #[test]
    fn a_missing_playbook_is_reported_and_a_changed_repository_set_makes_it_stale() {
        assert_eq!(
            playbook_state(&json!({}), &["web".into()])["state"],
            "missing"
        );
        assert!(playbook_state(&json!({}), &[])["instruction"]
            .as_str()
            .unwrap()
            .contains("save_playbook"));
        let saved = apply_pm_update(
            None,
            &entries(json!({ "test": "cargo test" })),
            &["web".into()],
            &[],
            &pm_source(),
        )
        .unwrap();
        assert_eq!(
            playbook_state(&saved.configuration, &["web".into()])["state"],
            "current"
        );
        let stale = playbook_state(&saved.configuration, &["web".into(), "api".into()]);
        assert_eq!(stale["state"], "stale");
        assert!(stale["reasons"][0].as_str().unwrap().contains("api"));
        let refreshed = apply_pm_update(
            Some(&saved.configuration),
            &entries(json!({ "test": "cargo test --workspace" })),
            &["web".into(), "api".into()],
            &[],
            &pm_source(),
        )
        .unwrap();
        assert_eq!(
            playbook_state(&refreshed.configuration, &["web".into(), "api".into()])["state"],
            "current"
        );
        assert_eq!(
            refreshed.configuration["playbook"]["history"][1]["before"],
            "cargo test"
        );
    }

    #[test]
    fn an_entry_the_user_wrote_is_replaced_only_when_they_approve() {
        let configuration = json!({ "playbook": { "test": "make check", "run": "make run" } });
        let update =
            entries(json!({ "test": "cargo test", "run": "make run", "build": "cargo build" }));
        assert_eq!(
            pm_overwrites(Some(&configuration), &update).unwrap(),
            vec!["test"]
        );
        let refused = apply_pm_update(Some(&configuration), &update, &[], &[], &pm_source())
            .err()
            .unwrap();
        assert!(refused.contains("by hand") && refused.contains("test"));
        let approved = apply_pm_update(
            Some(&configuration),
            &update,
            &[],
            &["test".into()],
            &pm_source(),
        )
        .unwrap();
        assert_eq!(approved.changed, vec!["build", "test"]);
        assert_eq!(
            approved.configuration["playbook"]["history"][1]["before"],
            "make check"
        );
        let again = entries(json!({ "test": "cargo test --all" }));
        assert!(pm_overwrites(Some(&approved.configuration), &again)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_user_edit_is_logged_and_the_history_survives_a_save() {
        let saved = apply_pm_update(
            None,
            &entries(json!({ "test": "cargo test" })),
            &[],
            &[],
            &pm_source(),
        )
        .unwrap()
        .configuration;
        let mut edited = saved.as_object().unwrap().clone();
        edited["playbook"]["test"] = json!("cargo nextest run");
        edited["playbook"]
            .as_object_mut()
            .unwrap()
            .remove("history");
        let kept = keep_playbook_records(&saved, edited);
        let playbook = &kept["playbook"];
        assert!(playbook.get("recorded").is_none());
        let history = playbook["history"].as_array().unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[1]["by"], "user");
        assert_eq!(history[1]["before"], "cargo test");
    }

    #[test]
    fn credential_values_never_enter_the_playbook() {
        for secret in [
            "deploy --token ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "curl -H 'Authorization: Bearer abcdefghijklmnopqrstuvwxyz012345'",
            "git clone https://user:hunter2pass@github.com/acme/app.git",
            "export API_KEY=abcd1234efgh5678",
            "AWS key AKIAABCDEFGHIJKLMNOP",
            "-----BEGIN RSA PRIVATE KEY-----",
        ] {
            assert!(secret_problem(secret).is_some(), "{secret}");
            assert!(
                apply_pm_update(
                    None,
                    &entries(json!({ "rules": secret })),
                    &[],
                    &[],
                    &pm_source()
                )
                .is_err(),
                "{secret}"
            );
            let source = RecordSource {
                by: "agent",
                run_id: "run_1",
                workstream_id: "ws_1",
                at: "now",
            };
            assert!(
                record_playbook_entry(
                    None,
                    &entries(json!({ "field": "run", "command": secret })),
                    &source
                )
                .is_err(),
                "{secret}"
            );
        }
        for fine in [
            "pnpm test",
            "Secrets live in the credential store: read GITHUB_TOKEN from the environment.",
            "deploy --token $DEPLOY_TOKEN",
            "export API_KEY=<your key>",
        ] {
            assert!(secret_problem(fine).is_none(), "{fine}");
        }
        let note = apply_pm_update(
            None,
            &entries(json!({ "run": "pnpm dev" })),
            &[],
            &[],
            &PmSource {
                turn_id: "t",
                at: "now",
                note: "token=abcd1234efgh5678ij",
            },
        )
        .unwrap();
        assert!(note.configuration["playbook"]["recorded"]["run"]
            .get("note")
            .is_none());
    }

    #[test]
    fn entries_nobody_checked_against_the_repositories_are_stale_and_the_pm_reads_their_text() {
        let recorded = json!({ "playbook": { "test": "cargo test", "recorded": { "test": { "by": "agent", "runId": "r", "at": "t" } } } });
        let state = playbook_state(&recorded, &["web".into()]);
        assert_eq!(state["state"], "stale");
        assert_eq!(state["entries"]["test"], "cargo test");
        assert!(state["instruction"].as_str().unwrap().contains("save_playbook"));
        let saved = apply_pm_update(Some(&recorded), &entries(json!({ "test": "cargo test" })), &["web".into()], &[], &pm_source()).unwrap();
        assert!(saved.changed.is_empty());
        assert_eq!(playbook_state(&saved.configuration, &["web".into()])["state"], "current");
    }

    #[test]
    fn a_secret_pasted_into_the_settings_editor_is_refused() {
        let previous = json!({ "playbook": { "run": "pnpm dev", "rules": "export API_KEY=abcd1234efgh5678" } });
        let save = |value: Value| changed_secret_problem(&previous, value.as_object().unwrap());
        assert!(save(json!({ "playbook": { "run": "deploy --token ghp_abcdefghijklmnopqrstuvwxyz0123456789", "rules": "export API_KEY=abcd1234efgh5678" } })).unwrap().starts_with("run:"));
        assert_eq!(save(json!({ "playbook": { "run": "pnpm dev", "rules": "export API_KEY=abcd1234efgh5678" } })), None);
        assert_eq!(save(json!({ "playbook": { "run": "pnpm start" } })), None);
    }
}
