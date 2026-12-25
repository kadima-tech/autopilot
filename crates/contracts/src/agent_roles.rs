use crate::chat::ChatSurface;
use crate::views::WorkstreamKind;
use crate::workflow_events::{agent_capabilities, container_capability, surface_capability};

pub const PM_ROLE: &str = "pm";
pub const PM_LABEL: &str = "Project manager";
const PLANNING: &str = "planning";
const SUPERVISOR: &str = "supervisor";

/// What an agent is at work on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentJob<'a> {
    Chat(ChatSurface),
    Run(WorkstreamKind),
    /// A workflow step's turn, by its agent (`<plugin>/<node>`).
    Step(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRole {
    pub key: String,
    pub label: String,
}

fn role_of(capability: &str) -> Option<&str> {
    match capability.split('.').next().unwrap_or_default() {
        "" | SUPERVISOR => None,
        PLANNING => Some(PM_ROLE),
        family => Some(family),
    }
}

/// The capability a workstream's own run works in; `None` when only its step's agent says.
const fn run_capability(kind: WorkstreamKind) -> Option<&'static str> {
    match kind {
        WorkstreamKind::Work | WorkstreamKind::Release => Some("engineering"),
        WorkstreamKind::Investigation | WorkstreamKind::Discovery => Some("discovery"),
        WorkstreamKind::Review => Some("review"),
        WorkstreamKind::Debt => Some("debt"),
        WorkstreamKind::Background => None,
    }
}

/// The role of the agent doing this job, whatever harness it runs on. The Head of Product has none: it belongs to no project.
pub fn agent_role(job: AgentJob<'_>) -> Option<String> {
    let capability = match job {
        AgentJob::Chat(surface) => surface_capability(surface)?,
        AgentJob::Run(kind) => run_capability(kind)?.to_string(),
        AgentJob::Step(agent) => container_capability(agent)?,
    };
    role_of(&capability).map(str::to_string)
}

fn label(capability: &str, role: &str, title: String) -> String {
    if role == PM_ROLE {
        return PM_LABEL.into();
    }
    WorkstreamKind::from_capability(capability).map_or(title, |kind| kind.label().to_string())
}

/// The roles a project's agents have. Discovery is there without its plugin, because investigations count as it.
pub fn agent_roles() -> Vec<AgentRole> {
    let mut roles: Vec<AgentRole> = Vec::new();
    let investigations = run_capability(WorkstreamKind::Investigation).map(|capability| (capability.to_string(), WorkstreamKind::Discovery.label().to_string()));
    for (capability, title) in agent_capabilities().into_iter().map(|agent| (agent.capability, agent.title)).chain(investigations) {
        let Some(key) = role_of(&capability).filter(|key| !roles.iter().any(|role| role.key == *key)) else { continue };
        roles.push(AgentRole { key: key.to_string(), label: label(&capability, key, title) });
    }
    roles
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow_events::{set_node_containers, PluginNode};
    use serde_json::json;

    fn node(plugin: &str, name: &str, id: &str, capability: &str, runs_an_agent: bool) -> PluginNode {
        PluginNode {
            plugin: plugin.into(),
            plugin_name: name.into(),
            node: json!({ "id": id, "kind": "node", "title": id, "capability": capability, "harnessChoice": runs_an_agent }),
        }
    }

    fn keys() -> Vec<(String, String)> {
        agent_roles().into_iter().map(|role| (role.key, role.label)).collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected.iter().map(|(key, label)| (key.to_string(), label.to_string())).collect()
    }

    #[test]
    fn every_job_has_the_role_of_its_agent_and_a_plugins_agent_brings_its_own() {
        let built_in = [("pm", "Project manager"), ("engineering", "Engineering"), ("design", "Design"), ("canvas", "Canvas")];
        set_node_containers(Vec::new());
        assert_eq!(keys(), pairs(&[built_in.as_slice(), &[("discovery", "Discovery")]].concat()));

        set_node_containers(vec![
            node("autopilot.review", "Review", "agent", "review", true),
            node("autopilot.tech-debt", "Technical debt", "post-merge", "debt.post_merge", true),
            node("autopilot.tech-debt", "Technical debt", "scanner", "debt.scan", true),
            node("acme.lint", "Acme Lint", "nightly", "lint.scan", true),
            node("acme.lint", "Acme Lint", "after-run", "lint.after_run", true),
            node("acme.review", "Acme Review", "agent", "review", true),
            node("acme.watch", "Acme Watch", "main", "watch", false),
        ]);
        let plugins = [("review", "Review"), ("debt", "Tech debt"), ("lint", "Acme Lint"), ("discovery", "Discovery")];
        assert_eq!(keys(), pairs(&[built_in.as_slice(), &plugins].concat()));

        let role = |job| agent_role(job);
        for (surface, expected) in [
            (ChatSurface::Planning, Some("pm")),
            (ChatSurface::Breakout, Some("pm")),
            (ChatSurface::Design, Some("design")),
            (ChatSurface::Canvas, Some("canvas")),
            (ChatSurface::Workstream, Some("engineering")),
            (ChatSurface::Supervisor, None),
        ] {
            assert_eq!(role(AgentJob::Chat(surface)).as_deref(), expected, "{surface:?}");
        }
        for (kind, expected) in [
            (WorkstreamKind::Work, Some("engineering")),
            (WorkstreamKind::Release, Some("engineering")),
            (WorkstreamKind::Investigation, Some("discovery")),
            (WorkstreamKind::Discovery, Some("discovery")),
            (WorkstreamKind::Review, Some("review")),
            (WorkstreamKind::Debt, Some("debt")),
            (WorkstreamKind::Background, None),
        ] {
            assert_eq!(role(AgentJob::Run(kind)).as_deref(), expected, "{kind:?}");
        }
        for (agent, expected) in [
            ("autopilot.review/agent", Some("review")),
            ("acme.review/agent", Some("review")),
            ("autopilot.tech-debt/scanner", Some("debt")),
            ("acme.lint/nightly", Some("lint")),
            ("gone.plugin/agent", None),
        ] {
            assert_eq!(role(AgentJob::Step(agent)).as_deref(), expected, "{agent}");
        }
        set_node_containers(Vec::new());
    }
}
