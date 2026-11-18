//! The portable pull-request contract (`pr-skill.ts`). Every adapter receives
//! the same text; `skills/pull-request/SKILL.md` is its human-readable mirror.

use crate::constants;
use crate::design_review::DesignHandoffReference;

/// The contract text, from the generated constants.
pub fn pull_request_skill() -> &'static str {
    constants::text("PULL_REQUEST_SKILL")
}

/// What the agent prompt is composed from. `None` fields render as JavaScript
/// renders a missing value in a template (`undefined`), as the TypeScript does.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentPromptInput<'a> {
    pub title: Option<&'a str>,
    pub objective: Option<&'a str>,
    pub worktree: Option<&'a str>,
    /// The run branch this agent is working on.
    pub branch: Option<&'a str>,
    /// The branch the workstream will merge into (main, master, …).
    pub base_branch: Option<&'a str>,
    /// The workstream branch this run branch was forked from.
    pub workstream_branch: Option<&'a str>,
    pub design: Option<&'a DesignHandoffReference>,
}

/// Which design version is authoritative and how to read it.
pub fn design_handoff_section(design: Option<&DesignHandoffReference>) -> String {
    let Some(design) = design else { return String::new() };
    let mock = design.mock.as_ref();
    let mut lines = vec![
        "## Pinned design (authoritative)".to_string(),
        String::new(),
        "This ticket has an approved, pinned design. Implement exactly this version; do not substitute a draft or a later run.".to_string(),
        String::new(),
        format!("- Design review: `{}`", design.review_id),
        format!("- Pinned version: **{}** (`{}`) — authoritative", design.version, design.version_id),
        format!("- Title: {}", design.title),
        format!("- Mode: `{}`", design.mode.as_str()),
        format!("- Location: `{}`", design.path),
    ];
    lines.extend(mock.map(|mock| format!("- Visual mock: `{}`", mock.path)));
    lines.extend([
        String::new(),
        "The design review record is the source of truth. The location above is that exact pinned version materialised read-only for this worktree; read it with your file-reading tool before planning implementation. Do not edit or replace it.".to_string(),
    ]);
    if mock.is_some() {
        lines.extend([String::new(), constants::text("DESIGN_MOCK_RULE").to_string()]);
    }
    lines.extend([String::new(), constants::text("DESIGN_DEVIATION_RULE").to_string()]);
    lines.join("\n")
}

fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(crate::js::trim).filter(|text| !text.is_empty())
}

fn template(value: Option<&str>) -> &str {
    value.unwrap_or("undefined")
}

/// Compose the prompt handed to a harness: workspace facts first, then the
/// contract verbatim.
pub fn compose_agent_prompt(input: &AgentPromptInput) -> String {
    let base_branch = trimmed(input.base_branch).unwrap_or("main");
    let workstream_branch = trimmed(input.workstream_branch).or(input.branch);
    let objective = trimmed(input.objective).unwrap_or("Complete the task described above.");
    let design = design_handoff_section(input.design);
    let mut lines: Vec<String> = vec!["# Task".into(), String::new(), input.title.unwrap_or_default().into(), String::new(), objective.into()];
    if !design.is_empty() {
        lines.push(String::new());
        lines.push(design);
    }
    lines.extend([
        String::new(),
        "## Workspace".into(),
        String::new(),
        format!("- Worktree: `{}` (work only here)", template(input.worktree)),
        format!("- Run branch: `{}`", template(input.branch)),
        format!("- Workstream branch: `{}`", template(workstream_branch)),
        format!("- Target base: `{base_branch}`"),
        String::new(),
        format!("The platform created the workstream from the latest `origin/{base_branch}`"),
        format!("(or the local `{base_branch}` when the repository has no remote), and this"),
        "run's worktree from the workstream branch. Do not start from anywhere else.".into(),
        String::new(),
        pull_request_skill().into(),
    ]);
    lines.join("\n")
}
