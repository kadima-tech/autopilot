use std::collections::HashMap;

use anyhow::{bail, Result};
use autopilot_contracts::mcp::{normalize_mcp_scopes, McpClientView, McpGrantView, McpScope, MCP_DEFAULT_SCOPES};
use base64::Engine;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt};
use crate::domain::ids::new_id;
use crate::domain::node_turns::{running_turn_for_token, NodeTurn};

const TOKEN_PREFIX: &str = "apmcp_";
const TOKEN_BYTES: usize = 32;
pub const ACTOR: &str = "local-user";
/// The id of the client a run's own token stands for starts with this; the run's id follows.
pub const RUN_CLIENT_PREFIX: &str = "run:";

#[derive(Debug)]
pub struct McpRefusal(pub String);

impl std::fmt::Display for McpRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for McpRefusal {}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn hash_mcp_token(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

fn random_token(prefix: &str) -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::getrandom(&mut bytes).expect("the OS random source is available");
    format!("{prefix}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

pub fn create_mcp_token() -> String {
    random_token(TOKEN_PREFIX)
}

fn token_hint(token: &str) -> String {
    token.chars().take(TOKEN_PREFIX.len() + 6).collect()
}

pub fn scopes_of(value: &Value) -> Vec<McpScope> {
    let parsed = match value {
        Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Array(Vec::new())),
        other => other.clone(),
    };
    let names: Vec<String> = match parsed {
        Value::Array(items) => items.iter().map(|item| autopilot_contracts::js::to_string(Some(item)).unwrap_or_default()).collect(),
        _ => Vec::new(),
    };
    normalize_mcp_scopes(&names)
}

fn grant_view(row: &PgRow, project_name: Option<String>) -> McpGrantView {
    McpGrantView {
        id: row.get("id"),
        client_id: row.get("client_id"),
        project_id: row.get("project_id"),
        project_name: project_name.unwrap_or_else(|| row.get::<Option<String>, _>("project_name").unwrap_or_default()),
        scopes: scopes_of(&row.get::<Value, _>("scopes")),
        created_at: iso(row.get("created_at")),
        updated_at: iso(row.get("updated_at")),
        revoked_at: iso_opt(row.get("revoked_at")),
    }
}

fn client_view(row: &PgRow, grants: Vec<McpGrantView>) -> McpClientView {
    McpClientView {
        id: row.get("id"),
        name: row.get("name"),
        token_prefix: row.get("token_prefix"),
        created_at: iso(row.get("created_at")),
        last_used_at: iso_opt(row.get("last_used_at")),
        revoked_at: iso_opt(row.get("revoked_at")),
        grants,
    }
}

const LIVE_GRANTS: &str = "select g.*, p.name as project_name
       from mcp_grants g
       join projects p on p.id = g.project_id
      where g.revoked_at is null";

pub async fn list_mcp_clients(db: &PgPool) -> sqlx::Result<Vec<McpClientView>> {
    let clients = sqlx::query("select * from mcp_clients order by created_at desc, id desc").fetch_all(db).await?;
    if clients.is_empty() {
        return Ok(Vec::new());
    }
    let grants = sqlx::query(&format!("{LIVE_GRANTS} order by g.created_at asc, g.id asc")).fetch_all(db).await?;
    let mut grouped: HashMap<String, Vec<McpGrantView>> = HashMap::new();
    for row in &grants {
        grouped.entry(row.get("client_id")).or_default().push(grant_view(row, None));
    }
    Ok(clients
        .iter()
        .map(|row| client_view(row, grouped.remove(&row.get::<String, _>("id")).unwrap_or_default()))
        .collect())
}

pub async fn load_mcp_client_view(db: &PgPool, id: &str) -> sqlx::Result<Option<McpClientView>> {
    let Some(row) = sqlx::query("select * from mcp_clients where id = $1").bind(id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let grants = sqlx::query(&format!("{LIVE_GRANTS} and g.client_id = $1 order by g.created_at asc, g.id asc"))
        .bind(id)
        .fetch_all(db)
        .await?;
    Ok(Some(client_view(&row, grants.iter().map(|grant| grant_view(grant, None)).collect())))
}

pub async fn create_mcp_client(
    db: &PgPool,
    input: &autopilot_contracts::mcp::McpClientCreateInput,
) -> Result<(McpClientView, String)> {
    if let Some(project_id) = &input.project_id {
        if !crate::domain::projects::exists(db, project_id).await? {
            return Err(McpRefusal("Unknown project".into()).into());
        }
    }
    let id = new_id("mcp");
    let token = create_mcp_token();
    let scopes = match &input.scopes {
        Some(chosen) => normalize_mcp_scopes(&chosen.iter().map(|scope| scope.as_str().to_string()).collect::<Vec<_>>()),
        None => MCP_DEFAULT_SCOPES.to_vec(),
    };
    let mut tx = db.begin().await?;
    sqlx::query("insert into mcp_clients (id, name, token_hash, token_prefix, created_by) values ($1,$2,$3,$4,$5)")
        .bind(&id)
        .bind(&input.name)
        .bind(hash_mcp_token(&token))
        .bind(token_hint(&token))
        .bind(ACTOR)
        .execute(&mut *tx)
        .await?;
    if let Some(project_id) = &input.project_id {
        sqlx::query("insert into mcp_grants (id, client_id, project_id, scopes, created_by) values ($1,$2,$3,$4::jsonb,$5)")
            .bind(new_id("mcpgrant"))
            .bind(&id)
            .bind(project_id)
            .bind(json!(scopes))
            .bind(ACTOR)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let Some(client) = load_mcp_client_view(db, &id).await? else {
        bail!("The MCP client was created but could not be read back.");
    };
    Ok((client, token))
}

pub async fn revoke_mcp_client(db: &PgPool, id: &str) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let revoked: Option<String> = sqlx::query_scalar(
        "update mcp_clients set revoked_at = now(), revoked_by = $2 where id = $1 and revoked_at is null returning id",
    )
    .bind(id)
    .bind(ACTOR)
    .fetch_optional(&mut *tx)
    .await?;
    if revoked.is_none() {
        return Ok(false);
    }
    sqlx::query(
        "update mcp_grants set revoked_at = now(), revoked_by = $2, updated_at = now()
          where client_id = $1 and revoked_at is null",
    )
    .bind(id)
    .bind(ACTOR)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn rotate_mcp_client_token(db: &PgPool, id: &str) -> sqlx::Result<Option<(McpClientView, String)>> {
    let token = create_mcp_token();
    let updated: Option<String> = sqlx::query_scalar(
        "update mcp_clients set token_hash = $2, token_prefix = $3 where id = $1 and revoked_at is null returning id",
    )
    .bind(id)
    .bind(hash_mcp_token(&token))
    .bind(token_hint(&token))
    .fetch_optional(db)
    .await?;
    if updated.is_none() {
        return Ok(None);
    }
    Ok(load_mcp_client_view(db, id).await?.map(|client| (client, token)))
}

pub async fn set_mcp_grant(db: &PgPool, client_id: &str, project_id: &str, scopes: &[McpScope], actor: &str) -> Result<McpGrantView> {
    let client: Option<String> = sqlx::query_scalar("select id from mcp_clients where id = $1 and revoked_at is null")
        .bind(client_id)
        .fetch_optional(db)
        .await?;
    if client.is_none() {
        return Err(McpRefusal("Unknown or revoked MCP client".into()).into());
    }
    let project_name: Option<String> =
        sqlx::query_scalar("select name from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    let Some(project_name) = project_name else { return Err(McpRefusal("Unknown project".into()).into()) };
    let normalized = normalize_mcp_scopes(&scopes.iter().map(|scope| scope.as_str().to_string()).collect::<Vec<_>>());
    let row = sqlx::query(
        "insert into mcp_grants (id, client_id, project_id, scopes, created_by)
         values ($1,$2,$3,$4::jsonb,$5)
         on conflict (client_id, project_id) do update
           set scopes = excluded.scopes, revoked_at = null, revoked_by = null, updated_at = now()
         returning *",
    )
    .bind(new_id("mcpgrant"))
    .bind(client_id)
    .bind(project_id)
    .bind(json!(normalized))
    .bind(actor)
    .fetch_one(db)
    .await?;
    Ok(grant_view(&row, Some(project_name)))
}

pub async fn revoke_mcp_grant(db: &PgPool, client_id: &str, project_id: &str) -> sqlx::Result<bool> {
    let row: Option<String> = sqlx::query_scalar(
        "update mcp_grants set revoked_at = now(), revoked_by = $3, updated_at = now()
          where client_id = $1 and project_id = $2 and revoked_at is null
          returning id",
    )
    .bind(client_id)
    .bind(project_id)
    .bind(ACTOR)
    .fetch_optional(db)
    .await?;
    Ok(row.is_some())
}

pub async fn list_mcp_calls(
    db: &PgPool,
    client_id: Option<&str>,
    project_id: Option<&str>,
    limit: Option<f64>,
) -> sqlx::Result<Vec<Value>> {
    let mut filters = Vec::new();
    let mut binds: Vec<&str> = Vec::new();
    for (column, value) in [("client_id", client_id), ("project_id", project_id)] {
        if let Some(value) = value {
            binds.push(value);
            filters.push(format!("{column} = ${}", binds.len()));
        }
    }
    let requested = limit.unwrap_or(50.0);
    let limit = if requested.is_finite() { requested.floor().clamp(1.0, 200.0) as i64 } else { 50 };
    let sql = format!(
        "select * from mcp_calls {} order by created_at desc, id desc limit ${}",
        if filters.is_empty() { String::new() } else { format!("where {}", filters.join(" and ")) },
        binds.len() + 1
    );
    let mut query = sqlx::query(&sql);
    for bind in binds {
        query = query.bind(bind);
    }
    let rows = query.bind(limit).fetch_all(db).await?;
    Ok(rows
        .iter()
        .map(|row| {
            let mut call = Map::new();
            for column in ["id", "client_id", "client_name", "project_id", "tool", "request_key", "outcome"] {
                call.insert(column.into(), json!(row.get::<Option<String>, _>(column)));
            }
            call.insert("detail".into(), row.get::<Value, _>("detail"));
            call.insert("created_at".into(), json!(iso(row.get("created_at"))));
            Value::Object(call)
        })
        .collect())
}
pub const DEVICE_TOKEN_PREFIX: &str = "apdev_";

/// Where the tools are called on this control plane.
pub fn url(public_url: &str) -> String {
    format!("{public_url}/api/mcp")
}

pub enum Holder {
    Client,
    Run { project_id: String, run_id: String, token: String },
    Device { runtime_id: String, incarnation: Option<String> },
    /// A review or discovery turn.
    Turn(NodeTurn),
    /// The running turn of a breakout's own agent.
    Breakout { project_id: String, breakout_id: String },
}

pub struct McpClient {
    pub id: String,
    pub name: String,
    pub holder: Holder,
}

impl McpClient {
    pub fn holder_kind(&self) -> &'static str {
        match self.holder {
            Holder::Client => "client",
            Holder::Run { .. } => "run",
            Holder::Device { .. } => "device",
            Holder::Turn(_) => "turn",
            Holder::Breakout { .. } => "breakout",
        }
    }
}

pub async fn authenticate_mcp_token(db: &PgPool, token: &str) -> Result<Option<McpClient>> {
    let raw = autopilot_contracts::js::trim(token);
    if raw.is_empty() || raw.len() > 512 {
        return Ok(None);
    }
    if raw.starts_with(DEVICE_TOKEN_PREFIX) {
        return authenticate_device(db, raw).await;
    }
    if !raw.starts_with(TOKEN_PREFIX) {
        return Ok(match authenticate_run(db, raw).await? {
            Some(run) => Some(run),
            None => authenticate_turn(db, raw).await?,
        });
    }
    let row: Option<(String, String)> =
        sqlx::query_as("select id, name from mcp_clients where token_hash = $1 and revoked_at is null").bind(hash_mcp_token(raw)).fetch_optional(db).await?;
    let Some((id, name)) = row else { return Ok(None) };
    let _ = sqlx::query("update mcp_clients set last_used_at = now() where id = $1").bind(&id).execute(db).await;
    Ok(Some(McpClient { id, name, holder: Holder::Client }))
}

async fn authenticate_run(db: &PgPool, token: &str) -> Result<Option<McpClient>> {
    let Ok(run) = crate::domain::agent_tools::active_run_for_token(db, token, "The run has already finished").await? else { return Ok(None) };
    let holder = Holder::Run { project_id: run.project_id, run_id: run.run_id.clone(), token: token.to_string() };
    Ok(Some(McpClient { id: format!("{RUN_CLIENT_PREFIX}{}", run.run_id), name: format!("Run {}", run.run_id), holder }))
}

async fn authenticate_turn(db: &PgPool, token: &str) -> Result<Option<McpClient>> {
    if let Some(turn) = running_turn_for_token(db, token).await? {
        return Ok(Some(McpClient { id: format!("turn:{}", turn.id), name: format!("Turn {}", turn.id), holder: Holder::Turn(turn) }));
    }
    let breakout: Option<(String, String)> = sqlx::query_as(
        "select b.id, b.project_id from chat_turns t join planning_breakouts b on b.conversation_id = t.chat_id
          where t.token = $1 and t.status = 'running' and t.expires_at > now() limit 1",
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    Ok(breakout.map(|(breakout_id, project_id)| McpClient {
        id: format!("breakout:{breakout_id}"),
        name: format!("Breakout {breakout_id}"),
        holder: Holder::Breakout { project_id, breakout_id },
    }))
}

async fn authenticate_device(db: &PgPool, token: &str) -> Result<Option<McpClient>> {
    let row: Option<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "select d.runtime_id, d.incarnation, r.name from device_tokens d left join runtimes r on r.id = d.runtime_id
          where d.token_hash = $1 and d.revoked_at is null",
    )
    .bind(hash_mcp_token(token))
    .fetch_optional(db)
    .await?;
    let Some((runtime_id, incarnation, name)) = row else { return Ok(None) };
    let name = name.filter(|name| !name.is_empty()).unwrap_or_else(|| runtime_id.clone());
    Ok(Some(McpClient { id: format!("device:{runtime_id}"), name, holder: Holder::Device { runtime_id, incarnation } }))
}

pub async fn mint_device_token(db: &PgPool, runtime_id: &str, incarnation: Option<&str>) -> sqlx::Result<String> {
    let token = random_token(DEVICE_TOKEN_PREFIX);
    let mut tx = db.begin().await?;
    sqlx::query("update device_tokens set revoked_at = now() where runtime_id = $1 and revoked_at is null").bind(runtime_id).execute(&mut *tx).await?;
    sqlx::query("insert into device_tokens (token_hash, runtime_id, incarnation) values ($1, $2, $3)")
        .bind(hash_mcp_token(&token))
        .bind(runtime_id)
        .bind(incarnation)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(token)
}

const DEVICE_LEASES: &str = "from leases l join runs r on r.id = l.run_id join workstreams w on w.id = r.workstream_id
     where l.runtime_id = $1 and l.status = 'active' and l.expires_at > now() and r.status in ('leased','running')
       and (l.runtime_incarnation is null or $2::text is null or l.runtime_incarnation = $2)";

async fn device_projects(db: &PgPool, runtime_id: &str, incarnation: Option<&str>) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(&format!("select distinct w.project_id {DEVICE_LEASES}")).bind(runtime_id).bind(incarnation).fetch_all(db).await
}

pub async fn holder_projects(db: &PgPool, client: &McpClient) -> Result<Option<Vec<String>>> {
    Ok(match &client.holder {
        Holder::Client => None,
        Holder::Run { project_id, .. } | Holder::Turn(NodeTurn { project_id, .. }) | Holder::Breakout { project_id, .. } => Some(vec![project_id.clone()]),
        Holder::Device { runtime_id, incarnation } => Some(device_projects(db, runtime_id, incarnation.as_deref()).await?),
    })
}

pub async fn holder_run_token(db: &PgPool, client: &McpClient, run_id: Option<&str>) -> Result<String> {
    match &client.holder {
        Holder::Client | Holder::Turn(_) | Holder::Breakout { .. } => bail!(McpRefusal("This tool acts on a run: call it with a run token or this computer's device token.".into())),
        Holder::Run { run_id: own, token, .. } => match run_id {
            Some(other) if other != own => bail!(McpRefusal("A run token acts only on its own run.".into())),
            _ => Ok(token.clone()),
        },
        Holder::Device { runtime_id, incarnation } => {
            let Some(run_id) = run_id else { bail!(McpRefusal("Name the run with runId: a device token can act on any run this worker holds.".into())) };
            let token: Option<Option<String>> = sqlx::query_scalar(&format!("select l.tool_token {DEVICE_LEASES} and l.run_id = $3"))
                .bind(runtime_id)
                .bind(incarnation.as_deref())
                .bind(run_id)
                .fetch_optional(db)
                .await?;
            token.flatten().filter(|token| !token.is_empty()).ok_or_else(|| McpRefusal("This worker process does not hold that run.".into()).into())
        }
    }
}

pub async fn require_mcp_scope(db: &PgPool, client: &McpClient, project_id: &str, scope: &str) -> Result<()> {
    if let Some(projects) = holder_projects(db, client).await? {
        if !projects.iter().any(|project| project == project_id) {
            bail!(McpRefusal("This token has no access to that project: it reaches only the projects of the runs it holds.".into()));
        }
        return Ok(());
    }
    let scopes: Option<Value> = sqlx::query_scalar("select scopes from mcp_grants where client_id = $1 and project_id = $2 and revoked_at is null")
        .bind(&client.id)
        .bind(project_id)
        .fetch_optional(db)
        .await?;
    let Some(scopes) = scopes else { bail!(McpRefusal("This MCP client has no access to that project.".into())) };
    if !scopes_of(&scopes).iter().any(|granted| granted.as_str() == scope) {
        bail!(McpRefusal(format!("This MCP client does not have the {scope} permission for that project.")));
    }
    Ok(())
}


pub async fn require_any_project(db: &PgPool, client: &McpClient, scope: &str) -> Result<()> {
    if !matches!(client.holder, Holder::Client) {
        return Ok(());
    }
    let granted: bool = sqlx::query_scalar("select exists (select 1 from mcp_grants where client_id = $1 and revoked_at is null and scopes ? $2)")
        .bind(&client.id)
        .bind(scope)
        .fetch_one(db)
        .await?;
    if !granted {
        bail!(McpRefusal(format!("This MCP client does not have the {scope} permission for any project.")));
    }
    Ok(())
}

pub async fn record_mcp_call(db: &PgPool, client: &McpClient, project_id: Option<&str>, tool: &str, request_key: Option<&str>, outcome: &str, detail: Value) {
    let _ = sqlx::query(
        "insert into mcp_calls (id, client_id, client_name, project_id, tool, request_key, outcome, detail) values ($1,$2,$3,$4,$5,$6,$7,$8::jsonb)",
    )
    .bind(new_id("mcpcall"))
    .bind(&client.id)
    .bind(&client.name)
    .bind(project_id)
    .bind(tool)
    .bind(request_key)
    .bind(outcome)
    .bind(detail)
    .execute(db)
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_prefixed_url_safe_and_hashed_as_hex() {
        let token = create_mcp_token();
        assert!(token.starts_with(TOKEN_PREFIX));
        assert_eq!(token.len(), TOKEN_PREFIX.len() + 43, "32 bytes of base64url without padding");
        assert_eq!(token_hint(&token).len(), 12);
        assert_eq!(hash_mcp_token("apmcp_x"), "242981746ad06efaff98e27a96595e21532db8347d12ec23e913713371e48e32");
    }

    #[test]
    fn stored_scopes_are_normalized_into_contract_order() {
        assert_eq!(scopes_of(&json!(["note:read", "nope", "project:read"])), vec![McpScope::ProjectRead, McpScope::NoteRead]);
        assert_eq!(scopes_of(&json!("[\"ticket:read\"]")), vec![McpScope::TicketRead]);
        assert!(scopes_of(&json!("not json")).is_empty());
    }
}
