//! The shared tool library: definitions, their versions, grants and the
//! secrets a definition may name. Port of the management half of
//! `apps/plugin-host/src/domain/tools.ts`.
//!
//! Checking a run's access (`checkToolAccess`, `leaseHasPinnedTools`) is
//! here too, for the agent tool routes, registering plugin tools, for the
//! plugin host, and resolving and pinning a workstream lease's tools
//! (`resolveLeaseToolGrants`, `pinLeaseTools`), for the grant. A plugin
//! tool's usage, its `available` answer and the agents' instructions are
//! plugin code, so the caller passes them in. Seeding the catalog at boot
//! (`seed_tool_catalog`) reads the same `builtin-tools.json` as the TypeScript.

use std::collections::{HashMap, HashSet};

use anyhow::{bail, Result};
use autopilot_contracts::js;
use autopilot_contracts::tools::{
    is_tool_secret_ref, parse_tool_secret_ref, EffectiveToolGrant, LeaseToolGrant, ToolDefinitionInput, ToolDefinitionUpdate,
    ToolDefinitionView, ToolGrantInput, ToolGrantView, ToolParameter, ToolParameterType, ToolRole, ToolScopeKind,
    ToolSecretRef, ToolSecretRefView, ToolSecretSource, ToolVersionView, CORE_TOOL_HANDLERS,
    TOOL_ENV_SECRET_NAMES, TOOL_INTEGRATION_SECRET_FIELDS,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt};
use crate::domain::ids::new_id;
use crate::plugins::plugin_tools_in_effect;

/// The runtime id a tool's handler maps to: a core handler, or a tool a
/// plugin in effect registered.
pub fn runtime_handler_for(key: &str, plugin_tools: &HashSet<String>) -> Option<String> {
    (CORE_TOOL_HANDLERS.contains(&key) || plugin_tools.contains(key)).then(|| key.to_string())
}

/// A JSON object, or one an old row stored as a string.
fn as_record(value: &Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map.clone(),
        Value::String(text) => match serde_json::from_str(text) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

fn parameter_type(value: Option<&Value>) -> ToolParameterType {
    js::to_string(value).and_then(|text| serde_json::from_value(json!(text)).ok()).unwrap_or_default()
}

/// Stored parameters, read leniently: any object is a parameter, and its
/// fields are coerced the way `String(...)` and `Boolean(...)` would.
fn as_parameters(value: &Value) -> Result<Vec<ToolParameter>> {
    let parsed = match value {
        Value::String(text) if text.is_empty() => Value::Array(Vec::new()),
        Value::String(text) => serde_json::from_str(text)?,
        other => other.clone(),
    };
    let Value::Array(entries) = parsed else { return Ok(Vec::new()) };
    let empty = Map::new();
    Ok(entries
        .iter()
        .filter(|entry| entry.is_object() || entry.is_array())
        .map(|entry| {
            let row = entry.as_object().unwrap_or(&empty);
            ToolParameter {
                name: js::to_string(row.get("name")).unwrap_or_default(),
                kind: parameter_type(row.get("type")),
                description: js::to_string(row.get("description")).unwrap_or_default(),
                required: js::truthy(row.get("required")),
                secret: (row.get("secret") == Some(&Value::Bool(true))).then_some(true),
            }
        })
        .collect())
}

fn parameters_json(parameters: &[ToolParameter]) -> Value {
    serde_json::to_value(parameters).expect("parameters serialize")
}

fn role_label(scope_id: &str) -> Option<&'static str> {
    serde_json::from_value::<ToolRole>(json!(scope_id)).ok().map(ToolRole::label)
}

fn scope_kind(text: &str) -> ToolScopeKind {
    if text == "project" { ToolScopeKind::Project } else { ToolScopeKind::Role }
}

/// A grant row joined with its definition's key.
fn map_grant(row: &PgRow, projects: &HashMap<String, String>) -> ToolGrantView {
    let kind: String = row.get("scope_kind");
    let scope_id: String = row.get("scope_id");
    let scope_label = if kind == "role" {
        role_label(&scope_id).map_or_else(|| scope_id.clone(), str::to_string)
    } else {
        projects.get(&scope_id).cloned().unwrap_or_else(|| scope_id.clone())
    };
    ToolGrantView {
        id: row.get("id"),
        tool_id: row.get("tool_id"),
        tool_key: row.get::<Option<String>, _>("key").unwrap_or_default(),
        version: i64::from(row.get::<i32, _>("version")),
        scope_kind: scope_kind(&kind),
        scope_id,
        scope_label,
        granted_at: iso(row.get("created_at")),
        revoked_at: iso_opt(row.get("revoked_at")),
    }
}

