//! Named configuration requested from a conversation: the request ledger and
//! the write-only save and revoke path. Port of the parts of
//! `apps/plugin-host/src/domain/configuration.ts` that `config.value.*` and
//! `project.mcp.*` use. A project value is an entry in the project credential
//! store (`project_integrations`, provider `config`), an account value an
//! install setting; a value never appears in a request row, a chat event, a
//! log or an error. Reading a value for a run (`loadConfigurationValue`) and
//! the requests the PM raises stay in TypeScript with their callers.

use autopilot_contracts::configuration::{ConfigurationRequestView, ConfigurationScope, ConfigurationStatus, MAX_CONFIGURATION_VALUE};
use autopilot_contracts::js;
use autopilot_contracts::schema::{js_length, js_trim};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};

use crate::db::{iso, iso_opt};
use crate::domain::ids::new_id;

pub const CONFIG_PROVIDER: &str = "config";
const ACCOUNT_KEY_PREFIX: &str = "config:";

fn scope(value: Option<&str>) -> ConfigurationScope {
    if value == Some("account") {
        ConfigurationScope::Account
    } else {
        ConfigurationScope::Project
    }
}

fn status(value: &str) -> ConfigurationStatus {
    match value {
        "set" => ConfigurationStatus::Set,
        "revoked" => ConfigurationStatus::Revoked,
        _ => ConfigurationStatus::Pending,
    }
}

fn account_key(key: &str) -> String {
    format!("{ACCOUNT_KEY_PREFIX}{key}")
}

pub fn map_configuration_request(row: &PgRow) -> sqlx::Result<ConfigurationRequestView> {
    let requested: Option<String> = row.try_get("requested_scope")?;
    let value_scope: Option<String> = row.try_get("value_scope")?;
    let status_text: String = row.try_get("status")?;
    Ok(ConfigurationRequestView {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        conversation_id: row.try_get("conversation_id")?,
        key: row.try_get("request_key")?,
        name: row.try_get("name")?,
        purpose: row.try_get("purpose")?,
        destination: row.try_get("destination")?,
        secret: row.try_get("secret")?,
        required: row.try_get("required")?,
        requested_scope: scope(requested.as_deref()),
        status: status(&status_text),
        value_scope: value_scope.as_deref().map(|value| scope(Some(value))),
        set_by: row.try_get("set_by")?,
        set_at: iso_opt(row.try_get("set_at")?),
        created_at: iso(row.try_get("created_at")?),
        updated_at: iso(row.try_get("updated_at")?),
    })
}

/// A stored `{ value }` record's value when it is a non-empty string.
pub fn stored_value(config: &Value) -> Option<&str> {
    config.get("value").and_then(Value::as_str).filter(|value| !value.is_empty())
}

struct Presence {
    scope: ConfigurationScope,
    set_by: Option<String>,
    set_at: Option<String>,
}

/// Where a key's value is set, project first and the shared account value second.
async fn configuration_presence(tx: &mut PgConnection, project_id: &str, key: &str) -> sqlx::Result<Option<Presence>> {
    let project = sqlx::query(
        "select config, updated_at from project_integrations
          where project_id = $1 and provider = $2 and name = $3 and enabled = true
          order by created_at asc limit 1",
    )
    .bind(project_id)
    .bind(CONFIG_PROVIDER)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    let account = match project {
        Some(row) if stored_value(&row.try_get::<Value, _>("config")?).is_some() => return presence(&row, "config", ConfigurationScope::Project).map(Some),
        _ => sqlx::query("select value, updated_at from app_settings where key = $1").bind(account_key(key)).fetch_optional(&mut *tx).await?,
    };
    match account {
        Some(row) if stored_value(&row.try_get::<Value, _>("value")?).is_some() => presence(&row, "value", ConfigurationScope::Account).map(Some),
        _ => Ok(None),
    }
}

fn presence(row: &PgRow, column: &str, scope: ConfigurationScope) -> sqlx::Result<Presence> {
    let record: Value = row.try_get(column)?;
    let text = |field: &str| record.get(field).and_then(Value::as_str).map(str::to_string);
    Ok(Presence { scope, set_by: text("setBy"), set_at: text("setAt").or_else(|| Some(iso(row.try_get("updated_at").ok()?))) })
}

