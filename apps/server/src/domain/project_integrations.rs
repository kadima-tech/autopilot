//! A project's tracker connections. Port of
//! `apps/plugin-host/src/domain/project-integrations.ts`.
//!
//! What a connection's tracker computes from its config and credentials (the
//! public config, `configured`, the auth state) is plugin code. The plugin
//! host stores the result on the row (`published`) after every write and
//! plugin reload, and this reads it: a native tracker's connections
//! (`publish_native_views`) and every other (`publish_installed_views`). A row never published reads as the
//! TypeScript view reads a connection whose tracker is not in effect.
//!
//! Connections are saved and deleted here (`save`, `delete`; the commands are
//! `plugin_host::integrations`).

use autopilot_contracts::js;
use autopilot_contracts::views::{
    IntegrationSyncState, ProjectIntegrationAuth, ProjectIntegrationAuthState, ProjectIntegrationStatus, ProjectIntegrationView,
    PublishedAuthChange, PublishedIntegration, TrackerInEffect,
};
use indexmap::IndexMap;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt, stored_object};
use crate::domain::ids::new_id;

/// Providers that store credentials rather than a tracker connection.
const INTERNAL_PROVIDERS: &[&str] = &["jev", "config"];

const SECRET_FIELDS: &[&str] = &["apiKey", "api_key", "token", "accessToken", "webhookSecret", "oauthRefreshToken", "value", "secret"];

/// Credentials blanked, with a `has…` flag saying which existed.
fn redact_config(config: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in config {
        if SECRET_FIELDS.contains(&key.as_str()) {
            out.insert(key.clone(), Value::String(String::new()));
            out.insert(format!("has{}", capitalized(key)), Value::Bool(js::truthy(Some(value))));
            continue;
        }
        let redacted = match value {
            Value::Object(nested) => Value::Object(redact_config(nested)),
            other => other.clone(),
        };
        out.insert(key.clone(), redacted);
    }
    out
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// A tracker's label, else the provider id capitalized.
fn default_integration_name(provider: &str, trackers: &[TrackerInEffect]) -> String {
    trackers.iter().rev().find(|tracker| tracker.provider == provider).map_or_else(|| capitalized(provider), |tracker| tracker.label.clone())
}

fn sync_state(value: Option<&Value>) -> IntegrationSyncState {
    match js::to_string(value).as_deref() {
        Some("ok") => IntegrationSyncState::Ok,
        Some("error") => IntegrationSyncState::Error,
        Some("syncing") => IntegrationSyncState::Syncing,
        _ => IntegrationSyncState::Idle,
    }
}

fn non_empty_text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string)
}

/// The published computation, with its auth as of now; `None` when the row was never published.
fn published(row: &PgRow) -> sqlx::Result<Option<PublishedIntegration>> {
    let Some(value) = row.try_get::<Option<Value>, _>("published")? else { return Ok(None) };
    let Ok(mut published) = serde_json::from_value::<PublishedIntegration>(value) else { return Ok(None) };
    if let Some(change) = published.auth_from.take() {
        if js::parse_date_ms(&change.at).is_some_and(|at| js::now_ms() >= at) {
            published.auth = change.auth;
        }
    }
    Ok(Some(published))
}

/// What a connection with no tracker to read it publishes: its config
/// redacted, configured when it has an API key.
fn unread(raw: &Map<String, Value>) -> (Map<String, Value>, bool) {
    (redact_config(raw), js::truthy(raw.get("apiKey")))
}

fn default_auth(configured: bool) -> ProjectIntegrationAuth {
    let state = if configured { ProjectIntegrationAuthState::Connected } else { ProjectIntegrationAuthState::Disconnected };
    ProjectIntegrationAuth { state, message: None, reconnectable: false }
}

