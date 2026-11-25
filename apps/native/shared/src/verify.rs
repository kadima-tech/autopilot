//! What a reviewer can run from a project's playbook before approving work:
//! the tests, the app (with fake or real data) and a screenshot. The playbook
//! is `configuration.playbook`; a button shows only when its command is there.

use serde::Deserialize;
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

/// Where a step ran, or why it did not: `workstream.verify`'s `state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VerifyState {
    /// In the checkout the computer that ran the work already had.
    #[default]
    Existing,
    /// In a checkout another computer prepared for this step, at the recorded tip.
    Prepared,
    NoCheckout,
    CredentialUnavailable,
    /// The checkout would not be the work under review.
    Stale,
    /// Another step, or the agent, is working on it.
    Skipped,
    /// The computer runs a worker too old to prepare a checkout.
    Unsupported,
    Error,
}

/// How a state is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// The step ran; its own exit says how it went.
    Ran,
    /// Nothing ran, and nothing is wrong.
    Neutral,
    /// Nothing ran; something needs doing first.
    Warning,
    Error,
}

impl VerifyState {
    /// The wire value; anything unknown (a newer control plane) is an error, never success.
    pub fn parse(value: &str) -> Self {
        match value {
            "existing" => Self::Existing,
            "prepared" => Self::Prepared,
            "no_checkout" => Self::NoCheckout,
            "credential_unavailable" => Self::CredentialUnavailable,
            "stale" => Self::Stale,
            "skipped" => Self::Skipped,
            "unsupported" => Self::Unsupported,
            _ => Self::Error,
        }
    }

    /// The step ran in a checkout.
    pub fn ran(self) -> bool {
        matches!(self, Self::Existing | Self::Prepared)
    }

    /// The panel's heading for a step that did not run.
    pub fn title(self) -> &'static str {
        match self {
            Self::Existing | Self::Prepared => "",
            Self::NoCheckout => "No checkout",
            Self::CredentialUnavailable => "Forge credential unavailable",
            Self::Stale => "Not run: the checkout is not the work under review",
            Self::Skipped => "Skipped",
            Self::Unsupported => "This computer's worker cannot prepare a checkout",
            Self::Error => "Could not run",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::Existing | Self::Prepared => Tone::Ran,
            Self::Skipped => Tone::Neutral,
            Self::NoCheckout | Self::CredentialUnavailable | Self::Unsupported => Tone::Warning,
            Self::Stale | Self::Error => Tone::Error,
        }
    }
}

/// What a finished operation says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VerifyOutcome {
    /// The command exited successfully.
    pub ok: bool,
    pub state: VerifyState,
    /// The computer it ran on, or was meant to; empty when none was chosen.
    pub runtime_name: String,
    pub detail: String,
    /// The tail of what the command printed.
    pub output: String,
    /// Set when a screenshot was kept with the run.
    pub screenshot_kept: bool,
}

impl VerifyOutcome {
    /// Where it ran, said once under the result: never a choice of computer.
    pub fn ran_on(&self) -> Option<String> {
        if self.runtime_name.is_empty() {
            return None;
        }
        Some(match self.state {
            VerifyState::Existing => format!(
                "Ran on {}, in the checkout it already had.",
                self.runtime_name
            ),
            VerifyState::Prepared => format!(
                "Ran on {}, in a checkout it prepared for this step at the recorded commit.",
                self.runtime_name
            ),
            _ => format!("Meant for {}.", self.runtime_name),
        })
    }
}

/// Read a `workstream.verify` result. `ok` is whether the command succeeded;
/// a control plane from before states says nothing, which is the checkout the
/// work already had.
pub fn outcome(ok: bool, result: Option<&Value>) -> VerifyOutcome {
    let text = |key: &str| {
        result
            .and_then(|r| r.get(key))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let state = result
        .and_then(|r| r.get("state"))
        .and_then(Value::as_str)
        .map(VerifyState::parse)
        .unwrap_or_default();
    VerifyOutcome {
        ok,
        state,
        runtime_name: text("runtimeName"),
        detail: text("detail"),
        output: text("output"),
        screenshot_kept: result
            .and_then(|r| r.get("imageUrl"))
            .and_then(Value::as_str)
            .is_some_and(|url| !url.is_empty()),
    }
}

/// A `workstream.verify` reply: a result whenever the control plane gave one
/// (a failed command and a refusal both carry one), else the error to show.
pub fn reply(
    response: crate::api::ApiResult<crate::api::CommandResponse>,
    fallback: &str,
) -> Result<VerifyOutcome, String> {
    match response {
        Ok(response) if response.result.is_some() => {
            Ok(outcome(response.ok, response.result.as_ref()))
        }
        Ok(response) if response.ok => Ok(outcome(true, None)),
        Ok(response) => Err(response.error.unwrap_or_else(|| fallback.to_owned())),
        Err(error) => Err(error.message()),
    }
}

/// `GET /api/workstreams/:id/verify-status`: what a running step is doing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VerifyProgress {
    /// `idle`, `preparing` or `running`.
    pub state: String,
    pub runtime_name: String,
    /// The latest progress line.
    pub detail: String,
}