pub struct NewConfigurationRequest<'a> {
    pub project_id: &'a str,
    pub conversation_id: &'a str,
    pub turn_id: Option<&'a str>,
    pub request_key: &'a str,
    pub name: &'a str,
    pub purpose: &'a str,
    pub destination: &'a str,
    pub secret: bool,
    pub required: bool,
    pub scope: ConfigurationScope,
}

/// Record a request, or return the one the same conversation already made.
/// A value that already exists is reported as set.
pub async fn create_configuration_request(
    tx: &mut PgConnection,
    input: &NewConfigurationRequest<'_>,
) -> sqlx::Result<Result<(ConfigurationRequestView, bool), String>> {
    let conversation = sqlx::query("select project_id, kind from planning_conversations where id = $1")
        .bind(input.conversation_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(conversation) = conversation.filter(|row| row.try_get::<String, _>("project_id").is_ok_and(|id| id == input.project_id)) else {
        return Ok(Err("Unknown planning conversation for this project".into()));
    };
    if conversation.try_get::<String, _>("kind")? != "pm" {
        return Ok(Err("Configuration can only be requested from the PM conversation.".into()));
    }
    let existing = sqlx::query("select * from configuration_requests where conversation_id = $1 and request_key = $2")
        .bind(input.conversation_id)
        .bind(input.request_key)
        .fetch_optional(&mut *tx)
        .await?;
    if let Some(existing) = existing {
        return Ok(Ok((map_configuration_request(&existing)?, false)));
    }
    let presence = configuration_presence(tx, input.project_id, input.request_key).await?;
    let inserted = sqlx::query(
        "insert into configuration_requests
           (id, project_id, conversation_id, turn_id, request_key, name, purpose, destination,
            secret, required, requested_scope, status, value_scope, set_by, set_at)
         values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15::timestamptz)
         returning *",
    )
    .bind(new_id("cfg"))
    .bind(input.project_id)
    .bind(input.conversation_id)
    .bind(input.turn_id)
    .bind(input.request_key)
    .bind(input.name)
    .bind(input.purpose)
    .bind(input.destination)
    .bind(input.secret)
    .bind(input.required)
    .bind(input.scope.as_str())
    .bind(if presence.is_some() { "set" } else { "pending" })
    .bind(presence.as_ref().map(|presence| presence.scope.as_str()))
    .bind(presence.as_ref().and_then(|presence| presence.set_by.clone()))
    .bind(presence.as_ref().and_then(|presence| presence.set_at.clone()))
    .fetch_one(&mut *tx)
    .await;
    Ok(match inserted {
        Ok(row) => Ok((map_configuration_request(&row)?, true)),
        Err(_) => Err("Could not record the configuration request.".into()),
    })
}

