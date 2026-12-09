//! The built-in server plugins, and what the plugins in effect provide.
//!
//! Port of the parts of `apps/plugin-host/src/plugins` moved so far: the built-in
//! plugin list (`builtins.ts`) and the harness definitions a reload puts in
//! effect (`runtime.ts`). A built-in plugin's files are compiled in by
//! `build.rs` from the repository's `plugins/` folder.
//!
//! A built-in whose manifest says `"server": { "runtime": "native" }` runs
//! here only and the Node plugin host never loads it. So far that is the
//! harness plugins, whose server half is their `definition.json`.

use std::collections::HashSet;
use std::sync::OnceLock;

use anyhow::Result;
use autopilot_contracts::harnesses::{
    harness_definitions_problem, plugin_harness_definitions, set_harness_definitions, HarnessDefinition,
};
use autopilot_contracts::views::PluginsInEffect;
use autopilot_contracts::workspace::{active_plugins, PluginManifest};
use sqlx::PgPool;

use crate::domain::workspace::list_plugins;

pub mod ci_responder;
pub mod discovery;
pub mod discovery_assess;
pub mod canvas;
pub mod canvas_store;
pub mod github;
pub mod gitlab;
pub mod linear;
pub mod formal_verification;
pub mod node_kit;
pub mod review;
pub mod review_route;
pub mod tech_debt;
pub mod native;

pub struct BuiltinSource {
    pub dir: &'static str,
    pub manifest: &'static str,
    pub definitions: Option<&'static str>,
}

const SOURCES: &[BuiltinSource] = include!(concat!(env!("OUT_DIR"), "/builtin_plugins.rs"));

pub struct BuiltinServerPlugin {
    pub manifest: PluginManifest,
    /// The harnesses its `setup` defines.
    pub harnesses: Vec<HarnessDefinition>,
}

/// Every built-in server plugin. A file that does not parse stops the
/// server: it is our own code, and starting without a harness or an
/// integration would be a silent loss.
pub fn builtin_server_plugins() -> &'static [BuiltinServerPlugin] {
    static PLUGINS: OnceLock<Vec<BuiltinServerPlugin>> = OnceLock::new();
    PLUGINS.get_or_init(|| {
        SOURCES
            .iter()
            .map(|source| {
                let value: serde_json::Value = serde_json::from_str(source.manifest)
                    .unwrap_or_else(|err| panic!("plugins/{}/plugin.json is not JSON: {err}", source.dir));
                let manifest = autopilot_contracts::parse(&value)
                    .unwrap_or_else(|err| panic!("plugins/{}/plugin.json is not a manifest: {err}", source.dir));
                let harnesses = source.definitions.map_or_else(Vec::new, |json| {
                    plugin_harness_definitions(json)
                        .unwrap_or_else(|err| panic!("plugins/{}/definition.json is not valid: {err}", source.dir))
                });
                BuiltinServerPlugin { manifest, harnesses }
            })
            .collect()
    })
}

fn builtin_server_plugin(id: &str) -> Option<&'static BuiltinServerPlugin> {
    builtin_server_plugins().iter().find(|plugin| plugin.manifest.id == id)
}

/// The harnesses the plugins in effect define, in the order a reload meets
/// them. Two plugins must not define the same harness: the later one is left
/// out as a whole rather than half-registered.
///
/// Not yet ported: harnesses an installed (isolated) plugin defines from its
/// own process. Those are still put in effect by the TypeScript API only.
pub fn harnesses_in_effect(installed: &[autopilot_contracts::workspace::InstalledPlugin]) -> Vec<HarnessDefinition> {
    let mut harnesses: Vec<HarnessDefinition> = Vec::new();
    for plugin in active_plugins(installed) {
        if !plugin.builtin || plugin.manifest.server.is_none() {
            continue;
        }
        let Some(builtin) = builtin_server_plugin(&plugin.manifest.id) else { continue };
        let mut next = harnesses.clone();
        next.extend(builtin.harnesses.iter().cloned());
        match harness_definitions_problem(&next) {
            Some(clash) => eprintln!("[plugin {}] failed to start: {clash}", plugin.manifest.id),
            None => harnesses = next,
        }
    }
    harnesses
}