fn map_version(row: &PgRow) -> Result<ToolVersionView> {
    Ok(ToolVersionView {
        version: i64::from(row.get::<i32, _>("version")),
        name: row.get("name"),
        description: row.get("description"),
        permission: row.get("permission"),
        parameters: as_parameters(&row.get::<Value, _>("parameters"))?,
        secret_ref: row.get::<Option<String>, _>("secret_ref").filter(|text| !text.is_empty()),
        created_at: iso(row.get("created_at")),
    })
}

fn definition_id_for_key(key: &str) -> String {
    let mut id = String::from("tool_");
    let mut in_run = false;
    for ch in key.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            id.push(ch);
            in_run = false;
        } else if !in_run {
            id.push('_');
            in_run = true;
        }
    }
    id
}

/// A definition may name a secret, never contain one. Parameters are a call
/// contract (names, types, descriptions); values live in the secret store.
fn validate_secret_shape(secret_ref: Option<&str>, parameters: &[ToolParameter]) -> Result<()> {
    if let Some(reference) = secret_ref.filter(|text| !text.is_empty()) {
        if !is_tool_secret_ref(reference) {
            bail!("Secret references must use env:NAME or integration:provider:field.");
        }
    }
    if parameters.iter().any(|parameter| parameter.secret == Some(true)) && secret_ref.is_none_or(str::is_empty) {
        bail!("A parameter marked secret needs a secret reference.");
    }
    Ok(())
}

pub async fn load_tool_definition_row(db: &PgPool, id: &str) -> sqlx::Result<Option<PgRow>> {
    sqlx::query("select * from tool_definitions where id = $1").bind(id).fetch_optional(db).await
}

async fn load_tool_definition_by_key(db: &PgPool, key: &str) -> sqlx::Result<Option<PgRow>> {
    sqlx::query("select * from tool_definitions where key = $1").bind(key).fetch_optional(db).await
}

/// The acting profile's project names, by id.
pub async fn project_names(db: &PgPool) -> sqlx::Result<HashMap<String, String>> {
    let rows = sqlx::query("select id, name from projects where owner_profile_id = $1").bind(crate::profile_scope::current()).fetch_all(db).await?;
    Ok(rows.iter().map(|row| (row.get("id"), row.get("name"))).collect())
}

/// What a view needs that is the same for every definition in one read.
pub struct ViewContext {
    pub project_id: Option<String>,
    pub projects: HashMap<String, String>,
    pub plugin_tools: HashSet<String>,
}

impl ViewContext {
    pub async fn load(db: &PgPool, project_id: Option<String>) -> sqlx::Result<ViewContext> {
        Ok(ViewContext { project_id, projects: project_names(db).await?, plugin_tools: plugin_tools_in_effect(db).await? })
    }
}

/// One view with all versions and grants. A secret is reported as available
/// or not, never read out.
pub async fn map_tool_definition_view(db: &PgPool, row: &PgRow, context: &ViewContext) -> Result<ToolDefinitionView> {
    let id: String = row.get("id");
    let versions = sqlx::query("select * from tool_versions where tool_id = $1 order by version desc")
        .bind(&id)
        .fetch_all(db)
        .await?;
    let grants = sqlx::query(
        "select g.*, d.key from tool_grants g join tool_definitions d on d.id = g.tool_id
          where g.tool_id = $1 order by g.created_at asc",
    )
    .bind(&id)
    .fetch_all(db)
    .await?;
    let key: String = row.get("key");
    let secret_ref = row.get::<Option<String>, _>("secret_ref").filter(|text| !text.is_empty());
    let secret_available = match &secret_ref {
        Some(reference) => resolve_tool_secret(db, context.project_id.as_deref(), reference).await?.is_some(),
        None => false,
    };
    Ok(ToolDefinitionView {
        executable: runtime_handler_for(&key, &context.plugin_tools).is_some(),
        id,
        key,
        name: row.get("name"),
        description: row.get("description"),
        permission: row.get("permission"),
        parameters: as_parameters(&row.get::<Value, _>("parameters"))?,
        secret_ref,
        current_version: i64::from(row.get::<i32, _>("current_version")),
        created_at: iso(row.get::<DateTime<Utc>, _>("created_at")),
        updated_at: iso(row.get::<DateTime<Utc>, _>("updated_at")),
        versions: versions.iter().map(map_version).collect::<Result<_>>()?,
        // A project grant shows only for the acting profile's projects.
        grants: grants
            .iter()
            .filter(|grant| grant.get::<String, _>("scope_kind") != "project" || context.projects.contains_key(&grant.get::<String, _>("scope_id")))
            .map(|grant| map_grant(grant, &context.projects))
            .collect(),
        secret_available,
    })
}

pub async fn list_tool_definitions(db: &PgPool, project_id: Option<String>) -> Result<Vec<ToolDefinitionView>> {
    let rows = sqlx::query("select * from tool_definitions where archived_at is null order by name asc, key asc")
        .fetch_all(db)
        .await?;
    let context = ViewContext::load(db, project_id).await?;
    let mut views = Vec::with_capacity(rows.len());
    for row in &rows {
        views.push(map_tool_definition_view(db, row, &context).await?);
    }
    Ok(views)
}

