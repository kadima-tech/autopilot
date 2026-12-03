//! A project's own MCP servers (`project-mcps.ts`): what the MCPs tab and the
//! PM's `save_mcp` proposal save, and what a run is leased. Credential values
//! are never part of these types; a lease carries them sealed to the runtime.

use crate::harness_credentials::SealedBoxEnvelope;
use crate::schema::js_is_whitespace;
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
#[contract]
pub enum ProjectMcpStatus {
    Configured,
    MissingCredentials,
    NeedsSignIn,
    Unavailable,
}

pub const PROJECT_MCP_STATUSES: &[&str] = ProjectMcpStatus::WIRE;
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

/// Why these fields cannot be saved, or `None` (`projectMcpProblem`).
pub fn project_mcp_problem(fields: &ProjectMcpFields) -> Option<String> {
    let command = fields.command.as_deref().map(str::trim).unwrap_or("");
    if fields.transport == ProjectMcpTransport::Stdio && command.is_empty() {
        return Some("A stdio MCP server needs the command that starts it.".into());
    }
    if fields.auth == ProjectMcpAuth::Oauth && fields.transport != ProjectMcpTransport::Http {
        return Some("Only an HTTP MCP server can sign in with OAuth.".into());
    }
    if fields.auth == ProjectMcpAuth::Oauth && !fields.credentials.is_empty() {
        return Some("An OAuth MCP server signs in through the browser; it lists no credentials.".into());
    }
    if fields.transport == ProjectMcpTransport::Http && !is_http_url(fields.url.as_deref().map(str::trim).unwrap_or("")) {
        return Some("An HTTP MCP server needs its http:// or https:// URL.".into());
    }
    let mut seen = std::collections::HashSet::new();
    for credential in &fields.credentials {
        if !seen.insert(credential.env_var.as_str()) {
            return Some(format!("{} is listed twice.", credential.env_var));
        }
    }
    None
}

/// `/^https?:\/\/\S+$/i`.
fn is_http_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|rest| !rest.is_empty() && !rest.chars().any(js_is_whitespace))
}

/// `projectMcpAgent`: the agent key a turn's servers are granted to: the project manager for planning and breakout turns, else its harness.
pub fn project_mcp_agent(purpose: Option<&str>, adapter: &str) -> String {
    match purpose {
        Some("planning" | "breakout") => PROJECT_MCP_PM_AGENT.to_string(),
        _ => adapter.to_string(),
    }
}

/// The credential store key for one of a server's credentials.
pub fn project_mcp_credential_key(mcp_id: &str, env_var: &str) -> String {
    format!("mcp:{mcp_id}:{env_var}")
}

/// The credential store key for a server's OAuth tokens and client registration.
pub fn project_mcp_oauth_key(mcp_id: &str) -> String {
    format!("mcp:{mcp_id}:oauth")
}

/// A server's state: missing credentials or a sign-in first, then the last run's error.
pub fn project_mcp_status(missing_credentials: usize, needs_sign_in: bool, last_error: Option<&str>) -> ProjectMcpStatus {
    if missing_credentials > 0 {
        ProjectMcpStatus::MissingCredentials
    } else if needs_sign_in {
        ProjectMcpStatus::NeedsSignIn
    } else if last_error.is_some_and(|error| !error.is_empty()) {
        ProjectMcpStatus::Unavailable
    } else {
        ProjectMcpStatus::Configured
    }
}

/// An OAuth server's sign-in, never a token.
#[view]
pub struct ProjectMcpOAuthView {
    pub connected: bool,
    pub expires_at: Option<String>,
    pub error: Option<String>,
}

#[view]
pub struct ProjectMcpCredentialView {
    pub env_var: String,
    pub label: String,
    pub stored: bool,
}

#[view]
pub struct ProjectMcpView {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub description: String,
    pub transport: ProjectMcpTransport,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub credentials: Vec<ProjectMcpCredentialView>,
    pub auth: ProjectMcpAuth,
    pub oauth_client_id: Option<String>,
    pub oauth: Option<ProjectMcpOAuthView>,
    pub access: Vec<String>,
    pub status: ProjectMcpStatus,
    pub last_error: Option<String>,
    pub last_checked_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// One agent a server can be granted to.
#[view]
pub struct ProjectMcpAgentView {
    pub key: String,
    pub label: String,
}

#[view]
pub struct ProjectMcpsView {
    pub project_id: String,
    pub agents: Vec<ProjectMcpAgentView>,
    pub servers: Vec<ProjectMcpView>,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(transport: ProjectMcpTransport) -> ProjectMcpFields {
        ProjectMcpFields {
            name: "Docs".into(),
            description: String::new(),
            transport,
            command: None,
            args: Vec::new(),
            url: None,
            credentials: Vec::new(),
            auth: ProjectMcpAuth::Credentials,
            oauth_client_id: None,
            access: Vec::new(),
        }
    }

    fn credential(env_var: &str) -> ProjectMcpCredential {
        ProjectMcpCredential { env_var: env_var.into(), label: env_var.into() }
    }

    #[test]
    fn problems_are_the_ones_project_mcp_problem_reports() {
        let mut stdio = fields(ProjectMcpTransport::Stdio);
        assert_eq!(project_mcp_problem(&stdio).as_deref(), Some("A stdio MCP server needs the command that starts it."));
        stdio.command = Some("npx".into());
        assert_eq!(project_mcp_problem(&stdio), None);
        stdio.auth = ProjectMcpAuth::Oauth;
        assert_eq!(project_mcp_problem(&stdio).as_deref(), Some("Only an HTTP MCP server can sign in with OAuth."));

        let mut http = fields(ProjectMcpTransport::Http);
        for url in [None, Some("ftp://x"), Some("https://"), Some("https://a b"), Some("http://a\u{FEFF}b")] {
            http.url = url.map(str::to_string);
            assert_eq!(project_mcp_problem(&http).as_deref(), Some("An HTTP MCP server needs its http:// or https:// URL."), "{url:?}");
        }
        http.url = Some("HTTPS://docs.example/mcp".into());
        assert_eq!(project_mcp_problem(&http), None);
        http.credentials = vec![credential("TOKEN"), credential("TOKEN")];
        assert_eq!(project_mcp_problem(&http).as_deref(), Some("TOKEN is listed twice."));
        http.auth = ProjectMcpAuth::Oauth;
        assert_eq!(project_mcp_problem(&http).as_deref(), Some("An OAuth MCP server signs in through the browser; it lists no credentials."));
    }

    #[test]
    fn status_puts_what_the_user_must_give_first() {
        assert_eq!(project_mcp_status(1, true, Some("down")), ProjectMcpStatus::MissingCredentials);
        assert_eq!(project_mcp_status(0, true, Some("down")), ProjectMcpStatus::NeedsSignIn);
        assert_eq!(project_mcp_status(0, false, Some("down")), ProjectMcpStatus::Unavailable);
        assert_eq!(project_mcp_status(0, false, Some("")), ProjectMcpStatus::Configured);
        assert_eq!(ProjectMcpStatus::MissingCredentials.as_str(), "missing_credentials");
        assert_eq!(project_mcp_credential_key("pmcp_1", "TOKEN"), "mcp:pmcp_1:TOKEN");
        assert_eq!(project_mcp_oauth_key("pmcp_1"), "mcp:pmcp_1:oauth");
    }
}
