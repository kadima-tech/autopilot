//! Shared tool management for the native project Agents tab.
//!
//! The library is install-wide, grants are scoped to an agent role or a
//! project, and every grant pins a definition version. This module mirrors
//! `packages/contracts/src/tools.ts` and owns the `/api/tools/*` requests and
//! the wording the native panel shows. Secret values never cross this module:
//! a tool only carries a `secret_ref`, and the refs endpoint returns names and
//! availability, never the value.

use crate::api::{encode, ApiClient, ApiError};
use crate::de;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Agent surfaces a tool can be granted to, in `TOOL_ROLES` order.
pub const ROLES: [(&str, &str); 5] = [
    ("pm", "PM"),
    ("breakout", "Breakout"),
    ("engineering", "Engineering worker"),
    ("design", "Design agent"),
    ("integration", "Integration"),
];

pub const SCOPE_ROLE: &str = "role";
pub const SCOPE_PROJECT: &str = "project";
pub const NAME_MAX: usize = 120;
pub const KEY_MAX: usize = 80;
pub const PERMISSION_MAX: usize = 120;
pub const DESCRIPTION_MAX: usize = 2000;
pub const PARAMETER_MAX: usize = 32;

/// One argument in a tool's call contract. A secret parameter's value comes
/// from `secret_ref`, never from the definition.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolParameter {
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(rename = "type", deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub description: String,
    #[serde(deserialize_with = "de::flag")]
    pub required: bool,
    #[serde(deserialize_with = "de::flag")]
    pub secret: bool,
}

