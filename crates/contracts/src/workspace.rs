//! The workspace configuration (`workspace.ts`): which plugins are installed
//! and how their contributions are laid out.
//!
//! `packages/contracts/src/workspace.defaults.json` is the default setup; the
//! TypeScript, the native client and this module all read that one file.

use std::collections::HashSet;
use std::sync::OnceLock;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::schema::{Contract, Field, Issue, Schema};
use crate::{contract, view};

const DEFAULTS_JSON: &str = include_str!("../../../packages/contracts/src/workspace.defaults.json");

const ID_PATTERN: &str = "^[a-z0-9]+(?:[.-][a-z0-9]+)*$";

fn plugin_id() -> Schema {
    Schema::string()
        .trim()
        .regex(
            ID_PATTERN,
            "",
            Some("A plugin id is lowercase words joined by dots or dashes"),
        )
        .max(80usize)
}

fn local_id() -> Schema {
    Schema::string()
        .trim()
        .regex(
            ID_PATTERN,
            "",
            Some("An id is lowercase words joined by dots or dashes"),
        )
        .max(80usize)
}

/// `<plugin id>/<contribution id>`.
fn contribution_ref_schema() -> Schema {
    Schema::string()
        .trim()
        .regex(
            r"^[a-z0-9.-]+\/[a-z0-9.-]+$",
            "",
            Some("A contribution is named <plugin>/<id>"),
        )
        .max(161usize)
}

fn kind_schema() -> Schema {
    Schema::string()
        .trim()
        .regex(
            ID_PATTERN,
            "",
            Some("A kind is lowercase words joined by dots or dashes"),
        )
        .max(40usize)
}

/// The manifest format this build writes and fully understands.
pub const MANIFEST_VERSION: i64 = 1;

/// The contribution kinds this build knows what to do with; others are kept
/// and served untouched.
pub const CONTRIBUTION_KINDS: &[&str] = &[
    "view", "tab", "panel", "widgets", "command", "status", "settings",
];

/// One thing a plugin adds: a view, a tab in a slot, a command, …
#[contract]
pub struct PluginContribution {
    #[contract(schema = local_id())]
    pub id: String,
    #[contract(schema = kind_schema())]
    pub kind: String,
    #[contract(trim, min = 1, max = 80)]
    pub title: String,
    /// The slot a tab, panel or widget set fills, as `<plugin>/<slot>`.
    #[contract(schema = contribution_ref_schema())]
    pub slot: Option<String>,
    /// The intents a view can receive, such as `workstream.open`.
    #[contract(
        max = 64,
        items(
            trim,
            regex(
                "^[a-z0-9]+(?:[.-][a-z0-9]+)*$",
                "",
                "An id is lowercase words joined by dots or dashes"
            ),
            max = 80
        ),
        default
    )]
    pub handles: Vec<String>,
    /// A command's type column in the palette, such as "View".
    #[contract(trim, min = 1, max = 40)]
    pub group: Option<String>,
    /// Fields this build does not know, kept as written.
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// Where a plugin's code comes from: `builtin`, a `git` repository at a
/// revision, a `path` on the control plane's disk, or a later kind kept as written.
#[view]
pub struct PluginSource {
    pub kind: String,
    #[contract(optional)]
    pub url: Option<String>,
    #[contract(optional)]
    pub rev: Option<String>,
    #[contract(optional)]
    pub path: Option<String>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl Contract for PluginSource {
    fn schema() -> &'static Schema {
        static SCHEMA: OnceLock<Schema> = OnceLock::new();
        SCHEMA.get_or_init(|| {
            let kind =
                |name: &str| Field::new("kind", Schema::literal(Value::String(name.to_string())));
            Schema::union(vec![
                Schema::loose_object(vec![kind("builtin")]),
                Schema::loose_object(vec![
                    kind("git"),
                    Field::new("url", Schema::string().trim().min(1usize).max(2000usize)),
                    Field::new("rev", Schema::string().trim().min(1usize).max(200usize)),
                ]),
                Schema::loose_object(vec![
                    kind("path"),
                    Field::new("path", Schema::string().trim().min(1usize).max(2000usize)),
                ]),
                Schema::loose_object(vec![Field::new("kind", kind_schema())]),
            ])
        })
    }
}

