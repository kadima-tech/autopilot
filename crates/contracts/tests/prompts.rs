//! Replays `packages/contracts/src/fixtures/prompts.json`: each run's lease
//! `chat` block and composed prompt must be byte-identical to the TypeScript.

use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::design_review::DesignHandoffReference;
use autopilot_contracts::prompt_parts::{
    compose_prompt, PluginToolUsage, PromptContext, PromptTask, PromptTools, PromptWorkspace,
};
use autopilot_contracts::tools::LeaseToolGrant;
use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions, LeaseToolUrls};
use serde_json::Value;

const FIXTURE: &str = include_str!("../../../packages/contracts/src/fixtures/prompts.json");

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[test]
fn lease_chats_and_prompts_match_the_typescript() {
    let cases: Vec<Value> = serde_json::from_str(FIXTURE).unwrap();
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        let surface: ChatSurface = serde_json::from_value(case["surface"].clone()).unwrap();
        let tools: Option<LeaseToolUrls> = case
            .get("tools")
            .filter(|v| !v.is_null())
            .map(|v| serde_json::from_value(v.clone()).unwrap());
        let grants: Option<Vec<LeaseToolGrant>> = case
            .get("toolGrants")
            .map(|v| serde_json::from_value(v.clone()).unwrap());
        let instructions: Option<Vec<String>> = case
            .get("instructions")
            .map(|v| serde_json::from_value(v.clone()).unwrap());
        let options = LeaseChatOptions {
            conflict_fix: case
                .get("conflictFix")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            tools: tools.as_ref(),
            tool_grants: grants,
            instructions,
        };
        let chat = lease_chat(surface, &options);
        assert_eq!(
            serde_json::to_value(&chat).unwrap(),
            case["chat"],
            "{name}: chat"
        );

        let granted = |id: &str| {
            chat.tool_grants
                .iter()
                .find(|grant| grant.id == id)
                .map(|grant| grant.url.as_str())
        };
        let design: Option<DesignHandoffReference> = case
            .get("task")
            .and_then(|task| task.get("design"))
            .map(|v| serde_json::from_value(v.clone()).unwrap());
        let task = case.get("task").map(|task| PromptTask {
            title: text(task, "title"),
            objective: text(task, "objective"),
            design: design.as_ref(),
        });
        let workspace = case.get("workspace").map(|w| PromptWorkspace {
            worktree: text(w, "worktree").unwrap(),
            branch: text(w, "branch").unwrap(),
            base_branch: text(w, "baseBranch"),
            workstream_branch: text(w, "workstreamBranch"),
        });
        // As the worker composes a run's prompt: plugin tools are the grants that say how to use them.
        let plugin_tools: Vec<PluginToolUsage> = chat
            .tool_grants
            .iter()
            .filter_map(|grant| {
                grant.usage.as_deref().map(|usage| PluginToolUsage {
                    id: &grant.id,
                    usage,
                })
            })
            .collect();
        let ctx = PromptContext {
            task,
            tools: Some(PromptTools {
                open_change_url: granted("pr.open"),
                image_url: granted("image.add"),
                memory_url: granted("memory.propose"),
            }),
            plugin_tools: &plugin_tools,
            plugin_instructions: chat.instructions.as_deref().unwrap_or_default(),
            workspace,
        };
        let prompt = compose_prompt(&chat.prompt_parts, &ctx);
        for channel in ["system", "task", "combined"] {
            let actual = serde_json::to_value(&prompt).unwrap()[channel].clone();
            assert_eq!(actual, case["prompt"][channel], "{name}: {channel}");
        }
    }
}
