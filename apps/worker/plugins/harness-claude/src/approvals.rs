//! Claude Code settings for a run: its own sandbox off, Autopilot's command
//! allowed, the system scratch directory readable, and every other
//! permission-gated call routed through Autopilot.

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
/// through `autopilot approval hook`.
pub fn claude_run_settings(ctx: &AdapterContext) -> Value {
    let mut settings = base_settings();
    settings["permissions"] = json!({ "additionalDirectories": scratch_directories() });
    let Some(tools) = ctx.tools.as_ref() else { return settings };
    settings["permissions"]["allow"] = json!([AUTOPILOT_COMMAND_RULE]);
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