async fn read_back(db: &PgPool, id: &str) -> Result<ToolDefinitionView> {
    let Some(row) = load_tool_definition_row(db, id).await? else {
        bail!("The tool was saved but could not be read back.");
    };
    map_tool_definition_view(db, &row, &ViewContext::load(db, None).await?).await
}

pub async fn create_tool_definition(db: &PgPool, value: &ToolDefinitionInput) -> Result<ToolDefinitionView> {
    let secret_ref = value.secret_ref.clone().flatten();
    validate_secret_shape(secret_ref.as_deref(), &value.parameters)?;
    if load_tool_definition_by_key(db, &value.key).await?.is_some() {
        bail!("A tool with the key \"{}\" already exists.", value.key);
    }
    let id = definition_id_for_key(&value.key);
    let handler = runtime_handler_for(&value.key, &plugin_tools_in_effect(db).await?);
    let parameters = parameters_json(&value.parameters);
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into tool_definitions (id, key, name, description, permission, parameters, secret_ref, handler, current_version)
         values ($1,$2,$3,$4,$5,$6::jsonb,$7,$8,1)",
    )
    .bind(&id)
    .bind(&value.key)
    .bind(&value.name)
    .bind(&value.description)
    .bind(&value.permission)
    .bind(&parameters)
    .bind(&secret_ref)
    .bind(&handler)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "insert into tool_versions (id, tool_id, version, name, description, permission, parameters, secret_ref)
         values ($1,$2,1,$3,$4,$5,$6::jsonb,$7)",
    )
    .bind(new_id("toolv"))
    .bind(&id)
    .bind(&value.name)
    .bind(&value.description)
    .bind(&value.permission)
    .bind(&parameters)
    .bind(&secret_ref)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    read_back(db, &id).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateToolResult {
    pub tool: ToolDefinitionView,
    pub previous_version: i64,
    pub current_version: i64,
    /// Live grants still pinned to an older version.
    pub affected_grants: i64,
}

/// Append a version. Existing grants keep the version they were pinned to, so
/// a running worker is not silently changed.
pub async fn update_tool_definition(db: &PgPool, id: &str, patch: &ToolDefinitionUpdate) -> Result<UpdateToolResult> {
    let Some(existing) = load_tool_definition_row(db, id).await? else { bail!("Unknown tool definition.") };
    let key: String = existing.get("key");
    if patch.key.as_ref().is_some_and(|requested| *requested != key) {
        bail!("A tool key cannot change once the tool exists; create a new tool instead.");
    }
    let stored_name: String = existing.get("name");
    let stored_description: String = existing.get("description");
    let stored_permission: String = existing.get("permission");
    let stored_parameters = as_parameters(&existing.get::<Value, _>("parameters"))?;
    let stored_secret = existing.get::<Option<String>, _>("secret_ref").filter(|text| !text.is_empty());
    let merged = json!({
        "key": key,
        "name": patch.name.clone().unwrap_or_else(|| stored_name.clone()),
        "description": patch.description.clone().unwrap_or_else(|| stored_description.clone()),
        "permission": patch.permission.clone().unwrap_or_else(|| stored_permission.clone()),
        "parameters": parameters_json(patch.parameters.as_deref().unwrap_or(&stored_parameters)),
        "secretRef": match &patch.secret_ref { Some(chosen) => chosen.clone(), None => stored_secret.clone() },
    });
    let value: ToolDefinitionInput = autopilot_contracts::parse(&merged).map_err(|err| anyhow::anyhow!(err.message().to_string()))?;
    let secret_ref = value.secret_ref.clone().flatten();
    validate_secret_shape(secret_ref.as_deref(), &value.parameters)?;
    let changed = value.name != stored_name
        || value.description != stored_description
        || value.permission != stored_permission
        || parameters_json(&value.parameters) != parameters_json(&stored_parameters)
        || secret_ref != stored_secret;
    if !changed {
        bail!("No changes to save.");
    }
    let previous_version = i64::from(existing.get::<i32, _>("current_version"));
    let current_version = previous_version + 1;
    let parameters = parameters_json(&value.parameters);
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into tool_versions (id, tool_id, version, name, description, permission, parameters, secret_ref)
         values ($1,$2,$3,$4,$5,$6,$7::jsonb,$8)",
    )
    .bind(new_id("toolv"))
    .bind(id)
    .bind(current_version as i32)
    .bind(&value.name)
    .bind(&value.description)
    .bind(&value.permission)
    .bind(&parameters)
    .bind(&secret_ref)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "update tool_definitions
            set name = $2, description = $3, permission = $4, parameters = $5::jsonb,
                secret_ref = $6, current_version = $7, updated_at = now()
          where id = $1",
    )
    .bind(id)
    .bind(&value.name)
    .bind(&value.description)
    .bind(&value.permission)
    .bind(&parameters)
    .bind(&secret_ref)
    .bind(current_version as i32)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let affected: i32 = sqlx::query_scalar(
        "select count(*)::int from tool_grants where tool_id = $1 and revoked_at is null and version < $2",
    )
    .bind(id)
    .bind(current_version as i32)
    .fetch_one(db)
    .await?;
    Ok(UpdateToolResult {
        tool: read_back(db, id).await?,
        previous_version,
        current_version,
        affected_grants: i64::from(affected),
    })
}

