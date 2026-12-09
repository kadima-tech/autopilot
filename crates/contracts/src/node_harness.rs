//! The harness a workflow plugin step (Review, Discovery, …) runs its agent
//! turns on (`node-harness.ts`). The workflow screen saves the user's choice
//! on the node (`node.harness`); a node without one uses the project worker
//! default (`planning.workerAdapter` / `planning.workerModel`), else the
//! project's default harness. With none of the three the step has no harness.

use serde_json::Value;

use crate::project_workflow::ProjectWorkflowNodeHarness;
use crate::views::ProjectHarnessPolicy;

/// Where a step's harness came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeHarnessSource {
    /// The step's own choice.
    Node,
    /// The project worker default.
    Worker,
    /// The project's default harness.
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeHarnessChoice {
    pub adapter: String,
    /// `None` leaves the model to the project's saved model, then the harness default.
    pub model: Option<String>,
    /// `None` is the project's assigned account for the harness.
    pub profile_id: Option<String>,
    pub source: NodeHarnessSource,
}

fn text(value: Option<&str>) -> Option<String> {
    value.map(crate::js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

/// What a step without its own choice runs on: the project worker default,
/// else the project's default harness. `configuration` is the project's
/// configuration (its `planning` settings); `policy` is the harness policy in effect.
pub fn node_harness_default(configuration: &Value, policy: &ProjectHarnessPolicy) -> Option<NodeHarnessChoice> {
    let planning = configuration.get("planning");
    let field = |key: &str| text(planning.and_then(|planning| planning.get(key)).and_then(Value::as_str));
    if let Some(adapter) = field("workerAdapter") {
        return Some(NodeHarnessChoice { adapter, model: field("workerModel"), profile_id: None, source: NodeHarnessSource::Worker });
    }
    policy.default_harness.clone().map(|adapter| NodeHarnessChoice { adapter, model: None, profile_id: None, source: NodeHarnessSource::Project })
}

/// The step's own choice when it saved one, else [`node_harness_default`].
pub fn node_harness_choice(
    harness: Option<&ProjectWorkflowNodeHarness>,
    configuration: &Value,
    policy: &ProjectHarnessPolicy,
) -> Option<NodeHarnessChoice> {
    if let Some(harness) = harness {
        if let Some(adapter) = text(Some(&harness.adapter)) {
            return Some(NodeHarnessChoice {
                adapter,
                model: text(harness.model.as_deref()),
                profile_id: text(harness.profile_id.as_deref()),
                source: NodeHarnessSource::Node,
            });
        }
    }
    node_harness_default(configuration, policy)
}

/// The sentence a step reports when it has no harness at all.
pub fn node_harness_missing(step: &str) -> String {
    format!("{step} has no harness: choose one for this step on the workflow screen, or set the project worker default.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::project_harness_policy;
    use serde_json::json;

    fn choice(harness: Option<ProjectWorkflowNodeHarness>, configuration: Value) -> Option<NodeHarnessChoice> {
        let policy = project_harness_policy(&configuration);
        node_harness_choice(harness.as_ref(), &configuration, &policy)
    }

    #[test]
    fn a_steps_own_choice_wins_over_every_project_default() {
        let harness = ProjectWorkflowNodeHarness { adapter: "dsh".into(), model: Some("deepseek-flash".into()), profile_id: Some("work".into()) };
        let configuration = json!({ "defaultHarness": "codex", "planning": { "workerAdapter": "claude", "workerModel": "sonnet" } });
        assert_eq!(
            choice(Some(harness), configuration),
            Some(NodeHarnessChoice { adapter: "dsh".into(), model: Some("deepseek-flash".into()), profile_id: Some("work".into()), source: NodeHarnessSource::Node })
        );
    }

    #[test]
    fn without_a_choice_the_step_uses_the_worker_default_then_the_project_default_harness() {
        let worker = json!({ "defaultHarness": "codex", "planning": { "workerAdapter": "claude", "workerModel": "sonnet" } });
        assert_eq!(
            choice(None, worker),
            Some(NodeHarnessChoice { adapter: "claude".into(), model: Some("sonnet".into()), profile_id: None, source: NodeHarnessSource::Worker })
        );
        assert_eq!(
            choice(None, json!({ "defaultHarness": "codex", "planning": {} })),
            Some(NodeHarnessChoice { adapter: "codex".into(), model: None, profile_id: None, source: NodeHarnessSource::Project })
        );
    }

    #[test]
    fn with_nothing_set_there_is_no_harness_and_the_step_says_what_to_set() {
        assert_eq!(choice(None, json!({})), None);
        assert_eq!(choice(Some(ProjectWorkflowNodeHarness { adapter: "  ".into(), model: None, profile_id: None }), json!({})), None);
        assert!(node_harness_missing("Review").starts_with("Review has no harness: choose one for this step on the workflow screen"));
    }

    #[test]
    fn a_node_saves_its_harness_trimmed_and_refuses_an_empty_one() {
        let node = json!({ "id": "review", "title": "Review", "plugin": "autopilot.review", "agent": "autopilot.review/agent", "order": 1 });
        let with = |harness: Value| {
            let mut value = node.clone();
            value["harness"] = harness;
            crate::parse::<crate::project_workflow::ProjectWorkflowNode>(&value)
        };
        let parsed = with(json!({ "adapter": " claude ", "model": "opus" })).unwrap();
        assert_eq!(serde_json::to_value(parsed.harness).unwrap(), json!({ "adapter": "claude", "model": "opus" }));
        assert!(crate::parse::<crate::project_workflow::ProjectWorkflowNode>(&node).unwrap().harness.is_none());
        assert!(with(json!({ "adapter": "" })).is_err());
        let trimmed = choice(None, json!({ "planning": { "workerAdapter": " claude " } })).unwrap();
        assert_eq!((trimmed.adapter.as_str(), trimmed.source), ("claude", NodeHarnessSource::Worker));
    }
}
