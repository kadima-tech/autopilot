//! An agent's playbook entry (`autopilot playbook set`). Port of
//! `recordPlaybookEntry` in `apps/api/src/domain/project-playbook.ts`, which
//! keeps the rest of the playbook (reading it into a run's brief, keeping the
//! agent marks on an operator's save, the Verify commands).

use autopilot_contracts::js;
use serde_json::{json, Map, Value};

const PLAYBOOK_KEY: &str = "playbook";
const RECORDED_KEY: &str = "recorded";
const PLAYBOOK_COMMAND_FIELDS: &[&str] = &["toolchains", "setup", "run", "runFake", "runReal", "build", "test", "capture"];
const MAX_RECORDED_COMMAND: usize = 2_000;
const MAX_RECORDED_NOTE: usize = 1_000;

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
}