impl VerifyProgress {
    /// The line under the running step, or `None` before there is anything to say.
    pub fn line(&self, action: VerifyAction) -> Option<String> {
        let on = if self.runtime_name.is_empty() {
            String::new()
        } else {
            format!(" on {}", self.runtime_name)
        };
        match self.state.as_str() {
            "preparing" if self.detail.is_empty() => Some(format!("Preparing a checkout{on}…")),
            "preparing" => Some(format!("Preparing a checkout{on}: {}", self.detail)),
            "running" if !on.is_empty() => {
                Some(format!("{}{on}", action.pending().trim_end_matches('…')) + "…")
            }
            _ => None,
        }
    }
}

/// How to poll a running step.
pub fn status_path(workstream_id: &str) -> String {
    format!("/api/workstreams/{workstream_id}/verify-status")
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

/// The steps panel shows while work waits in review or the merge queue and is
/// hidden while the agent works on it: a new run hides it and the run's end
/// shows it again. Showing it only reads the steps; nothing runs.
pub fn shows_steps(status: &str) -> bool {
    crate::present::awaiting_review(status)
}

/// The work has just come back from a run (or was first seen) ready for
/// review: its steps are re-read, since the run may have changed them.
pub fn steps_arrived(before: Option<&str>, now: &str) -> bool {
    shows_steps(now) && !before.is_some_and(shows_steps)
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
    fn the_steps_panel_shows_in_review_and_hides_while_the_agent_works() {
        assert!(shows_steps("ready_for_review") && shows_steps("ready_to_merge"));
        let working = ["queued", "running", "needs_action"];
        for status in working.into_iter().chain(["done", "failed", "cancelled"]) {
            assert!(!shows_steps(status), "{status}");
        }
        // The end of a run brings it back and re-reads the steps; staying in
        // review or moving on to the merge queue does not.
        assert!(steps_arrived(Some("running"), "ready_to_merge"));
        assert!(steps_arrived(None, "ready_for_review"));
        assert!(!steps_arrived(Some("ready_for_review"), "ready_to_merge"));
        assert!(!steps_arrived(Some("ready_to_merge"), "ready_to_merge"));
        assert!(!steps_arrived(Some("ready_to_merge"), "running"));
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
            outcome(true, Some(&result)),
            VerifyOutcome {
                ok: true,
                state: VerifyState::Existing,
                runtime_name: String::new(),
                detail: "Finished successfully.".to_owned(),
                output: "42 passing".to_owned(),
                screenshot_kept: true,
            }
        );
        assert_eq!(outcome(false, None), VerifyOutcome::default());
    }

    #[test]
    fn a_reply_keeps_the_state_and_computer_of_a_refusal_and_a_failed_command() {
        use crate::api::CommandResponse;
        let refused = CommandResponse {
            ok: false,
            result: Some(
                json!({ "state": "stale", "detail": "agent/w is at bbbbbbb", "runtimeName": "Mac mini" }),
            ),
            error: Some("agent/w is at bbbbbbb".into()),
        };
        let read = reply(Ok(refused), "x").unwrap();
        assert_eq!(
            (read.ok, read.state, read.ran_on()),
            (
                false,
                VerifyState::Stale,
                Some("Meant for Mac mini.".into())
            )
        );
        assert_eq!(read.state.tone(), Tone::Error);

        let prepared = CommandResponse {
            ok: true,
            result: Some(
                json!({ "state": "prepared", "detail": "Finished successfully.", "runtimeName": "Mac mini" }),
            ),
            error: None,
        };
        let read = reply(Ok(prepared), "x").unwrap();
        assert!(read.state.ran());
        assert_eq!(
            read.ran_on().as_deref(),
            Some(
                "Ran on Mac mini, in a checkout it prepared for this step at the recorded commit."
            )
        );
        // A control plane from before states refuses with only an error.
        let old = CommandResponse {
            ok: false,
            result: None,
            error: Some("No runtime is connected.".into()),
        };
        assert_eq!(
            reply(Ok(old), "x"),
            Err("No runtime is connected.".to_owned())
        );
    }

    #[test]
    fn every_state_has_its_own_heading_and_unknown_ones_are_errors() {
        for (wire, state, tone) in [
            ("no_checkout", VerifyState::NoCheckout, Tone::Warning),
            (
                "credential_unavailable",
                VerifyState::CredentialUnavailable,
                Tone::Warning,
            ),
            ("stale", VerifyState::Stale, Tone::Error),
            ("skipped", VerifyState::Skipped, Tone::Neutral),
            ("unsupported", VerifyState::Unsupported, Tone::Warning),
            ("error", VerifyState::Error, Tone::Error),
            ("from-the-future", VerifyState::Error, Tone::Error),
        ] {
            assert_eq!(VerifyState::parse(wire), state);
            assert_eq!(state.tone(), tone);
            assert!(!state.title().is_empty() && !state.ran());
        }
    }

    #[test]
    fn progress_says_what_the_computer_is_doing() {
        let progress = |state: &str, detail: &str| VerifyProgress {
            state: state.into(),
            runtime_name: "Mac mini".into(),
            detail: detail.into(),
        };
        assert_eq!(
            progress("preparing", "Fetching the repository: 42%")
                .line(VerifyAction::Test)
                .as_deref(),
            Some("Preparing a checkout on Mac mini: Fetching the repository: 42%")
        );
        assert_eq!(
            progress("running", "").line(VerifyAction::Test).as_deref(),
            Some("Running the tests on Mac mini…")
        );
        assert_eq!(progress("idle", "").line(VerifyAction::Test), None);
        assert_eq!(status_path("ws_1"), "/api/workstreams/ws_1/verify-status");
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
