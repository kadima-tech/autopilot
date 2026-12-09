//! A tracker an installed plugin provides (`pluginTrackerDriver`).
//!
//! The plugin only lists tickets; everything that touches the board happens
//! here, in the control plane, with the plugin's answer treated as data. Such
//! a tracker imports: it does not claim tickets or push board changes back.

use autopilot_contracts::domain::ProjectTaskStatus;
use autopilot_contracts::js;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use super::process::CallError;
use crate::domain::ids::new_id;
use crate::plugins::native::{no_such_method, TrackerAnswer};

/// At most this many tickets are read from one answer.
const MAX_TICKETS: usize = 500;

/// One ticket a plugin listed, checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Ticket {
    pub id: String,
    pub identifier: String,
    pub title: String,
    pub description: String,
    pub status: String,
    pub url: Option<String>,
}

/// `String(value ?? "")`.
fn text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(value) => js::to_string(Some(value)).unwrap_or_default(),
    }
}

/// What a plugin returned, checked: a plugin's output is data from outside the control plane.
pub fn tickets(value: &Value) -> Result<Vec<Ticket>, String> {
    let Value::Array(entries) = value else { return Err("The tracker did not return a list of tickets".into()) };
    Ok(entries
        .iter()
        .take(MAX_TICKETS)
        .filter_map(|entry| {
            let empty = Map::new();
            let raw = entry.as_object().unwrap_or(&empty);
            let id = js::slice(js::trim(&text(raw.get("id"))), 0, 200);
            let title = js::slice(js::trim(&text(raw.get("title"))), 0, 500);
            if id.is_empty() || title.is_empty() {
                return None;
            }
            let identifier = match raw.get("identifier") {
                None | Some(Value::Null) => id.clone(),
                given => js::slice(js::trim(&text(given)), 0, 200),
            };
            let status = raw
                .get("status")
                .and_then(|status| serde_json::from_value::<ProjectTaskStatus>(status.clone()).ok())
                .and_then(|status| serde_json::to_value(status).ok())
                .and_then(|status| status.as_str().map(str::to_string))
                .unwrap_or_else(|| "backlog".into());
            let url = raw
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
                .map(|url| js::slice(url, 0, 2000));
            Some(Ticket { id, identifier, title, description: js::slice(&text(raw.get("description")), 0, 20_000), status, url })
        })
        .collect())
}

/// Bring a tracker's tickets onto a project's board (`importTickets`): a card
/// per ticket, matched by the tracker's own id. A ticket seen before has its
/// title, description and link refreshed; a card is never deleted here, so a
/// ticket the tracker stops listing keeps its card and its history.
///
/// The tracker's status is recorded as the card's external state, and the
/// card's column follows it only when it changes there. A card the user moved
/// on the board stays where it was put until the tracker itself moves on,
/// instead of being snapped back on every sync pass.
pub async fn import_tickets(db: &PgPool, project_id: &str, provider: &str, list: &[Ticket]) -> anyhow::Result<(u32, u32)> {
    let (mut imported, mut updated) = (0, 0);
    for ticket in list {
        let existing = sqlx::query(
            "select id, title, objective, status, external_url, external_identifier, external_state_id
               from project_tasks
              where project_id = $1 and external_source = $2 and external_id = $3",
        )
        .bind(project_id)
        .bind(provider)
        .bind(&ticket.id)
        .fetch_optional(db)
        .await?;
        let Some(existing) = existing else {
            let next: i32 = sqlx::query_scalar("select coalesce(max(sort_order), -1) + 1 from project_tasks where status = $1").bind(&ticket.status).fetch_one(db).await?;
            sqlx::query(
                "insert into project_tasks
                   (id, project_id, title, objective, status, sort_order,
                    external_source, external_id, external_identifier, external_url, external_state_id, last_synced_at)
                 values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$5,now())",
            )
            .bind(new_id("ptask"))
            .bind(project_id)
            .bind(&ticket.title)
            .bind(&ticket.description)
            .bind(&ticket.status)
            .bind(next)
            .bind(provider)
            .bind(&ticket.id)
            .bind(&ticket.identifier)
            .bind(&ticket.url)
            .execute(db)
            .await?;
            imported += 1;
            continue;
        };
        let id: String = existing.try_get("id")?;
        let title: Option<String> = existing.try_get("title")?;
        let objective: Option<String> = existing.try_get("objective")?;
        let status: String = existing.try_get("status")?;
        let url: Option<String> = existing.try_get("external_url")?;
        let identifier: Option<String> = existing.try_get("external_identifier")?;
        let state: Option<String> = existing.try_get("external_state_id")?;
        // A card imported before the tracker's state was recorded adopts the
        // current one without moving: its column may be the user's choice.
        let remote_moved = state.as_deref().is_some_and(|state| state != ticket.status);
        let next = if remote_moved { ticket.status.clone() } else { status.clone() };
        let changed = title.as_deref() != Some(&ticket.title)
            || objective.as_deref() != Some(&ticket.description)
            || status != next
            || state.as_deref() != Some(&ticket.status)
            || url != ticket.url
            || identifier.as_deref() != Some(&ticket.identifier);
        if !changed {
            continue;
        }
        sqlx::query(
            "update project_tasks
                set title = $2, objective = $3, status = $4, external_url = $5, external_identifier = $6,
                    external_state_id = $7, last_synced_at = now(), updated_at = now()
              where id = $1 and status = $8",
        )
        .bind(&id)
        .bind(&ticket.title)
        .bind(&ticket.description)
        .bind(&next)
        .bind(&ticket.url)
        .bind(&ticket.identifier)
        .bind(&ticket.status)
        .bind(&status)
        .execute(db)
        .await?;
        updated += 1;
    }
    Ok((imported, updated))
}

