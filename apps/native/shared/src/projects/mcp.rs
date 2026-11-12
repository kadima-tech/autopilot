//! The project page's Agents tab (`McpAccessPanel.tsx`): external MCP
//! clients, their per-project grants, the recent call log, and the
//! `/api/mcp/*` requests and wording the web panel uses.

use crate::api::{encode, ApiClient, ApiError};
use crate::de;
use crate::present::{relative_time, Tone};
use serde::Deserialize;
use serde_json::{json, Value};

/// `MCP_SCOPES` with `MCP_SCOPE_LABELS`, in grant order.
pub const SCOPES: [(&str, &str); 4] = [
    ("project:read", "Read project state"),
    ("ticket:read", "Read ticket state"),
    ("note:create", "Create project notes"),
    ("work:propose", "Propose or start eligible work"),
];

/// `MCP_DEFAULT_SCOPES`: every scope.
pub fn default_scopes() -> Vec<String> {
    SCOPES.iter().map(|(key, _)| (*key).to_owned()).collect()
}

/// The web input's `maxLength`.
pub const NAME_MAX: usize = 120;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpGrant {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::vec")]
    pub scopes: Vec<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct McpClient {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub token_prefix: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_used_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub revoked_at: Option<String>,
    #[serde(deserialize_with = "de::vec")]
    pub grants: Vec<McpGrant>,
}

/// A raw `mcp_calls` row, which `/api/mcp/calls` returns in snake case.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct McpCall {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub client_name: String,
    #[serde(deserialize_with = "de::string")]
    pub tool: String,
    #[serde(deserialize_with = "de::string")]
    pub outcome: String,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

/// The client's live grant on this project.
pub fn grant_for<'a>(client: &'a McpClient, project_id: &str) -> Option<&'a McpGrant> {
    client
        .grants
        .iter()
        .find(|grant| grant.project_id == project_id && grant.revoked_at.is_none())
}

pub fn scopes_for(client: &McpClient, project_id: &str) -> Vec<String> {
    grant_for(client, project_id)
        .map(|grant| grant.scopes.clone())
        .unwrap_or_default()
}

/// `toggleScope`: the grant's scopes with `scope` set or cleared, in the
/// canonical order.
pub fn toggle_scope(current: &[String], scope: &str, checked: bool) -> Vec<String> {
    if checked {
        SCOPES
            .iter()
            .map(|(key, _)| *key)
            .filter(|key| *key == scope || current.iter().any(|c| c == key))
            .map(str::to_owned)
            .collect()
    } else {
        current.iter().filter(|c| *c != scope).cloned().collect()
    }
}

/// Live clients first, then revoked ones, each in the server's order.
pub fn split_clients(clients: &[McpClient]) -> (Vec<&McpClient>, Vec<&McpClient>) {
    clients
        .iter()
        .partition(|client| client.revoked_at.is_none())
}

/// The panel head's count: live clients granted to this project.
pub fn granted_count(clients: &[McpClient], project_id: &str) -> usize {
    clients
        .iter()
        .filter(|client| client.revoked_at.is_none() && grant_for(client, project_id).is_some())
        .count()
}

/// `token abc… · used 5m ago`.
pub fn client_sub(client: &McpClient, now: i64) -> String {
    let used = match &client.last_used_at {
        Some(at) => format!("used {}", relative_time(at, now)),
        None => "never used".to_owned(),
    };
    format!("token {}… · {used}", client.token_prefix)
}

pub fn call_tone(outcome: &str) -> Tone {
    match outcome {
        "ok" => Tone::Green,
        "refused" => Tone::Amber,
        _ => Tone::Red,
    }
}

/// The create form's body, or the web's refusal for a blank name.
pub fn create_payload(name: &str, project_id: &str) -> Result<Value, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Give the external client a name so its actions are attributable.".to_owned());
    }
    let name: String = trimmed.chars().take(NAME_MAX).collect();
    Ok(json!({ "name": name, "projectId": project_id, "scopes": default_scopes() }))
}

/// `jsonRequest`'s wording: the server's `error`, else the HTTP status, and
/// a fixed sentence when nothing answered.
pub fn request_error(error: &ApiError) -> String {
    match error {
        ApiError::Unreachable(_) => "Autopilot's control plane is not responding.".to_owned(),
        ApiError::Status { status, message } if message == "request failed" => {
            format!("The MCP settings request failed (HTTP {status}).")
        }
        other => other.message(),
    }
}