/// The native client's half of a plugin: a Rust crate built into the app.
#[contract]
pub struct PluginClient {
    /// The crate inside the source that implements `autopilot_plugin::Plugin`.
    #[contract(trim, min = 1, max = 120, rename = "crate")]
    pub crate_name: String,
    /// Path of that crate within the source; the root when omitted.
    #[contract(trim, max = 400)]
    pub path: Option<String>,
    /// The plugin SDK version it was written against.
    #[contract(min = 1)]
    pub sdk: i64,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// The control plane's half of a plugin.
#[contract]
pub struct PluginServer {
    #[contract(trim, min = 1, max = 400)]
    pub entry: String,
    #[contract(min = 1)]
    pub api: i64,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// The worker's half of a plugin, such as a harness's adapter.
#[contract]
pub struct PluginWorker {
    #[contract(trim, min = 1, max = 400)]
    pub entry: String,
    #[contract(min = 1)]
    pub api: i64,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// What a plugin with a worker half must ask for: it runs programs on worker computers.
pub const PERMISSION_WORKER_EXECUTE: &str = "worker:execute";
/// What an installed plugin must ask for to add to an agent's instructions.
pub const PERMISSION_AGENTS_EXTEND: &str = "agents:extend";
/// Permissions the person installing a plugin must approve by name.
pub const APPROVED_PERMISSIONS: &[&str] = &[PERMISSION_WORKER_EXECUTE];
/// The worker plugin API this build runs.
pub const WORKER_PLUGIN_API_VERSION: i64 = 1;
/// The server plugin API this build runs.
pub const SERVER_PLUGIN_API_VERSION: i64 = 1;
/// The file at the root of a plugin's source that holds its manifest.
pub const PLUGIN_MANIFEST_FILE: &str = "autopilot-plugin.json";
/// The slot a tracker's connection panel fills, in a project's Integrations tab.
pub const INTEGRATIONS_SLOT: &str = "autopilot.projects/integrations";

/// The permissions a manifest asks for that still need approving.
pub fn unapproved_permissions(manifest: &PluginManifest, approved: &[String]) -> Vec<String> {
    manifest
        .permissions
        .iter()
        .filter(|permission| {
            APPROVED_PERMISSIONS.contains(&permission.as_str()) && !approved.contains(permission)
        })
        .cloned()
        .collect()
}

#[view]
pub struct WorkerPluginFile {
    pub path: String,
    /// Base64.
    pub content: String,
}

/// An installed plugin's worker half as the control plane hands it to an approved worker.
#[view]
pub struct WorkerPluginPackage {
    pub id: String,
    pub version: String,
    /// The module to load, relative to the package's root.
    pub entry: String,
    pub files: Vec<WorkerPluginFile>,
}

fn contributions_unique(value: &Value) -> Vec<Issue> {
    let mut seen = HashSet::new();
    let mut issues = Vec::new();
    for contribution in value
        .get("contributes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let id = contribution
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !seen.insert(id.to_string()) {
            issues.push(Issue::custom(
                Vec::new(),
                format!("Contribution \"{id}\" is declared twice"),
            ));
        }
    }
    issues
}

#[contract(refine = contributions_unique)]
pub struct PluginManifest {
    /// The manifest format; absent means 1.
    #[contract(min = 1, default = 1)]
    pub manifest_version: i64,
    #[contract(schema = plugin_id())]
    pub id: String,
    #[contract(trim, min = 1, max = 80)]
    pub name: String,
    #[contract(trim, min = 1, max = 40)]
    pub version: String,
    #[contract(trim, max = 400, default)]
    pub description: String,
    pub source: PluginSource,
    /// What the plugin asks to be allowed to do, as `<area>:<action>` names.
    #[contract(max = 64, items(trim, min = 1, max = 80), default)]
    pub permissions: Vec<String>,
    /// Other plugins this one needs enabled.
    #[contract(
        max = 64,
        items(
            trim,
            regex(
                "^[a-z0-9]+(?:[.-][a-z0-9]+)*$",
                "",
                "A plugin id is lowercase words joined by dots or dashes"
            ),
            max = 80
        ),
        default
    )]
    pub requires: Vec<String>,
    pub client: Option<PluginClient>,
    pub server: Option<PluginServer>,
    pub worker: Option<PluginWorker>,
    #[contract(max = 200, default)]
    pub contributes: Vec<PluginContribution>,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// Why a manifest cannot be installed on this build, or `None` when it can.
pub fn manifest_problem(manifest: &PluginManifest) -> Option<String> {
    let name = &manifest.name;
    if manifest.manifest_version > MANIFEST_VERSION {
        return Some(format!(
            "\"{name}\" uses manifest version {}; this Autopilot understands up to {MANIFEST_VERSION}. Update Autopilot to install it.",
            manifest.manifest_version
        ));
    }
    if let Some(server) = manifest
        .server
        .as_ref()
        .filter(|server| server.api > SERVER_PLUGIN_API_VERSION)
    {
        return Some(format!(
            "\"{name}\" needs server plugin API {}; this Autopilot provides {SERVER_PLUGIN_API_VERSION}. Update Autopilot to install it.",
            server.api
        ));
    }
    if let Some(worker) = manifest
        .worker
        .as_ref()
        .filter(|worker| worker.api > WORKER_PLUGIN_API_VERSION)
    {
        return Some(format!(
            "\"{name}\" needs worker plugin API {}; this Autopilot provides {WORKER_PLUGIN_API_VERSION}. Update Autopilot to install it.",
            worker.api
        ));
    }
    if manifest.worker.is_some()
        && !manifest
            .permissions
            .iter()
            .any(|permission| permission == PERMISSION_WORKER_EXECUTE)
    {
        return Some(format!(
            "\"{name}\" has code that runs on worker computers, so its manifest must ask for the \"{PERMISSION_WORKER_EXECUTE}\" permission."
        ));
    }
    None
}

#[contract]
pub enum PluginServerState {
    Running,
    Failed,
    Off,
}

#[view]
pub struct PluginServerStatus {
    pub state: PluginServerState,
    #[contract(optional)]
    pub error: Option<String>,
}

#[view]
pub struct PluginTracker {
    /// The provider id a connection is saved under.
    pub id: String,
    pub label: String,
}

/// What a plugin's server half registered that a client lists by name.
#[view]
pub struct PluginProvides {
    #[contract(optional)]
    pub trackers: Option<Vec<PluginTracker>>,
}

#[view]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    pub enabled: bool,
    /// Shipped with the app: it can be disabled but not uninstalled.
    pub builtin: bool,
    #[contract(optional)]
    pub server: Option<PluginServerStatus>,
    #[contract(optional)]
    pub provides: Option<PluginProvides>,
}

#[contract]
pub enum ViewPlacement {
    Main,
    Preferences,
}

pub const VIEW_PLACEMENTS: &[&str] = ViewPlacement::WIRE;

#[contract]
pub struct LayoutView {
    /// The view's route id (`autopilot://<id>`), stable across contribution swaps.
    #[contract(schema = local_id())]
    pub id: String,
    #[contract(schema = contribution_ref_schema())]
    pub contribution: String,
    /// Overrides the contribution's title in navigation.
    #[contract(trim, min = 1, max = 80)]
    pub title: Option<String>,
    #[contract(default = ViewPlacement::Main)]
    pub placement: ViewPlacement,
    #[contract(trim, min = 1, max = 40)]
    pub shortcut: Option<String>,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

fn layout_rules(value: &Value) -> Vec<Issue> {
    let views = value
        .get("views")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut issues = Vec::new();
    let mut ids = HashSet::new();
    for view in &views {
        let id = view.get("id").and_then(Value::as_str).unwrap_or_default();
        if !ids.insert(id.to_string()) {
            issues.push(Issue::custom(
                Vec::new(),
                format!("View \"{id}\" is listed twice"),
            ));
        }
    }
    if !views
        .iter()
        .any(|view| view.get("placement").and_then(Value::as_str) == Some("main"))
    {
        issues.push(Issue::custom(
            Vec::new(),
            "A layout needs at least one view in the main window",
        ));
    }
    issues
}

#[contract(refine = layout_rules)]
pub struct Layout {
    #[contract(literal = 1)]
    pub version: i64,
    #[contract(min = 1, max = 64)]
    pub views: Vec<LayoutView>,
    #[contract(schema = local_id())]
    pub default_view: String,
    /// The ordered contributions filling each slot.
    #[contract(schema = Schema::record_keyed(contribution_ref_schema(), Schema::array(contribution_ref_schema()).max(64usize)), default)]
    pub slots: IndexMap<String, Vec<String>>,
    /// The view that receives each intent.
    #[contract(schema = Schema::record_keyed(local_id(), local_id()), default)]
    pub intents: IndexMap<String, String>,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

#[view]
pub struct WorkspaceConfig {
    pub plugins: Vec<InstalledPlugin>,
    /// The stored layout, as saved.
    pub layout: Layout,
    /// `layout` with everything a disabled or missing plugin provides removed.
    pub resolved: Layout,
    /// Bumped by every layout or plugin change.
    pub revision: i64,
}

fn defaults() -> &'static Value {
    static DEFAULTS: OnceLock<Value> = OnceLock::new();
    DEFAULTS.get_or_init(|| {
        serde_json::from_str(DEFAULTS_JSON).expect("workspace.defaults.json parses")
    })
}

/// The plugins that ship with the app.
pub fn builtin_plugins() -> &'static [PluginManifest] {
    static PLUGINS: OnceLock<Vec<PluginManifest>> = OnceLock::new();
    PLUGINS.get_or_init(|| {
        defaults()["plugins"]
            .as_array()
            .expect("workspace.defaults.json lists plugins")
            .iter()
            .map(|plugin| crate::parse(plugin).expect("a built-in plugin manifest is valid"))
            .collect()
    })
}

/// The layout a fresh workspace opens with.
pub fn default_layout() -> &'static Layout {
    static LAYOUT: OnceLock<Layout> = OnceLock::new();
    LAYOUT.get_or_init(|| crate::parse(&defaults()["layout"]).expect("the default layout is valid"))
}

