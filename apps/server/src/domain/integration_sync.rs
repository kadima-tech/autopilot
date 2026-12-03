//! Tracker sync: one project's connections on request, and every enabled
//! connection on a timer. Port of `apps/api/src/domain/integration-sync.ts`
//! and the poll in `apps/api/src/server.ts`, with
//! `AUTOPILOT_PLUGIN_HOST=rust`.
//!
//! A pass is tracker code (`syncProject`, `syncAll`), called through the
//! plugin host, which hands it the database and reports whether it asked for
//! the board to be refreshed. The TypeScript copy stays for the `typescript`
//! host and its in-process callers.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::plugin_host::{PluginHost, TrackerCall};

pub struct ProjectSync {
    pub project_id: String,
    pub integrations: Vec<Value>,
    pub errors: Vec<String>,
    /// Whether a tracker asked for the board to be refreshed while it ran.
    pub notified: bool,
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().map(|item| item.as_str().map_or_else(|| item.to_string(), str::to_string)).collect()
}

/// `syncProjectIntegrations`: one connection, or every enabled connection on
/// the project, each through its stored provider's tracker. A connection
/// whose tracker is not in effect is reported, not skipped silently.
pub async fn sync_project(db: &PgPool, host: &PluginHost, project_id: &str, integration_id: Option<&str>) -> Result<ProjectSync> {
    let rows = match integration_id {
        Some(id) => {
            sqlx::query(
                "select id, provider from project_integrations
                  where id = $1 and project_id = $2 and provider not in ('jev','config')",
            )
            .bind(id)
            .bind(project_id)
            .fetch_all(db)
            .await?
        }
        None => {
            sqlx::query(
                "select id, provider from project_integrations
                  where project_id = $1 and enabled = true and provider not in ('jev','config')
                  order by created_at asc",
            )
            .bind(project_id)
            .fetch_all(db)
            .await?
        }
    };
    let mut providers: Vec<String> = Vec::new();
    for row in &rows {
        let provider: String = row.try_get("provider")?;
        if !providers.contains(&provider) {
            providers.push(provider);
        }
    }
    let trackers = crate::plugins::plugins_in_effect(db).await?.trackers;
    let mut result = ProjectSync { project_id: project_id.to_string(), integrations: Vec::new(), errors: Vec::new(), notified: false };
    for provider in providers {
        if !trackers.iter().any(|tracker| tracker.provider == provider) {
            result.errors.push(format!("Unsupported integration provider: {provider}"));
            continue;
        }
        let options = match integration_id {
            Some(id) => json!({ "integrationId": id }),
            None => json!({}),
        };
        let answer = host
            .tracker_call(&provider, "syncProject", vec![json!(project_id), options], TrackerCall { db: true, notify: true })
            .await
            .map_err(|err| anyhow::anyhow!(err.message))?;
        result.notified |= answer.get("notified") == Some(&Value::Bool(true));
        let synced = answer.get("result").cloned().unwrap_or(Value::Null);
        result.integrations.extend(synced.get("integrations").and_then(Value::as_array).cloned().unwrap_or_default());
        result.errors.extend(strings(synced.get("errors")));
    }
    Ok(result)
}

/// `syncAllIntegrations`: every tracker's enabled connections, each tracker
/// on its own so one's outage cannot stop another. The board is refreshed
/// once, after all have run, when any connection synced.
pub async fn sync_all(db: &PgPool, host: &PluginHost) -> Result<Vec<String>> {
    let trackers = crate::plugins::plugins_in_effect(db).await?.trackers;
    let mut integrations = 0.0;
    let mut errors = Vec::new();
    for tracker in &trackers {
        let synced = host
            .tracker_call(&tracker.provider, "syncAll", vec![json!({})], TrackerCall { db: true, notify: false })
            .await
            .map_err(|err| anyhow::anyhow!(err.message))?;
        integrations += synced.get("integrations").and_then(Value::as_f64).unwrap_or_default();
        errors.extend(strings(synced.get("errors")));
    }
    if integrations > 0.0 {
        let mut conn = db.acquire().await?;
        crate::stream::publish_hint(&mut conn, StreamHintKind::Board).await?;
    }
    Ok(errors)
}

/// `AUTOPILOT_TRACKER_SYNC_MS` (or the older `AUTOPILOT_LINEAR_SYNC_MS`),
/// 15 s by default; zero or anything that is not a number turns the poll off.
pub fn poll_interval(read: impl Fn(&str) -> Option<String>) -> Option<Duration> {
    let raw = read("AUTOPILOT_TRACKER_SYNC_MS").or_else(|| read("AUTOPILOT_LINEAR_SYNC_MS"));
    let ms = match raw {
        None => 15_000.0,
        Some(text) => autopilot_contracts::js::to_number(Some(&Value::String(text))),
    };
    (ms.is_finite() && ms > 0.0).then(|| Duration::from_secs_f64(ms / 1000.0))
}

/// Poll every enabled tracker connection until the host is dropped.
pub fn start_polling(db: PgPool, host: &Arc<PluginHost>, every: Duration) {
    let host = Arc::downgrade(host);
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            let Some(host) = host.upgrade() else { return };
            match sync_all(&db, &host).await {
                Ok(errors) if !errors.is_empty() => {
                    eprintln!("[server] tracker sync reported {} error(s): {}", errors.len(), errors[0]);
                }
                Ok(_) => {}
                Err(err) => eprintln!("[server] tracker sync failed: {err:#}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string())
    }

    #[test]
    fn the_poll_runs_every_fifteen_seconds_unless_configured_off() {
        assert_eq!(poll_interval(env(&[])), Some(Duration::from_secs(15)));
        assert_eq!(poll_interval(env(&[("AUTOPILOT_LINEAR_SYNC_MS", "500")])), Some(Duration::from_millis(500)));
        assert_eq!(poll_interval(env(&[("AUTOPILOT_TRACKER_SYNC_MS", "2000"), ("AUTOPILOT_LINEAR_SYNC_MS", "500")])), Some(Duration::from_secs(2)));
        assert_eq!(poll_interval(env(&[("AUTOPILOT_TRACKER_SYNC_MS", "0")])), None);
        assert_eq!(poll_interval(env(&[("AUTOPILOT_TRACKER_SYNC_MS", "soon")])), None);
    }
}
