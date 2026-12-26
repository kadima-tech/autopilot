use serde_json::{Map, Value};

use crate::{contract, view};

#[contract]
pub enum McpScope {
    #[contract(rename = "project:read")]
    ProjectRead,
    #[contract(rename = "ticket:read")]
    TicketRead,
    #[contract(rename = "note:create")]
    NoteCreate,
    #[contract(rename = "note:read")]
    NoteRead,
    #[contract(rename = "work:propose")]
    WorkPropose,
    #[contract(rename = "project:create")]
    ProjectCreate,
}

pub const MCP_SCOPES: &[&str] = McpScope::WIRE;

pub fn mcp_tools() -> &'static serde_json::Value {
    crate::constants::value("MCP_TOOLS")
}

/// Who may call a tool that names no `holders`.
const DEFAULT_HOLDERS: [&str; 3] = ["client", "run", "device"];

/// The tools a token of this `holder` may call. A `turn` (review, discovery) and a `breakout` get only the tools that name them.
pub fn mcp_tools_for(holder: &str) -> impl Iterator<Item = &'static Value> + '_ {
    mcp_tools().as_array().into_iter().flatten().filter(move |tool| match tool.get("holders").and_then(Value::as_array) {
        Some(holders) => holders.iter().any(|allowed| allowed == holder),
        None => DEFAULT_HOLDERS.contains(&holder),
    })
}

impl McpScope {
    pub fn label(self) -> &'static str {
        match self {
            McpScope::ProjectRead => "Read project state",
            McpScope::TicketRead => "Read ticket state",
            McpScope::NoteCreate => "Create project notes",
            McpScope::NoteRead => "Read project notes",
            McpScope::WorkPropose => "Propose or start eligible work",
            McpScope::ProjectCreate => "Create new projects",
        }
    }
}

pub const MCP_DEFAULT_SCOPES: &[McpScope] =
    &[McpScope::ProjectRead, McpScope::TicketRead, McpScope::NoteCreate, McpScope::NoteRead, McpScope::WorkPropose];

#[contract]
pub struct McpClientCreateInput {
    #[contract(trim, min(1, "A client name is required"), max = 120)]
    pub name: String,
    /// Convenience for creating and granting in one step from a project tab.
    #[contract(id)]
    pub project_id: Option<String>,
    #[contract(max = MCP_SCOPES.len())]
    pub scopes: Option<Vec<McpScope>>,
}

#[contract]
pub struct McpGrantInput {
    #[contract(max = MCP_SCOPES.len())]
    pub scopes: Vec<McpScope>,
}

/// The credential a client uses in `Authorization: Bearer …`. Never returned again.
#[view]
pub struct McpClientCreated {
    pub client: McpClientView,
    pub token: String,
}

#[view]
pub struct McpGrantView {
    pub id: String,
    pub client_id: String,
    pub project_id: String,
    pub project_name: String,
    pub scopes: Vec<McpScope>,
    pub created_at: String,
    pub updated_at: String,
    pub revoked_at: Option<String>,
}

#[view]
pub struct McpClientView {
    pub id: String,
    pub name: String,
    /// A short, non-secret display hint.
    pub token_prefix: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub revoked_at: Option<String>,
    pub grants: Vec<McpGrantView>,
}

#[contract]
pub enum McpCallOutcome {
    Ok,
    Refused,
    Failed,
}

/// One authenticated tool invocation, retained for attribution and review.
#[view]
pub struct McpCallView {
    pub id: String,
    pub client_id: String,
    pub client_name: String,
    pub project_id: Option<String>,
    pub tool: String,
    pub request_key: Option<String>,
    pub outcome: McpCallOutcome,
    pub detail: Map<String, Value>,
    pub created_at: String,
}

pub fn normalize_mcp_scopes(values: &[String]) -> Vec<McpScope> {
    McpScope::ALL.iter().copied().filter(|scope| values.iter().any(|value| value == scope.as_str())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_and_a_breakout_get_only_the_tools_that_name_them() {
        let names = |holder: &str| mcp_tools_for(holder).map(|tool| tool["name"].as_str().unwrap()).collect::<Vec<_>>();
        assert_eq!(names("turn"), ["update_steps", "report_update"]);
        assert_eq!(names("breakout"), ["report_update"]);
        assert!(names("client").contains(&"list_projects") && !names("client").contains(&"update_steps"));
        assert!(names("run").contains(&"list_projects") && names("run").contains(&"update_steps"));
    }
}