impl ToolParameter {
    /// `name:type` plus `?` when optional and ` (secret)` when it reads a ref.
    pub fn summary(&self) -> String {
        format!(
            "{}{}:{}{}",
            self.name,
            if self.required { "" } else { "?" },
            self.kind,
            if self.secret { " (secret)" } else { "" }
        )
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolVersion {
    #[serde(deserialize_with = "de::number")]
    pub version: i64,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub description: String,
    #[serde(deserialize_with = "de::string")]
    pub permission: String,
    #[serde(deserialize_with = "de::vec")]
    pub parameters: Vec<ToolParameter>,
    #[serde(deserialize_with = "de::opt_string")]
    pub secret_ref: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolGrant {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub tool_id: String,
    #[serde(deserialize_with = "de::string")]
    pub tool_key: String,
    #[serde(deserialize_with = "de::number")]
    pub version: i64,
    /// `role` or `project`.
    #[serde(deserialize_with = "de::string")]
    pub scope_kind: String,
    #[serde(deserialize_with = "de::string")]
    pub scope_id: String,
    #[serde(deserialize_with = "de::string")]
    pub scope_label: String,
    #[serde(deserialize_with = "de::string")]
    pub granted_at: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub revoked_at: Option<String>,
}

impl ToolGrant {
    pub fn live(&self) -> bool {
        self.revoked_at.is_none()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolDefinition {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub key: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub description: String,
    #[serde(deserialize_with = "de::string")]
    pub permission: String,
    #[serde(deserialize_with = "de::vec")]
    pub parameters: Vec<ToolParameter>,
    #[serde(deserialize_with = "de::opt_string")]
    pub secret_ref: Option<String>,
    #[serde(deserialize_with = "de::number")]
    pub current_version: i64,
    /// A runtime handler exists for this key; otherwise the definition is
    /// management-only until a runtime ships one.
    #[serde(deserialize_with = "de::flag")]
    pub executable: bool,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
    #[serde(deserialize_with = "de::vec")]
    pub versions: Vec<ToolVersion>,
    #[serde(deserialize_with = "de::vec")]
    pub grants: Vec<ToolGrant>,
    #[serde(deserialize_with = "de::flag")]
    pub secret_available: bool,
}

impl ToolDefinition {
    /// Live grants, in the server's order.
    pub fn live_grants(&self) -> impl Iterator<Item = &ToolGrant> {
        self.grants.iter().filter(|grant| grant.live())
    }

    /// The grants that apply to this project: its own project grants plus the
    /// role grants every project shares.
    pub fn visible_grants<'a>(
        &'a self,
        project_id: &'a str,
    ) -> impl Iterator<Item = &'a ToolGrant> {
        self.live_grants().filter(move |grant| {
            grant.scope_kind == SCOPE_ROLE
                || (grant.scope_kind == SCOPE_PROJECT && grant.scope_id == project_id)
        })
    }

    pub fn grant_count(&self) -> usize {
        self.live_grants().count()
    }

    pub fn version(&self, version: i64) -> Option<&ToolVersion> {
        self.versions.iter().find(|entry| entry.version == version)
    }

    /// Versions that a grant still points at, oldest first.
    pub fn pinned_versions(&self) -> Vec<i64> {
        let mut pinned: Vec<i64> = self
            .live_grants()
            .map(|grant| grant.version)
            .filter(|version| *version < self.current_version)
            .collect();
        pinned.sort_unstable();
        pinned.dedup();
        pinned
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolSecretRef {
    #[serde(rename = "ref", deserialize_with = "de::string")]
    pub reference: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    /// `environment` or `integration`.
    #[serde(deserialize_with = "de::string")]
    pub source: String,
    #[serde(deserialize_with = "de::flag")]
    pub available: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateResult {
    pub tool: ToolDefinition,
    #[serde(deserialize_with = "de::number")]
    pub previous_version: i64,
    #[serde(deserialize_with = "de::number")]
    pub current_version: i64,
    #[serde(deserialize_with = "de::number")]
    pub affected_grants: i64,
}

pub struct ToolsState {
    pub tools: Vec<ToolDefinition>,
    pub refs: Vec<ToolSecretRef>,
}

pub fn role_label(role: &str) -> &str {
    ROLES
        .iter()
        .find(|(key, _)| *key == role)
        .map(|(_, label)| *label)
        .unwrap_or(role)
}

pub fn scope_label(grant: &ToolGrant, project_id: &str) -> String {
    if grant.scope_kind == SCOPE_PROJECT {
        return if grant.scope_id == project_id {
            "This project".to_owned()
        } else {
            grant.scope_label.clone()
        };
    }
    role_label(&grant.scope_id).to_owned()
}

/// Tools with at least one grant visible in this project, in library order.
pub fn toolbox<'a>(tools: &'a [ToolDefinition], project_id: &str) -> Vec<&'a ToolDefinition> {
    tools
        .iter()
        .filter(|tool| tool.visible_grants(project_id).next().is_some())
        .collect()
}

/// Live grants still pinned below the definition's current version.
pub fn stale_grants(tool: &ToolDefinition, project_id: &str) -> usize {
    tool.visible_grants(project_id)
        .filter(|grant| grant.version < tool.current_version)
        .count()
}

pub fn parameters_summary(parameters: &[ToolParameter]) -> String {
    if parameters.is_empty() {
        return "No parameters".to_owned();
    }
    parameters
        .iter()
        .map(ToolParameter::summary)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parse the call contract the editor accepts as JSON. An array only; the
/// server validates each field.
pub fn parse_parameters(text: &str) -> Result<Vec<ToolParameter>, String> {
    let parsed: Vec<ToolParameter> =
        serde_json::from_str(if text.trim().is_empty() { "[]" } else { text })
            .map_err(|_| "Parameters must be a JSON array of parameter objects.".to_owned())?;
    if parsed.len() > PARAMETER_MAX {
        return Err(format!(
            "A tool can declare at most {PARAMETER_MAX} parameters."
        ));
    }
    Ok(parsed)
}

fn non_empty(value: &str) -> bool {
    !value.trim().is_empty()
}

/// The create payload, or the same readable refusal the web form gives.
pub fn definition_payload(
    key: &str,
    name: &str,
    permission: &str,
    description: &str,
    parameters: &str,
    secret_ref: Option<&str>,
) -> Result<Value, String> {
    if !non_empty(name) {
        return Err("A tool name is required.".to_owned());
    }
    if !non_empty(key) {
        return Err("A tool key is required.".to_owned());
    }
    if key.len() > KEY_MAX {
        return Err(format!("A tool key can be at most {KEY_MAX} characters."));
    }
    if !non_empty(permission) {
        return Err("A required permission is needed so access is attributable.".to_owned());
    }
    if permission.len() > PERMISSION_MAX {
        return Err(format!(
            "A permission can be at most {PERMISSION_MAX} characters."
        ));
    }
    let parameters = parse_parameters(parameters)?;
    Ok(json!({
        "key": key.trim(),
        "name": name.trim().chars().take(NAME_MAX).collect::<String>(),
        "permission": permission.trim(),
        "description": description.trim().chars().take(DESCRIPTION_MAX).collect::<String>(),
        "parameters": parameters,
        "secretRef": secret_ref,
    }))
}

/// The update payload. The key is omitted: it is immutable after creation.
pub fn update_payload(
    name: &str,
    permission: &str,
    description: &str,
    parameters: &str,
    secret_ref: Option<&str>,
) -> Result<Value, String> {
    if !non_empty(name) {
        return Err("A tool name is required.".to_owned());
    }
    if !non_empty(permission) {
        return Err("A required permission is needed so access is attributable.".to_owned());
    }
    let parameters = parse_parameters(parameters)?;
    Ok(json!({
        "name": name.trim().chars().take(NAME_MAX).collect::<String>(),
        "permission": permission.trim(),
        "description": description.trim().chars().take(DESCRIPTION_MAX).collect::<String>(),
        "parameters": parameters,
        "secretRef": secret_ref,
    }))
}

pub fn grant_payload(scope_kind: &str, scope_id: &str, version: Option<i64>) -> Value {
    let mut body = json!({ "scopeKind": scope_kind, "scopeId": scope_id });
    if let Some(version) = version {
        body["version"] = json!(version);
    }
    body
}

/// `jsonRequest`'s wording: the server's `error`, else the HTTP status, and a
/// fixed sentence when nothing answered.
pub fn request_error(error: &ApiError) -> String {
    match error {
        ApiError::Unreachable(_) => "Autopilot's control plane is not responding.".to_owned(),
        ApiError::Status { status, message } if message == "request failed" => {
            format!("The tool request failed (HTTP {status}).")
        }
        other => other.message(),
    }
}

/// `GET /api/tools?projectId=…` and `GET /api/tools/secrets?projectId=…`.
/// A failed secrets read leaves the definitions usable without ref choices;
/// the web panel does the same.
pub fn load(client: &ApiClient, project_id: &str) -> Result<ToolsState, String> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct ToolsBody {
        #[serde(deserialize_with = "de::vec")]
        tools: Vec<ToolDefinition>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RefsBody {
        #[serde(deserialize_with = "de::vec")]
        refs: Vec<ToolSecretRef>,
    }
    let tools = client
        .get_json::<ToolsBody>(&format!("/api/tools?projectId={}", encode(project_id)))
        .map_err(|error| request_error(&error))?
        .tools;
    let refs = client
        .get_json::<RefsBody>(&format!(
            "/api/tools/secrets?projectId={}",
            encode(project_id)
        ))
        .ok()
        .map(|body| body.refs)
        .unwrap_or_default();
    Ok(ToolsState { tools, refs })
}

/// `POST /api/tools`.
pub fn create(client: &ApiClient, payload: Value) -> Result<ToolDefinition, String> {
    let body = client
        .send_json("POST", "/api/tools", payload)
        .map_err(|error| request_error(&error))?;
    serde_json::from_value(
        body.get("tool")
            .cloned()
            .ok_or_else(|| "The create response had no tool.".to_owned())?,
    )
    .map_err(|error| error.to_string())
}

/// `PUT /api/tools/:id`; every edit appends a version.
pub fn update(client: &ApiClient, tool_id: &str, payload: Value) -> Result<UpdateResult, String> {
    let body = client
        .send_json("PUT", &format!("/api/tools/{}", encode(tool_id)), payload)
        .map_err(|error| request_error(&error))?;
    serde_json::from_value(body).map_err(|error| error.to_string())
}

/// `POST /api/tools/:id/grants`: create, re-enable, or move a grant's version.
pub fn set_grant(
    client: &ApiClient,
    tool_id: &str,
    scope_kind: &str,
    scope_id: &str,
    version: Option<i64>,
) -> Result<ToolGrant, String> {
    let body = client
        .send_json(
            "POST",
            &format!("/api/tools/{}/grants", encode(tool_id)),
            grant_payload(scope_kind, scope_id, version),
        )
        .map_err(|error| request_error(&error))?;
    serde_json::from_value(
        body.get("grant")
            .cloned()
            .ok_or_else(|| "The grant response had no grant.".to_owned())?,
    )
    .map_err(|error| error.to_string())
}

/// `DELETE /api/tools/:id/grants/:grantId`.
pub fn revoke(client: &ApiClient, tool_id: &str, grant_id: &str) -> Result<(), String> {
    client
        .send_json(
            "DELETE",
            &format!("/api/tools/{}/grants/{}", encode(tool_id), encode(grant_id)),
            json!({}),
        )
        .map(|_| ())
        .map_err(|error| request_error(&error))
}

pub fn moved_note(tool: &str, scope: &str, version: i64) -> String {
    format!("Moved {tool} to v{version} for {scope}.")
}

pub fn revoked_note(tool: &str, scope: &str) -> String {
    format!("Revoked {tool} from {scope}. The next use no longer sees it.")
}

pub fn created_note(name: &str) -> String {
    format!("Created {name}. It is unassigned until you grant it to a role or a project.")
}

pub fn saved_note(tool: &str, version: i64, affected: i64) -> String {
    format!("Saved {tool} as v{version}; {affected} grant(s) remain on their pinned version.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(json: Value) -> ToolDefinition {
        serde_json::from_value(json).expect("a tool definition")
    }

    fn grant(id: &str, kind: &str, scope: &str, version: i64) -> Value {
        json!({
            "id": id,
            "toolId": "tool_1",
            "toolKey": "pr.open",
            "version": version,
            "scopeKind": kind,
            "scopeId": scope,
            "scopeLabel": scope,
            "grantedAt": "2026-01-01T00:00:00.000Z",
            "revokedAt": null
        })
    }

    fn sample() -> ToolDefinition {
        tool(json!({
            "id": "tool_1",
            "key": "pr.open",
            "name": "Open pull request",
            "description": "Describe the pull request.",
            "permission": "change_request:write",
            "parameters": [
                {"name": "title", "type": "string", "description": "Title.", "required": true}
            ],
            "secretRef": null,
            "currentVersion": 2,
            "executable": true,
            "createdAt": "2026-01-01T00:00:00.000Z",
            "updatedAt": "2026-01-02T00:00:00.000Z",
            "versions": [
                {"version": 1, "name": "Old", "description": "", "permission": "change_request:write", "parameters": [], "secretRef": null, "createdAt": "2026-01-01T00:00:00.000Z"},
                {"version": 2, "name": "Open pull request", "description": "Describe the pull request.", "permission": "change_request:write", "parameters": [{"name": "title", "type": "string", "description": "Title.", "required": true}], "secretRef": null, "createdAt": "2026-01-02T00:00:00.000Z"}
            ],
            "grants": [
                grant("g_role", "role", "engineering", 1),
                grant("g_project", "project", "p1", 2),
                grant("g_other", "project", "p2", 2),
                {"id": "g_revoked", "toolId": "tool_1", "toolKey": "pr.open", "version": 2, "scopeKind": "role", "scopeId": "pm", "scopeLabel": "PM", "grantedAt": "2026-01-01T00:00:00.000Z", "revokedAt": "2026-01-03T00:00:00.000Z"}
            ],
            "secretAvailable": false
        }))
    }

    #[test]
    fn visible_grants_keep_role_and_this_projects_grants_only() {
        let tool = sample();
        let visible: Vec<&str> = tool
            .visible_grants("p1")
            .map(|grant| grant.id.as_str())
            .collect();
        assert_eq!(visible, ["g_role", "g_project"]);
        assert_eq!(tool.grant_count(), 3);
    }

    #[test]
    fn toolbox_only_contains_granted_tools() {
        let assigned = sample();
        let mut unassigned = sample();
        unassigned.id = "tool_2".to_owned();
        unassigned.grants.clear();
        let tools = vec![assigned, unassigned];
        let names: Vec<&str> = toolbox(&tools, "p1")
            .iter()
            .map(|tool| tool.id.as_str())
            .collect();
        assert_eq!(names, ["tool_1"]);
    }

    #[test]
    fn scope_labels_name_roles_this_project_and_other_projects() {
        let tool = sample();
        let role = tool
            .grants
            .iter()
            .find(|grant| grant.id == "g_role")
            .unwrap();
        let project = tool
            .grants
            .iter()
            .find(|grant| grant.id == "g_project")
            .unwrap();
        let other = tool
            .grants
            .iter()
            .find(|grant| grant.id == "g_other")
            .unwrap();
        assert_eq!(scope_label(role, "p1"), "Engineering worker");
        assert_eq!(scope_label(project, "p1"), "This project");
        assert_eq!(scope_label(other, "p1"), "p2");
    }

    #[test]
    fn stale_grants_show_which_grants_need_an_explicit_move() {
        let tool = sample();
        assert_eq!(stale_grants(&tool, "p1"), 1);
        assert_eq!(tool.pinned_versions(), [1]);
        assert_eq!(tool.version(2).unwrap().name, "Open pull request");
    }

    #[test]
    fn parameter_json_is_parsed_and_explained() {
        let parsed = parse_parameters(
            r#"[{"name":"id","type":"string","description":"Issue","required":true,"secret":true}]"#,
        )
        .expect("valid parameters");
        assert_eq!(parsed[0].name, "id");
        assert!(parsed[0].secret);
        assert_eq!(parameters_summary(&parsed), "id:string (secret)");
        assert!(parse_parameters("{}").is_err());
    }

    #[test]
    fn definition_payload_never_carries_a_secret_value() {
        let payload = definition_payload(
            "linear.issue",
            "Read Linear issue",
            "integration:read",
            "Read an issue.",
            "[]",
            Some("integration:linear:apiKey"),
        )
        .expect("a payload");
        assert_eq!(payload["secretRef"], "integration:linear:apiKey");
        let text = payload.to_string();
        assert!(!text.contains("super-secret"));
    }

    #[test]
    fn a_definition_needs_a_name_key_and_permission() {
        assert!(definition_payload("", "Name", "read:write", "", "[]", None).is_err());
        assert!(definition_payload("key", "", "read:write", "", "[]", None).is_err());
        assert!(definition_payload("key", "Name", "", "", "[]", None).is_err());
        assert!(update_payload("Name", "read:write", "", "not json", None).is_err());
    }
}