pub fn scopes_note(client: &str, project: &str) -> String {
    format!("Updated {client}'s access to {project}.")
}

pub fn revoke_grant_note(client: &str, project: &str) -> String {
    format!("Revoked {client}'s access to {project}. Later calls fail with a readable reason.")
}

pub fn revoke_client_note(client: &str) -> String {
    format!("Revoked {client}. Its bearer token no longer authenticates.")
}

pub const CREATED_NOTE: &str = "Client created. Copy the token now; it is not shown again.";
pub const ROTATED_NOTE: &str = "Token rotated. The previous token stopped working immediately.";
pub const COPIED_NOTE: &str = "Token copied. Store it in the client's own secret store.";

/// A freshly minted secret, held only in memory until dismissed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Minted {
    pub client_id: String,
    pub token: String,
}

/// What the tab loads: every client, and this project's last 12 calls
/// (`None` when that read failed, which the web ignores).
pub struct McpState {
    pub clients: Vec<McpClient>,
    pub calls: Option<Vec<McpCall>>,
}

/// `GET /api/mcp/clients` and `GET /api/mcp/calls?projectId=…&limit=12`.
pub fn load(client: &ApiClient, project_id: &str) -> Result<McpState, String> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Clients {
        #[serde(deserialize_with = "de::vec")]
        clients: Vec<McpClient>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Calls {
        #[serde(deserialize_with = "de::vec")]
        calls: Vec<McpCall>,
    }
    let clients = client
        .get_json::<Clients>("/api/mcp/clients")
        .map_err(|error| request_error(&error))?
        .clients;
    let calls = client
        .get_json::<Calls>(&format!(
            "/api/mcp/calls?projectId={}&limit=12",
            encode(project_id)
        ))
        .ok()
        .map(|body| body.calls);
    Ok(McpState { clients, calls })
}

