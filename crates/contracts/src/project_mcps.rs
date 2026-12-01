//! A project's own MCP servers (`project-mcps.ts`): what the MCPs tab and the
//! PM's `save_mcp` proposal save, and what a run is leased. Credential values
//! are never part of these types; a lease carries them sealed to the runtime.

use crate::harness_credentials::SealedBoxEnvelope;
use crate::{contract, view};

#[contract]
pub enum ProjectMcpTransport {
    Stdio,
    Http,
}

/// How a server proves who is calling: values the user enters, or a browser
/// sign-in whose tokens the platform keeps and renews.
#[contract(derive(Default))]
pub enum ProjectMcpAuth {
    #[default]
    Credentials,
    Oauth,
}

pub const PROJECT_MCP_TRANSPORTS: &[&str] = ProjectMcpTransport::WIRE;
pub const PROJECT_MCP_AUTHS: &[&str] = ProjectMcpAuth::WIRE;
pub const PROJECT_MCP_STATUSES: &[&str] = &["configured", "missing_credentials", "needs_sign_in", "unavailable"];
/// The agent key for the project manager and its breakouts.
pub const PROJECT_MCP_PM_AGENT: &str = "pm";
pub const PROJECT_MCP_NAME_MAX: usize = 80;
pub const PROJECT_MCP_DESCRIPTION_MAX: usize = 200;
pub const PROJECT_MCP_COMMAND_MAX: usize = 500;
pub const PROJECT_MCP_URL_MAX: usize = 1000;
pub const PROJECT_MCP_ARGS_MAX: usize = 40;
pub const PROJECT_MCP_CREDENTIALS_MAX: usize = 8;
pub const PROJECT_MCP_ACCESS_MAX: usize = 20;
pub const PROJECT_MCP_CLIENT_ID_MAX: usize = 200;

/// One credential a server reads, by variable name. Never its value.
#[contract]
pub struct ProjectMcpCredential {
    #[contract(trim, min = 1, max = 64, regex("^[A-Za-z_][A-Za-z0-9_]*$", "", "Use a variable name: letters, digits and underscores"))]
    pub env_var: String,
    #[contract(trim, min = 1, max = 80)]
    pub label: String,
}

/// What a server is; the tab's form and the PM's proposal share it.
#[contract]
pub struct ProjectMcpFields {
    #[contract(trim, min = 1, max = PROJECT_MCP_NAME_MAX)]
    pub name: String,
    #[contract(trim, max = PROJECT_MCP_DESCRIPTION_MAX, default)]
    pub description: String,
    pub transport: ProjectMcpTransport,
    #[contract(trim, max = PROJECT_MCP_COMMAND_MAX)]
    pub command: Option<String>,
    #[contract(max = PROJECT_MCP_ARGS_MAX, items(max = PROJECT_MCP_COMMAND_MAX), default)]
    pub args: Vec<String>,
    #[contract(trim, max = PROJECT_MCP_URL_MAX)]
    pub url: Option<String>,
    #[contract(max = PROJECT_MCP_CREDENTIALS_MAX, default)]
    pub credentials: Vec<ProjectMcpCredential>,
    /// `oauth` signs in through the browser; HTTP servers only.
    #[contract(default)]
    pub auth: ProjectMcpAuth,
    /// The client id an authorization server without dynamic registration issued.
    #[contract(trim, max = PROJECT_MCP_CLIENT_ID_MAX)]
    pub oauth_client_id: Option<String>,
    /// Harness ids, and `pm` for the project manager.
    #[contract(max = PROJECT_MCP_ACCESS_MAX, items(trim, min = 1, max = 80), default)]
    pub access: Vec<String>,
}

/// `project.mcp.save`: add (no `mcp_id`) or change one server.
#[contract]
pub struct ProjectMcpSave {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub mcp_id: Option<String>,
    #[contract(flatten)]
    pub fields: ProjectMcpFields,
}

/// `project.mcp.remove`.
#[contract]
pub struct ProjectMcpRemove {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub mcp_id: String,
}

/// `project.mcp.credential`: ask for one credential through the protected reply.
#[contract]
pub struct ProjectMcpCredentialRequest {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub mcp_id: String,
    #[contract(trim, min = 1, max = 64, regex("^[A-Za-z_][A-Za-z0-9_]*$", "", "Use a variable name: letters, digits and underscores"))]
    pub env_var: String,
}

/// `project.mcp.oauth.start`: begin a browser sign-in; `api_url` is the
/// address the client reaches the API on. `redirect_uri` is the client's own
/// loopback listener (`http://localhost:<port>/…`) that relays the browser's
/// return to the API; without it the browser returns to the API's callback,
/// which providers accept only on https or localhost.
#[contract]
pub struct ProjectMcpOAuthStart {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub mcp_id: String,
    #[contract(trim, min = 1, max = PROJECT_MCP_URL_MAX)]
    pub api_url: String,
    #[contract(trim, min = 1, max = PROJECT_MCP_URL_MAX)]
    pub redirect_uri: Option<String>,
}

/// `project.mcp.oauth.disconnect`: forget the server's tokens.
#[contract]
pub struct ProjectMcpOAuthDisconnect {
    #[contract(id)]
    pub project_id: String,
    #[contract(id)]
    pub mcp_id: String,
}

/// A server variable and the sealed secret that holds its value.
#[view]
pub struct LeaseMcpEnv {
    pub name: String,
    pub secret: String,
}

/// One server a run may start.
#[view]
pub struct LeaseMcpServer {
    pub id: String,
    pub name: String,
    pub transport: ProjectMcpTransport,
    #[contract(optional)]
    pub command: Option<String>,
    pub args: Vec<String>,
    #[contract(optional)]
    pub url: Option<String>,
    pub env: Vec<LeaseMcpEnv>,
}

/// The servers granted to this run's agent. Present only when the project
/// manages MCP servers: the harness then sees these and no others.
#[view]
pub struct LeaseMcp {
    pub servers: Vec<LeaseMcpServer>,
    /// `{ [secret]: value }` as JSON, sealed to the claiming runtime's key.
    #[contract(optional)]
    pub secrets: Option<SealedBoxEnvelope>,
}
