//! What a reviewer can run from a project's playbook before approving work:
//! the tests, the app (with fake or real data) and a screenshot. The playbook
//! is `configuration.playbook`; a button shows only when its command is there.

use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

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

/* ------------------------------------------------------------------ */
/* A finished task's run, build and test steps                         */
/* ------------------------------------------------------------------ */

/// What the worker itself established for a step.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StepEvidence {
    /// `unverified`, `passed` or `failed`.
    pub state: String,
    pub detail: String,
}

impl StepEvidence {
    /// A step the worker did not run is never shown as working.
    pub fn is_unverified(&self) -> bool {
        self.state != "passed" && self.state != "failed"
    }
}

/// One step of a finished run: a command, where it runs and what the worker
/// established about it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VerifyStep {
    pub id: String,
    pub name: String,
    /// `Run`, `Build` or `Test`.
    pub group: String,
    pub command: String,
    pub directory: String,
    pub source: String,
    pub service: bool,
    /// Said before a long-running or destructive step starts.
    pub confirm: Option<String>,
    pub evidence: StepEvidence,
}

/// `GET /api/workstreams/:id/verify-steps`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StepsReply {
    pub steps: Vec<VerifyStep>,
    /// The checkout on this machine.
    pub checkout: String,
    /// Why nothing can run here, when that is so.
    pub unavailable: Option<String>,
}

impl StepsReply {
    /// A step's working directory on this machine.
    pub fn directory(&self, step: &VerifyStep) -> String {
        match step.directory.as_str() {
            "" | "." => self.checkout.clone(),
            sub => format!("{}/{sub}", self.checkout.trim_end_matches('/')),
        }
    }
}

/// Which workstreams show their steps panel. Work opens it by itself once each
/// time it reaches review or the merge queue; leaving those states lets the
/// next arrival open it again. Opening only shows the panel: nothing runs.
#[derive(Debug, Clone, Default)]
pub struct StepsPanels {
    open: HashSet<String>,
    /// Work whose panel already opened during its current stay in review.
    opened: HashSet<String>,
}

impl StepsPanels {
    /// Note a workstream's status. True when this opened its panel.
    pub fn observe(&mut self, id: &str, status: &str) -> bool {
        if !crate::present::awaiting_review(status) {
            self.opened.remove(id);
            return false;
        }
        if !self.opened.insert(id.to_owned()) {
            return false;
        }
        self.open.insert(id.to_owned());
        true
    }

    pub fn is_open(&self, id: &str) -> bool {
        self.open.contains(id)
    }

    /// The user closed it; it stays closed until the work reaches review again.
    pub fn close(&mut self, id: &str) {
        self.open.remove(id);
    }
}

/// A local attempt at one step.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StepRun {
    pub id: String,
    pub step_id: String,
    pub command: String,
    pub directory: String,
    /// `running`, `stopping`, `passed`, `failed`, `stopped` or `error`; the app
    /// itself adds `unknown` when the output stream was lost before a status came.
    pub status: String,
    pub exit_code: Option<i64>,
}

impl StepRun {
    /// It has not finished: the output is still coming and it can be stopped.
    pub fn is_busy(&self) -> bool {
        matches!(self.status.as_str(), "running" | "stopping")
    }

    /// "Local running", "Local failed · exit 1": what happened here, never the worker's word.
    pub fn status_line(&self) -> String {
        let status = match self.status.as_str() {
            "stopping" => "stop requested",
            "error" => "could not start",
            "unknown" => "outcome unknown",
            other => other,
        };
        match self.exit_code {
            Some(code) if !self.is_busy() => format!("Local {status} · exit {code}"),
            _ => format!("Local {status}"),
        }
    }
}

/// `GET /api/step-runs/:id?after=n`: the output since `after`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct StepOutput {
    pub run: StepRun,
    pub output: String,
    pub next: usize,
}

/// A step's output as it arrives.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepLog {
    pub run: StepRun,
    pub text: String,
    /// The offset to ask for next.
    pub next: usize,
}

impl StepLog {
    pub fn started(run: StepRun) -> Self {
        Self {
            run,
            text: String::new(),
            next: 0,
        }
    }

    /// The output stream failed: the run's outcome is not known, and it is not
    /// shown as anything else.
    pub fn lose(&mut self) {
        self.run.status = "unknown".to_owned();
        self.text
            .push_str("Output stream disconnected before status was received.\n");
    }

