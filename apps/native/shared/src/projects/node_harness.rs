//! A workflow plugin step's harness on the workflow screen: the picker
//! selection a node's saved choice represents, the `node.harness` value a
//! selection saves, and the project default a node without a choice runs on.
//! Which default applies is `autopilot_contracts::node_harness`, the same
//! rule the API queues the step's turn with.

use crate::api::Harness;
use crate::harness::instances::run_label;
use crate::harness::{HarnessSelection, InstanceChoice, PickerContext};
use autopilot_contracts::node_harness::{node_harness_default, NodeHarnessSource};
use autopilot_contracts::project_workflow::ProjectWorkflowNodeHarness;
use autopilot_contracts::views::project_harness_policy;
use serde_json::{Map, Value};

/// The picker selection a node's saved choice represents; no choice is the
/// project default row.
pub fn selection_for(harness: Option<&ProjectWorkflowNodeHarness>, ctx: &PickerContext) -> HarnessSelection {
    match harness {
        Some(harness) => HarnessSelection::from_run(ctx, &harness.adapter, harness.profile_id.as_deref(), harness.model.as_deref().unwrap_or("")),
        None => HarnessSelection::default(),
    }
}

/// The value a selection saves on the node; the default row clears it.
pub fn node_harness(selection: &HarnessSelection, ctx: &PickerContext) -> Result<Option<ProjectWorkflowNodeHarness>, String> {
    Ok(selection.pinned(ctx)?.and_then(|fields| {
        Some(ProjectWorkflowNodeHarness { adapter: fields.adapter?, model: fields.model, profile_id: fields.profile_id })
    }))
}

/// Why a node's saved choice cannot run as it stands: a model the harness no
/// longer offers, or a harness/account the project or the fleet no longer
/// offers. The step stops with the reason rather than using another harness.
pub fn choice_problem(selection: &HarnessSelection, ctx: &PickerContext) -> Option<String> {
    if let Some(blocking) = selection.blocking_error(ctx) {
        return Some(blocking);
    }
    match &selection.choice {
        InstanceChoice::Instance(_) if selection.instance(ctx).is_none() => Some(
            "This harness is not available to this project right now. The step will stop and say so instead of running on another harness.".to_owned(),
        ),
        _ => None,
    }
}

/// What a node without its own choice runs on, as the screen says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultHarness {
    pub label: String,
    /// The project has no default, so the step cannot run until one is set.
    pub missing: bool,
}

/// `configuration` is the project's stored configuration (its `planning`
/// settings); `effective` is the configuration whose harness policy is in effect.
pub fn default_harness(configuration: &Map<String, Value>, effective: &Map<String, Value>, harnesses: &[Harness]) -> DefaultHarness {
    let policy = project_harness_policy(&Value::Object(effective.clone()));
    let Some(choice) = node_harness_default(&Value::Object(configuration.clone()), &policy) else {
        return DefaultHarness {
            label: "No project worker default: choose a harness for this step, or set the project worker default.".to_owned(),
            missing: true,
        };
    };
    let source = match choice.source {
        NodeHarnessSource::Project => "Project default harness",
        NodeHarnessSource::Worker | NodeHarnessSource::Node => "Project worker default",
    };
    let model = choice.model.or_else(|| policy.harness_models.get(&choice.adapter).cloned()).unwrap_or_else(|| "harness default".to_owned());
    DefaultHarness { label: format!("{source} · {} · {model}", run_label(harnesses, &choice.adapter, None)), missing: false }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::instances::tests::claude;
    use crate::harness::{HarnessPolicy, PickerSpec};
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn context<'a>(fleet: &'a [Harness], policy: &'a HarnessPolicy, spec: &'a PickerSpec) -> PickerContext<'a> {
        PickerContext { harnesses: fleet, runtimes: &[], policy, spec, now: 0 }
    }

    #[test]
    fn a_node_without_a_choice_is_the_project_default_row_and_saves_nothing() {
        let (fleet, policy, spec) = (vec![claude()], HarnessPolicy::default(), PickerSpec::node_choice());
        let ctx = context(&fleet, &policy, &spec);
        let selection = selection_for(None, &ctx);
        assert_eq!(selection.choice, InstanceChoice::Default);
        assert_eq!(node_harness(&selection, &ctx), Ok(None));
        assert_eq!(selection.view(&ctx).instance_labels.first().map(String::as_str), Some("Project default"));
    }

    #[test]
    fn a_saved_choice_round_trips_and_an_unavailable_one_stays_visible() {
        let (fleet, policy, spec) = (vec![claude()], HarnessPolicy::default(), PickerSpec::node_choice());
        let ctx = context(&fleet, &policy, &spec);
        let saved = ProjectWorkflowNodeHarness { adapter: "claude".into(), model: Some("opus".into()), profile_id: Some("prof_work".into()) };
        let selection = selection_for(Some(&saved), &ctx);
        let again = node_harness(&selection, &ctx).unwrap().expect("a pinned choice");
        assert_eq!((again.adapter.as_str(), again.profile_id.as_deref()), ("claude", Some("prof_work")));

        assert_eq!(choice_problem(&selection, &ctx), None);

        let gone = ProjectWorkflowNodeHarness { adapter: "codex".into(), model: None, profile_id: None };
        let selection = selection_for(Some(&gone), &ctx);
        let view = selection.view(&ctx);
        assert!(view.instance_label.ends_with("(unavailable)"), "{}", view.instance_label);
        assert!(choice_problem(&selection, &ctx).is_some_and(|problem| problem.contains("not available")));
    }

    #[test]
    fn the_default_names_the_worker_default_then_the_project_harness_then_says_none() {
        let fleet = vec![claude()];
        let worker = object(json!({ "planning": { "workerAdapter": "claude", "workerModel": "opus" } }));
        let shown = default_harness(&worker, &worker, &fleet);
        assert!(!shown.missing);
        assert!(shown.label.starts_with("Project worker default · "), "{}", shown.label);
        assert!(shown.label.ends_with(" · opus"), "{}", shown.label);

        let project = object(json!({ "defaultHarness": "claude" }));
        let shown = default_harness(&Map::new(), &project, &fleet);
        assert!(shown.label.starts_with("Project default harness · "), "{}", shown.label);
        assert!(shown.label.ends_with(" · harness default"), "{}", shown.label);

        let none = default_harness(&Map::new(), &Map::new(), &fleet);
        assert!(none.missing);
        assert!(none.label.starts_with("No project worker default"));
    }
}