pub fn contribution_ref(plugin_id: &str, contribution_id: &str) -> String {
    format!("{plugin_id}/{contribution_id}")
}

/// The plugins in effect: enabled, with everything they require in effect too.
pub fn active_plugins(plugins: &[InstalledPlugin]) -> Vec<&InstalledPlugin> {
    let mut active: Vec<&InstalledPlugin> =
        plugins.iter().filter(|plugin| plugin.enabled).collect();
    loop {
        let ids: HashSet<&str> = active
            .iter()
            .map(|plugin| plugin.manifest.id.as_str())
            .collect();
        let next: Vec<&InstalledPlugin> = active
            .iter()
            .copied()
            .filter(|plugin| {
                plugin
                    .manifest
                    .requires
                    .iter()
                    .all(|id| ids.contains(id.as_str()))
            })
            .collect();
        if next.len() == active.len() {
            return next;
        }
        active = next;
    }
}

/// Every contribution the plugins in effect provide, by reference.
pub fn enabled_contributions(plugins: &[InstalledPlugin]) -> IndexMap<String, &PluginContribution> {
    let mut available = IndexMap::new();
    for plugin in active_plugins(plugins) {
        for contribution in &plugin.manifest.contributes {
            available.insert(
                contribution_ref(&plugin.manifest.id, &contribution.id),
                contribution,
            );
        }
    }
    available
}

