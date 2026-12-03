//! MCP clients, their tokens and their per-project grants. Port of the
//! settings half of `apps/api/src/domain/mcp-access.ts`.
//!
//! Authenticating a token, checking a scope and recording a call serve the
//! protocol endpoint (`domain/mcp.rs`) with both switches at `rust`.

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

const TOKEN_PREFIX: &str = "apmcp_";
const TOKEN_BYTES: usize = 32;
pub const ACTOR: &str = "local-user";

/// A request understood but not performed (a missing project, a revoked
/// client). Reported as a 400 with its reason, unlike a failure.
#[derive(Debug)]
pub struct McpRefusal(pub String);

impl std::fmt::Display for McpRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for McpRefusal {}

pub fn hash_mcp_token(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The plaintext token exists only in the response that creates it.
pub fn create_mcp_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::getrandom(&mut bytes).expect("the OS random source is available");
    format!("{TOKEN_PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// The non-secret display hint stored beside the hash.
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

/// Create a client and, optionally, grant it to one project in the same
/// step. The answer is the only time the token is available.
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

/// Revoke the token and every live grant together.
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

/// Mint a new token and invalidate the old one; grants are unchanged.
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

/// Upsert a live grant. An empty scope list means "no access", not deletion.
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

/// The newest calls, as raw `mcp_calls` rows (snake case, as the native app
/// reads them). `limit` is clamped to 1..=200 and defaults to 50.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_prefixed_url_safe_and_hashed_as_hex() {
        let token = create_mcp_token();
        assert!(token.starts_with(TOKEN_PREFIX));
        assert_eq!(token.len(), TOKEN_PREFIX.len() + 43, "32 bytes of base64url without padding");
        assert_eq!(token_hint(&token).len(), 12);
        // createHash("sha256").update("apmcp_x").digest("hex")
        assert_eq!(hash_mcp_token("apmcp_x"), "242981746ad06efaff98e27a96595e21532db8347d12ec23e913713371e48e32");
    }

    #[test]
    fn stored_scopes_are_normalized_into_contract_order() {
        assert_eq!(scopes_of(&json!(["note:read", "nope", "project:read"])), vec![McpScope::ProjectRead, McpScope::NoteRead]);
        assert_eq!(scopes_of(&json!("[\"ticket:read\"]")), vec![McpScope::TicketRead]);
        assert!(scopes_of(&json!("not json")).is_empty());
    }
}

/// A live client by its token (`authenticateMcpToken`); its last use is noted.
pub struct McpClient {
    pub id: String,
    pub name: String,
}

pub async fn authenticate_mcp_token(db: &PgPool, token: &str) -> Result<Option<McpClient>> {
    let raw = autopilot_contracts::js::trim(token);
    if raw.is_empty() || raw.len() > 512 {
        return Ok(None);
    }
    let row: Option<(String, String)> =
        sqlx::query_as("select id, name from mcp_clients where token_hash = $1 and revoked_at is null").bind(hash_mcp_token(raw)).fetch_optional(db).await?;
    let Some((id, name)) = row else { return Ok(None) };
    let _ = sqlx::query("update mcp_clients set last_used_at = now() where id = $1").bind(&id).execute(db).await;
    Ok(Some(McpClient { id, name }))
}

/// The client's live grant on a project must carry `scope` (`requireMcpScope`).
pub async fn require_mcp_scope(db: &PgPool, client_id: &str, project_id: &str, scope: &str) -> Result<()> {
    let scopes: Option<Value> = sqlx::query_scalar("select scopes from mcp_grants where client_id = $1 and project_id = $2 and revoked_at is null")
        .bind(client_id)
        .bind(project_id)
        .fetch_optional(db)
        .await?;
    let Some(scopes) = scopes else { bail!(McpRefusal("This MCP client has no access to that project.".into())) };
    if !scopes_of(&scopes).iter().any(|granted| granted.as_str() == scope) {
        bail!(McpRefusal(format!("This MCP client does not have the {scope} permission for that project.")));
    }
    Ok(())
}


/// One audit row per call, whatever its outcome; a failed write never fails the call (`recordMcpCall`).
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
