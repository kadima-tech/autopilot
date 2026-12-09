//! A project's own MCP servers for the MCPs tab: the read model, the wording
//! each state uses and the commands that change them (`project.mcp.*`). The
//! server owns the configuration, the credential store and what a run is
//! leased; this module never holds a credential value. A credential is only
//! ever entered through the protected reply in the PM conversation, and an
//! OAuth server's tokens only ever reach the server, through the browser
//! sign-in the tab opens (`project.mcp.oauth.start`).

use crate::api::{encode, ApiClient, ApiError, ApiResult};
use crate::mcp_oauth_relay::{listen_problem, OAuthRelay};
use serde::Deserialize;
use serde_json::{json, Value};

/// One credential a server reads by variable name; `stored` says only whether
/// the credential store holds a value.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpCredential {
    pub env_var: String,
    pub label: String,
    pub stored: bool,
}

/// An OAuth server's sign-in, never a token.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpOAuth {
    pub connected: bool,
    pub expires_at: Option<String>,
    /// Why the last sign-in or renewal failed.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectMcp {
    pub id: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub credentials: Vec<McpCredential>,
    /// `credentials` or `oauth`.
    pub auth: String,
    pub oauth_client_id: Option<String>,
    /// Present for an `oauth` server.
    pub oauth: Option<McpOAuth>,
    pub access: Vec<String>,
    /// `configured`, `missing_credentials`, `needs_sign_in` or `unavailable`.
    pub status: String,
    pub last_error: Option<String>,
}

/// An agent a server can be granted to: a harness id, or `pm`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpAgent {
    pub key: String,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectMcps {
    pub agents: Vec<McpAgent>,
    pub servers: Vec<ProjectMcp>,
}

impl ProjectMcps {
    pub fn server(&self, id: &str) -> Option<&ProjectMcp> {
        self.servers.iter().find(|server| server.id == id)
    }

    /// The servers the list shows: all of them, or only those that need
    /// attention (missing credentials or unavailable).
    pub fn shown(&self, query: &str, needs_attention: bool) -> Vec<&ProjectMcp> {
        let query = query.trim().to_lowercase();
        self.servers
            .iter()
            .filter(|server| !needs_attention || server.needs_attention())
            .filter(|server| {
                query.is_empty()
                    || server.name.to_lowercase().contains(&query)
                    || server.description.to_lowercase().contains(&query)
            })
            .collect()
    }
}

impl ProjectMcp {
    pub fn needs_attention(&self) -> bool {
        self.status != "configured"
    }

    /// Whether it signs in through the browser instead of listing credentials.
    pub fn is_oauth(&self) -> bool {
        self.auth == "oauth"
    }

    /// Whether an OAuth server holds a sign-in.
    pub fn signed_in(&self) -> bool {
        self.oauth.as_ref().is_some_and(|oauth| oauth.connected)
    }

