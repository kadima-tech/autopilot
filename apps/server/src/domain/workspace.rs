//! Installed plugins and the workspace layout. Port of `listPlugins`,
//! `loadWorkspace`, `saveLayout` and `resetLayout` in
//! `apps/api/src/domain/workspace.ts`. Installing and enabling plugins is
//! still the TypeScript API's: it starts and stops their code, and publishes
//! how each one's server half is doing (`plugins_in_effect`).

use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::workspace::{builtin_plugins, default_layout, resolve_layout, with_new_defaults, InstalledPlugin, Layout, PluginManifest, WorkspaceConfig};
use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::plugins::builtin_server_plugins;

/// Every plugin that ships with this build: the client plugins the contracts
/// declare and the server plugins in the repository's `plugins/`.
fn builtin_manifests() -> impl Iterator<Item = &'static PluginManifest> {
    builtin_plugins().iter().chain(builtin_server_plugins().iter().map(|plugin| &plugin.manifest))
}

/// Built-in plugins come from the build itself, so an upgrade changes them
/// without touching the database; their row holds only whether they are on.
pub async fn list_plugins(db: &PgPool) -> sqlx::Result<Vec<InstalledPlugin>> {
    let rows = sqlx::query("select id, manifest, enabled from plugins order by installed_at, id").fetch_all(db).await?;
    let stored: Vec<(String, Value, bool)> = rows
        .iter()
        .map(|row| (row.get::<String, _>("id"), row.get::<Value, _>("manifest"), row.get::<bool, _>("enabled")))
        .collect();
    let enabled = |id: &str| stored.iter().find(|(row_id, ..)| row_id == id).is_none_or(|(.., on)| *on);

    let mut plugins: Vec<InstalledPlugin> = builtin_manifests()
        .map(|manifest| InstalledPlugin {
            manifest: manifest.clone(),
            enabled: enabled(&manifest.id),
            builtin: true,
            server: None,
            provides: None,
        })
        .collect();
    for (id, manifest, on) in &stored {
        if builtin_manifests().any(|builtin| &builtin.id == id) {
            continue;
        }
        if let Some(manifest) = autopilot_contracts::parse_opt::<PluginManifest>(manifest) {
            plugins.push(InstalledPlugin { manifest, enabled: *on, builtin: false, server: None, provides: None });
        }
    }
    Ok(plugins)
}

const LAYOUT_ID: &str = "default";

/// The plugins, the stored layout (or the default), the layout a client
/// renders, and the revision every change bumps.
pub async fn load_workspace(db: &PgPool) -> sqlx::Result<WorkspaceConfig> {
    let plugins = list_plugins(db).await?;
    let row: Option<(Option<Value>, i32)> = sqlx::query_as("select layout, revision from workspace_layouts where id = $1")
        .bind(LAYOUT_ID)
        .fetch_optional(db)
        .await?;
    let stored = row.as_ref().and_then(|(layout, _)| layout.as_ref()).map(crate::db::stored_json);
    let layout = stored
        .and_then(|value| autopilot_contracts::parse_opt::<Layout>(&value))
        .map_or_else(|| default_layout().clone(), |saved| with_new_defaults(&saved));
    let resolved = resolve_layout(&layout, &plugins);
    Ok(WorkspaceConfig { plugins, layout, resolved, revision: row.map_or(0, |(_, revision)| i64::from(revision)) })
}

/// The workspace a client loads (`GET /api/workspace`): each plugin with how
/// its server half is doing and what it provides, as the last reload published.
pub async fn served_workspace(db: &PgPool) -> sqlx::Result<WorkspaceConfig> {
    let mut workspace = load_workspace(db).await?;
    let mut published = crate::plugins::plugins_in_effect(db).await?.plugins;
    for plugin in &mut workspace.plugins {
        if let Some(state) = published.shift_remove(&plugin.manifest.id) {
            plugin.server = state.server;
            plugin.provides = state.provides;
        }
    }
    Ok(workspace)
}

/// Bump the one revision clients compare against, storing `layout` when it
/// is given (`Some(None)` stores "follow the default"), and tell open clients.
async fn bump(db: &PgPool, layout: Option<Option<&Layout>>) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    let stored = match layout {
        Some(Some(layout)) => Some(serde_json::to_value(layout)?),
        _ => None,
    };
    sqlx::query(
        "insert into workspace_layouts (id, layout, revision, updated_at)
         values ($1, $2::jsonb, 1, now())
         on conflict (id) do update
           set layout = case when $3 then $2::jsonb else workspace_layouts.layout end,
               revision = workspace_layouts.revision + 1,
               updated_at = now()",
    )
    .bind(LAYOUT_ID)
    .bind(stored)
    .bind(layout.is_some())
    .execute(&mut *tx)
    .await?;
    crate::stream::publish_hint(&mut tx, StreamHintKind::Workspace).await?;
    tx.commit().await?;
    Ok(())
}

/// Save a layout. `revision` is the one the edit was made against; a stale
/// one is refused, so two windows cannot overwrite each other unseen.
pub async fn save_layout(db: &PgPool, layout: &Layout, revision: Option<i64>) -> anyhow::Result<Result<WorkspaceConfig, String>> {
    let current = load_workspace(db).await?;
    if revision.is_some_and(|revision| revision != current.revision) {
        return Ok(Err("The layout changed elsewhere. Reload it and try again.".into()));
    }
    bump(db, Some(Some(layout))).await?;
    Ok(Ok(load_workspace(db).await?))
}

/// Return to the default layout, so a later default is followed again.
pub async fn reset_layout(db: &PgPool) -> anyhow::Result<WorkspaceConfig> {
    bump(db, Some(None)).await?;
    Ok(load_workspace(db).await?)
}
