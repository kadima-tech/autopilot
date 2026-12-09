//! Prompt parts and their fixed layout (`prompt-parts.ts`). The texts come
//! from the generated constants; only the layout is code.

use crate::constants;
use crate::design_review::DesignHandoffReference;
use crate::pr_skill::{compose_agent_prompt, design_handoff_section, AgentPromptInput};
use crate::{contract, view};

#[contract]
pub enum PromptPartId {
    #[contract(rename = "rules.worktree")]
    RulesWorktree,
    #[contract(rename = "rules.conflict-fix")]
    RulesConflictFix,
    #[contract(rename = "tool.pr")]
    ToolPr,
    #[contract(rename = "tool.image")]
    ToolImage,
    #[contract(rename = "tool.memory")]
    ToolMemory,
    #[contract(rename = "role.supervisor")]
    RoleSupervisor,
    #[contract(rename = "role.voice")]
    RoleVoice,
    #[contract(rename = "role.pm")]
    RolePm,
    #[contract(rename = "role.breakout")]
    RoleBreakout,
    #[contract(rename = "role.design")]
    RoleDesign,
    #[contract(rename = "role.canvas")]
    RoleCanvas,
    #[contract(rename = "role.review")]
    RoleReview,
    #[contract(rename = "role.discovery")]
    RoleDiscovery,
    #[contract(rename = "tool.planning.pm")]
    ToolPlanningPm,
    #[contract(rename = "tool.planning.breakout")]
    ToolPlanningBreakout,
    #[contract(rename = "design.handoff")]
    DesignHandoff,
    #[contract(rename = "context.file")]
    ContextFile,
    #[contract(rename = "ui.a2ui")]
    UiA2ui,
}

/// Where an agent leaves the message for the platform's commit, relative to
/// its worktree. `.autopilot/` is scratch the platform never commits.
pub const COMMIT_MESSAGE_FILE: &str = ".autopilot/commit-message";

pub fn autopilot_rules() -> &'static str {
    constants::text("AUTOPILOT_RULES")
}
pub fn conflict_fix_rules() -> &'static str {
    constants::text("CONFLICT_FIX_RULES")
}
pub fn memory_candidate_prompt() -> &'static str {
    constants::text("MEMORY_CANDIDATE_PROMPT")
}
pub fn image_tool_prompt() -> &'static str {
    constants::text("IMAGE_TOOL_PROMPT")
}
pub fn pull_request_tool_prompt() -> &'static str {
    constants::text("PULL_REQUEST_TOOL_PROMPT")
}
pub fn chat_delivery_rules() -> &'static str {
    constants::text("CHAT_DELIVERY_RULES")
}
pub fn planning_rules() -> &'static str {
    constants::text("PLANNING_RULES")
}
pub fn planning_tools() -> &'static str {
    constants::text("PLANNING_TOOLS")
}
pub fn breakout_rules() -> &'static str {
    constants::text("BREAKOUT_RULES")
}
pub fn breakout_tools() -> &'static str {
    constants::text("BREAKOUT_TOOLS")
}
pub fn design_rules() -> &'static str {
    constants::text("DESIGN_RULES")
}
pub fn review_rules() -> &'static str {
    constants::text("REVIEW_RULES")
}
pub fn discovery_rules() -> &'static str {
    constants::text("DISCOVERY_RULES")
}
pub fn canvas_rules() -> &'static str {
    constants::text("CANVAS_RULES")
}
pub fn supervisor_rules() -> &'static str {
    constants::text("SUPERVISOR_RULES")
}

pub fn voice_rules() -> &'static str {
    constants::text("VOICE_RULES")
}

/// How an agent draws A2UI in a conversation the native chat renders.
pub fn a2ui_prompt() -> &'static str {
    constants::text("A2UI_PROMPT")
}

/// Static prompt text by part; `design.handoff` is rendered from the pinned
/// design and `context.file` has no text.
pub fn prompt_part(part: PromptPartId) -> Option<&'static str> {
    constants::value("PROMPT_PARTS").get(part.as_str()).and_then(serde_json::Value::as_str)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptTask<'a> {
    pub title: Option<&'a str>,
    pub objective: Option<&'a str>,
    pub design: Option<&'a DesignHandoffReference>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptTools<'a> {
    pub open_change_url: Option<&'a str>,
    pub image_url: Option<&'a str>,
    pub memory_url: Option<&'a str>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptWorkspace<'a> {
    pub worktree: &'a str,
    pub branch: &'a str,
    pub base_branch: Option<&'a str>,
    pub workstream_branch: Option<&'a str>,
}

/// A tool a plugin provides that this run was granted, with what the agent is told about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginToolUsage<'a> {
    pub id: &'a str,
    pub usage: &'a str,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PromptContext<'a> {
    pub task: Option<PromptTask<'a>>,
    pub tools: Option<PromptTools<'a>>,
    /// Tools plugins provide that this run was granted.
    pub plugin_tools: &'a [PluginToolUsage<'a>],
    /// What plugins add to this agent's instructions.
    pub plugin_instructions: &'a [String],
    pub workspace: Option<PromptWorkspace<'a>>,
}

