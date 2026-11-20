//! Installed plugins. Port of `listPlugins` in `apps/api/src/domain/workspace.ts`.

use autopilot_contracts::workspace::{builtin_plugins, InstalledPlugin, PluginManifest};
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
