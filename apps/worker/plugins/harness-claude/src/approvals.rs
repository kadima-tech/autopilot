
use autopilot_worker_kit::process::APPROVAL_WAIT_MS;
use autopilot_worker_kit::AdapterContext;
use serde_json::{json, Value};

/// Claude tools that need a permission in `acceptEdits` mode; edits and reads never do.
const ASKED_TOOLS: &str = "Bash|WebFetch|WebSearch";

const AUTOPILOT_COMMAND_RULE: &str = "Bash(autopilot:*)";

/// Claude Code's bash sandbox blocks the network, but runs install dependencies; the worktree is the boundary.
fn base_settings() -> Value {
    json!({ "sandbox": { "enabled": false } })
}

/// In `acceptEdits` mode Claude refuses any path outside the worktree unless listed, and a headless run has nobody to grant it.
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

/// Claude asks nobody when the matcher is not a valid pattern, so a name that would be read as one is not left out.
fn plain(name: &&str) -> bool {
    name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// Autopilot's own server is left out, like its command: the platform decides on each of its calls itself.
fn approval_matcher(autopilot: Option<&str>) -> String {
    let own = autopilot.map(|name| format!("(?!{name}__)")).unwrap_or_default();
    format!("{ASKED_TOOLS}|mcp__{own}.*")
}

/// `autopilot` is the name this run has Autopilot's MCP server under.
pub fn claude_run_settings(ctx: &AdapterContext, autopilot: Option<&str>) -> Value {
    let autopilot = autopilot.filter(plain);
    let mut settings = base_settings();
    settings["permissions"] = json!({ "additionalDirectories": scratch_directories() });
    let Some(tools) = ctx.tools.as_ref() else { return settings };
    settings["permissions"]["allow"] = std::iter::once(AUTOPILOT_COMMAND_RULE.to_owned()).chain(autopilot.map(|name| format!("mcp__{name}"))).collect();
    if tools.approval_url.as_deref().is_some_and(|url| !url.is_empty()) {
        // Seconds; longer than the hook's own wait so it can answer before Claude gives up.
        settings["hooks"] = json!({
            "PreToolUse": [{
                "matcher": approval_matcher(autopilot),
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
            mcp_url: None,
            token: "t".into(),
        }
    }

    #[test]
    fn the_hook_is_installed_only_with_an_approval_endpoint() {
        let mut ctx = context(std::path::Path::new("/tmp"));
        let bare = claude_run_settings(&ctx, None);
        assert_eq!(bare["sandbox"]["enabled"], false);
        assert!(bare.get("hooks").is_none());
        assert!(bare["permissions"].get("allow").is_none());
        ctx.tools = Some(tools(Some("http://control/api/approvals")));
        let settings = claude_run_settings(&ctx, None);
        assert_eq!(settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "autopilot approval hook");
        assert_eq!(settings["sandbox"]["enabled"], false);
        ctx.tools = Some(tools(None));
        let settings = claude_run_settings(&ctx, None);
        assert_eq!(settings["permissions"]["allow"][0], "Bash(autopilot:*)");
        assert!(settings.get("hooks").is_none());
    }

    #[test]
    fn autopilots_own_tools_are_allowed_and_other_servers_are_asked_about() {
        let mut ctx = context(std::path::Path::new("/tmp"));
        ctx.tools = Some(tools(Some("http://control/api/approvals")));
        let settings = claude_run_settings(&ctx, Some("autopilot"));
        assert_eq!(settings["permissions"]["allow"], json!(["Bash(autopilot:*)", "mcp__autopilot"]));
        assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "Bash|WebFetch|WebSearch|mcp__(?!autopilot__).*");
        for name in [None, Some("my (ap)")] {
            let settings = claude_run_settings(&ctx, name);
            assert_eq!(settings["hooks"]["PreToolUse"][0]["matcher"], "Bash|WebFetch|WebSearch|mcp__.*", "{name:?}");
            assert_eq!(settings["permissions"]["allow"], json!(["Bash(autopilot:*)"]));
        }
    }

    #[test]
    fn claude_runs_with_full_access_unless_the_project_opted_into_guardrails() {
        use crate::adapter::default_permission_mode;
        let mut ctx = context(std::path::Path::new("/tmp"));
        for access in [None, Some(tools(None)), Some(tools(Some("")))] {
            ctx.tools = access;
            assert_eq!(default_permission_mode(&ctx), "bypassPermissions");
            assert!(claude_run_settings(&ctx, None).get("hooks").is_none(), "no approval hook without guardrails");
        }
        ctx.tools = Some(tools(Some("http://control/api/agent/tools/approval")));
        assert_eq!(default_permission_mode(&ctx), "acceptEdits");
    }

    #[test]
    fn a_run_can_open_what_it_wrote_to_the_scratch_directory() {
        let dirs = scratch_directories();
        assert!(dirs.contains(&"/tmp".to_owned()), "{dirs:?}");
        let temp = std::env::temp_dir().display().to_string();
        assert!(dirs.iter().any(|dir| temp.trim_end_matches('/') == dir), "{dirs:?}");
        let ctx = context(std::path::Path::new("/tmp"));
        assert_eq!(claude_run_settings(&ctx, None)["permissions"]["additionalDirectories"], json!(dirs));
    }
}
