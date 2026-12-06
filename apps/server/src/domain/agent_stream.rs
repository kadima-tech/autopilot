//! What an intent-only chat (PM, breakout, Head of Product) stores for one
//! streamed worker event. Port of `apps/plugin-host/src/domain/chat/agent-stream.ts`.

use std::sync::LazyLock;

use autopilot_contracts::chat::CHAT_AGENT_STREAM_TYPES;
use autopilot_contracts::js;
use regex::Regex;
use serde_json::{json, Map, Value};

static PLANNING_COMMAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"autopilot\s+planning\s+(context|focus|action|plan)\b").expect("static pattern"));
static NOISE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(bash|shell|working|agent progress)$").expect("static pattern"));

fn planning_operation(operation: &str) -> &'static str {
    match operation {
        "context" => "Reviewing project context",
        "focus" => "Highlighting an item for you",
        "action" => "Preparing a project change",
        _ => "Updating the project plan",
    }
}

/// What the agent is doing, in words safe to show beside a PM answer (`agentIntent`).
fn agent_intent(kind: &str, payload: &Map<String, Value>) -> Option<String> {
    if kind != "run.progress" && kind != "tool.call" {
        return None;
    }
    let args = payload.get("args").filter(|args| args.is_object());
    let command = args
        .and_then(|args| args.get("command").filter(|value| !value.is_null()).or_else(|| args.get("cmd").filter(|value| !value.is_null())))
        .map(|value| js::to_string(Some(value)).unwrap_or_default())
        .or_else(|| match payload.get("args") {
            Some(Value::String(text)) => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let message = match PLANNING_COMMAND.captures(&command).and_then(|captures| captures.get(1)) {
        Some(operation) => planning_operation(operation.as_str()).to_string(),
        None if kind == "run.progress" => js::to_string(payload.get("message")).unwrap_or_default(),
        None => String::new(),
    };
    (!message.is_empty() && !NOISE.is_match(js::trim(&message))).then(|| js::truncate(&message, 500))
}

/// The rows stored for one streamed event (`agentStreamRows`): the raw event
/// and the `agent.progress` line shown instead of shell arguments.
/// `agent.message` is left to the caller.
pub fn agent_stream_rows(kind: &str, raw: &Value) -> Vec<(String, Map<String, Value>)> {
    let payload = raw.as_object().cloned().unwrap_or_default();
    let mut rows = Vec::new();
    if kind != "agent.message" && CHAT_AGENT_STREAM_TYPES.contains(&kind) {
        rows.push((kind.to_string(), payload.clone()));
    }
    if let Some(intent) = agent_intent(kind, &payload) {
        let mut progress = Map::new();
        progress.insert("message".into(), json!(intent));
        rows.push(("agent.progress".to_string(), progress));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_planning_command_reads_as_what_it_does() {
        let rows = agent_stream_rows("tool.call", &json!({ "args": { "command": "autopilot planning context --input x" } }));
        assert_eq!(rows.last().unwrap().1["message"], json!("Reviewing project context"));
        assert!(agent_stream_rows("run.progress", &json!({ "message": "Bash" })).iter().all(|(kind, _)| kind != "agent.progress"));
        assert_eq!(agent_stream_rows("run.progress", &json!({ "message": "Reading files" })).last().unwrap().1["message"], json!("Reading files"));
    }
}