/// Put in effect the harnesses the enabled plugins define. Plugins are turned
/// on and off through commands the TypeScript API still handles, so readers
/// refresh before they use the registry.
pub async fn refresh_harness_registry(db: &PgPool) -> Result<()> {
    let installed = list_plugins(db).await?;
    set_harness_definitions(harnesses_in_effect(&installed));
    autopilot_contracts::workflow_events::set_node_containers(node_contributions(&installed));
    Ok(())
}

/// Node contributions of the plugins in effect, as `(plugin id, contribution)`.
fn node_contributions(installed: &[autopilot_contracts::workspace::InstalledPlugin]) -> Vec<(String, serde_json::Value)> {
    let mut contributions = Vec::new();
    for plugin in active_plugins(installed) {
        for contribution in &plugin.manifest.contributes {
            if contribution.kind != "node" {
                continue;
            }
            if let Ok(value) = serde_json::to_value(contribution) {
                contributions.push((plugin.manifest.id.clone(), value));
            }
        }
    }
    contributions
}

/// What the plugins in effect provide: their tool keys, trackers and forges.
///
/// The plugin host records what they provide in `plugin_runtime`
/// after every reload; this reads that record. Before the first reload there
/// is none, and no plugin provides anything.
pub async fn plugins_in_effect(db: &PgPool) -> sqlx::Result<PluginsInEffect> {
    let provides: Option<serde_json::Value> =
        sqlx::query_scalar("select provides from plugin_runtime where id = 'current'").fetch_optional(db).await?;
    Ok(provides.and_then(|provides| serde_json::from_value(provides).ok()).unwrap_or_default())
}

/// The keys of the tools the plugins in effect register.
pub async fn plugin_tools_in_effect(db: &PgPool) -> sqlx::Result<HashSet<String>> {
    Ok(plugins_in_effect(db).await?.tools.into_iter().collect())
}

/// Put the built-in harness plugins in effect, as the server does at start. Tests only.
#[cfg(test)]
pub fn register_builtin_harnesses() {
    autopilot_contracts::harnesses::set_harness_definitions(harnesses_in_effect(
        &builtin_server_plugins()
            .iter()
            .map(|plugin| autopilot_contracts::workspace::InstalledPlugin {
                manifest: plugin.manifest.clone(),
                enabled: true,
                builtin: true,
                server: None,
                provides: None,
            })
            .collect::<Vec<_>>(),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::workspace::InstalledPlugin;

    fn installed(enabled: impl Fn(&str) -> bool) -> Vec<InstalledPlugin> {
        builtin_server_plugins()
            .iter()
            .map(|plugin| InstalledPlugin {
                manifest: plugin.manifest.clone(),
                enabled: enabled(&plugin.manifest.id),
                builtin: true,
                server: None,
                provides: None,
            })
            .collect()
    }

    #[test]
    fn every_folder_in_plugins_is_embedded() {
        assert_eq!(builtin_server_plugins().len(), SOURCES.len());
        let dirs: Vec<&str> = SOURCES.iter().map(|source| source.dir).collect();
        for expected in ["github", "gitlab", "harness-claude", "harness-detect", "linear"] {
            assert!(dirs.contains(&expected), "{expected} missing from {dirs:?}");
        }
        let mut sorted = dirs.clone();
        sorted.sort_unstable();
        assert_eq!(dirs, sorted, "folder order, as the TypeScript runtime reads them");
    }

    #[test]
    fn a_disabled_harness_plugin_takes_its_harness_out_of_effect() {
        let all = harnesses_in_effect(&installed(|_| true));
        assert!(all.iter().any(|h| h.id() == "claude"));
        assert!(all.iter().any(|h| h.id() == "gemini"), "detection-only harnesses come from harness-detect");
        let without = harnesses_in_effect(&installed(|id| id != "autopilot.harness-claude"));
        assert!(!without.iter().any(|h| h.id() == "claude"));
        assert_eq!(without.len() + 1, all.len());
    }
}

