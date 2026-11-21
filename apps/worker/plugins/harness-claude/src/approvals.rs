//! Claude Code settings for a run: its own sandbox off, Autopilot's command
//! allowed, the system scratch directory readable, and every other
//! permission-gated call routed through Autopilot.

use autopilot_worker_kit::process::APPROVAL_WAIT_MS;
use autopilot_worker_kit::AdapterContext;
use serde_json::{json, Value};

/// Claude tools that need a permission in `acceptEdits` mode; edits and reads never do.
const CLAUDE_APPROVAL_MATCHER: &str = "Bash|WebFetch|WebSearch|mcp__.*";

/// The same without Bash, for a run whose commands need no approval.
const CLAUDE_APPROVAL_MATCHER_UNATTENDED: &str = "WebFetch|WebSearch|mcp__.*";

/// Every shell command, for a run whose commands need no approval.
const ANY_COMMAND_RULE: &str = "Bash";

/// Autopilot's own command; every verb checks the run's grants on the
/// control plane, so Claude need not ask before running it.
const AUTOPILOT_COMMAND_RULE: &str = "Bash(autopilot:*)";

/// Claude Code's bash sandbox blocks the network except for listed domains,
/// but a run installs dependencies and runs tests. The worktree (or
/// OpenShell) is the isolation boundary, so every run turns it off.
pub fn base_settings() -> Value {
    json!({ "sandbox": { "enabled": false } })
}

/// The system scratch directories. A run writes screenshots and other
/// throwaway files there and must be able to open them again; in
/// `acceptEdits` mode Claude refuses any path outside the worktree unless it
/// is listed, and a headless run has nobody to grant it.
pub fn scratch_directories() -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    let temp = std::env::temp_dir();
    let candidates = [Some(temp.clone()), std::fs::canonicalize(&temp).ok(), Some("/tmp".into()), std::fs::canonicalize("/tmp").ok()];
    for dir in candidates.into_iter().flatten() {
        let dir = dir.display().to_string();
        let dir = if dir.len() > 1 { dir.trim_end_matches('/').to_owned() } else { dir };
        if !dir.is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Claude Code settings for a run: the scratch directories are reachable;
/// with Autopilot's tools the run's own `autopilot` command is always
/// allowed, and with an approval endpoint every other gated call goes
/// through `autopilot approval hook`. A run with unattended commands (a
/// design run, whose scripts build its artifact and which has nobody to ask)
/// may run any shell command; web and MCP calls stay gated.
pub fn claude_run_settings(ctx: &AdapterContext) -> Value {
    let mut settings = base_settings();
    settings["permissions"] = json!({ "additionalDirectories": scratch_directories() });
    let mut allow: Vec<&str> = Vec::new();
    if ctx.unattended_commands {
        allow.push(ANY_COMMAND_RULE);
    }
    if ctx.tools.is_some() {
        allow.push(AUTOPILOT_COMMAND_RULE);
    }
    if !allow.is_empty() {
        settings["permissions"]["allow"] = json!(allow);
    }
    let Some(tools) = ctx.tools.as_ref() else { return settings };
    if tools.approval_url.as_deref().is_some_and(|url| !url.is_empty()) {
        let matcher = if ctx.unattended_commands { CLAUDE_APPROVAL_MATCHER_UNATTENDED } else { CLAUDE_APPROVAL_MATCHER };
        // Seconds; longer than the hook's own wait so it can answer before Claude gives up.
        settings["hooks"] = json!({
            "PreToolUse": [{
                "matcher": matcher,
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
        let bare = claude_run_settings(&ctx);
        assert_eq!(bare["sandbox"]["enabled"], false);
        assert!(bare.get("hooks").is_none());
        assert!(bare["permissions"].get("allow").is_none());
        ctx.tools = Some(tools(Some("http://control/api/approvals")));
        let settings = claude_run_settings(&ctx);
        assert_eq!(settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "autopilot approval hook");
        assert_eq!(settings["sandbox"]["enabled"], false);
        ctx.tools = Some(tools(None));
        let settings = claude_run_settings(&ctx);
        assert_eq!(settings["permissions"]["allow"][0], "Bash(autopilot:*)");
        assert!(settings.get("hooks").is_none());
    }

    /// Issue #477: a design run built its artifact with `python3 g.py`, and
    /// headless Claude refused it as needing approval, because the run's
    /// settings allowed no command and installed no hook to ask.
    #[test]
    fn a_design_run_may_run_the_scripts_that_build_its_artifact() {
        use autopilot_contracts::chat::ChatSurface;
        use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
        let design = lease_chat(ChatSurface::Design, &LeaseChatOptions::default());
        let mut ctx = context(std::path::Path::new("/tmp"));
        ctx.workspace_kind = design.workspace;
        ctx.unattended_commands = design.unattended_commands.unwrap_or(false);
        let settings = claude_run_settings(&ctx);
        assert_eq!(settings["permissions"]["allow"], json!(["Bash"]), "{settings}");
        assert!(settings.get("hooks").is_none());
        assert_eq!(settings["sandbox"]["enabled"], false);
        // With an approval endpoint too, Bash no longer goes to it; web calls still do.
        ctx.tools = Some(tools(Some("http://control/api/approvals")));
        let settings = claude_run_settings(&ctx);
        assert_eq!(settings["permissions"]["allow"], json!(["Bash", "Bash(autopilot:*)"]));
        assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "WebFetch|WebSearch|mcp__.*");
    }

    #[test]
    fn an_engineering_run_still_asks_before_any_other_command() {
        use autopilot_contracts::chat::ChatSurface;
        use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
        for surface in [ChatSurface::Workstream, ChatSurface::Planning, ChatSurface::Breakout, ChatSurface::Supervisor] {
            assert_eq!(lease_chat(surface, &LeaseChatOptions::default()).unattended_commands, None, "{surface:?}");
        }
        let mut ctx = context(std::path::Path::new("/tmp"));
        ctx.tools = Some(tools(Some("http://control/api/approvals")));
        let settings = claude_run_settings(&ctx);
        assert_eq!(settings["permissions"]["allow"], json!(["Bash(autopilot:*)"]));
        assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "Bash|WebFetch|WebSearch|mcp__.*");
    }

    #[test]
    fn a_run_can_open_what_it_wrote_to_the_scratch_directory() {
        let dirs = scratch_directories();
        assert!(dirs.contains(&"/tmp".to_owned()), "{dirs:?}");
        let temp = std::env::temp_dir().display().to_string();
        assert!(dirs.iter().any(|dir| temp.trim_end_matches('/') == dir), "{dirs:?}");
        let ctx = context(std::path::Path::new("/tmp"));
        assert_eq!(claude_run_settings(&ctx)["permissions"]["additionalDirectories"], json!(dirs));
    }
}