/// An installed tracker as the plugin host calls it: its registry key and label,
/// and how to ask its plugin for one connection's tickets.
pub struct InstalledTracker<'a> {
    pub provider: &'a str,
    pub label: &'a str,
}

impl InstalledTracker<'_> {
    pub fn ticket_noun(&self) -> String {
        format!("The {} ticket", self.label)
    }

    /// `method` with the arguments the TypeScript driver took, less the
    /// database. `list` asks the plugin for one connection's tickets.
    pub async fn call<L, F>(&self, db: &PgPool, method: &str, args: &[Value], list: L) -> Result<TrackerAnswer, CallError>
    where
        L: Fn(String, Value) -> F,
        F: std::future::Future<Output = Result<Value, String>>,
    {
        let failed = |err: anyhow::Error| CallError::new(format!("{err:#}"));
        match method {
            "parseConfig" => Ok(TrackerAnswer::quiet(config_object(args.first()))),
            "autoStart" => Ok(TrackerAnswer::quiet(Value::Bool(true))),
            "claim" => Ok(TrackerAnswer::quiet(json!({ "ok": true, "claimed": false, "required": false, "error": null }))),
            "syncProject" => {
                let project_id = js::to_string(args.first()).unwrap_or_default();
                let integration_id = args.get(1).and_then(|options| options.get("integrationId")).and_then(Value::as_str).filter(|id| !id.is_empty());
                let rows = match integration_id {
                    Some(id) => sqlx::query("select * from project_integrations where id = $1 and project_id = $2 and provider = $3").bind(id).bind(&project_id).bind(self.provider).fetch_all(db).await,
                    None => {
                        sqlx::query("select * from project_integrations where project_id = $1 and provider = $2 and enabled = true order by created_at asc")
                            .bind(&project_id)
                            .bind(self.provider)
                            .fetch_all(db)
                            .await
                    }
                }
                .map_err(|err| failed(err.into()))?;
                let mut notified = false;
                let mut integrations = Vec::new();
                for row in &rows {
                    let (summary, changed) = self.sync_one(db, row, &list).await.map_err(failed)?;
                    notified |= changed;
                    integrations.push(summary);
                }
                let errors: Vec<Value> = integrations.iter().flat_map(|summary| summary["errors"].as_array().cloned().unwrap_or_default()).collect();
                Ok(TrackerAnswer { result: json!({ "integrations": integrations, "errors": errors }), notified })
            }
            "syncAll" => {
                let rows = sqlx::query("select * from project_integrations where provider = $1 and enabled = true order by created_at asc")
                    .bind(self.provider)
                    .fetch_all(db)
                    .await
                    .map_err(|err| failed(err.into()))?;
                let mut errors = Vec::new();
                for row in &rows {
                    let (summary, _) = self.sync_one(db, row, &list).await.map_err(failed)?;
                    errors.extend(summary["errors"].as_array().cloned().unwrap_or_default());
                }
                Ok(TrackerAnswer::quiet(json!({ "integrations": rows.len(), "errors": errors })))
            }
            other => Err(no_such_method(other)),
        }
    }

    /// One connection's pass; whether it changed the board.
    async fn sync_one<L, F>(&self, db: &PgPool, row: &sqlx::postgres::PgRow, list: &L) -> anyhow::Result<(Value, bool)>
    where
        L: Fn(String, Value) -> F,
        F: std::future::Future<Output = Result<Value, String>>,
    {
        let project_id: String = row.try_get("project_id")?;
        let integration_id: String = row.try_get("id")?;
        let config = config_object(row.try_get::<Option<Value>, _>("config")?.as_ref());
        let mut summary = json!({ "integrationId": integration_id, "projectId": project_id, "provider": self.provider, "imported": 0, "updated": 0, "errors": [] });
        let answer = match list(project_id.clone(), config).await.and_then(|listed| tickets(&listed)) {
            Ok(list) => import_tickets(db, &project_id, self.provider, &list).await.map_err(|err| format!("{err:#}")),
            Err(message) => Err(message),
        };
        match answer {
            Ok((imported, updated)) => {
                summary["imported"] = json!(imported);
                summary["updated"] = json!(updated);
                set_status(db, &integration_id, json!({ "state": "ok", "stats": { "imported": imported, "updated": updated } }), true).await?;
                Ok((summary, imported + updated > 0))
            }
            Err(message) => {
                summary["errors"] = json!([message]);
                set_status(db, &integration_id, json!({ "state": "error", "message": message }), false).await?;
                Ok((summary, false))
            }
        }
    }
}