/// The layout a client renders: views, slot entries and intent targets whose
/// plugin is disabled or gone are dropped; a layout left with no main view
/// falls back to the default layout's views that are still available.
pub fn resolve_layout(layout: &Layout, plugins: &[InstalledPlugin]) -> Layout {
    let available = enabled_contributions(plugins);
    let provides = |view: &LayoutView| {
        available
            .get(&view.contribution)
            .is_some_and(|contribution| contribution.kind == "view")
    };

    let mut views: Vec<LayoutView> = layout
        .views
        .iter()
        .filter(|view| provides(view))
        .cloned()
        .collect();
    if !views
        .iter()
        .any(|view| view.placement == ViewPlacement::Main)
    {
        let kept: HashSet<String> = views.iter().map(|view| view.id.clone()).collect();
        views.extend(
            default_layout()
                .views
                .iter()
                .filter(|view| provides(view) && !kept.contains(&view.id))
                .cloned(),
        );
    }

    let main: Vec<&LayoutView> = views
        .iter()
        .filter(|view| view.placement == ViewPlacement::Main)
        .collect();
    let default_view = if main.iter().any(|view| view.id == layout.default_view) {
        layout.default_view.clone()
    } else {
        main.first()
            .map(|view| view.id.clone())
            .unwrap_or_else(|| layout.default_view.clone())
    };

    let slots = layout
        .slots
        .iter()
        .map(|(slot, entries)| {
            (
                slot.clone(),
                entries
                    .iter()
                    .filter(|entry| available.contains_key(*entry))
                    .cloned()
                    .collect(),
            )
        })
        .collect();

    // A target that no longer declares the intent (a layout saved before the
    // intent moved to another view) is dropped like a missing one.
    let declares = |intent: &str, view_id: &str| {
        views
            .iter()
            .find(|view| view.id == view_id)
            .and_then(|view| available.get(&view.contribution))
            .is_some_and(|contribution| {
                contribution.handles.iter().any(|handled| handled == intent)
            })
    };
    let mut intents: IndexMap<String, String> = layout
        .intents
        .iter()
        .filter(|(intent, view)| declares(intent, view))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    // An intent whose view went away moves to the first view that declares it.
    for view in &views {
        for intent in available
            .get(&view.contribution)
            .map(|contribution| contribution.handles.as_slice())
            .unwrap_or_default()
        {
            intents
                .entry(intent.clone())
                .or_insert_with(|| view.id.clone());
        }
    }

    Layout {
        version: 1,
        views,
        default_view,
        slots,
        intents,
        rest: layout.rest.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn installed(manifest: &PluginManifest, enabled: bool) -> InstalledPlugin {
        InstalledPlugin {
            manifest: manifest.clone(),
            enabled,
            builtin: true,
            server: None,
            provides: None,
        }
    }

    #[test]
    fn the_defaults_parse_and_resolve_to_themselves() {
        let plugins: Vec<InstalledPlugin> = builtin_plugins()
            .iter()
            .map(|manifest| installed(manifest, true))
            .collect();
        let resolved = resolve_layout(default_layout(), &plugins);
        assert_eq!(resolved.views, default_layout().views);
        assert_eq!(resolved.default_view, default_layout().default_view);
    }

    #[test]
    fn a_disabled_plugins_view_drops_out() {
        let plugins: Vec<InstalledPlugin> = builtin_plugins()
            .iter()
            .map(|manifest| installed(manifest, manifest.id != "autopilot.design"))
            .collect();
        let resolved = resolve_layout(default_layout(), &plugins);
        assert!(resolved
            .views
            .iter()
            .all(|view| !view.contribution.starts_with("autopilot.design/")));
    }

    #[test]
    fn manifests_keep_unknown_fields_and_need_worker_permission() {
        let manifest: PluginManifest = crate::parse(&json!({
            "id": "acme.tool", "name": "Acme", "version": "1.0.0",
            "source": { "kind": "git", "url": "https://x", "rev": "main", "extra": 1 },
            "worker": { "entry": "worker.js", "api": 1 },
            "future": true
        }))
        .unwrap();
        assert_eq!(manifest.rest.get("future"), Some(&json!(true)));
        assert_eq!(manifest.source.rest.get("extra"), Some(&json!(1)));
        assert!(manifest_problem(&manifest)
            .unwrap()
            .contains("worker:execute"));
        assert_eq!(unapproved_permissions(&manifest, &[]), Vec::<String>::new());
    }
}