fn token_of(body: &Value) -> String {
    body.get("token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// `POST /api/mcp/clients`: the new client's id and its one-time token.
pub fn create(client: &ApiClient, payload: Value) -> Result<Minted, String> {
    let body = client
        .send_json("POST", "/api/mcp/clients", payload)
        .map_err(|error| request_error(&error))?;
    Ok(Minted {
        client_id: body
            .pointer("/client/id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        token: token_of(&body),
    })
}

fn grant_path(client_id: &str, project_id: &str) -> String {
    format!(
        "/api/mcp/clients/{}/grants/{}",
        encode(client_id),
        encode(project_id)
    )
}

/// `PUT /api/mcp/clients/:id/grants/:projectId`.
pub fn set_grant(
    client: &ApiClient,
    client_id: &str,
    project_id: &str,
    scopes: Vec<String>,
) -> Result<(), String> {
    client
        .send_json(
            "PUT",
            &grant_path(client_id, project_id),
            json!({ "scopes": scopes }),
        )
        .map(|_| ())
        .map_err(|error| request_error(&error))
}

/// `DELETE /api/mcp/clients/:id/grants/:projectId`.
pub fn revoke_grant(client: &ApiClient, client_id: &str, project_id: &str) -> Result<(), String> {
    client
        .send_json("DELETE", &grant_path(client_id, project_id), json!({}))
        .map(|_| ())
        .map_err(|error| request_error(&error))
}

/// `POST /api/mcp/clients/:id/revoke`.
pub fn revoke_client(client: &ApiClient, client_id: &str) -> Result<(), String> {
    client
        .send_json(
            "POST",
            &format!("/api/mcp/clients/{}/revoke", encode(client_id)),
            json!({}),
        )
        .map(|_| ())
        .map_err(|error| request_error(&error))
}

/// `POST /api/mcp/clients/:id/rotate`: the replacement token.
pub fn rotate_client(client: &ApiClient, client_id: &str) -> Result<Minted, String> {
    let body = client
        .send_json(
            "POST",
            &format!("/api/mcp/clients/{}/rotate", encode(client_id)),
            json!({}),
        )
        .map_err(|error| request_error(&error))?;
    Ok(Minted {
        client_id: client_id.to_owned(),
        token: token_of(&body),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clients() -> Vec<McpClient> {
        serde_json::from_value(json!([
            {
                "id": "c1", "name": "Laptop", "tokenPrefix": "ap_mcp_ab", "lastUsedAt": null,
                "revokedAt": null,
                "grants": [
                    { "id": "g1", "projectId": "p1", "scopes": ["ticket:read", "project:read"], "revokedAt": null },
                    { "id": "g0", "projectId": "p2", "scopes": ["project:read"], "revokedAt": "2026-01-01T00:00:00Z" }
                ]
            },
            { "id": "c2", "name": "CI", "tokenPrefix": "ap_mcp_cd", "revokedAt": "2026-01-02T00:00:00Z", "grants": [
                { "id": "g2", "projectId": "p1", "scopes": ["project:read"], "revokedAt": null }
            ] },
            { "id": "c3", "name": "Other", "tokenPrefix": "x", "lastUsedAt": "2026-01-01T00:00:00Z", "grants": "bad" }
        ]))
        .expect("clients")
    }

    #[test]
    fn a_grant_is_the_live_one_on_this_project() {
        let clients = clients();
        assert_eq!(
            grant_for(&clients[0], "p1").map(|g| g.id.as_str()),
            Some("g1")
        );
        assert!(grant_for(&clients[0], "p2").is_none());
        assert!(scopes_for(&clients[2], "p1").is_empty());
        assert_eq!(granted_count(&clients, "p1"), 1);
        let (live, revoked) = split_clients(&clients);
        assert_eq!(
            live.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["c1", "c3"]
        );
        assert_eq!(revoked[0].id, "c2");
    }

    #[test]
    fn toggling_keeps_the_canonical_scope_order() {
        let current = vec!["note:create".to_owned()];
        assert_eq!(
            toggle_scope(&current, "project:read", true),
            ["project:read", "note:create"]
        );
        assert_eq!(
            toggle_scope(&current, "note:create", false),
            Vec::<String>::new()
        );
        assert_eq!(default_scopes().len(), SCOPES.len());
    }

    #[test]
    fn rows_read_like_the_web() {
        let clients = clients();
        assert_eq!(client_sub(&clients[0], 0), "token ap_mcp_ab… · never used");
        let now = crate::present::parse_iso_seconds("2026-01-01T00:05:00Z").unwrap();
        assert_eq!(client_sub(&clients[2], now), "token x… · used 5m ago");
        assert_eq!(call_tone("ok"), Tone::Green);
        assert_eq!(call_tone("refused"), Tone::Amber);
        assert_eq!(call_tone("failed"), Tone::Red);
        assert_eq!(
            revoke_grant_note("Laptop", "Notes"),
            "Revoked Laptop's access to Notes. Later calls fail with a readable reason."
        );
    }

    #[test]
    fn creating_needs_a_name_and_grants_every_scope() {
        assert!(create_payload("  ", "p1")
            .unwrap_err()
            .contains("attributable"));
        let payload = create_payload(&format!(" {} ", "a".repeat(200)), "p1").unwrap();
        assert_eq!(payload["name"].as_str().unwrap().len(), NAME_MAX);
        assert_eq!(payload["projectId"], "p1");
        assert_eq!(payload["scopes"], json!(default_scopes()));
    }

    #[test]
    fn calls_parse_the_raw_snake_case_rows() {
        let call: McpCall = serde_json::from_value(json!({
            "id": "m1", "client_id": "c1", "client_name": "Laptop", "tool": "project.get",
            "outcome": "refused", "created_at": "2026-01-01T00:00:00.000Z"
        }))
        .expect("call");
        assert_eq!(
            (call.client_name.as_str(), call.outcome.as_str()),
            ("Laptop", "refused")
        );
    }

    #[test]
    fn request_errors_use_the_panel_wording() {
        assert_eq!(
            request_error(&ApiError::Unreachable("refused".into())),
            "Autopilot's control plane is not responding."
        );
        assert_eq!(
            request_error(&ApiError::Status {
                status: 502,
                message: "request failed".into()
            }),
            "The MCP settings request failed (HTTP 502)."
        );
        assert_eq!(
            request_error(&ApiError::Status {
                status: 404,
                message: "Unknown or revoked MCP client.".into()
            }),
            "Unknown or revoked MCP client."
        );
    }
}