/// `markIntegrationStatus` for an installed tracker's connection: the status
/// merged over what it had, then its view published again.
async fn set_status(db: &PgPool, integration_id: &str, status: Value, synced: bool) -> anyhow::Result<()> {
    let synced = if synced { ", last_synced_at = now()" } else { "" };
    sqlx::query(&format!("update project_integrations set status = coalesce(status, '{{}}'::jsonb) || $2::jsonb{synced}, updated_at = now() where id = $1"))
        .bind(integration_id)
        .bind(status)
        .execute(db)
        .await?;
    Ok(())
}

/// `parseConfig`: a stored config object, or an empty one.
pub fn config_object(value: Option<&Value>) -> Value {
    match value {
        Some(Value::Object(config)) => Value::Object(config.clone()),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(config)) => Value::Object(config),
            _ => json!({}),
        },
        _ => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugins_tickets_are_checked_trimmed_and_bounded() {
        let listed = tickets(&json!([
            { "id": " t1 ", "title": " Fix login ", "description": "d", "status": "in_progress", "url": "https://tracker.example/t1" },
            { "id": "t2", "title": "No status or link", "status": "sideways", "url": "javascript:alert(1)" },
            { "id": "", "title": "no id" },
            { "id": "t3" },
            null,
            { "id": 7, "title": 8, "identifier": "ACME-7" },
        ]))
        .unwrap();
        assert_eq!(
            listed,
            vec![
                Ticket { id: "t1".into(), identifier: "t1".into(), title: "Fix login".into(), description: "d".into(), status: "in_progress".into(), url: Some("https://tracker.example/t1".into()) },
                Ticket { id: "t2".into(), identifier: "t2".into(), title: "No status or link".into(), description: String::new(), status: "backlog".into(), url: None },
                Ticket { id: "7".into(), identifier: "ACME-7".into(), title: "8".into(), description: String::new(), status: "backlog".into(), url: None },
            ]
        );
        let many: Vec<Value> = (0..600).map(|n| json!({ "id": n.to_string(), "title": "t" })).collect();
        assert_eq!(tickets(&Value::Array(many)).unwrap().len(), MAX_TICKETS);
        assert_eq!(tickets(&json!({ "tickets": [] })).unwrap_err(), "The tracker did not return a list of tickets");
    }

    #[test]
    fn a_stored_config_reads_as_an_object() {
        assert_eq!(config_object(Some(&json!({ "a": 1 }))), json!({ "a": 1 }));
        assert_eq!(config_object(Some(&json!("{\"a\":1}"))), json!({ "a": 1 }));
        assert_eq!(config_object(Some(&json!([1]))), json!({}));
        assert_eq!(config_object(None), json!({}));
    }
}