/// `publishIntegrationViews` for the native trackers' connections that
/// `only` names (`{ id }`, `{ provider }`, or `{}` for all): each tracker in
/// effect (`in_effect`, by provider) reads its own, with any credential it
/// shares across projects filled in, and its auth now and when that changes;
/// a connection whose tracker is off, or whose config does not parse, is
/// published unread.
pub async fn publish_native_views(db: &PgPool, only: &Value, in_effect: &[String]) -> anyhow::Result<()> {
    let providers: Vec<String> = crate::plugins::native::native_tracker_providers().into_iter().map(str::to_string).collect();
    let rows = sqlx::query(
        "select id, provider, config, status from project_integrations
          where provider = any($1) and ($2::text is null or id = $2) and ($3::text is null or provider = $3)
          order by created_at asc",
    )
    .bind(&providers)
    .bind(only.get("id").and_then(Value::as_str))
    .bind(only.get("provider").and_then(Value::as_str))
    .fetch_all(db)
    .await?;
    let now = js::now_ms();
    for row in rows {
        let provider: String = row.try_get("provider")?;
        let stored = stored_object(row.try_get("config")?);
        let status = stored_object(row.try_get("status")?);
        let tracker = crate::plugins::native::native_tracker(&provider).filter(|_| in_effect.contains(&provider));
        let published = match tracker {
            Some(tracker) => {
                let raw = Value::Object(tracker.with_shared_credential(db, stored.clone()).await);
                match tracker.view(&raw) {
                    Ok((Value::Object(config), configured)) => {
                        let auth_at = |at: f64| tracker.auth(&raw, &status, at).unwrap_or_else(|| default_auth(configured));
                        // When the auth will change with nothing written, publish that too.
                        let auth_from = tracker.auth_changes_at(&raw).filter(|at| *at > now).map(|at| PublishedAuthChange { at: js::iso_from_ms(at), auth: auth_at(at) });
                        PublishedIntegration { config, configured, auth: auth_at(now), auth_from }
                    }
                    _ => unread_published(&stored),
                }
            }
            None => unread_published(&stored),
        };
        sqlx::query("update project_integrations set published = $2::jsonb where id = $1")
            .bind(row.try_get::<String, _>("id")?)
            .bind(serde_json::to_value(&published)?)
            .execute(db)
            .await?;
    }
    Ok(())
}

/// `publishIntegrationViews` for every other connection `only` names: one an
/// installed plugin's tracker in effect reads (`installed`, by provider) is
/// its config redacted and configured, as `pluginTrackerDriver` reads it; any
/// other, whose tracker is off or gone, is published unread. Native trackers'
/// connections and the internal providers' rows are left alone.
pub async fn publish_installed_views(db: &PgPool, only: &Value, installed: &[String]) -> anyhow::Result<()> {
    let mut skipped: Vec<String> = crate::plugins::native::native_tracker_providers().into_iter().map(str::to_string).collect();
    skipped.extend(INTERNAL_PROVIDERS.iter().map(|provider| provider.to_string()));
    let rows = sqlx::query(
        "select id, provider, config from project_integrations
          where provider <> all($1) and ($2::text is null or id = $2) and ($3::text is null or provider = $3)
          order by created_at asc",
    )
    .bind(&skipped)
    .bind(only.get("id").and_then(Value::as_str))
    .bind(only.get("provider").and_then(Value::as_str))
    .fetch_all(db)
    .await?;
    for row in rows {
        let provider: String = row.try_get("provider")?;
        let stored = stored_object(row.try_get("config")?);
        let published = if installed.contains(&provider) {
            PublishedIntegration { config: redact_config(&stored), configured: true, auth: default_auth(true), auth_from: None }
        } else {
            unread_published(&stored)
        };
        sqlx::query("update project_integrations set published = $2::jsonb where id = $1")
            .bind(row.try_get::<String, _>("id")?)
            .bind(serde_json::to_value(&published)?)
            .execute(db)
            .await?;
    }
    Ok(())
}

/// What a connection whose tracker is off, or whose config does not parse, publishes.
fn unread_published(raw: &Map<String, Value>) -> PublishedIntegration {
    let (config, configured) = unread(raw);
    PublishedIntegration { config, configured, auth: default_auth(configured), auth_from: None }
}

