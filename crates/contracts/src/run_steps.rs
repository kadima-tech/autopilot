use crate::contract;
use crate::domain::RunStatus;
use crate::js::parse_date_ms;

pub const MAX_RUN_STEPS: usize = 50;

#[contract(derive(Default))]
pub enum RunStepState {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

impl RunStepState {
    pub const fn over(self) -> bool {
        matches!(self, RunStepState::Done | RunStepState::Failed | RunStepState::Skipped)
    }

    pub const fn label(self) -> &'static str {
        match self {
            RunStepState::Pending => "Pending",
            RunStepState::Running => "Running",
            RunStepState::Done => "Done",
            RunStepState::Failed => "Failed",
            RunStepState::Skipped => "Skipped",
        }
    }
}

/// A step of a run's own plan ("Restart replica").
#[contract]
pub struct RunStep {
    /// Unique in the plan.
    #[contract(trim, min = 1, max = 200)]
    pub name: String,
    #[contract(default)]
    pub state: RunStepState,
    /// What it does, or how it went.
    #[contract(trim, max = 2000)]
    pub detail: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// The name of the computer it runs or ran on.
    #[contract(max = 200)]
    pub computer: Option<String>,
}

/// A step to add to a plan, or what changes about the step of that name. What is left out stays as it was.
#[contract]
pub struct RunStepInput {
    #[contract(trim, min(1, "Name the step"), max = 200)]
    pub name: String,
    /// A new step is `pending` unless this says otherwise.
    pub state: Option<RunStepState>,
    /// What it does, or how it went. An empty text clears it.
    #[contract(trim, max = 2000)]
    pub detail: Option<String>,
    /// ISO 8601. The server fills in when the step was reported as running.
    #[contract(max = 40)]
    pub started_at: Option<String>,
    /// ISO 8601. The server fills in when the step was reported as over.
    #[contract(max = 40)]
    pub finished_at: Option<String>,
    /// The computer the step runs on, when that is not the run's own.
    #[contract(trim, max = 200)]
    pub computer: Option<String>,
}

#[contract]
pub struct RunStepsInput {
    #[contract(max = MAX_RUN_STEPS, default)]
    pub steps: Vec<RunStepInput>,
    /// The steps are the whole plan, in this order: a step they leave out is dropped, and one they name keeps its state.
    #[contract(default)]
    pub replace: bool,
}

/// The plan after `input`, or why it is refused. `computer` is the one the run is on.
pub fn updated_plan(plan: &[RunStep], input: &RunStepsInput, computer: Option<&str>, now: &str) -> Result<Vec<RunStep>, String> {
    let mut next: Vec<RunStep> = if input.replace { Vec::new() } else { plan.to_vec() };
    for (index, step) in input.steps.iter().enumerate() {
        if input.steps[..index].iter().any(|earlier| earlier.name == step.name) {
            return Err(format!("“{}” is in the list twice. Give every step its own name.", step.name));
        }
        for (field, at) in [("startedAt", &step.started_at), ("finishedAt", &step.finished_at)] {
            if at.as_deref().is_some_and(|at| parse_date_ms(at).is_none()) {
                return Err(format!("{field} of “{}” is not an ISO 8601 time.", step.name));
            }
        }
        let known = plan.iter().find(|known| known.name == step.name);
        let updated = updated_step(known, step, computer, now);
        match next.iter_mut().find(|known| known.name == step.name) {
            Some(known) => *known = updated,
            None => next.push(updated),
        }
    }
    if next.len() > MAX_RUN_STEPS {
        return Err(format!("A plan has at most {MAX_RUN_STEPS} steps."));
    }
    Ok(next)
}

fn updated_step(known: Option<&RunStep>, input: &RunStepInput, computer: Option<&str>, now: &str) -> RunStep {
    let mut step = known.cloned().unwrap_or_else(|| RunStep {
        name: input.name.clone(),
        state: RunStepState::Pending,
        detail: None,
        started_at: None,
        finished_at: None,
        computer: None,
    });
    let before = step.state;
    step.state = input.state.unwrap_or(before);
    if step.state != before {
        match step.state {
            RunStepState::Running => step.started_at = Some(now.to_string()),
            RunStepState::Pending => step.started_at = None,
            _ => {}
        }
        step.finished_at = step.state.over().then(|| now.to_string());
        if step.state == RunStepState::Running {
            step.computer = computer.map(str::to_string);
        }
    }
    let given = |value: &Option<String>, kept: Option<String>| match value {
        Some(text) => Some(text.clone()).filter(|text| !text.is_empty()),
        None => kept,
    };
    step.detail = given(&input.detail, step.detail);
    step.started_at = given(&input.started_at, step.started_at);
    step.finished_at = given(&input.finished_at, step.finished_at);
    step.computer = given(&input.computer, step.computer);
    step
}

/// The plan as it reads now: a run that is over has no running step, whatever it said last.
pub fn settled_plan(mut plan: Vec<RunStep>, run: RunStatus, finished_at: Option<&str>) -> Vec<RunStep> {
    let left_as = match run {
        RunStatus::Completed => RunStepState::Done,
        RunStatus::Failed | RunStatus::Stalled => RunStepState::Failed,
        RunStatus::Cancelled => RunStepState::Skipped,
        _ => return plan,
    };
    for step in plan.iter_mut().filter(|step| step.state == RunStepState::Running) {
        step.state = left_as;
        step.finished_at = finished_at.map(str::to_string);
    }
    plan
}

