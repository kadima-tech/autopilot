use std::collections::HashSet;

use autopilot_contracts::agent_roles::{agent_role, agent_roles, AgentJob, PM_LABEL};
use autopilot_contracts::configuration::{ConfigurationRequestView, ConfigurationScope};
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::project_mcps::{
    project_mcp_credential_key, project_mcp_problem, ProjectMcpStatus, project_mcp_status, ProjectMcpAgentView, ProjectMcpAuth, ProjectMcpCredential,
    ProjectMcpCredentialView, ProjectMcpFields, ProjectMcpOAuthView, ProjectMcpTransport, ProjectMcpView, ProjectMcpsView,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

use crate::db::{iso, iso_opt};
use crate::domain::configuration::{create_configuration_request, delete_project_value, load_project_value, stored_value, NewConfigurationRequest, CONFIG_PROVIDER};
use crate::domain::ids::new_id;
use crate::domain::mcp_oauth::{forget_mcp_oauth, mcp_access_token};

fn list(value: &Value) -> Vec<Value> {
    match value {
        Value::String(text) => match serde_json::from_str(text) {
            Ok(Value::Array(items)) => items,
            _ => Vec::new(),
        },
        Value::Array(items) => items.clone(),
        _ => Vec::new(),
    }
}

fn credentials_of(value: &Value) -> Vec<ProjectMcpCredential> {
    list(value)
        .iter()
        .filter_map(|entry| {
            let env_var = entry.get("envVar")?.as_str()?.to_string();
            let label = autopilot_contracts::js::to_string(entry.get("label")).unwrap_or_else(|| env_var.clone());
            Some(ProjectMcpCredential { env_var, label })
        })
        .collect()
}

pub(crate) fn strings(value: &Value) -> Vec<String> {
    list(value).into_iter().filter_map(|item| item.as_str().map(str::to_string)).collect()
}

pub fn project_mcp_agents() -> Vec<ProjectMcpAgentView> {
    agent_roles().into_iter().map(|role| ProjectMcpAgentView { key: role.key, label: role.label }).collect()
}

async fn stored_keys(tx: &mut PgConnection, project_id: &str) -> sqlx::Result<HashSet<String>> {
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "select name, config from project_integrations
          where project_id = $1 and provider = $2 and enabled = true and name like 'mcp:%'",
    )
    .bind(project_id)
    .bind(CONFIG_PROVIDER)
    .fetch_all(&mut *tx)
    .await?;
    Ok(rows.into_iter().filter(|(_, config)| stored_value(config).is_some()).map(|(name, _)| name).collect())
}

