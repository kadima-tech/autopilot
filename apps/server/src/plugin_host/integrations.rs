//! `project.integration.save`, `delete` and `sync` with
//! `AUTOPILOT_PLUGIN_HOST=rust`: the cases of `CommandService.execute`, with
//! the tracker's own checks and passes called through the plugin host.

use anyhow::Result;
use autopilot_contracts::commands::{ProjectIntegrationRef, ProjectIntegrationSave, ProjectIntegrationSync};
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::PgPool;

use super::{PluginHost, TrackerCall};
use crate::domain::commands::{done, refused};
use crate::domain::project_integrations::{self, SaveIntegration};
use crate::domain::{integration_sync, views};

async fn hints(db: &PgPool, kinds: &[StreamHintKind]) -> Result<()> {
    let mut conn = db.acquire().await?;
    for kind in kinds {
        crate::stream::publish_hint(&mut conn, *kind).await?;
    }
    Ok(())
}

/// Checked by the tracker (`parseConfig`) before it is stored, so a malformed
/// setting is a save error rather than a failed sync later.
pub async fn save(host: &PluginHost, input: &ProjectIntegrationSave) -> Result<Value> {
    let db = &host.db;
    let trackers = crate::plugins::plugins_in_effect(db).await?.trackers;
    let provider = input.provider.as_str();
    if !trackers.iter().any(|tracker| tracker.provider == provider) {
        return Ok(refused(format!("Unsupported integration provider: {provider}")));
    }
    if let Err(error) = host.tracker_call(provider, "parseConfig", vec![Value::Object(input.config.clone())], TrackerCall::default()).await {
        return Ok(refused(error.message));
    }
    let write = SaveIntegration {
        project_id: &input.project_id,
        integration_id: input.integration_id.as_deref().filter(|id| !id.is_empty()),
        provider,
        name: input.name.as_deref(),
        enabled: input.enabled,
        config: &input.config,
    };
    let id = match project_integrations::save(db, &write, &trackers).await? {
        Ok(id) => id,
        Err(error) => return Ok(refused(error)),
    };
    if let Err(error) = host.publish_integrations(json!({ "id": id })).await {
        return Ok(refused(error.message));
    }
    let integration = project_integrations::load_project_integration_view(db, &id, &trackers).await?;
    let project = views::load_project_view(db, &input.project_id).await?;
    hints(db, &[StreamHintKind::Projects, StreamHintKind::Board]).await?;
    Ok(done(json!({ "integration": integration, "project": project })))
}

pub async fn delete(db: &PgPool, input: &ProjectIntegrationRef) -> Result<Value> {
    if !project_integrations::delete(db, &input.project_id, &input.integration_id).await? {
        return Ok(refused("Unknown integration for this project"));
    }
    let project = views::load_project_view(db, &input.project_id).await?;
    hints(db, &[StreamHintKind::Projects, StreamHintKind::Board]).await?;
    Ok(done(json!({ "project": project })))
}

pub async fn sync(host: &PluginHost, input: &ProjectIntegrationSync) -> Result<Value> {
    let db = &host.db;
    let synced = integration_sync::sync_project(db, host, &input.project_id, input.integration_id.as_deref()).await?;
    if synced.notified {
        hints(db, &[StreamHintKind::Board]).await?;
    }
    if synced.integrations.is_empty() && synced.errors.is_empty() {
        return Ok(refused("No enabled integration is configured for this project."));
    }
    let project = views::load_project_view(db, &input.project_id).await?;
    hints(db, &[StreamHintKind::Projects, StreamHintKind::Board]).await?;
    Ok(done(json!({
        "projectId": synced.project_id,
        "integrations": synced.integrations,
        "errors": synced.errors,
        "project": project,
    })))
}
