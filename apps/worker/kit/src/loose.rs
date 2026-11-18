//! Reading a harness stream whose event shapes are not stable.
//!
//! Some CLIs (Grok, Antigravity) have changed their stream's shape between
//! releases, so text, reasoning and tool calls are found structurally — by
//! which fields an event carries — rather than by exact event name. Each
//! harness says where to look; the reading rule is shared. A tool event is
//! read by [`crate::tool_calls::ToolCalls::observe`].

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::json::str_of;

/// Where one harness's events keep each piece (JSON pointers, first match wins).
pub struct LooseShape {
    /// Reasoning text, for an event whose type names reasoning.
    pub reasoning: &'static [&'static str],
    /// The answer text.
    pub text: &'static [&'static str],
    /// Fields whose presence makes an event a tool call.
    pub tool_trigger: &'static [&'static str],
}

#[derive(Debug, Clone, PartialEq)]
pub enum Loose {
    Error(String),
    Thinking(String),
    Text(String),
    /// A tool event, for `ToolCalls::observe`.
    Tool,
    Other,
}

fn first<'a>(event: &'a Value, paths: &[&str]) -> Option<&'a Value> {
    paths.iter().find_map(|path| event.pointer(path).filter(|value| !value.is_null()))
}

/// What one parsed event says.
pub fn read_loose(event: &Value, shape: &LooseShape) -> Loose {
    static REASONING: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)reason|think|thought").unwrap());
    static TOOL: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)tool").unwrap());
    let kind = str_of(event.get("type"));
    if kind == "error" {
        let message = first(event, &["/message", "/error"]).map(|v| str_of(Some(v)));
        return Loose::Error(message.unwrap_or_else(|| "unknown error".into()));
    }
    let reasoning =
        first(event, &["/reasoning", "/thinking"]).or_else(|| REASONING.is_match(&kind).then(|| first(event, shape.reasoning)).flatten());
    if let Some(text) = reasoning.and_then(Value::as_str).filter(|text| !text.trim().is_empty()) {
        return Loose::Thinking(text.to_owned());
    }
    if let Some(text) = first(event, shape.text).and_then(Value::as_str).filter(|text| !text.trim().is_empty()) {
        return Loose::Text(text.to_owned());
    }
    let triggered = first(event, shape.tool_trigger).is_some_and(|value| autopilot_contracts::js::truthy(Some(value)));
    if triggered || TOOL.is_match(&kind) {
        return Loose::Tool;
    }
    Loose::Other
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHAPE: LooseShape = LooseShape {
        reasoning: &["/text"],
        text: &["/text", "/delta/text"],
        tool_trigger: &["/tool"],
    };

    #[test]
    fn events_are_read_by_the_fields_they_carry() {
        assert_eq!(read_loose(&json!({ "type": "error", "message": "x" }), &SHAPE), Loose::Error("x".into()));
        assert_eq!(read_loose(&json!({ "type": "thought", "text": "hmm" }), &SHAPE), Loose::Thinking("hmm".into()));
        assert_eq!(read_loose(&json!({ "delta": { "text": "hi" } }), &SHAPE), Loose::Text("hi".into()));
        assert_eq!(read_loose(&json!({ "type": "tool_result", "name": "bash", "status": "error" }), &SHAPE), Loose::Tool);
        assert_eq!(read_loose(&json!({ "type": "step" }), &SHAPE), Loose::Other);
    }
}