async fn grant_row(db: &PgPool, filter: &str, binds: &[&str]) -> sqlx::Result<Option<PgRow>> {
    let sql = format!("select g.*, d.key from tool_grants g join tool_definitions d on d.id = g.tool_id where {filter}");
    let mut query = sqlx::query(&sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    query.fetch_optional(db).await
}

pub async fn set_tool_grant(db: &PgPool, tool_id: &str, input: &ToolGrantInput) -> Result<ToolGrantView> {
    let Some(tool) = load_tool_definition_row(db, tool_id).await? else { bail!("Unknown tool definition.") };
    let kind = match input.scope_kind {
        ToolScopeKind::Role => "role",
        ToolScopeKind::Project => "project",
    };
    if input.scope_kind == ToolScopeKind::Role && role_label(&input.scope_id).is_none() {
        bail!("Unknown agent role \"{}\".", input.scope_id);
    }
    if input.scope_kind == ToolScopeKind::Project && !crate::domain::projects::exists(db, &input.scope_id).await? {
        bail!("Unknown project.");
    }
    let version = input.version.unwrap_or_else(|| i64::from(tool.get::<i32, _>("current_version")));
    let exists: Option<i32> = sqlx::query_scalar("select version from tool_versions where tool_id = $1 and version = $2")
        .bind(tool_id)
        .bind(version as i32)
        .fetch_optional(db)
        .await?;
    if exists.is_none() {
        bail!("Version {version} does not exist for this tool.");
    }
    sqlx::query(
        "insert into tool_grants (id, tool_id, version, scope_kind, scope_id, granted_by)
         values ($1,$2,$3,$4,$5,'local-user')
         on conflict (tool_id, scope_kind, scope_id) do update
           set version = excluded.version, revoked_at = null, revoked_by = null, updated_at = now()",
    )
    .bind(new_id("toolg"))
    .bind(tool_id)
    .bind(version as i32)
    .bind(kind)
    .bind(&input.scope_id)
    .execute(db)
    .await?;
    let Some(row) = grant_row(db, "g.tool_id = $1 and g.scope_kind = $2 and g.scope_id = $3", &[tool_id, kind, &input.scope_id]).await?
    else {
        bail!("The grant was saved but could not be read back.");
    };
    Ok(map_grant(&row, &project_names(db).await?))
}

pub async fn grant_exists(db: &PgPool, tool_id: &str, grant_id: &str) -> sqlx::Result<bool> {
    let found: Option<String> = sqlx::query_scalar("select id from tool_grants where id = $1 and tool_id = $2")
        .bind(grant_id)
        .bind(tool_id)
        .fetch_optional(db)
        .await?;
    Ok(found.is_some())
}

pub async fn revoke_tool_grant(db: &PgPool, grant_id: &str) -> Result<ToolGrantView> {
    let Some(row) = grant_row(db, "g.id = $1", &[grant_id]).await? else { bail!("Unknown tool grant.") };
    sqlx::query(
        "update tool_grants set revoked_at = coalesce(revoked_at, now()), revoked_by = coalesce(revoked_by, 'local-user'),
            updated_at = now()
          where id = $1",
    )
    .bind(grant_id)
    .execute(db)
    .await?;
    let updated = grant_row(db, "g.id = $1", &[grant_id]).await?;
    Ok(map_grant(updated.as_ref().unwrap_or(&row), &project_names(db).await?))
}

/// The grants that actually apply to an agent. A project grant is more
/// specific than a role grant, so it wins for that tool; a revoked grant is
/// absent. Each reads the version its grant pinned.
pub async fn effective_tool_grants(db: &PgPool, project_id: &str, role: &str) -> sqlx::Result<Vec<EffectiveToolGrant>> {
    let rows = sqlx::query(
        "select g.*, d.key, v.name, v.description, v.permission, v.secret_ref, d.handler
           from tool_grants g
           join tool_definitions d on d.id = g.tool_id
           join tool_versions v on v.tool_id = g.tool_id and v.version = g.version
          where g.revoked_at is null
            and d.archived_at is null
            and ((g.scope_kind = 'role' and g.scope_id = $1) or (g.scope_kind = 'project' and g.scope_id = $2))
          order by d.key asc",
    )
    .bind(role)
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let mut by_key: indexmap::IndexMap<String, EffectiveToolGrant> = indexmap::IndexMap::new();
    for row in &rows {
        let key: String = row.get("key");
        let kind: String = row.get("scope_kind");
        if let Some(current) = by_key.get(&key) {
            if current.scope_kind == ToolScopeKind::Project || kind != "project" {
                continue;
            }
        }
        let grant = EffectiveToolGrant {
            tool_id: row.get("tool_id"),
            key: key.clone(),
            name: row.get("name"),
            description: row.get("description"),
            permission: row.get("permission"),
            secret_ref: row.get::<Option<String>, _>("secret_ref").filter(|text| !text.is_empty()),
            handler: row.get::<Option<String>, _>("handler").filter(|text| !text.is_empty()),
            version: i64::from(row.get::<i32, _>("version")),
            scope_kind: scope_kind(&kind),
            scope_id: row.get("scope_id"),
            grant_id: row.get("id"),
        };
        by_key.insert(key, grant);
    }
    let mut grants: Vec<EffectiveToolGrant> = by_key.into_values().collect();
    grants.sort_by(|a, b| js::locale_compare(&a.key, &b.key));
    Ok(grants)
}

/// The route every plugin tool is called through, followed by the tool's key.
pub const PLUGIN_TOOL_PATH: &str = "/api/agent/tools/call";

/// The route a harness asks whether it may run a tool call.
pub const TOOL_APPROVAL_PATH: &str = "/api/agent/tools/approval";

/// A plugin tool in effect, as a lease sees it: what the agent is told, and
/// whether the project can use it now (its plugin's `available`).
#[derive(Clone, Debug)]
pub struct PluginLeaseTool {
    pub usage: Option<String>,
    pub available: bool,
}

/// What `resolveLeaseToolGrants` is asked for.
pub struct LeaseToolInput<'a> {
    pub project_id: &'a str,
    pub role: &'a str,
    /// The control plane's base URL, for the one endpoint every plugin tool is called through.
    pub api_base_url: Option<&'a str>,
    /// The run's endpoint for each runtime handler; `None` when it has none.
    pub endpoints: Vec<(&'a str, Option<String>)>,
    /// The plugin tools in effect, by key.
    pub plugin_tools: &'a HashMap<String, PluginLeaseTool>,
    /// What the plugins in effect add to this role's instructions (`agentInstructions`).
    pub instructions: Vec<String>,
}

/// `ResolvedToolGrants`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedLeaseTools {
    /// Only tools with a live grant and a runtime endpoint for this run.
    pub grants: Vec<LeaseToolGrant>,
    /// Every effective grant, including ones this run has no endpoint for.
    pub effective: Vec<EffectiveToolGrant>,
    pub instructions: Vec<String>,
}