    /// The label on the status pill. A signed-in OAuth server reads as connected.
    pub fn status_label(&self) -> &'static str {
        match self.status.as_str() {
            "configured" if self.is_oauth() => "Connected",
            "configured" => "Configured",
            "missing_credentials" => "Missing credentials",
            "needs_sign_in" => "Sign in needed",
            _ => "Unavailable",
        }
    }

    /// The theme pill that colours the status: green, amber-ish, red.
    pub fn status_pill(&self) -> &'static str {
        match self.status.as_str() {
            "configured" => "running",
            "missing_credentials" | "needs_sign_in" => "backlog",
            _ => "needs_action",
        }
    }

    /// The credentials column: what the server reads and whether it is held.
    pub fn credentials_line(&self) -> String {
        if self.is_oauth() {
            return if self.signed_in() { "OAuth · signed in" } else { "OAuth · sign in needed" }.to_owned();
        }
        match self.credentials.as_slice() {
            [] => "None needed".to_owned(),
            [one] => format!("{} · {}", one.label, stored_word(one.stored)),
            many => {
                let stored = many.iter().filter(|credential| credential.stored).count();
                format!("{stored} of {} stored", many.len())
            }
        }
    }

    /// Why a server is not usable, for the row's second line and the drawer.
    pub fn problem(&self) -> Option<String> {
        match self.status.as_str() {
            "missing_credentials" => Some("Waiting for credentials".to_owned()),
            "needs_sign_in" => Some(
                self.oauth
                    .as_ref()
                    .and_then(|oauth| oauth.error.clone())
                    .filter(|error| !error.trim().is_empty())
                    .unwrap_or_else(|| "Sign in through the browser to connect it.".to_owned()),
            ),
            "unavailable" => Some(
                self.last_error
                    .clone()
                    .filter(|error| !error.trim().is_empty())
                    .unwrap_or_else(|| "Server not reachable".to_owned()),
            ),
            _ => None,
        }
    }

    pub fn can_use(&self, agent: &str) -> bool {
        self.access.iter().any(|granted| granted == agent)
    }

    /// The drawer's sign-in line for an OAuth server.
    pub fn sign_in_line(&self) -> &'static str {
        if self.signed_in() {
            "Signed in. The sign-in is renewed automatically before it expires."
        } else {
            "Not signed in. Agents granted this server cannot use it until you sign in."
        }
    }

    /// The sign-in button's label.
    pub fn sign_in_label(&self) -> &'static str {
        if self.signed_in() || self.oauth.as_ref().is_some_and(|oauth| oauth.error.is_some()) {
            "Sign in again…"
        } else {
            "Sign in…"
        }
    }
}

fn stored_word(stored: bool) -> &'static str {
    if stored {
        "stored"
    } else {
        "needed"
    }
}

/// The agent access column: "All 3 agents", "2 of 3 agents", "No agents".
pub fn access_line(access: &[String], agents: &[McpAgent]) -> String {
    let total = agents.len();
    let granted = agents
        .iter()
        .filter(|agent| access.contains(&agent.key))
        .count();
    match (granted, total) {
        (0, _) => "No agents".to_owned(),
        (n, t) if n == t => format!("All {t} agent{}", if t == 1 { "" } else { "s" }),
        (n, t) => format!("{n} of {t} agents"),
    }
}

/// `access` with `agent` granted or withdrawn, in the order the agents are offered.
pub fn toggled(access: &[String], agent: &str, on: bool, agents: &[McpAgent]) -> Vec<String> {
    agents
        .iter()
        .filter(|candidate| {
            if candidate.key == agent {
                on
            } else {
                access.contains(&candidate.key)
            }
        })
        .map(|candidate| candidate.key.clone())
        .collect()
}

/// What the "Add MCP" form holds, as typed.
#[derive(Debug, Clone, Default)]
pub struct McpForm {
    pub name: String,
    pub description: String,
    pub http: bool,
    /// An HTTP server that signs in with OAuth in the browser.
    pub oauth: bool,
    /// The OAuth client id, for a server without dynamic registration.
    pub client_id: String,
    pub command: String,
    pub url: String,
    /// Variable names, separated by commas or spaces; `NAME=Label` sets the label.
    pub credentials: String,
}