struct ServerRow {
    id: String,
    project_id: String,
    name: String,
    description: String,
    transport: String,
    command: Option<String>,
    args: Value,
    url: Option<String>,
    credentials: Value,
    access: Value,
    auth: String,
    oauth_client_id: Option<String>,
    oauth_connected: bool,
    oauth_error: Option<String>,
    oauth_expires_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    last_checked_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl ServerRow {
    fn read(row: &PgRow) -> sqlx::Result<ServerRow> {
        Ok(ServerRow {
            id: row.try_get("id")?,
            project_id: row.try_get("project_id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            transport: row.try_get("transport")?,
            command: row.try_get("command")?,
            args: row.try_get("args")?,
            url: row.try_get("url")?,
            credentials: row.try_get("credentials")?,
            access: row.try_get("access")?,
            auth: row.try_get("auth")?,
            oauth_client_id: row.try_get("oauth_client_id")?,
            oauth_connected: row.try_get("oauth_connected")?,
            oauth_error: row.try_get("oauth_error")?,
            oauth_expires_at: row.try_get("oauth_expires_at")?,
            last_error: row.try_get("last_error")?,
            last_checked_at: row.try_get("last_checked_at")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }

    fn view(self, stored: &HashSet<String>) -> ProjectMcpView {
        let credentials: Vec<ProjectMcpCredentialView> = credentials_of(&self.credentials)
            .into_iter()
            .map(|credential| ProjectMcpCredentialView {
                stored: stored.contains(&project_mcp_credential_key(&self.id, &credential.env_var)),
                env_var: credential.env_var,
                label: credential.label,
            })
            .collect();
        let auth = if self.auth == "oauth" { ProjectMcpAuth::Oauth } else { ProjectMcpAuth::Credentials };
        let oauth = (auth == ProjectMcpAuth::Oauth).then(|| ProjectMcpOAuthView {
            connected: self.oauth_connected,
            expires_at: iso_opt(self.oauth_expires_at),
            error: self.oauth_error,
        });
        let missing = credentials.iter().filter(|credential| !credential.stored).count();
        let needs_sign_in = oauth.as_ref().is_some_and(|oauth| !oauth.connected);
        ProjectMcpView {
            status: project_mcp_status(missing, needs_sign_in, self.last_error.as_deref()),
            id: self.id,
            project_id: self.project_id,
            name: self.name,
            description: self.description,
            transport: if self.transport == "http" { ProjectMcpTransport::Http } else { ProjectMcpTransport::Stdio },
            command: self.command,
            args: strings(&self.args),
            url: self.url,
            credentials,
            auth,
            oauth_client_id: self.oauth_client_id,
            oauth,
            access: strings(&self.access),
            last_error: self.last_error,
            last_checked_at: iso_opt(self.last_checked_at),
            created_at: iso(self.created_at),
            updated_at: iso(self.updated_at),
        }
    }
}

async fn project_exists(tx: &mut PgConnection, project_id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query("select id from projects where id = $1").bind(project_id).fetch_optional(&mut *tx).await?.is_some())
}

async fn server_row(tx: &mut PgConnection, project_id: &str, mcp_id: &str) -> sqlx::Result<Option<ServerRow>> {
    let row = sqlx::query("select * from project_mcp_servers where id = $1 and project_id = $2")
        .bind(mcp_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    row.as_ref().map(ServerRow::read).transpose()
}

pub async fn list_project_mcps(tx: &mut PgConnection, project_id: &str) -> sqlx::Result<Option<ProjectMcpsView>> {
    if !project_exists(tx, project_id).await? {
        return Ok(None);
    }
    let rows = sqlx::query("select * from project_mcp_servers where project_id = $1 order by created_at asc, id asc")
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await?;
    let stored = stored_keys(tx, project_id).await?;
    let servers = rows.iter().map(|row| ServerRow::read(row).map(|server| server.view(&stored))).collect::<sqlx::Result<_>>()?;
    Ok(Some(ProjectMcpsView { project_id: project_id.to_string(), agents: project_mcp_agents(), servers }))
}

pub async fn load_project_mcp(tx: &mut PgConnection, project_id: &str, mcp_id: &str) -> sqlx::Result<Option<ProjectMcpView>> {
    let Some(server) = server_row(tx, project_id, mcp_id).await? else { return Ok(None) };
    Ok(Some(server.view(&stored_keys(tx, project_id).await?)))
}

/// Says which keys are no role; a role the server already has may stay while its plugin is off.
pub fn access_problem(access: &[String], stored: &[String]) -> Option<String> {
    let known: Vec<String> = project_mcp_agents().into_iter().map(|agent| agent.key).collect();
    let unknown: Vec<&str> = access.iter().filter(|key| !known.contains(key) && !stored.contains(key)).map(String::as_str).collect();
    if unknown.is_empty() {
        return None;
    }
    Some(format!("No agent role is called {}. Choose from: {}.", unknown.join(", "), known.join(", ")))
}

pub async fn save_project_mcp(
    tx: &mut PgConnection,
    project_id: &str,
    mcp_id: Option<&str>,
    input: &ProjectMcpFields,
) -> sqlx::Result<Result<(ProjectMcpView, bool), String>> {
    let mut fields = input.clone();
    let mut seen = HashSet::new();
    fields.access.retain(|key| seen.insert(key.clone()));
    if let Some(problem) = project_mcp_problem(&fields) {
        return Ok(Err(problem));
    }
    if !project_exists(tx, project_id).await? {
        return Ok(Err("Unknown project".into()));
    }
    let before = match mcp_id {
        Some(mcp_id) => server_row(tx, project_id, mcp_id).await?,
        None => None,
    };
    let stored = before.as_ref().map(|server| strings(&server.access)).unwrap_or_default();
    if let Some(problem) = access_problem(&fields.access, &stored) {
        return Ok(Err(problem));
    }
    let clash = sqlx::query("select id from project_mcp_servers where project_id = $1 and lower(name) = lower($2) and id <> $3")
        .bind(project_id)
        .bind(&fields.name)
        .bind(mcp_id.unwrap_or(""))
        .fetch_optional(&mut *tx)
        .await?;
    if clash.is_some() {
        return Ok(Err(format!("This project already has an MCP server called {}.", fields.name)));
    }
    let stdio = fields.transport == ProjectMcpTransport::Stdio;
    let oauth = fields.auth == ProjectMcpAuth::Oauth;
    let command = if stdio { fields.command.as_deref().map(|command| command.trim().to_string()) } else { None };
    let args = json!(if stdio { fields.args.clone() } else { Vec::new() });
    let url = if stdio { None } else { fields.url.as_deref().map(|url| url.trim().to_string()) };
    let credentials = json!(fields
        .credentials
        .iter()
        .map(|credential| json!({ "envVar": credential.env_var, "label": credential.label }))
        .collect::<Vec<_>>());
    let access = json!(fields.access);
    let client_id = if oauth { fields.oauth_client_id.as_deref().map(str::trim).filter(|id| !id.is_empty()).map(str::to_string) } else { None };

    let Some(mcp_id) = mcp_id else {
        let id = new_id("pmcp");
        sqlx::query(
            "insert into project_mcp_servers (id, project_id, name, description, transport, command, args, url, credentials, access, auth, oauth_client_id)
             values ($1,$2,$3,$4,$5,$6,$7::jsonb,$8,$9::jsonb,$10::jsonb,$11,$12)",
        )
        .bind(&id)
        .bind(project_id)
        .bind(&fields.name)
        .bind(&fields.description)
        .bind(fields.transport.as_str())
        .bind(&command)
        .bind(&args)
        .bind(&url)
        .bind(&credentials)
        .bind(&access)
        .bind(fields.auth.as_str())
        .bind(&client_id)
        .execute(&mut *tx)
        .await?;
        let saved = load_project_mcp(tx, project_id, &id).await?.expect("the server was just inserted");
        return Ok(Ok((saved, true)));
    };
    let Some(before) = before else { return Ok(Err("Unknown MCP server".into())) };
    let reached = before.transport != fields.transport.as_str() || before.command != command || before.url != url;
    let sign_in = reached || before.auth != fields.auth.as_str() || before.oauth_client_id != client_id;
    sqlx::query(
        "update project_mcp_servers
            set name = $3, description = $4, transport = $5, command = $6, args = $7::jsonb, url = $8,
                credentials = $9::jsonb, access = $10::jsonb, auth = $11, oauth_client_id = $12, updated_at = now(),
                last_error = case when $13 then null else last_error end,
                last_checked_at = case when $13 then null else last_checked_at end
          where id = $1 and project_id = $2",
    )
    .bind(mcp_id)
    .bind(project_id)
    .bind(&fields.name)
    .bind(&fields.description)
    .bind(fields.transport.as_str())
    .bind(&command)
    .bind(&args)
    .bind(&url)
    .bind(&credentials)
    .bind(&access)
    .bind(fields.auth.as_str())
    .bind(&client_id)
    .bind(reached)
    .execute(&mut *tx)
    .await?;
    if sign_in && before.auth == "oauth" {
        forget_mcp_oauth(tx, project_id, mcp_id).await?;
    }
    let kept: HashSet<&str> = fields.credentials.iter().map(|credential| credential.env_var.as_str()).collect();
    for old in credentials_of(&before.credentials) {
        if !kept.contains(old.env_var.as_str()) {
            forget_credential(tx, project_id, mcp_id, &old.env_var).await?;
        }
    }
    let saved = load_project_mcp(tx, project_id, mcp_id).await?.expect("the server was just updated");
    Ok(Ok((saved, false)))
}

async fn forget_credential(tx: &mut PgConnection, project_id: &str, mcp_id: &str, env_var: &str) -> sqlx::Result<()> {
    let key = project_mcp_credential_key(mcp_id, env_var);
    delete_project_value(tx, project_id, &key).await?;
    sqlx::query(
        "update configuration_requests set status = 'revoked', value_scope = null, set_by = null, set_at = null, updated_at = now()
          where project_id = $1 and request_key = $2 and status <> 'revoked'",
    )
    .bind(project_id)
    .bind(&key)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

pub async fn remove_project_mcp(tx: &mut PgConnection, project_id: &str, mcp_id: &str) -> sqlx::Result<Result<String, String>> {
    let Some(server) = server_row(tx, project_id, mcp_id).await? else { return Ok(Err("Unknown MCP server".into())) };
    for credential in credentials_of(&server.credentials) {
        forget_credential(tx, project_id, mcp_id, &credential.env_var).await?;
    }
    forget_mcp_oauth(tx, project_id, mcp_id).await?;
    sqlx::query("delete from project_mcp_servers where id = $1").bind(mcp_id).execute(&mut *tx).await?;
    Ok(Ok(server.name))
}

pub async fn disconnect_project_mcp_oauth(tx: &mut PgConnection, project_id: &str, mcp_id: &str) -> sqlx::Result<Result<ProjectMcpView, String>> {
    let Some(mcp) = load_project_mcp(tx, project_id, mcp_id).await? else { return Ok(Err("Unknown MCP server".into())) };
    if mcp.auth != ProjectMcpAuth::Oauth {
        return Ok(Err(format!("{} does not sign in with OAuth.", mcp.name)));
    }
    forget_mcp_oauth(tx, project_id, mcp_id).await?;
    Ok(Ok(load_project_mcp(tx, project_id, mcp_id).await?.expect("the server was just read")))
}

async fn pm_conversation(tx: &mut PgConnection, project_id: &str) -> sqlx::Result<String> {
    const FIND: &str = "select id from planning_conversations where project_id = $1 and kind = 'pm' order by created_at asc, id asc limit 1";
    if let Some(id) = sqlx::query_scalar::<_, String>(FIND).bind(project_id).fetch_optional(&mut *tx).await? {
        return Ok(id);
    }
    sqlx::query("insert into planning_conversations (id, project_id, title, kind) values ($1,$2,$3,'pm')")
        .bind(new_id("pconv"))
        .bind(project_id)
        .bind(PM_LABEL)
        .execute(&mut *tx)
        .await?;
    sqlx::query_scalar(FIND).bind(project_id).fetch_one(&mut *tx).await
}

pub async fn request_project_mcp_credential(
    tx: &mut PgConnection,
    project_id: &str,
    mcp_id: &str,
    env_var: &str,
    turn_id: Option<&str>,
) -> sqlx::Result<Result<(ConfigurationRequestView, bool), String>> {
    let Some(mcp) = load_project_mcp(tx, project_id, mcp_id).await? else { return Ok(Err("Unknown MCP server".into())) };
    let Some(credential) = mcp.credentials.iter().find(|credential| credential.env_var == env_var) else {
        return Ok(Err(format!("{} does not read {env_var}.", mcp.name)));
    };
    let conversation_id = pm_conversation(tx, project_id).await?;
    let request = NewConfigurationRequest {
        project_id,
        conversation_id: &conversation_id,
        turn_id,
        request_key: &project_mcp_credential_key(mcp_id, env_var),
        name: &format!("{} · {}", mcp.name, credential.label),
        purpose: &format!("The {} the {} MCP server reads as {env_var}.", credential.label.to_lowercase(), mcp.name),
        destination: &format!("MCP server {} · {env_var}", mcp.name),
        secret: true,
        required: true,
        scope: ConfigurationScope::Project,
    };
    create_configuration_request(tx, &request).await
}

const REPORT_MAX: usize = 300;

/// The servers the role doing this job may use. Which harness it runs on plays no part.
pub async fn lease_project_mcp(db: &sqlx::PgPool, project_id: Option<&str>, job: AgentJob<'_>, runtime_id: &str) -> anyhow::Result<Option<Value>> {
    let Some(project_id) = project_id.filter(|id| !id.is_empty()) else { return Ok(None) };
    let mut tx = db.acquire().await?;
    let manages: Option<i32> = sqlx::query_scalar("select 1 as one from project_mcp_servers where project_id = $1 limit 1")
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    if manages.is_none() {
        return Ok(None);
    }
    let role = agent_role(job);
    let public_key = crate::domain::runtimes::public_key(db, runtime_id).await?;
    let public_key = public_key.as_deref();
    let listed = list_project_mcps(&mut tx, project_id).await?.map(|view| view.servers).unwrap_or_default();
    let mut servers = Vec::new();
    let mut secrets = serde_json::Map::new();
    for (index, mcp) in listed.iter().enumerate() {
        if !role.as_ref().is_some_and(|role| mcp.access.contains(role)) || matches!(mcp.status, ProjectMcpStatus::MissingCredentials | ProjectMcpStatus::NeedsSignIn) {
            continue;
        }
        let oauth = mcp.auth == ProjectMcpAuth::Oauth;
        if (!mcp.credentials.is_empty() || oauth) && public_key.is_none() {
            continue;
        }
        let mut env = Vec::new();
        if oauth {
            let answer = mcp_access_token(&mut tx, project_id, &mcp.id).await?;
            if answer.changed() {
                crate::stream::publish_hint(&mut tx, StreamHintKind::Projects).await?;
            }
            let Some(token) = answer.token() else { continue };
            let secret = format!("AUTOPILOT_MCP_{}_OAUTH_TOKEN", index + 1);
            secrets.insert(secret.clone(), Value::String(token));
            env.push(json!({ "name": secret, "secret": secret }));
        }
        let mut complete = true;
        for credential in &mcp.credentials {
            let Some(value) = load_project_value(&mut tx, project_id, &project_mcp_credential_key(&mcp.id, &credential.env_var)).await? else {
                complete = false;
                break;
            };
            let secret = format!("AUTOPILOT_MCP_{}_{}", index + 1, credential.env_var.to_uppercase());
            secrets.insert(secret.clone(), Value::String(value));
            env.push(json!({ "name": credential.env_var, "secret": secret }));
        }
        if !complete {
            continue;
        }
        let mut server = serde_json::Map::new();
        server.insert("id".into(), json!(mcp.id));
        server.insert("name".into(), json!(mcp.name));
        server.insert("transport".into(), json!(mcp.transport.as_str()));
        if let Some(command) = mcp.command.as_ref().filter(|command| !command.is_empty()) {
            server.insert("command".into(), json!(command));
        }
        server.insert("args".into(), json!(mcp.args));
        if let Some(url) = mcp.url.as_ref().filter(|url| !url.is_empty()) {
            server.insert("url".into(), json!(url));
        }
        server.insert("env".into(), Value::Array(env));
        servers.push(Value::Object(server));
    }
    let mut lease = serde_json::Map::new();
    lease.insert("servers".into(), Value::Array(servers));
    if let (false, Some(key)) = (secrets.is_empty(), public_key) {
        let plaintext = serde_json::to_vec(&Value::Object(secrets))?;
        let sealed = autopilot_contracts::harness_credentials::seal_bytes_for_recipient(&plaintext, key, None).map_err(anyhow::Error::msg)?;
        lease.insert("secrets".into(), serde_json::to_value(sealed)?);
    }
    Ok(Some(Value::Object(lease)))
}

pub fn mcp_reports_from(payload: &Value) -> Option<Vec<(String, Option<String>)>> {
    let raw = payload.get("mcp")?.as_array()?;
    Some(
        raw.iter()
            .filter_map(|entry| {
                let id = entry.get("id")?.as_str()?.to_string();
                let error = entry.get("error").and_then(Value::as_str).map(autopilot_contracts::js::trim).filter(|error| !error.is_empty()).map(str::to_string);
                Some((id, error))
            })
            .collect(),
    )
}

pub async fn record_project_mcp_report(db: &sqlx::PgPool, project_id: &str, reports: &[(String, Option<String>)]) -> sqlx::Result<bool> {
    let mut changed = false;
    for (id, error) in reports {
        let error = error.as_deref().map(|error| autopilot_contracts::js::slice(error, 0, REPORT_MAX));
        let updated: Option<String> = sqlx::query_scalar(
            "update project_mcp_servers set last_error = $3, last_checked_at = now()
              where id = $1 and project_id = $2 returning id",
        )
        .bind(id)
        .bind(project_id)
        .bind(error)
        .fetch_optional(db)
        .await?;
        changed |= updated.is_some();
    }
    Ok(changed)
}