impl ResolvedLeaseTools {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("resolved tools serialize")
    }
}

/// `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `resolveLeaseToolGrants`: the lease's tool set. Endpoints are keyed by
/// runtime handler, so a granted tool the run cannot use is not advertised.
pub async fn resolve_lease_tool_grants(db: &PgPool, input: &LeaseToolInput<'_>) -> Result<ResolvedLeaseTools> {
    let effective = effective_tool_grants(db, input.project_id, input.role).await?;
    let mut grants = Vec::new();
    for grant in &effective {
        let Some(handler) = grant.handler.as_deref() else { continue };
        if let (Some(plugin), Some(base)) = (input.plugin_tools.get(handler), input.api_base_url.filter(|base| !base.is_empty())) {
            if !plugin.available {
                continue;
            }
            grants.push(LeaseToolGrant {
                id: grant.key.clone(),
                url: format!("{base}{PLUGIN_TOOL_PATH}/{}", encode_uri_component(&grant.key)),
                version: Some(grant.version),
                usage: plugin.usage.clone(),
            });
            continue;
        }
        let url = input.endpoints.iter().find(|(id, _)| *id == handler).and_then(|(_, url)| url.clone()).filter(|url| !url.is_empty());
        let Some(url) = url else { continue };
        grants.push(LeaseToolGrant { id: grant.key.clone(), url, version: Some(grant.version), usage: None });
    }
    Ok(ResolvedLeaseTools { grants, effective, instructions: input.instructions.clone() })
}