impl McpForm {
    /// The `project.mcp.save` payload, or why the form cannot be saved yet.
    /// A new server starts with no agent access: the user grants it after.
    pub fn payload(&self, project_id: &str) -> Result<Value, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Give the MCP a name.".to_owned());
        }
        let mut body = json!({
            "projectId": project_id,
            "name": name,
            "description": self.description.trim(),
            "transport": if self.http { "http" } else { "stdio" },
            "access": [],
        });
        if self.http {
            let url = self.url.trim();
            if !(url.starts_with("http://") || url.starts_with("https://")) || url.contains(' ') {
                return Err("An HTTP MCP needs its http:// or https:// URL.".to_owned());
            }
            body["url"] = json!(url);
            if self.oauth {
                body["auth"] = json!("oauth");
                body["credentials"] = json!([]);
                let client_id = self.client_id.trim();
                if !client_id.is_empty() {
                    body["oauthClientId"] = json!(client_id);
                }
                return Ok(body);
            }
        } else {
            let mut words = self.command.split_whitespace();
            let Some(command) = words.next() else {
                return Err("A stdio MCP needs the command that starts it.".to_owned());
            };
            body["command"] = json!(command);
            body["args"] = json!(words.collect::<Vec<_>>());
        }
        let mut credentials = Vec::new();
        for token in self
            .credentials
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|token| !token.is_empty())
        {
            let (env_var, label) = token.split_once('=').unwrap_or((token, token));
            let valid = env_var
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && env_var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid {
                return Err(format!(
                    "{env_var} is not a variable name: use letters, digits and underscores."
                ));
            }
            if credentials
                .iter()
                .any(|existing: &Value| existing["envVar"] == env_var)
            {
                return Err(format!("{env_var} is listed twice."));
            }
            credentials.push(json!({ "envVar": env_var, "label": label }));
        }
        body["credentials"] = json!(credentials);
        Ok(body)
    }
}

/// The `project.mcp.save` payload for a change to the access of an existing server.
pub fn access_payload(project_id: &str, server: &ProjectMcp, access: &[String]) -> Value {
    let mut body = json!({
        "projectId": project_id,
        "mcpId": server.id,
        "name": server.name,
        "description": server.description,
        "transport": server.transport,
        "args": server.args,
        "credentials": server.credentials.iter()
            .map(|c| json!({ "envVar": c.env_var, "label": c.label }))
            .collect::<Vec<_>>(),
        "access": access,
        "auth": if server.auth.is_empty() { "credentials" } else { server.auth.as_str() },
    });
    if let Some(client_id) = &server.oauth_client_id {
        body["oauthClientId"] = json!(client_id);
    }
    if let Some(command) = &server.command {
        body["command"] = json!(command);
    }
    if let Some(url) = &server.url {
        body["url"] = json!(url);
    }
    body
}

/// Whether a stream hint may mean the MCP list changed. `project.mcp.*`
/// writes, including a PM's `save_mcp` and `remove_mcp`, announce `projects`;
/// a run's report of a server it could not reach announces `board`.
pub fn is_mcps_hint(kind: &str) -> bool {
    kind == "projects" || kind == "board"
}

/// What a command that may wait for approval answered.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpSaved {
    pub mcp: Option<ProjectMcp>,
}

impl ApiClient {
    pub fn project_mcps(&self, project_id: &str) -> ApiResult<ProjectMcps> {
        self.get_json(&format!("/api/projects/{}/mcps", encode(project_id)))
    }

    /// Run one `project.mcp.*` command; the server's refusal is the error.
    fn mcp_command(&self, kind: &str, payload: Value) -> ApiResult<Value> {
        let response = self.command(kind, payload)?;
        if !response.ok {
            return Err(ApiError::Status {
                status: 200,
                message: response
                    .error
                    .unwrap_or_else(|| "the command was refused".to_owned()),
            });
        }
        Ok(response.result.unwrap_or(Value::Null))
    }

