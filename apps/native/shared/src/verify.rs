//! What a reviewer can run from a project's playbook before approving work:
//! the tests, the app (with fake or real data) and a screenshot. The playbook
//! is `configuration.playbook`; a button shows only when its command is there.

use serde_json::{json, Map, Value};

/// One operation, as `workstream.verify` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyAction {
    Test,
    Run,
    Fake,
    Real,
    Capture,
}

impl VerifyAction {
    pub const ALL: [VerifyAction; 5] = [
        VerifyAction::Test,
        VerifyAction::Run,
        VerifyAction::Fake,
        VerifyAction::Real,
        VerifyAction::Capture,
    ];

    /// The command's `action`.
    pub fn key(self) -> &'static str {
        match self {
            VerifyAction::Test => "test",
            VerifyAction::Run => "run",
            VerifyAction::Fake => "fake",
            VerifyAction::Real => "real",
            VerifyAction::Capture => "capture",
        }
    }

    /// The playbook field that holds its command.
    pub fn field(self) -> &'static str {
        match self {
            VerifyAction::Test => "test",
            VerifyAction::Run => "run",
            VerifyAction::Fake => "runFake",
            VerifyAction::Real => "runReal",
            VerifyAction::Capture => "capture",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            VerifyAction::Test => "Run tests",
            VerifyAction::Run => "Run app",
            VerifyAction::Fake => "Run app (fake data)",
            VerifyAction::Real => "Run app (real data)",
            VerifyAction::Capture => "Take screenshot",
        }
    }

    /// Shown while it runs.
    pub fn pending(self) -> &'static str {
        match self {
            VerifyAction::Test => "Running the tests…",
            VerifyAction::Capture => "Taking a screenshot…",
            _ => "Starting the app…",
        }
    }
}

/// The operations the project's playbook has a command for.
pub fn available(configuration: &Map<String, Value>) -> Vec<VerifyAction> {
    let playbook = configuration.get("playbook").and_then(Value::as_object);
    VerifyAction::ALL
        .into_iter()
        .filter(|action| {
            playbook
                .and_then(|p| p.get(action.field()))
                .and_then(Value::as_str)
                .is_some_and(|command| !command.trim().is_empty())
        })
        .collect()
}

/// The `workstream.verify` payload.
pub fn payload(workstream_id: &str, action: VerifyAction, route: Option<&str>) -> Value {
    let mut payload = json!({ "workstreamId": workstream_id, "action": action.key() });
    if let Some(route) = route.map(str::trim).filter(|route| !route.is_empty()) {
        payload["route"] = json!(route);
    }
    payload
}

/// What a finished operation says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VerifyOutcome {
    pub detail: String,
    /// The tail of what the command printed.
    pub output: String,
    /// Set when a screenshot was kept with the run.
    pub screenshot_kept: bool,
}

/// Read a `workstream.verify` result.
pub fn outcome(result: Option<&Value>) -> VerifyOutcome {
    let text = |key: &str| {
        result
            .and_then(|r| r.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    VerifyOutcome {
        detail: text("detail"),
        output: text("output"),
        screenshot_kept: result
            .and_then(|r| r.get("imageUrl"))
            .and_then(Value::as_str)
            .is_some_and(|url| !url.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn only_operations_with_a_command_are_offered() {
        let configuration = config(json!({
            "playbook": { "test": "pnpm test", "runFake": " ", "capture": "shot {out}" }
        }));
        assert_eq!(
            available(&configuration),
            vec![VerifyAction::Test, VerifyAction::Capture]
        );
        assert!(available(&config(json!({}))).is_empty());
    }

    #[test]
    fn the_payload_names_the_action_and_an_optional_route() {
        assert_eq!(
            payload("ws_1", VerifyAction::Capture, Some(" design ")),
            json!({ "workstreamId": "ws_1", "action": "capture", "route": "design" })
        );
        assert_eq!(
            payload("ws_1", VerifyAction::Test, Some("")),
            json!({ "workstreamId": "ws_1", "action": "test" })
        );
    }

    #[test]
    fn an_outcome_reads_the_detail_output_and_whether_a_screenshot_was_kept() {
        let result = json!({ "detail": "Finished successfully.", "output": "42 passing", "imageUrl": "/api/attachments/a" });
        assert_eq!(
            outcome(Some(&result)),
            VerifyOutcome {
                detail: "Finished successfully.".to_owned(),
                output: "42 passing".to_owned(),
                screenshot_kept: true,
            }
        );
        assert_eq!(outcome(None), VerifyOutcome::default());
    }
}