/// `pinLeaseTools`: snapshot the advertised definitions on the lease, so a
/// later library edit does not change what it carries.
pub async fn pin_lease_tools(db: &PgPool, lease_id: &str, resolved: &ResolvedLeaseTools) -> Result<()> {
    for grant in &resolved.effective {
        if grant.handler.is_none() || !resolved.grants.iter().any(|entry| entry.id == grant.key) {
            continue;
        }
        let Some(version) = sqlx::query("select * from tool_versions where tool_id = $1 and version = $2")
            .bind(&grant.tool_id)
            .bind(grant.version as i32)
            .fetch_optional(db)
            .await?
        else {
            continue;
        };
        let definition = json!({
            "name": version.get::<String, _>("name"),
            "description": version.get::<String, _>("description"),
            "permission": version.get::<String, _>("permission"),
            "parameters": parameters_json(&as_parameters(&version.get::<Value, _>("parameters"))?),
            "secretRef": version.get::<Option<String>, _>("secret_ref").filter(|text| !text.is_empty()),
        });
        sqlx::query(
            "insert into tool_leases (lease_id, tool_key, tool_id, version, scope_kind, scope_id, definition)
             values ($1,$2,$3,$4,$5,$6,$7::jsonb)
             on conflict (lease_id, tool_key) do nothing",
        )
        .bind(lease_id)
        .bind(&grant.key)
        .bind(&grant.tool_id)
        .bind(grant.version as i32)
        .bind(grant.scope_kind.as_str())
        .bind(&grant.scope_id)
        .bind(definition)
        .execute(db)
        .await?;
    }
    Ok(())
}

/// Whether a lease predates the shared library and has no pinned tool rows.
pub async fn lease_has_pinned_tools(db: &PgPool, lease_id: &str) -> sqlx::Result<bool> {
    let count: i64 = sqlx::query_scalar("select count(*) from tool_leases where lease_id = $1").bind(lease_id).fetch_one(db).await?;
    Ok(count > 0)
}

/// Why a run may not call a tool now, or `None` when it may. Revocation is
/// checked against current grants, not the lease's pins.
pub async fn check_tool_access(db: &PgPool, lease_id: &str, project_id: &str, role: &str, tool_key: &str) -> sqlx::Result<Option<String>> {
    let pinned: Option<i32> = sqlx::query_scalar("select version from tool_leases where lease_id = $1 and tool_key = $2")
        .bind(lease_id)
        .bind(tool_key)
        .fetch_optional(db)
        .await?;
    if pinned.is_none() {
        return Ok(Some("This tool was not granted to this run.".into()));
    }
    let live = effective_tool_grants(db, project_id, role).await?.iter().any(|grant| grant.key == tool_key);
    Ok((!live).then(|| "This tool's access has been revoked.".into()))
}

/// The names of secrets a definition may reference, never their values.
/// Integration refs come from the project's integration config, so the
/// library introduces no second credential store.
pub async fn tool_secret_refs(db: &PgPool, project_id: Option<&str>) -> sqlx::Result<Vec<ToolSecretRefView>> {
    let mut refs: Vec<ToolSecretRefView> = TOOL_ENV_SECRET_NAMES
        .iter()
        .map(|name| ToolSecretRefView {
            r#ref: format!("env:{name}"),
            label: format!("{name} (environment)"),
            source: ToolSecretSource::Environment,
            available: env_secret(name).is_some(),
        })
        .collect();
    let Some(project_id) = project_id else { return Ok(refs) };
    let rows = sqlx::query(
        "select provider, name, config from project_integrations
          where project_id = $1 and provider not in ('jev','config') order by created_at asc",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    for row in &rows {
        let provider: String = row.get("provider");
        let name: Option<String> = row.get("name");
        let config = as_record(&row.get::<Value, _>("config"));
        for field in TOOL_INTEGRATION_SECRET_FIELDS {
            if config.get(*field).and_then(Value::as_str).is_some_and(|value| !js::trim(value).is_empty()) {
                let shown = name.as_deref().filter(|name| !name.is_empty()).unwrap_or(&provider);
                refs.push(ToolSecretRefView {
                    r#ref: format!("integration:{provider}:{field}"),
                    label: format!("{shown} — {field}"),
                    source: ToolSecretSource::Integration,
                    available: true,
                });
            }
        }
    }
    Ok(refs)
}

fn env_secret(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|value| js::trim(&value).to_string()).filter(|value| !value.is_empty())
}

/// Resolve a secret reference for availability checks. The value must never
/// leave the server in a route's answer; views carry only a boolean.
pub async fn resolve_tool_secret(db: &PgPool, project_id: Option<&str>, reference: &str) -> sqlx::Result<Option<String>> {
    match parse_tool_secret_ref(reference) {
        None => Ok(None),
        Some(ToolSecretRef::Env { name }) => Ok(env_secret(&name)),
        Some(ToolSecretRef::Integration { provider, field }) => {
            let Some(project_id) = project_id else { return Ok(None) };
            let config: Option<Value> = sqlx::query_scalar(
                "select config from project_integrations where project_id = $1 and provider = $2
                  order by created_at asc limit 1",
            )
            .bind(project_id)
            .bind(&provider)
            .fetch_optional(db)
            .await?;
            let value = config.map(|config| as_record(&config)).and_then(|config| config.get(&field).cloned());
            Ok(value
                .as_ref()
                .and_then(Value::as_str)
                .map(|value| js::trim(value).to_string())
                .filter(|value| !value.is_empty()))
        }
    }
}

