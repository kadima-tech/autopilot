//! Shared tool management (`tools.ts`).
//!
//! A tool is defined once in the install-wide library, then granted to an agent
//! role or a project; every grant pins the version it was made against.
//! Credentials are never part of a definition, only a `secretRef`.

use crate::schema::Schema;
use crate::{contract, view};

/// Agent surfaces a tool can be granted to.
#[contract]
pub enum ToolRole {
    Pm,
    Breakout,
    Engineering,
    Design,
    Integration,
    Canvas,
}

pub const TOOL_ROLES: &[&str] = ToolRole::WIRE;

impl ToolRole {
    pub fn label(self) -> &'static str {
        match self {
            ToolRole::Pm => "PM",
            ToolRole::Breakout => "Breakout",
            ToolRole::Engineering => "Engineering worker",
            ToolRole::Design => "Design agent",
            ToolRole::Integration => "Integration",
            ToolRole::Canvas => "Canvas agent",
        }
    }
}

/// Runtime handlers the control plane itself provides. A definition whose key
/// is one of these (or a tool a plugin in effect registers) can be advertised
/// to a run; any other definition is a management-only library entry.
pub const CORE_TOOL_HANDLERS: &[&str] = &[
    "pr.open",
    "image.add",
    "planning.context",
    "planning.focus",
    "planning.action",
    "planning.plan",
    "planning.refine",
    "planning.note",
    "planning.config",
    "planning.memory",
    "planning.initiative",
    "planning.ask",
    "memory.propose",
    "discovery.record",
    "playbook.record",
    "repo.switch",
    "investigate",
    "workstream.status",
    "desktop",
    "release.report",
    "credential.file",
];

/// Environment variables a tool definition may reference as `env:NAME`.
pub const TOOL_ENV_SECRET_NAMES: &[&str] =
    &["GITHUB_TOKEN", "GH_TOKEN", "GL_TOKEN", "GITLAB_TOKEN", "LINEAR_API_KEY", "JEV_API_KEY"];

/// Project integration config fields a definition may reference as `integration:provider:field`.
pub const TOOL_INTEGRATION_SECRET_FIELDS: &[&str] =
    &["apiKey", "api_key", "token", "accessToken", "webhookSecret", "oauthRefreshToken"];

#[contract]
pub enum ToolScopeKind {
    Role,
    Project,
}

pub const TOOL_SCOPE_KINDS: &[&str] = ToolScopeKind::WIRE;

#[contract(derive(Default))]
pub enum ToolParameterType {
    #[default]
    String,
    Number,
    Boolean,
    Object,
    Array,
}

pub const TOOL_PARAMETER_TYPES: &[&str] = ToolParameterType::WIRE;

const TOOL_KEY_PATTERN: &str = "^[a-z0-9][a-z0-9._-]{0,79}$";
const TOOL_KEY_MESSAGE: &str = "Use lowercase letters, digits, dots, _ or -";
const PERMISSION_PATTERN: &str = "^[a-z0-9][a-z0-9._:-]{0,119}$";
const PERMISSION_MESSAGE: &str = "Use lowercase scope names such as change_request:write";
const SECRET_REF_PATTERN: &str = "^(env:[A-Za-z_][A-Za-z0-9_]*|integration:[a-z0-9][a-z0-9_-]*:[A-Za-z_][A-Za-z0-9_]*)$";

/// One argument in a tool's call contract.
#[contract]
pub struct ToolParameter {
    #[contract(trim, min = 1, max = 64, regex("^[A-Za-z_][A-Za-z0-9_-]*$", "", "Use a letter or underscore, then letters, digits, _ or -"))]
    pub name: String,
    #[contract(rename = "type", default)]
    pub kind: ToolParameterType,
    #[contract(trim, max = 500, default)]
    pub description: String,
    #[contract(default)]
    pub required: bool,
    pub secret: Option<bool>,
}

/// `ToolSecretRefSchema`: a reference into an existing secret store
/// (`env:NAME` or `integration:provider:field`).
pub fn tool_secret_ref_schema() -> Schema {
    Schema::string().trim().max(200usize).regex(SECRET_REF_PATTERN, "", Some("Use env:NAME or integration:provider:field"))
}

fn secret_ref() -> Schema {
    tool_secret_ref_schema()
}

fn tool_key() -> Schema {
    Schema::string().trim().min(1usize).max(80usize).regex(TOOL_KEY_PATTERN, "", Some(TOOL_KEY_MESSAGE))
}

fn permission() -> Schema {
    Schema::string().trim().min(1usize).max(120usize).regex(PERMISSION_PATTERN, "", Some(PERMISSION_MESSAGE))
}

pub fn is_tool_secret_ref(value: &str) -> bool {
    tool_secret_ref_schema().parse(&serde_json::Value::String(value.to_string())).is_ok()
}

/// A parsed secret reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolSecretRef {
    Env { name: String },
    Integration { provider: String, field: String },
}