fn map_view(row: &PgRow, trackers: &[TrackerInEffect]) -> sqlx::Result<ProjectIntegrationView> {
    let provider: String = row.try_get("provider")?;
    let (config, configured, auth) = match published(row)? {
        Some(published) => (published.config, published.configured, published.auth),
        None => {
            let (config, configured) = unread(&stored_object(row.try_get("config")?));
            (config, configured, default_auth(configured))
        }
    };
    let stored = stored_object(row.try_get("status")?);
    let stats = match stored.get("stats") {
        Some(Value::Object(stats)) => Some(stats.iter().filter_map(|(key, value)| Some((key.clone(), value.as_f64()?))).collect::<IndexMap<_, _>>()),
        _ => None,
    };
    let name: String = row.try_get("name")?;
    Ok(ProjectIntegrationView {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        name: if name.is_empty() { default_integration_name(&provider, trackers) } else { name },
        provider,
        enabled: row.try_get("enabled")?,
        config,
        configured,
        auth,
        status: ProjectIntegrationStatus { state: sync_state(stored.get("state")), message: non_empty_text(stored.get("message")), stats },
        last_synced_at: iso_opt(row.try_get("last_synced_at")?),
        created_at: iso(row.try_get("created_at")?),
        updated_at: iso(row.try_get("updated_at")?),
    })
}

/// One connection's view, read after its view was published.
pub async fn load_project_integration_view(db: &PgPool, id: &str, trackers: &[TrackerInEffect]) -> sqlx::Result<Option<ProjectIntegrationView>> {
    let row = sqlx::query("select * from project_integrations where id = $1").bind(id).fetch_optional(db).await?;
    row.as_ref().map(|row| map_view(row, trackers)).transpose()
}

/// `mergeIntegrationConfig`: a blank secret, as a redacted form sends it
/// back, keeps the stored one; `clearApiKey: true` removes every credential.
pub fn merge_integration_config(existing: &Map<String, Value>, patch: &Map<String, Value>) -> Map<String, Value> {
    let mut next = existing.clone();
    for (key, value) in patch {
        if key == "clearApiKey" {
            continue;
        }
        let blank = value.is_null() || value.as_str() == Some("");
        if SECRET_FIELDS.contains(&key.as_str()) && blank {
            continue;
        }
        next.insert(key.clone(), value.clone());
    }
    if patch.get("clearApiKey") == Some(&Value::Bool(true)) {
        for key in SECRET_FIELDS {
            next.shift_remove(*key);
        }
    }
    next
}

pub struct SaveIntegration<'a> {
    pub project_id: &'a str,
    pub integration_id: Option<&'a str>,
    pub provider: &'a str,
    pub name: Option<&'a str>,
    pub enabled: bool,
    pub config: &'a Map<String, Value>,
}

/// A refused write's message: the database's own, as node-postgres reports it.
fn write_error(err: sqlx::Error) -> sqlx::Result<String> {
    match err.as_database_error() {
        Some(db_error) => Ok(db_error.message().to_string()),
        None => Err(err),
    }
}

