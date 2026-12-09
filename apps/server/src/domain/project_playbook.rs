//! A project's playbook: reading it (`projectPlaybook`), reading it into a
//! run's brief (`playbookRecords`, `playbookPrompt`, `playbookRecordPrompt`)
//! and an agent's entry (`autopilot playbook set`, `recordPlaybookEntry`).
//! Port of those in `apps/plugin-host/src/domain/project-playbook.ts`, which keeps
//! the rest (keeping the agent marks on an operator's save, the reviewer's
//! Verify command) and its own copies for the TypeScript run start.

use std::collections::HashMap;

use autopilot_contracts::js;
use serde_json::{json, Map, Value};

const PLAYBOOK_KEY: &str = "playbook";
const RECORDED_KEY: &str = "recorded";
const PLAYBOOK_COMMAND_FIELDS: &[&str] = &["toolchains", "setup", "run", "runFake", "runReal", "build", "test", "capture"];
const MAX_RECORDED_COMMAND: usize = 2_000;
const MAX_RECORDED_NOTE: usize = 1_000;
const FIELDS: &[&str] = &[
    "toolchains", "setup", "run", "runFake", "runReal", "build", "test", "capture", "captureFallback", "captureSurface", "captureRoute", "rules",
    // The release runbook: read only into a release run's brief, never into the playbook prompt.
    "release",
];
const MAX_FIELD: usize = 20_000;

/// `projectPlaybook`: each entry the configuration sets, trimmed and capped; a blank one is absent.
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
    pub run_id: &'a str,
    pub workstream_id: &'a str,
    pub at: &'a str,
}

pub struct RecordedEntry {
    pub configuration: Value,
    pub field: String,
    pub replaced: bool,
}

/// `asObject`: an object, or JSON text of one; anything else is empty.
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
    let note = js::truncate(js::trim(&js::to_string(input.get("note")).unwrap_or_default()), MAX_RECORDED_NOTE);
    let mut next = as_object(configuration);
    let mut playbook = as_object(next.get(PLAYBOOK_KEY));
    let replaced = playbook.get(&field).and_then(Value::as_str).is_some_and(|text| !js::trim(text).is_empty());
    playbook.insert(field.clone(), json!(command));
    let mut record = json!({ "by": "agent", "runId": source.run_id, "workstreamId": source.workstream_id, "at": source.at });
    if !note.is_empty() {
        record["note"] = json!(note);
    }
    let mut recorded = as_object(playbook.get(RECORDED_KEY));
    recorded.insert(field.clone(), record);
    playbook.insert(RECORDED_KEY.into(), Value::Object(recorded));
    next.insert(PLAYBOOK_KEY.into(), Value::Object(playbook));
    Ok(RecordedEntry { configuration: Value::Object(next), field, replaced })
}

/// The playbook's entries in prompt order, with their labels.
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

/// `keepPlaybookRecords`: an operator's save keeps an agent's mark on each
/// entry whose text it did not change.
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
    for field in PLAYBOOK_COMMAND_FIELDS {
        let Some(record) = records.get(*field) else { continue };
        let now = text(playbook.get(*field));
        if !now.is_empty() && now == text(before.get(*field)) {
            kept.insert((*field).to_string(), record.clone());
        }
    }
    playbook.shift_remove(RECORDED_KEY);
    if !kept.is_empty() {
        playbook.insert(RECORDED_KEY.into(), Value::Object(kept));
    }
    out.insert(PLAYBOOK_KEY.into(), Value::Object(playbook));
    out
}

/// `playbookRecords`: the agent-recorded entries of a playbook, by field, each
/// `{ by: "agent", runId, workstreamId, at, note? }`.
pub fn playbook_records(configuration: &Value) -> Map<String, Value> {
    let root = as_object(Some(configuration));
    let raw = as_object(as_object(root.get(PLAYBOOK_KEY)).get(RECORDED_KEY));
    let mut out = Map::new();
    for field in PLAYBOOK_COMMAND_FIELDS {
        let record = as_object(raw.get(*field));
        let (Some(run_id), Some(at)) = (record.get("runId").and_then(Value::as_str), record.get("at").and_then(Value::as_str)) else { continue };
        if record.get("by").and_then(Value::as_str) != Some("agent") {
            continue;
        }
        let mut entry = json!({
            "by": "agent",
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

/// `playbookPrompt`: the playbook as prompt text, or empty when the project has none.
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

/// `playbookRecordPrompt`: what an engineering run is told about keeping the
/// playbook, naming the entries the project still lacks.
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
        let source = RecordSource { run_id: "run_1", workstream_id: "ws_1", at: "2026-01-01T00:00:00.000Z" };
        let configuration = json!({ "playbook": { "test": "pnpm test", "rules": "be kind" }, "other": 1 });
        let input = json!({ "field": " test ", "command": " cargo test ", "note": "slow" });
        let recorded = record_playbook_entry(Some(&configuration), input.as_object().unwrap(), &source).unwrap();
        assert!(recorded.replaced);
        assert_eq!(
            recorded.configuration,
            json!({ "playbook": { "test": "cargo test", "rules": "be kind", "recorded": { "test": { "by": "agent", "runId": "run_1", "workstreamId": "ws_1", "at": "2026-01-01T00:00:00.000Z", "note": "slow" } } }, "other": 1 })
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
}