/// Remove one value from the project credential store.
pub async fn delete_project_value(tx: &mut PgConnection, project_id: &str, key: &str) -> sqlx::Result<()> {
    sqlx::query("delete from project_integrations where project_id = $1 and provider = $2 and name = $3")
        .bind(project_id)
        .bind(CONFIG_PROVIDER)
        .bind(key)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

async fn delete_stored_value(tx: &mut PgConnection, project_id: &str, key: &str, scope: ConfigurationScope) -> sqlx::Result<()> {
    match scope {
        ConfigurationScope::Account => {
            sqlx::query("delete from app_settings where key = $1").bind(account_key(key)).execute(&mut *tx).await?;
            Ok(())
        }
        ConfigurationScope::Project => delete_project_value(tx, project_id, key).await,
    }
}

async fn write_stored_value(tx: &mut PgConnection, request: &ConfigurationRequestView, value: &str, scope: ConfigurationScope, actor: &str) -> sqlx::Result<()> {
    let record = json!({ "value": value, "setBy": actor, "setAt": js::now_iso() });
    match scope {
        ConfigurationScope::Account => sqlx::query(
            "insert into app_settings (key, value, updated_at) values ($1,$2::jsonb,now())
             on conflict (key) do update set value = excluded.value, updated_at = now()",
        )
        .bind(account_key(&request.key))
        .bind(record)
        .execute(&mut *tx)
        .await
        .map(drop),
        ConfigurationScope::Project => store_project_value(tx, &request.project_id, &request.key, value, actor).await,
    }
}

/// `storeProjectValue`: write one value to the project credential store.
pub async fn store_project_value(tx: &mut PgConnection, project_id: &str, key: &str, value: &str, actor: &str) -> sqlx::Result<()> {
    let record = json!({ "value": value, "setBy": actor, "setAt": js::now_iso() });
    sqlx::query(
        "insert into project_integrations (id, project_id, provider, name, enabled, config)
         values ($1,$2,$3,$4,true,$5::jsonb)
         on conflict (project_id, provider, name)
         do update set enabled = true, config = excluded.config, updated_at = now()",
    )
    .bind(new_id("int"))
    .bind(project_id)
    .bind(CONFIG_PROVIDER)
    .bind(key)
    .bind(record)
    .execute(&mut *tx)
    .await
    .map(drop)
}

/// `loadConfigurationValue` for a project value.
pub async fn load_project_value(tx: &mut PgConnection, project_id: &str, key: &str) -> sqlx::Result<Option<String>> {
    let config: Option<Value> = sqlx::query_scalar(
        "select config from project_integrations
          where project_id = $1 and provider = $2 and name = $3 and enabled = true
          order by created_at asc limit 1",
    )
    .bind(project_id)
    .bind(CONFIG_PROVIDER)
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(config.map(|config| crate::db::stored_json(&config)).as_ref().and_then(stored_value).map(str::to_string))
}

/// A named value for a project's work: the project's own value, else the
/// shared account value, as [`configuration_presence`] reports it.
pub async fn load_configuration_value(tx: &mut PgConnection, project_id: &str, key: &str) -> sqlx::Result<Option<String>> {
    if let Some(value) = load_project_value(tx, project_id, key).await? {
        return Ok(Some(value));
    }
    let account: Option<Value> = sqlx::query_scalar("select value from app_settings where key = $1").bind(account_key(key)).fetch_optional(&mut *tx).await?;
    Ok(account.map(|value| crate::db::stored_json(&value)).as_ref().and_then(stored_value).map(str::to_string))
}

async fn load_request(tx: &mut PgConnection, request_id: &str) -> sqlx::Result<Option<ConfigurationRequestView>> {
    let row = sqlx::query("select * from configuration_requests where id = $1").bind(request_id).fetch_optional(&mut *tx).await?;
    row.as_ref().map(map_configuration_request).transpose()
}

/// Write the value and keep only presence on the request. Replacing at another
/// scope removes the old copy, so revocation cannot leave a stale value behind.
pub async fn save_configuration_value(
    tx: &mut PgConnection,
    request_id: &str,
    value: &str,
    scope: ConfigurationScope,
    actor: &str,
) -> sqlx::Result<Result<ConfigurationRequestView, String>> {
    let Some(request) = load_request(tx, request_id).await? else { return Ok(Err("Unknown configuration request".into())) };
    if js_trim(value).is_empty() {
        return Ok(Err("Enter a value before saving.".into()));
    }
    if js_length(value) > MAX_CONFIGURATION_VALUE {
        return Ok(Err("That value is too long to store.".into()));
    }
    let written = async {
        if let Some(old) = request.value_scope.filter(|old| *old != scope) {
            delete_stored_value(tx, &request.project_id, &request.key, old).await?;
        }
        write_stored_value(tx, &request, value, scope, actor).await?;
        sqlx::query(
            "update configuration_requests
                set status = 'set', value_scope = $2, set_by = $3, set_at = now(), updated_at = now()
              where id = $1
              returning *",
        )
        .bind(request_id)
        .bind(scope.as_str())
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await
    }
    .await;
    // Never echo the value or a database detail.
    Ok(match written {
        Ok(Some(row)) => Ok(map_configuration_request(&row)?),
        _ => Err("Could not store the value.".into()),
    })
}

/// Remove the stored value so dependent work reports the request as missing.
pub async fn revoke_configuration_value(tx: &mut PgConnection, request_id: &str) -> sqlx::Result<Result<ConfigurationRequestView, String>> {
    let Some(request) = load_request(tx, request_id).await? else { return Ok(Err("Unknown configuration request".into())) };
    let revoked = async {
        if let Some(scope) = request.value_scope {
            delete_stored_value(tx, &request.project_id, &request.key, scope).await?;
        }
        sqlx::query(
            "update configuration_requests
                set status = 'revoked', value_scope = null, set_by = null, set_at = null, updated_at = now()
              where id = $1
              returning *",
        )
        .bind(request_id)
        .fetch_optional(&mut *tx)
        .await
    }
    .await;
    Ok(match revoked {
        Ok(Some(row)) => Ok(map_configuration_request(&row)?),
        _ => Err("Could not revoke the value.".into()),
    })
}
