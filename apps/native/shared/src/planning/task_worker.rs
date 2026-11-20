//! A planning ticket's worker harness/account/model choice: the selection the
//! task page shows, and the `projectTask.worker` payload that records it.
//!
//! Choosing is not starting. This module never calls a start, approval, retry
//! or merge path; it only builds the command that stores the choice.

use crate::design::ProjectTask;
use crate::harness::{HarnessSelection, InstanceChoice, PickerContext};
use serde_json::{json, Value};

/// The picker selection a ticket currently represents.
pub fn selection_for(task: &ProjectTask, ctx: &PickerContext) -> HarnessSelection {
    let Some(worker) = task.worker.as_ref().filter(|worker| worker.explicit) else {
        return HarnessSelection::new(InstanceChoice::Default, String::new());
    };
    let Some(adapter) = worker
        .adapter
        .as_deref()
        .filter(|adapter| !adapter.is_empty())
    else {
        return HarnessSelection::new(InstanceChoice::Default, String::new());
    };
    HarnessSelection::from_run(
        ctx,
        adapter,
        worker.profile_id.as_deref(),
        worker.model.as_deref().unwrap_or(""),
    )
}

/// The `projectTask.worker` payload for a choice; the default row clears it.
pub fn worker_payload(
    task_id: &str,
    selection: &HarnessSelection,
    ctx: &PickerContext,
) -> Result<Value, String> {
    if selection.choice == InstanceChoice::Default {
        return Ok(json!({ "taskId": task_id, "adapter": Value::Null }));
    }
    let fields = selection.request(ctx)?;
    let Some(adapter) = fields.adapter.filter(|adapter| !adapter.is_empty()) else {
        return Err("Choose a harness instance before saving this ticket's worker.".to_owned());
    };
    Ok(json!({
        "taskId": task_id,
        "adapter": adapter,
        "model": fields.model,
        "profileId": fields.profile_id,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Harness, HarnessInstance, HarnessModel, HarnessUsage, ModelCatalog};
    use crate::design::{TaskWorkerChoice, TaskWorkerDefault};
    use crate::harness::instances::tests::{account, claude};
    use crate::harness::{HarnessPolicy, PickerSpec};

    fn harness() -> Harness {
        Harness {
            id: "claude".into(),
            name: "Claude Code".into(),
            status: "ready".into(),
            adapter: Some("claude".into()),
            instances: vec![HarnessInstance {
                profile_id: Some("work".into()),
                usage: HarnessUsage {
                    plan: Some("Max".into()),
                    ..Default::default()
                },
                ..Default::default()
            }],
            profiles: vec![account("work", "Work")],
            models: Some(ModelCatalog {
                status: "ok".into(),
                models: vec![
                    HarnessModel {
                        id: "opus".into(),
                        label: "Opus".into(),
                        default: false,
                        ..Default::default()
                    },
                    HarnessModel {
                        id: "sonnet".into(),
                        label: "Sonnet".into(),
                        default: true,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..claude()
        }
    }

    fn context<'a>(
        fleet: &'a [Harness],
        policy: &'a HarnessPolicy,
        spec: &'a PickerSpec,
    ) -> PickerContext<'a> {
        PickerContext {
            harnesses: fleet,
            runtimes: &[],
            policy,
            spec,
            now: 0,
        }
    }

    fn task(worker: Option<TaskWorkerChoice>) -> ProjectTask {
        ProjectTask {
            id: "task_1".into(),
            worker,
            ..Default::default()
        }
    }

    #[test]
    fn a_ticket_without_a_choice_starts_on_the_project_default_row() {
        let fleet = vec![harness()];
        let policy = HarnessPolicy::default();
        let spec = PickerSpec::task_choice();
        let ctx = context(&fleet, &policy, &spec);
        let selection = selection_for(&task(None), &ctx);
        assert_eq!(selection.choice, InstanceChoice::Default);
        assert_eq!(
            worker_payload("task_1", &selection, &ctx).unwrap(),
            json!({ "taskId": "task_1", "adapter": null })
        );
    }

    #[test]
    fn an_explicit_ticket_choice_round_trips_harness_account_and_model() {
        let fleet = vec![harness()];
        let policy = HarnessPolicy::default();
        let spec = PickerSpec::task_choice();
        let ctx = context(&fleet, &policy, &spec);
        let task = task(Some(TaskWorkerChoice {
            explicit: true,
            adapter: Some("claude".into()),
            model: Some("opus".into()),
            profile_id: Some("work".into()),
            label: "Claude Code · opus".into(),
            blocking: None,
            project: TaskWorkerDefault::default(),
        }));
        let selection = selection_for(&task, &ctx);
        assert_eq!(selection.view(&ctx).summary(), "Claude Code · Work · Opus");
        assert_eq!(
            worker_payload("task_1", &selection, &ctx).unwrap(),
            json!({
                "taskId": "task_1",
                "adapter": "claude",
                "model": "opus",
                "profileId": "work"
            })
        );
    }

    #[test]
    fn the_picker_offers_the_project_default_and_no_scripted_test_double() {
        let fleet = vec![harness()];
        let policy = HarnessPolicy::default();
        let spec = PickerSpec::task_choice();
        let ctx = context(&fleet, &policy, &spec);
        let view = HarnessSelection::default().view(&ctx);
        assert_eq!(view.instance_labels.first().unwrap(), "Project default");
        assert_eq!(view.instance_labels.len(), 2);
        assert!(view
            .instance_labels
            .iter()
            .all(|label| !label.contains("Scripted")));
        assert!(view.instance_labels[1].contains("Max"));
    }
}