    pub fn apply(&mut self, reply: StepOutput) {
        self.text.push_str(&reply.output);
        self.next = reply.next;
        self.run = reply.run;
    }

    /// The last `max` lines, so a long build does not flood the panel.
    pub fn tail(&self, max: usize) -> String {
        let lines: Vec<&str> = self.text.lines().collect();
        lines[lines.len().saturating_sub(max)..].join("\n")
    }
}

/// How to poll a run's output.
pub fn output_path(run_id: &str, after: usize) -> String {
    format!("/api/step-runs/{run_id}?after={after}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn the_steps_panel_opens_once_on_review_and_the_merge_queue() {
        let mut panels = StepsPanels::default();
        assert!(!panels.observe("a", "running"));
        assert!(!panels.is_open("a"));
        assert!(panels.observe("a", "ready_for_review"));
        assert!(panels.is_open("a") && !panels.is_open("b"));
        // Once: later updates in review, or moving on to the merge queue, do not reopen it.
        panels.close("a");
        assert!(!panels.observe("a", "ready_for_review"));
        assert!(!panels.observe("a", "ready_to_merge"));
        assert!(!panels.is_open("a"));
        // Back to work and into review again opens it again.
        assert!(!panels.observe("a", "running"));
        assert!(panels.observe("a", "ready_to_merge"));
        assert!(panels.is_open("a"));
        // Leaving review does not close a panel the user left open.
        panels.observe("a", "done");
        assert!(panels.is_open("a"));
        for status in ["running", "done", "cancelled", "failed", "queued"] {
            assert!(!panels.observe("c", status), "{status}");
        }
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

    #[test]
    fn steps_read_what_the_worker_established_and_what_to_confirm() {
        let reply: StepsReply = serde_json::from_value(json!({
            "steps": [
                { "id": "test", "name": "Test", "group": "Test", "command": "pnpm test", "directory": ".",
                  "source": "Launch configuration", "service": false, "confirm": null,
                  "evidence": { "state": "passed", "detail": "Worker passed · exit 0" } },
                { "id": "run", "name": "Start app", "group": "Run", "command": "pnpm dev", "directory": "apps/api",
                  "service": true, "confirm": "Start app keeps running until you stop it.",
                  "evidence": { "state": "unverified", "detail": "Unverified" } }
            ],
            "checkout": "/data/ws/home/", "unavailable": null
        }))
        .unwrap();
        assert!(!reply.steps[0].evidence.is_unverified());
        assert!(reply.steps[1].evidence.is_unverified());
        assert_eq!(reply.directory(&reply.steps[0]), "/data/ws/home/");
        assert_eq!(reply.directory(&reply.steps[1]), "/data/ws/home/apps/api");
        assert!(reply.steps[1].confirm.is_some());
        assert!(StepEvidence::default().is_unverified());
    }

    #[test]
    fn a_local_attempt_reports_its_own_status_and_exit() {
        let run = |status: &str, code: Option<i64>| StepRun {
            status: status.into(),
            exit_code: code,
            ..StepRun::default()
        };
        assert_eq!(run("running", None).status_line(), "Local running");
        assert!(run("running", None).is_busy() && run("stopping", None).is_busy());
        assert_eq!(
            run("failed", Some(1)).status_line(),
            "Local failed · exit 1"
        );
        assert_eq!(run("stopping", None).status_line(), "Local stop requested");
        assert_eq!(run("error", None).status_line(), "Local could not start");
        let mut log = StepLog::started(run("running", None));
        log.lose();
        assert_eq!(log.run.status_line(), "Local outcome unknown");
        assert!(!log.run.is_busy());
        assert!(!run("passed", Some(0)).is_busy());
    }

    #[test]
    fn output_is_appended_and_the_next_offset_kept() {
        let mut log = StepLog::started(StepRun::default());
        log.apply(StepOutput {
            run: StepRun {
                status: "running".into(),
                ..StepRun::default()
            },
            output: "a\nb\n".into(),
            next: 4,
        });
        log.apply(StepOutput {
            run: StepRun {
                status: "failed".into(),
                exit_code: Some(2),
                ..StepRun::default()
            },
            output: "c\n".into(),
            next: 6,
        });
        assert_eq!(log.text, "a\nb\nc\n");
        assert_eq!(log.next, 6);
        assert_eq!(log.run.status, "failed");
        assert_eq!(log.tail(2), "b\nc");
        assert_eq!(output_path("step_1", 6), "/api/step-runs/step_1?after=6");
    }
}
