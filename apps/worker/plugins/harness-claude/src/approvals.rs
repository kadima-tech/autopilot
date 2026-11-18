//! Claude Code settings for a run: its own sandbox off, Autopilot's command
//! allowed, and every other permission-gated call routed through Autopilot.

use autopilot_worker_kit::process::APPROVAL_WAIT_MS;
use autopilot_worker_kit::AdapterContext;
use serde_json::{json, Value};

/// Claude tools that need a permission in `acceptEdits` mode; edits and reads never do.
const CLAUDE_APPROVAL_MATCHER: &str = "Bash|WebFetch|WebSearch|mcp__.*";

/// Autopilot's own command; every verb checks the run's grants on the
/// control plane, so Claude need not ask before running it.
const AUTOPILOT_COMMAND_RULE: &str = "Bash(autopilot:*)";

/// Claude Code's bash sandbox blocks the network except for listed domains,
/// but a run installs dependencies and runs tests. The worktree (or
/// OpenShell) is the isolation boundary, so every run turns it off.
pub fn base_settings() -> Value {
    json!({ "sandbox": { "enabled": false } })
}

/// Claude Code settings for a run that has Autopilot's tools: the run's own
/// `autopilot` command is always allowed, and with an approval endpoint
/// every other gated call goes through `autopilot approval hook`.
pub fn claude_run_settings(ctx: &AdapterContext) -> Value {
    let Some(tools) = ctx.tools.as_ref() else { return base_settings() };
    let mut settings = base_settings();
    settings["permissions"] = json!({ "allow": [AUTOPILOT_COMMAND_RULE] });
    if tools.approval_url.as_deref().is_some_and(|url| !url.is_empty()) {
        // Seconds; longer than the hook's own wait so it can answer before Claude gives up.
        settings["hooks"] = json!({
            "PreToolUse": [{
                "matcher": CLAUDE_APPROVAL_MATCHER,
                "hooks": [{ "type": "command", "command": "autopilot approval hook", "timeout": APPROVAL_WAIT_MS / 1000 + 60 }]
            }]
        });
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::worker::AgentToolAccess;
    use autopilot_worker_kit::testing::context;

    fn tools(approval_url: Option<&str>) -> AgentToolAccess {
        AgentToolAccess {
            planning_url: None,
            open_change_url: None,
            image_url: String::new(),
            memory_url: None,
            approval_url: approval_url.map(str::to_owned),
            token: "t".into(),
        }
    }

    #[test]
    fn the_hook_is_installed_only_with_an_approval_endpoint() {
        let mut ctx = context(std::path::Path::new("/tmp"));
        assert_eq!(claude_run_settings(&ctx), base_settings());
        ctx.tools = Some(tools(Some("http://control/api/approvals")));
        let settings = claude_run_settings(&ctx);
        assert_eq!(settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "autopilot approval hook");
        assert_eq!(settings["sandbox"]["enabled"], false);
        ctx.tools = Some(tools(None));
        let settings = claude_run_settings(&ctx);
        assert_eq!(settings["permissions"]["allow"][0], "Bash(autopilot:*)");
        assert!(settings.get("hooks").is_none());
    }
}