    pub fn save_project_mcp(&self, payload: Value) -> ApiResult<McpSaved> {
        let result = self.mcp_command("project.mcp.save", payload)?;
        serde_json::from_value(result).map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub fn remove_project_mcp(&self, project_id: &str, mcp_id: &str) -> ApiResult<()> {
        self.mcp_command(
            "project.mcp.remove",
            json!({ "projectId": project_id, "mcpId": mcp_id }),
        )
        .map(|_| ())
    }

    /// Begin an OAuth server's browser sign-in; the answer is the URL to open.
    /// The browser returns to this app's loopback listener, which relays it
    /// to the API that keeps the tokens (`mcp_oauth_relay`), so providers
    /// accept it however the API is reached. Without a listener the API's own
    /// callback is offered, which it refuses unless providers would accept it,
    /// before any browser opens.
    pub fn start_mcp_oauth(&self, project_id: &str, mcp_id: &str) -> ApiResult<String> {
        let relay = OAuthRelay::open();
        let mut payload =
            json!({ "projectId": project_id, "mcpId": mcp_id, "apiUrl": self.base() });
        if let Ok(relay) = &relay {
            payload["redirectUri"] = json!(relay.redirect_uri());
        }
        // Without the listener the API's refusal says why; this says why there was none.
        let result = self
            .mcp_command("project.mcp.oauth.start", payload)
            .map_err(|error| match (error, &relay) {
                (ApiError::Status { status, message }, Err(listen)) => ApiError::Status {
                    status,
                    message: format!("{message} {}", listen_problem(listen)),
                },
                (error, _) => error,
            })?;
        let url = result["authorizationUrl"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| ApiError::Decode("the sign-in gave no address to open".to_owned()))?;
        if let Ok(relay) = relay {
            relay.spawn(self.clone());
        }
        Ok(url)
    }

    /// Forget an OAuth server's tokens.
    pub fn disconnect_mcp_oauth(&self, project_id: &str, mcp_id: &str) -> ApiResult<()> {
        self.mcp_command(
            "project.mcp.oauth.disconnect",
            json!({ "projectId": project_id, "mcpId": mcp_id }),
        )
        .map(|_| ())
    }

    /// Ask for one credential through the protected reply. The answer is the
    /// request in the PM conversation, never a value.
    pub fn request_mcp_credential(
        &self,
        project_id: &str,
        mcp_id: &str,
        env_var: &str,
    ) -> ApiResult<()> {
        self.mcp_command(
            "project.mcp.credential",
            json!({ "projectId": project_id, "mcpId": mcp_id, "envVar": env_var }),
        )
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agents() -> Vec<McpAgent> {
        ["claude-code", "codex", "pm"]
            .iter()
            .map(|key| McpAgent {
                key: (*key).to_owned(),
                label: (*key).to_owned(),
            })
            .collect()
    }

    #[test]
    fn a_save_or_removal_announcement_reaches_the_mcp_list() {
        assert!(is_mcps_hint("projects"), "project.mcp.save and remove announce projects");
        assert!(is_mcps_hint("board"));
        assert!(!is_mcps_hint("notes"));
    }

    #[test]
    fn access_reads_as_a_count_of_the_agents() {
        let agents = agents();
        assert_eq!(access_line(&[], &agents), "No agents");
        assert_eq!(access_line(&["codex".into()], &agents), "1 of 3 agents");
        let all: Vec<String> = agents.iter().map(|a| a.key.clone()).collect();
        assert_eq!(access_line(&all, &agents), "All 3 agents");
    }

    #[test]
    fn toggling_keeps_the_order_agents_are_offered_in() {
        let agents = agents();
        let on = toggled(&["pm".into()], "claude-code", true, &agents);
        assert_eq!(on, ["claude-code", "pm"]);
        assert_eq!(toggled(&on, "pm", false, &agents), ["claude-code"]);
    }

    #[test]
    fn credentials_say_stored_or_needed_and_never_a_value() {
        let mut server = ProjectMcp::default();
        assert_eq!(server.credentials_line(), "None needed");
        server.credentials = vec![McpCredential {
            env_var: "TOKEN".into(),
            label: "Token".into(),
            stored: false,
        }];
        assert_eq!(server.credentials_line(), "Token · needed");
        server.credentials[0].stored = true;
        assert_eq!(server.credentials_line(), "Token · stored");
    }

    #[test]
    fn the_form_builds_one_payload_for_both_transports() {
        let form = McpForm {
            name: " GitHub ".into(),
            command: "npx -y server-github".into(),
            credentials: "GITHUB_TOKEN=Token, EXTRA".into(),
            ..Default::default()
        };
        let body = form.payload("proj_1").unwrap();
        assert_eq!(body["name"], "GitHub");
        assert_eq!(body["command"], "npx");
        assert_eq!(body["args"], json!(["-y", "server-github"]));
        assert_eq!(body["access"], json!([]));
        assert_eq!(body["credentials"][0]["label"], "Token");
        assert_eq!(body["credentials"][1]["envVar"], "EXTRA");
        let http = McpForm {
            name: "Docs".into(),
            http: true,
            url: "https://example.com/mcp".into(),
            ..Default::default()
        };
        assert_eq!(http.payload("p").unwrap()["url"], "https://example.com/mcp");
    }

    #[test]
    fn the_form_refuses_what_the_server_would() {
        let mut form = McpForm::default();
        assert!(form.payload("p").is_err());
        form.name = "x".into();
        assert!(form.payload("p").unwrap_err().contains("command"));
        form.http = true;
        form.url = "ftp://x".into();
        assert!(form.payload("p").unwrap_err().contains("URL"));
        form.http = false;
        form.command = "run".into();
        form.credentials = "1BAD".into();
        assert!(form.payload("p").unwrap_err().contains("variable name"));
        form.credentials = "A, A".into();
        assert!(form.payload("p").unwrap_err().contains("twice"));
    }

    #[test]
    fn an_access_change_resends_the_server_as_it_is() {
        let server = ProjectMcp {
            id: "mcp_1".into(),
            name: "GitHub".into(),
            transport: "stdio".into(),
            command: Some("npx".into()),
            ..Default::default()
        };
        let body = access_payload("p", &server, &["pm".to_owned()]);
        assert_eq!(body["mcpId"], "mcp_1");
        assert_eq!(body["command"], "npx");
        assert_eq!(body["access"], json!(["pm"]));
    }

    #[test]
    fn an_oauth_form_sends_no_credentials_and_its_client_id_when_given() {
        let form = McpForm {
            name: "Tracker".into(),
            http: true,
            oauth: true,
            url: "https://mcp.example/mcp".into(),
            credentials: "IGNORED".into(),
            ..Default::default()
        };
        let body = form.payload("p").unwrap();
        assert_eq!(body["auth"], "oauth");
        assert_eq!(body["credentials"], json!([]));
        assert!(body.get("oauthClientId").is_none());
        let with_id = McpForm { client_id: " issued ".into(), ..form };
        assert_eq!(with_id.payload("p").unwrap()["oauthClientId"], "issued");
    }

    #[test]
    fn an_oauth_server_reads_as_signed_in_or_needing_a_sign_in() {
        let mut server = ProjectMcp {
            auth: "oauth".into(),
            status: "needs_sign_in".into(),
            oauth: Some(McpOAuth::default()),
            ..Default::default()
        };
        assert_eq!(server.status_label(), "Sign in needed");
        assert_eq!(server.credentials_line(), "OAuth · sign in needed");
        assert_eq!(server.sign_in_label(), "Sign in…");
        assert!(server.problem().unwrap().contains("Sign in"));
        server.oauth = Some(McpOAuth { error: Some("Refresh token revoked.".into()), ..Default::default() });
        assert_eq!(server.problem().as_deref(), Some("Refresh token revoked."));
        assert_eq!(server.sign_in_label(), "Sign in again…");
        server.status = "configured".into();
        server.oauth = Some(McpOAuth { connected: true, ..Default::default() });
        assert_eq!(server.status_label(), "Connected");
        assert_eq!(server.credentials_line(), "OAuth · signed in");
        let body = access_payload("p", &server, &[]);
        assert_eq!(body["auth"], "oauth");
    }

    #[test]
    fn needs_attention_filters_to_servers_that_are_not_configured() {
        let view = ProjectMcps {
            agents: vec![],
            servers: vec![
                ProjectMcp {
                    id: "a".into(),
                    name: "A".into(),
                    status: "configured".into(),
                    ..Default::default()
                },
                ProjectMcp {
                    id: "b".into(),
                    name: "B".into(),
                    status: "unavailable".into(),
                    ..Default::default()
                },
            ],
        };
        assert_eq!(view.shown("", true).len(), 1);
        assert_eq!(view.shown("a", false).len(), 1);
    }
}
