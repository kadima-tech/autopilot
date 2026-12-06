//! What a project's runs may do without asking. Port of `toolApprovalPolicy`
//! and `playbookApprovalRules` in `apps/plugin-host/src/domain/tool-approval-policy.ts`,
//! for deciding a tool call and for the run context snapshot.
//!
//! A run's declared capability is the default rules, the commands the operator
//! wrote in the project's playbook and what the user chose to "always allow".
//! A playbook entry an agent recorded grants nothing until an operator changes
//! it, so a run can never grant itself a command.

use autopilot_contracts::js;
use autopilot_contracts::tool_approval::{command_approval_rules, default_tool_approval_rules, project_auto_approves_tools};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

/// Playbook entries that are commands a run executes; `toolchains` is prose.
const DECLARED_COMMAND_FIELDS: &[&str] = &["run", "runFake", "runReal", "build", "test", "capture", "captureFallback"];
/// The fields an agent's mark can be on (`PLAYBOOK_COMMAND_FIELDS`).
const RECORDABLE_FIELDS: &[&str] = &["toolchains", "setup", "run", "runFake", "runReal", "build", "test", "capture"];
const MAX_FIELD: usize = 20_000;

pub struct ToolApprovalPolicy {
    pub auto_approve: bool,
    pub rules: Vec<String>,
    /// Where each rule came from (`default`, `playbook`, `project`), in `rules` order.
    pub sources: Vec<&'static str>,
}

impl ToolApprovalPolicy {
    /// The TypeScript `ToolApprovalPolicy`, as the run context snapshot stores it.
    pub fn to_value(&self) -> Value {
        json!({
            "autoApprove": self.auto_approve,
            "rules": self.rules.iter().zip(&self.sources).map(|(rule, source)| json!({ "rule": rule, "source": source })).collect::<Vec<_>>(),
        })
    }
}

fn as_object(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::String(text)) => match serde_json::from_str(text) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

/// Whether an agent's mark on `field` is one `playbookRecords` keeps.
fn recorded_by_agent(recorded: &Map<String, Value>, field: &str) -> bool {
    let record = as_object(recorded.get(field));
    RECORDABLE_FIELDS.contains(&field)
        && record.get("by").and_then(Value::as_str) == Some("agent")
        && record.get("runId").is_some_and(Value::is_string)
        && record.get("at").is_some_and(Value::is_string)
}

/// The rules the operator declared through the playbook's commands.
fn playbook_approval_rules(configuration: &Value) -> Vec<String> {
    let playbook = match configuration.get("playbook") {
        Some(Value::Object(playbook)) => playbook.clone(),
        _ => Map::new(),
    };
    let recorded = as_object(as_object(configuration.get("playbook")).get("recorded"));
    let mut rules = Vec::new();
    for field in DECLARED_COMMAND_FIELDS {
        let Some(command) = playbook.get(*field).and_then(Value::as_str).map(js::trim).filter(|command| !command.is_empty()) else { continue };
        if recorded_by_agent(&recorded, field) {
            continue;
        }
        rules.extend(command_approval_rules(&js::slice(command, 0, MAX_FIELD)));
    }
    rules
}

/// Every rule in effect for a project, defaults first, each once.
pub async fn tool_approval_policy(db: &PgPool, project_id: &str, configuration: &Value) -> sqlx::Result<ToolApprovalPolicy> {
    let remembered: Vec<String> =
        sqlx::query_scalar("select rule from tool_approval_rules where project_id = $1 order by created_at asc, rule asc").bind(project_id).fetch_all(db).await?;
    let mut rules: Vec<String> = Vec::new();
    let mut sources: Vec<&'static str> = Vec::new();
    let defaults = default_tool_approval_rules().iter().cloned().map(|rule| (rule, "default"));
    let playbook = playbook_approval_rules(configuration).into_iter().map(|rule| (rule, "playbook"));
    for (rule, source) in defaults.chain(playbook).chain(remembered.into_iter().map(|rule| (rule, "project"))) {
        if !rules.contains(&rule) {
            rules.push(rule);
            sources.push(source);
        }
    }
    Ok(ToolApprovalPolicy { auto_approve: project_auto_approves_tools(configuration), rules, sources })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn operator_commands_grant_and_agent_records_do_not() {
        let configuration = json!({ "playbook": {
            "test": " cargo test --workspace ",
            "build": "pnpm build",
            "toolchains": "rustup",
            "recorded": { "build": { "by": "agent", "runId": "run_1", "at": "2026-01-01T00:00:00.000Z" } },
        } });
        assert_eq!(playbook_approval_rules(&configuration), vec!["bash:cargo test".to_string()]);
    }
}