pub fn parse_tool_secret_ref(value: &str) -> Option<ToolSecretRef> {
    if !is_tool_secret_ref(value) {
        return None;
    }
    let mut parts = value.split(':');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("env"), Some(name), _) if !name.is_empty() => Some(ToolSecretRef::Env { name: name.to_string() }),
        (Some("integration"), Some(provider), Some(field)) if !provider.is_empty() && !field.is_empty() => {
            Some(ToolSecretRef::Integration { provider: provider.to_string(), field: field.to_string() })
        }
        _ => None,
    }
}

#[contract]
pub struct ToolDefinitionInput {
    #[contract(schema = tool_key())]
    pub key: String,
    #[contract(trim, min = 1, max = 120)]
    pub name: String,
    #[contract(trim, max = 2000, default)]
    pub description: String,
    #[contract(schema = permission())]
    pub permission: String,
    #[contract(max = 32, default)]
    pub parameters: Vec<ToolParameter>,
    #[contract(schema = secret_ref())]
    pub secret_ref: Option<Option<String>>,
}

/// Editing a definition appends a version. Not a partial of the input: an
/// omitted field keeps what is stored instead of taking a default.
#[contract]
pub struct ToolDefinitionUpdate {
    #[contract(schema = tool_key())]
    pub key: Option<String>,
    #[contract(trim, min = 1, max = 120)]
    pub name: Option<String>,
    #[contract(trim, max = 2000)]
    pub description: Option<String>,
    #[contract(schema = permission())]
    pub permission: Option<String>,
    #[contract(max = 32)]
    pub parameters: Option<Vec<ToolParameter>>,
    #[contract(schema = secret_ref())]
    pub secret_ref: Option<Option<String>>,
}

#[contract]
pub struct ToolGrantInput {
    pub scope_kind: ToolScopeKind,
    #[contract(trim, min = 1, max = 120)]
    pub scope_id: String,
    /// Pinned version. Omitted means the definition's current version.
    #[contract(positive)]
    pub version: Option<i64>,
}

#[view]
pub struct ToolVersionView {
    pub version: i64,
    pub name: String,
    pub description: String,
    pub permission: String,
    pub parameters: Vec<ToolParameter>,
    pub secret_ref: Option<String>,
    pub created_at: String,
}

#[view]
pub struct ToolGrantView {
    pub id: String,
    pub tool_id: String,
    pub tool_key: String,
    pub version: i64,
    pub scope_kind: ToolScopeKind,
    pub scope_id: String,
    pub scope_label: String,
    pub granted_at: String,
    /// Null while the grant is live.
    pub revoked_at: Option<String>,
}

#[view]
pub struct ToolDefinitionView {
    pub id: String,
    pub key: String,
    pub name: String,
    pub description: String,
    pub permission: String,
    pub parameters: Vec<ToolParameter>,
    pub secret_ref: Option<String>,
    pub current_version: i64,
    /// A runtime handler exists for this key.
    pub executable: bool,
    pub created_at: String,
    pub updated_at: String,
    pub versions: Vec<ToolVersionView>,
    pub grants: Vec<ToolGrantView>,
    /// Whether the referenced secret resolves for the requested project. Never its value.
    pub secret_available: bool,
}

/// One effective grant, resolved for a project and role.
#[view]
pub struct EffectiveToolGrant {
    pub tool_id: String,
    pub key: String,
    pub name: String,
    pub description: String,
    pub permission: String,
    pub secret_ref: Option<String>,
    pub handler: Option<String>,
    pub version: i64,
    pub scope_kind: ToolScopeKind,
    pub scope_id: String,
    pub grant_id: String,
}

#[contract]
pub enum ToolSecretSource {
    Environment,
    Integration,
}

#[view]
pub struct ToolSecretRefView {
    pub r#ref: String,
    pub label: String,
    pub source: ToolSecretSource,
    pub available: bool,
}

/// Runtime-facing grant; `version` is pinned when the lease was issued.
#[view]
pub struct LeaseToolGrant {
    pub id: String,
    pub url: String,
    #[contract(optional)]
    pub version: Option<i64>,
    /// What the agent is told about a tool a plugin provides; built-in tools
    /// have their own prompt parts.
    #[contract(optional)]
    pub usage: Option<String>,
}

/// A definition conflict or an invalid scope, surfaced as a 400 by the API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInputError(pub String);

impl std::fmt::Display for ToolInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolInputError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_refs_parse() {
        assert_eq!(parse_tool_secret_ref("env:API_KEY"), Some(ToolSecretRef::Env { name: "API_KEY".into() }));
        assert_eq!(
            parse_tool_secret_ref("integration:linear:apiKey"),
            Some(ToolSecretRef::Integration { provider: "linear".into(), field: "apiKey".into() })
        );
        assert_eq!(parse_tool_secret_ref("plain"), None);
    }
}