/// A tool a plugin in effect registered, as the plugin host collects it.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginToolEntry {
    pub key: String,
    pub plugin_id: String,
    pub name: String,
    #[serde(default)]
    pub description: Value,
    #[serde(default)]
    pub usage: Value,
    #[serde(default)]
    pub permission: Value,
    #[serde(default)]
    pub parameters: Value,
    #[serde(default)]
    pub roles: Vec<String>,
}

/// `registerPluginTools`: add each plugin tool to the library, granted to the
/// roles it asks for the first time it is seen. After that the library row is
/// the operator's: a role that never had a grant row is granted, a revoked
/// grant keeps its row and stays revoked.
pub async fn register_plugin_tools(db: &PgPool, tools: &[PluginToolEntry]) -> Result<()> {
    for tool in tools {
        let input = json!({
            "key": tool.key,
            "name": tool.name,
            "description": tool.description,
            "permission": tool.permission,
            "parameters": tool.parameters,
        });
        let value = autopilot_contracts::parse::<ToolDefinitionInput>(&input)
            .map_err(|err| anyhow::anyhow!("Tool \"{}\": {}", tool.key, err.message()))?;
        let author = format!("plugin:{}", tool.plugin_id);
        if let Some(existing) = load_tool_definition_by_key(db, &tool.key).await? {
            let id: String = existing.get("id");
            if existing.get::<Option<String>, _>("handler").unwrap_or_default() != tool.key {
                sqlx::query("update tool_definitions set handler = $2 where id = $1").bind(&id).bind(&tool.key).execute(db).await?;
            }
            for role in &tool.roles {
                sqlx::query(
                    "insert into tool_grants (id, tool_id, version, scope_kind, scope_id, granted_by)
                     select $1,$2,1,'role',$3,$4
                      where not exists (select 1 from tool_grants where tool_id = $2 and scope_kind = 'role' and scope_id = $3)",
                )
                .bind(new_id("toolg"))
                .bind(&id)
                .bind(role)
                .bind(&author)
                .execute(db)
                .await?;
            }
            continue;
        }
        let id = definition_id_for_key(&tool.key);
        let parameters = parameters_json(&value.parameters);
        let mut tx = db.begin().await?;
        sqlx::query(
            "insert into tool_definitions (id, key, name, description, permission, parameters, handler, current_version, created_by)
             values ($1,$2,$3,$4,$5,$6::jsonb,$7,1,$8)",
        )
        .bind(&id)
        .bind(&value.key)
        .bind(&value.name)
        .bind(&value.description)
        .bind(&value.permission)
        .bind(&parameters)
        .bind(&tool.key)
        .bind(&author)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "insert into tool_versions (id, tool_id, version, name, description, permission, parameters, created_by)
             values ($1,$2,1,$3,$4,$5,$6::jsonb,$7)",
        )
        .bind(new_id("toolv"))
        .bind(&id)
        .bind(&value.name)
        .bind(&value.description)
        .bind(&value.permission)
        .bind(&parameters)
        .bind(&author)
        .execute(&mut *tx)
        .await?;
        for role in &tool.roles {
            sqlx::query(
                "insert into tool_grants (id, tool_id, version, scope_kind, scope_id, granted_by) values ($1,$2,1,'role',$3,$4)",
            )
            .bind(new_id("toolg"))
            .bind(&id)
            .bind(role)
            .bind(&author)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

const SEED_KEY: &str = "toolCatalogSeedVersion";

/// `parseSeedVersion`: the stored marker as a number, 0 when it is none.
fn seed_version(value: Option<&Value>) -> f64 {
    let number = |value: &Value| match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if js::trim(text).is_empty() => Some(0.0),
        Value::String(text) => js::trim(text).parse().ok(),
        Value::Null => Some(0.0),
        _ => None,
    };
    let read = match value {
        None => Some(0.0),
        Some(Value::Object(record)) => record.get("version").and_then(number),
        Some(other) => number(other),
    };
    read.filter(|value| value.is_finite()).unwrap_or(0.0)
}

/// `seedToolCatalog`: install the built-in catalog once per seed version,
/// adding a role grant only where that tool and role have no row at all, so
/// a revoked grant is never resurrected.
pub async fn seed_tool_catalog(db: &PgPool) -> Result<()> {
    let seed = autopilot_contracts::database::builtin_tool_seed();
    let marker: Option<Value> = sqlx::query_scalar("select value from app_settings where key = $1").bind(SEED_KEY).fetch_optional(db).await?;
    if seed_version(marker.as_ref()) >= seed.version as f64 {
        return Ok(());
    }
    let mut tx = db.begin().await?;
    for tool in &seed.tools {
        let existing: Option<String> = sqlx::query_scalar("select id from tool_definitions where key = $1").bind(&tool.key).fetch_optional(&mut *tx).await?;
        let id = existing.filter(|id| !id.is_empty()).unwrap_or_else(|| definition_id_for_key(&tool.key));
        sqlx::query(
            "insert into tool_definitions (id, key, name, description, permission, parameters, handler, current_version, created_by)
             values ($1,$2,$3,$4,$5,$6::jsonb,$7,1,'system:seed')
             on conflict (key) do update set handler = excluded.handler",
        )
        .bind(&id)
        .bind(&tool.key)
        .bind(&tool.name)
        .bind(&tool.description)
        .bind(&tool.permission)
        .bind(&tool.parameters)
        .bind(&tool.key)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "insert into tool_versions (id, tool_id, version, name, description, permission, parameters, created_by)
             values ($1,$2,1,$3,$4,$5,$6::jsonb,'system:seed')
             on conflict (tool_id, version) do nothing",
        )
        .bind(new_id("toolv"))
        .bind(&id)
        .bind(&tool.name)
        .bind(&tool.description)
        .bind(&tool.permission)
        .bind(&tool.parameters)
        .execute(&mut *tx)
        .await?;
        for role in &tool.roles {
            sqlx::query(
                "insert into tool_grants (id, tool_id, version, scope_kind, scope_id, granted_by)
                 select $1,$2,1,'role',$3,'system:seed'
                  where not exists (select 1 from tool_grants where tool_id = $2 and scope_kind = 'role' and scope_id = $3)",
            )
            .bind(new_id("toolg"))
            .bind(&id)
            .bind(role)
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query(
        "insert into app_settings (key, value, updated_at) values ($1,$2::jsonb,now())
         on conflict (key) do update set value = excluded.value, updated_at = now()",
    )
    .bind(SEED_KEY)
    .bind(json!(seed.version))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_tool_key_is_encoded_as_encode_uri_component_does() {
        assert_eq!(encode_uri_component("linear.create_issue"), "linear.create_issue");
        assert_eq!(encode_uri_component("a b/c?é"), "a%20b%2Fc%3F%C3%A9");
        assert_eq!(encode_uri_component("!~*'()-_"), "!~*'()-_");
    }

    #[test]
    fn ids_replace_each_run_of_other_characters_once() {
        assert_eq!(definition_id_for_key("repo.search"), "tool_repo_search");
        assert_eq!(definition_id_for_key("a..b-_c9"), "tool_a_b_c9");
        assert_eq!(definition_id_for_key("Pr.Open"), "tool__r_pen", "upper case is outside [a-z0-9], as in the TypeScript");
    }

    #[test]
    fn stored_parameters_are_coerced_like_javascript() {
        let parameters = as_parameters(&json!([
            { "name": "q", "type": "number", "description": "query", "required": 1, "secret": true },
            { "name": 5, "type": "date", "required": "" },
            [],
            "not a parameter",
        ]))
        .unwrap();
        assert_eq!(parameters.len(), 3, "arrays are objects to JavaScript");
        assert_eq!(parameters[0].kind, ToolParameterType::Number);
        assert!(parameters[0].required);
        assert_eq!(parameters[0].secret, Some(true));
        assert_eq!((parameters[1].name.as_str(), parameters[1].kind, parameters[1].required), ("5", ToolParameterType::String, false));
        assert_eq!(parameters[2].name, "");
        assert!(as_parameters(&json!("")).unwrap().is_empty());
        assert!(as_parameters(&json!({ "not": "a list" })).unwrap().is_empty());
    }

    #[test]
    fn a_secret_parameter_needs_a_reference() {
        let secret = ToolParameter {
            name: "token".into(),
            kind: ToolParameterType::String,
            description: String::new(),
            required: false,
            secret: Some(true),
        };
        assert_eq!(
            validate_secret_shape(None, std::slice::from_ref(&secret)).unwrap_err().to_string(),
            "A parameter marked secret needs a secret reference."
        );
        assert!(validate_secret_shape(Some("env:API_KEY"), &[secret]).is_ok());
        assert!(validate_secret_shape(Some("plain"), &[]).is_err());
    }

    #[test]
    fn core_and_in_effect_plugin_tools_have_handlers() {
        let plugins = HashSet::from(["autopilot.github.repository.search".to_string()]);
        assert_eq!(runtime_handler_for("pr.open", &plugins).as_deref(), Some("pr.open"));
        assert!(runtime_handler_for("autopilot.github.repository.search", &plugins).is_some());
        assert!(runtime_handler_for("custom.tool", &plugins).is_none());
    }
}