/// `saveProjectIntegration`: update the connection, merging its config, or
/// create one. Answers the row's id; the caller publishes its view.
pub async fn save(db: &PgPool, input: &SaveIntegration<'_>, trackers: &[TrackerInEffect]) -> sqlx::Result<Result<String, String>> {
    let project: Option<String> = sqlx::query_scalar("select id from projects where id = $1").bind(input.project_id).fetch_optional(db).await?;
    if project.is_none() {
        return Ok(Err("Unknown project".into()));
    }
    let named = input.name.map(js::trim).filter(|name| !name.is_empty()).map(str::to_string);
    let name = js::truncate(&named.unwrap_or_else(|| default_integration_name(input.provider, trackers)), 120);
    if let Some(integration_id) = input.integration_id {
        let existing = sqlx::query("select config from project_integrations where id = $1 and project_id = $2")
            .bind(integration_id)
            .bind(input.project_id)
            .fetch_optional(db)
            .await?;
        let Some(existing) = existing else { return Ok(Err("Unknown integration for this project".into())) };
        let config = merge_integration_config(&stored_object(existing.try_get("config")?), input.config);
        let updated = sqlx::query_scalar::<_, String>(
            "update project_integrations
                set provider = $3, name = $4, enabled = $5, config = $6::jsonb, updated_at = now()
              where id = $1 and project_id = $2
              returning id",
        )
        .bind(integration_id)
        .bind(input.project_id)
        .bind(input.provider)
        .bind(&name)
        .bind(input.enabled)
        .bind(Value::Object(config))
        .fetch_optional(db)
        .await;
        return Ok(match updated {
            Ok(Some(id)) => Ok(id),
            Ok(None) => Err("Unknown integration for this project".into()),
            Err(err) => Err(write_error(err)?),
        });
    }
    let created = sqlx::query_scalar::<_, String>(
        "insert into project_integrations (id, project_id, provider, name, enabled, config)
         values ($1,$2,$3,$4,$5,$6::jsonb)
         returning id",
    )
    .bind(new_id("int"))
    .bind(input.project_id)
    .bind(input.provider)
    .bind(&name)
    .bind(input.enabled)
    .bind(Value::Object(input.config.clone()))
    .fetch_one(db)
    .await;
    Ok(match created {
        Ok(id) => Ok(id),
        Err(err) => Err(write_error(err)?),
    })
}

/// `deleteProjectIntegration`: false when the project has no such connection.
pub async fn delete(db: &PgPool, project_id: &str, integration_id: &str) -> sqlx::Result<bool> {
    let deleted = sqlx::query("delete from project_integrations where id = $1 and project_id = $2")
        .bind(integration_id)
        .bind(project_id)
        .execute(db)
        .await?;
    Ok(deleted.rows_affected() > 0)
}

/// A project's tracker connections, oldest first. Jev credentials and
/// requested configuration values share the table but are not connections.
pub async fn list_project_integration_views(
    db: &PgPool,
    project_id: &str,
    trackers: &[TrackerInEffect],
) -> sqlx::Result<Vec<ProjectIntegrationView>> {
    let rows = sqlx::query("select * from project_integrations where project_id = $1 order by created_at asc").bind(project_id).fetch_all(db).await?;
    let mut views = Vec::new();
    for row in &rows {
        let provider: String = row.try_get("provider")?;
        if !INTERNAL_PROVIDERS.contains(&provider.as_str()) {
            views.push(map_view(row, trackers)?);
        }
    }
    Ok(views)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn secrets_are_blanked_and_flagged_at_every_depth() {
        let config = json!({ "apiKey": "lin_x", "teamId": "T", "nested": { "token": "", "keep": [1] }, "list": [{ "token": "x" }] });
        assert_eq!(
            Value::Object(redact_config(config.as_object().unwrap())),
            json!({ "apiKey": "", "hasApiKey": true, "teamId": "T", "nested": { "token": "", "hasToken": false, "keep": [1] }, "list": [{ "token": "x" }] })
        );
    }

    #[test]
    fn a_blank_secret_keeps_the_stored_one_and_clearing_removes_them_all() {
        let existing = json!({ "apiKey": "lin_x", "token": "t", "teamId": "T" });
        let patch = json!({ "apiKey": "", "token": null, "teamId": "U", "new": 1 });
        let kept = merge_integration_config(existing.as_object().unwrap(), patch.as_object().unwrap());
        assert_eq!(Value::Object(kept), json!({ "apiKey": "lin_x", "token": "t", "teamId": "U", "new": 1 }));
        let clear = json!({ "clearApiKey": true, "apiKey": "lin_y" });
        let cleared = merge_integration_config(existing.as_object().unwrap(), clear.as_object().unwrap());
        assert_eq!(Value::Object(cleared), json!({ "teamId": "T" }));
    }

    #[test]
    fn a_connection_without_a_name_takes_its_trackers_label() {
        let trackers = vec![TrackerInEffect { provider: "linear".into(), label: "Linear".into() }];
        assert_eq!(default_integration_name("linear", &trackers), "Linear");
        assert_eq!(default_integration_name("jira", &trackers), "Jira");
    }
}