/// What a run is told about the plugin tools it was granted; nothing when it
/// has none, so a run without plugins gets the prompt it always got.
pub fn plugin_tools_prompt(tools: &[PluginToolUsage]) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let mut lines = vec!["Additional tools for this run. Call one with `autopilot tool <key> '<json input>'`; it prints the result as JSON.".to_string()];
    lines.extend(tools.iter().map(|tool| format!("- {}: {}", tool.id, tool.usage)));
    lines.join("\n")
}

#[view]
pub struct ComposedPrompt {
    /// The rules alone, for harnesses with a system-prompt channel.
    pub system: String,
    /// The message sent alongside `system`.
    pub task: String,
    /// Everything in one message, for single-channel harnesses.
    pub combined: String,
}

/// Lay out the granted prompt parts for a run. Parts select what is included;
/// the layout is fixed per role, and tool parts are gated on the run actually
/// having that tool.
pub fn compose_prompt(parts: &[PromptPartId], ctx: &PromptContext) -> ComposedPrompt {
    use PromptPartId as P;
    let has = |part: PromptPartId| parts.contains(&part);
    // A2UI is a capability of the conversation, so it travels with the rules.
    let with_a2ui = |rules: String| if has(P::UiA2ui) { format!("{rules}\n\n{}", a2ui_prompt()) } else { rules };
    let title = ctx.task.as_ref().and_then(|task| task.title);
    let objective = ctx.task.as_ref().and_then(|task| task.objective);
    // Plugins' instructions come before their tools, so a tool list reads as what they refer to.
    let plugins = ctx
        .plugin_instructions
        .iter()
        .cloned()
        .chain(std::iter::once(plugin_tools_prompt(ctx.plugin_tools)))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let tools = ctx.tools.as_ref();
    let has_url = |url: Option<&str>| url.is_some_and(|url| !url.is_empty());

    let role = [
        P::RoleVoice,
        P::RoleSupervisor,
        P::RoleDesign,
        P::RoleCanvas,
        P::RoleBreakout,
        P::RolePm,
        P::RoleReview,
        P::RoleDiscovery,
    ]
    .into_iter()
    .find(|role| has(*role));
    if let Some(role) = role {
        let tools = match role {
            P::RolePm => Some(P::ToolPlanningPm),
            P::RoleBreakout => Some(P::ToolPlanningBreakout),
            _ => None,
        };
        let rules = with_a2ui(prompt_part(role).unwrap_or_default().to_string());
        // `[...].join("\n\n")` renders a missing title or objective as "".
        let mut pieces: Vec<&str> = Vec::new();
        if let Some(tools) = tools.filter(|part| has(*part)) {
            pieces.push(prompt_part(tools).unwrap_or_default());
        }
        if !plugins.is_empty() {
            pieces.push(&plugins);
        }
        pieces.push(title.unwrap_or_default());
        pieces.push(objective.unwrap_or_default());
        let task = pieces.join("\n\n");
        return ComposedPrompt { combined: format!("{rules}\n\n{task}"), system: rules, task };
    }

    let conflict_fix = has(P::RulesConflictFix);
    let image = has(P::ToolImage) && has_url(tools.and_then(|t| t.image_url));
    let memory = has(P::ToolMemory) && has_url(tools.and_then(|t| t.memory_url));
    let design = if has(P::DesignHandoff) { ctx.task.as_ref().and_then(|task| task.design) } else { None };
    let handoff = design_handoff_section(design);

    let system = with_a2ui(if conflict_fix { format!("{}\n\n{}", autopilot_rules(), conflict_fix_rules()) } else { autopilot_rules().to_string() });
    let mut task: Vec<String> = vec![
        title.unwrap_or_default().to_string(),
        String::new(),
        objective.filter(|text| !text.is_empty()).unwrap_or("Complete the task described above.").to_string(),
    ];
    if !handoff.is_empty() {
        task.extend([String::new(), handoff]);
    }
    if has(P::ToolPr) && has_url(tools.and_then(|t| t.open_change_url)) {
        task.extend([String::new(), pull_request_tool_prompt().to_string()]);
    }
    if image {
        task.extend([String::new(), image_tool_prompt().to_string()]);
    }
    if memory {
        task.extend([String::new(), memory_candidate_prompt().to_string()]);
    }
    if !plugins.is_empty() {
        task.extend([String::new(), plugins.clone()]);
    }

    let workspace = ctx.workspace.as_ref();
    let mut combined: Vec<String> = vec![
        autopilot_rules().to_string(),
        String::new(),
        "---".into(),
        String::new(),
        compose_agent_prompt(&AgentPromptInput {
            title,
            objective,
            worktree: workspace.map(|w| w.worktree),
            branch: workspace.map(|w| w.branch),
            base_branch: workspace.and_then(|w| w.base_branch),
            workstream_branch: workspace.and_then(|w| w.workstream_branch),
            design,
        }),
    ];
    // The exception comes after the portable PR contract, the last word on
    // this run's narrower git permission.
    if conflict_fix {
        combined.extend([String::new(), conflict_fix_rules().to_string()]);
    }
    if image {
        combined.extend([String::new(), image_tool_prompt().to_string()]);
    }
    if memory {
        combined.extend([String::new(), memory_candidate_prompt().to_string()]);
    }
    if !plugins.is_empty() {
        combined.extend([String::new(), plugins]);
    }
    if has(P::UiA2ui) {
        combined.extend([String::new(), a2ui_prompt().to_string()]);
    }
    ComposedPrompt { system, task: task.join("\n"), combined: combined.join("\n") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatSurface;
    use crate::worker_protocol::{lease_chat, LeaseChatOptions};

    fn composed(parts: &[PromptPartId]) -> ComposedPrompt {
        let context = PromptContext { task: Some(PromptTask { title: Some("T"), objective: Some("O"), design: None }), ..Default::default() };
        compose_prompt(parts, &context)
    }

    #[test]
    fn the_screenshot_rule_asks_for_a_screen_independent_render_and_names_no_one_project() {
        let prompt = image_tool_prompt();
        for wording in [
            "usually has its screen locked or asleep, and may have no display at all",
            "Never grab the physical screen (screencapture",
            "finding or building one for this project's UI stack is part of the work",
            "commit it with your change",
            "only at a genuine dead end",
            "autopilot image unavailable --reason \"What was tried, how it failed, and what the stack lacks\"",
        ] {
            assert!(prompt.contains(wording), "{wording}");
        }
        assert!(regex::Regex::new(r"A blank image .* is a failed capture to fix, not evidence").unwrap().is_match(prompt));
        for stack in ["headless browser", "simulator's or emulator's", "render-to-image", "virtual framebuffer"] {
            assert!(prompt.contains(stack), "{stack}");
        }
        // The platform prompt serves every project: nothing of this repository's own capture belongs in it.
        for own in ["--capture", "pnpm native", "cargo ", "GPUI", "autopilot-ui", "Metal"] {
            assert!(!prompt.contains(own), "{own}");
        }
    }

    #[test]
    fn chats_that_render_a2ui_are_told_how_on_every_channel_and_others_are_not() {
        for surface in [ChatSurface::Workstream, ChatSurface::Planning, ChatSurface::Breakout, ChatSurface::Canvas, ChatSurface::Supervisor] {
            let chat = lease_chat(surface, &LeaseChatOptions::default());
            assert!(chat.prompt_parts.contains(&PromptPartId::UiA2ui), "{surface:?}");
            let prompt = composed(&chat.prompt_parts);
            // Claude reads `system`; single-channel harnesses read `combined`.
            assert!(prompt.system.ends_with(a2ui_prompt()), "{surface:?} system");
            assert!(prompt.combined.contains(a2ui_prompt()), "{surface:?} combined");
            assert!(!prompt.task.contains(a2ui_prompt()), "{surface:?} task does not repeat it");
        }
        let conflict_fix = lease_chat(ChatSurface::Workstream, &LeaseChatOptions { conflict_fix: true, ..Default::default() });
        assert!(conflict_fix.prompt_parts.contains(&PromptPartId::UiA2ui));
        let without = [
            lease_chat(ChatSurface::Design, &LeaseChatOptions::default()).prompt_parts,
            lease_chat(ChatSurface::Supervisor, &LeaseChatOptions { voice: true, ..Default::default() }).prompt_parts,
            vec![PromptPartId::RoleReview],
            vec![PromptPartId::RoleDiscovery],
        ];
        for parts in without {
            assert!(!parts.contains(&PromptPartId::UiA2ui), "{parts:?}");
            assert!(!composed(&parts).combined.contains("A2UI"), "{parts:?}");
        }
    }
}