/// The running step that started last.
pub fn live_step(plan: &[RunStep]) -> Option<&RunStep> {
    let started = |step: &RunStep| step.started_at.as_deref().and_then(parse_date_ms).unwrap_or(0.0);
    plan.iter().filter(|step| step.state == RunStepState::Running).max_by(|a, b| started(a).total_cmp(&started(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const T1: &str = "2026-12-26T10:00:00.000Z";
    const T2: &str = "2026-12-26T10:05:00.000Z";
    const T3: &str = "2026-12-26T10:09:00.000Z";

    fn input(value: serde_json::Value) -> RunStepsInput {
        serde_json::from_value(value).unwrap()
    }

    fn plan(names: &[&str]) -> Vec<RunStep> {
        let steps: Vec<_> = names.iter().map(|name| serde_json::json!({ "name": name })).collect();
        updated_plan(&[], &input(serde_json::json!({ "steps": steps })), None, T1).unwrap()
    }

    fn states(plan: &[RunStep]) -> Vec<(&str, RunStepState)> {
        plan.iter().map(|step| (step.name.as_str(), step.state)).collect()
    }

    #[test]
    fn a_step_keeps_its_times_and_computer_from_start_to_finish() {
        let running = updated_plan(&plan(&["Restart replica", "Verify"]), &input(serde_json::json!({ "steps": [{ "name": "Restart replica", "state": "running" }] })), Some("mac-mini"), T1).unwrap();
        assert_eq!(live_step(&running).map(|step| step.name.as_str()), Some("Restart replica"));
        let done = updated_plan(&running, &input(serde_json::json!({ "steps": [{ "name": "Restart replica", "state": "done", "detail": "Back in 4 s" }] })), Some("other"), T2).unwrap();
        let step = &done[0];
        assert_eq!((step.started_at.as_deref(), step.finished_at.as_deref()), (Some(T1), Some(T2)));
        assert_eq!((step.computer.as_deref(), step.detail.as_deref()), (Some("mac-mini"), Some("Back in 4 s")));
        assert_eq!(done[1].state, RunStepState::Pending);
        let again = updated_plan(&done, &input(serde_json::json!({ "steps": [{ "name": "Restart replica", "state": "running" }] })), Some("other"), T3).unwrap();
        assert_eq!((again[0].started_at.as_deref(), again[0].finished_at.as_deref(), again[0].computer.as_deref()), (Some(T3), None, Some("other")));
    }

    #[test]
    fn repeating_an_update_changes_nothing() {
        let update = input(serde_json::json!({ "steps": [{ "name": "A", "state": "running" }] }));
        let once = updated_plan(&plan(&["A"]), &update, Some("mac-mini"), T1).unwrap();
        assert_eq!(updated_plan(&once, &update, Some("mac-mini"), T2).unwrap(), once);
    }

    #[test]
    fn an_update_adds_steps_and_a_replacement_drops_them_but_keeps_states() {
        let started = updated_plan(&plan(&["A", "B"]), &input(serde_json::json!({ "steps": [{ "name": "B", "state": "done" }, { "name": "C" }] })), None, T1).unwrap();
        assert_eq!(states(&started), [("A", RunStepState::Pending), ("B", RunStepState::Done), ("C", RunStepState::Pending)]);
        let replaced = updated_plan(&started, &input(serde_json::json!({ "steps": [{ "name": "D" }, { "name": "B" }], "replace": true })), None, T2).unwrap();
        assert_eq!(states(&replaced), [("D", RunStepState::Pending), ("B", RunStepState::Done)]);
    }

    #[test]
    fn a_plan_refuses_doubles_bad_times_and_too_many_steps() {
        let refuse = |value| updated_plan(&[], &input(value), None, T1).unwrap_err();
        assert!(refuse(serde_json::json!({ "steps": [{ "name": "A" }, { "name": "A" }] })).contains("twice"));
        assert!(refuse(serde_json::json!({ "steps": [{ "name": "A", "startedAt": "just now" }] })).contains("startedAt"));
        let names: Vec<String> = (0..MAX_RUN_STEPS).map(|index| format!("step {index}")).collect();
        let full = plan(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(updated_plan(&full, &input(serde_json::json!({ "steps": [{ "name": "one more" }] })), None, T1).unwrap_err().contains("at most"));
    }

    #[test]
    fn a_run_that_is_over_has_no_running_step() {
        let running = updated_plan(&plan(&["A", "B"]), &input(serde_json::json!({ "steps": [{ "name": "A", "state": "running" }] })), None, T1).unwrap();
        for (status, state) in [
            (RunStatus::Running, RunStepState::Running),
            (RunStatus::Paused, RunStepState::Running),
            (RunStatus::Completed, RunStepState::Done),
            (RunStatus::Failed, RunStepState::Failed),
            (RunStatus::Stalled, RunStepState::Failed),
            (RunStatus::Cancelled, RunStepState::Skipped),
        ] {
            let shown = settled_plan(running.clone(), status, Some(T2));
            assert_eq!(states(&shown), [("A", state), ("B", RunStepState::Pending)], "{status:?}");
            assert_eq!(shown[0].finished_at.is_some(), state.over(), "{status:?}");
        }
    }

    #[test]
    fn the_live_step_is_the_one_that_started_last() {
        let steps = serde_json::json!([{ "name": "A", "state": "running", "startedAt": T2 }, { "name": "B", "state": "running", "startedAt": T1 }]);
        let both = updated_plan(&[], &input(serde_json::json!({ "steps": steps })), None, T3).unwrap();
        assert_eq!(live_step(&both).map(|step| step.name.as_str()), Some("A"));
        assert_eq!(live_step(&plan(&["A"])), None);
    }
}
