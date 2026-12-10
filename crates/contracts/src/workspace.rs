//! The workspace configuration: which plugins are installed and how their contributions are laid out.
//! `crates/contracts/data/workspace.defaults.json` is the default setup.

use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::schema::{Contract, Field, Issue, Schema};
use crate::{contract, view};

const DEFAULTS_JSON: &str = include_str!("../data/workspace.defaults.json");

const ID_PATTERN: &str = "^[a-z0-9]+(?:[.-][a-z0-9]+)*$";

pub(crate) fn plugin_id() -> Schema {
    Schema::string().trim().regex(ID_PATTERN, "", Some("A plugin id is lowercase words joined by dots or dashes")).max(80usize)
}

pub(crate) fn local_id() -> Schema {
    Schema::string().trim().regex(ID_PATTERN, "", Some("An id is lowercase words joined by dots or dashes")).max(80usize)
}

/// `<plugin id>/<contribution id>`.
pub(crate) fn contribution_ref_schema() -> Schema {
    Schema::string().trim().regex(r"^[a-z0-9.-]+\/[a-z0-9.-]+$", "", Some("A contribution is named <plugin>/<id>")).max(161usize)
}

fn kind_schema() -> Schema {
    Schema::string().trim().regex(ID_PATTERN, "", Some("A kind is lowercase words joined by dots or dashes")).max(40usize)
}

/// The manifest format this build writes and fully understands.
pub const MANIFEST_VERSION: i64 = 1;

/// The contribution kinds this build knows what to do with; others are kept and served untouched.
pub const CONTRIBUTION_KINDS: &[&str] = &["view", "node", "tab", "panel", "widgets", "command", "status", "settings"];

/// One thing a plugin adds: a view, a tab in a slot, a command, …
#[contract]
pub struct PluginContribution {
    /// Unique within the plugin; the contribution is referred to as `<plugin id>/<id>`.
    #[contract(schema = local_id())]
    pub id: String,
    /// What it is: one of the kinds below, or a later one this build keeps and ignores.
    #[contract(schema = kind_schema())]
    pub kind: String,
    /// Its name in navigation, tabs and the palette.
    #[contract(trim, min = 1, max = 80)]
    pub title: String,
    /// The slot a tab, panel or widget set fills, as `<plugin>/<slot>`.
    #[contract(schema = contribution_ref_schema())]
    pub slot: Option<String>,
    /// The intents a view or node can receive, such as `workstream.open`.
    #[contract(max = 64, items(trim, regex("^[a-z0-9]+(?:[.-][a-z0-9]+)*$", "", "An id is lowercase words joined by dots or dashes"), max = 80), default)]
    pub handles: Vec<String>,
    /// The view a node container opens, as `<plugin>/<contribution>`.
    #[contract(schema = contribution_ref_schema())]
    pub view: Option<String>,
    /// A command's type column in the palette, such as "View".
    #[contract(trim, min = 1, max = 40)]
    pub group: Option<String>,
    /// Fields this build does not know, kept as written.
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// Where a plugin's code comes from: `builtin`, a `git` repository at a
/// revision, a `path` on the control plane's disk, or a later kind kept as written.
#[view(schema)]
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
            let kind = |name: &str| Field::new("kind", Schema::literal(Value::String(name.to_string())));
            Schema::union(vec![
                Schema::loose_object(vec![kind("builtin")]),
                Schema::loose_object(vec![
                    kind("git"),
                    Field::new("url", Schema::string().trim().min(1usize).max(2000usize)),
                    Field::new("rev", Schema::string().trim().min(1usize).max(200usize)),
                ]),
                Schema::loose_object(vec![kind("path"), Field::new("path", Schema::string().trim().min(1usize).max(2000usize))]),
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

/// Where a plugin's server half runs. Absent means `node`.
#[contract]
pub enum PluginServerRuntime {
    /// A module the Node plugin host loads (`entry`).
    Node,
    /// Code compiled into the server. Only a built-in plugin can be native.
    Native,
    /// A WebAssembly component (`entry`, built with `autopilot-plugin-sdk`) the plugin runner runs in its sandbox.
    Wasm,
}

fn entry_unless_native(value: &Value) -> Vec<Issue> {
    let native = value.get("runtime").and_then(Value::as_str) == Some("native");
    let entry = value.get("entry").is_some_and(|entry| !entry.is_null());
    match (native, entry) {
        (true, true) => vec![Issue::custom(vec![crate::schema::PathSegment::from("entry")], "A native server half has no entry: its code is compiled into the server")],
        (false, false) => vec![Issue::custom(vec![crate::schema::PathSegment::from("entry")], "Name the module the plugin host loads")],
        _ => Vec::new(),
    }
}

/// The control plane's half of a plugin.
#[contract(refine = entry_unless_native)]
pub struct PluginServer {
    /// The module inside the source the plugin host loads; none for a native one.
    #[contract(trim, min = 1, max = 400)]
    pub entry: Option<String>,
    pub runtime: Option<PluginServerRuntime>,
    /// The server plugin API version it was written against.
    #[contract(min = 1)]
    pub api: i64,
    /// The only hosts a WebAssembly server half may send HTTP requests to; needs the `network:fetch` permission.
    #[contract(max = 32, items(trim, regex("^[A-Za-z0-9.:-]+$", "", "A host is a name or an address, without a scheme or a path"), min = 1, max = 253), default)]
    pub network: Vec<String>,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// The worker's half of a plugin, such as a harness's adapter.
#[contract]
pub struct PluginWorker {
    /// The module inside the source the worker loads.
    #[contract(trim, min = 1, max = 400)]
    pub entry: String,
    /// The worker plugin API version it was written against.
    #[contract(min = 1)]
    pub api: i64,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

/// What a plugin with a worker half must ask for: it runs programs on worker computers.
pub const PERMISSION_WORKER_EXECUTE: &str = "worker:execute";
/// What an installed plugin must ask for to add to an agent's instructions.
pub const PERMISSION_AGENTS_EXTEND: &str = "agents:extend";
/// What an installed plugin must ask for to register a tracker (its tickets become cards).
pub const PERMISSION_TASKS_WRITE: &str = "tasks:write";
/// What a plugin whose server half sends HTTP requests (`server.network`) must ask for.
pub const PERMISSION_NETWORK_FETCH: &str = "network:fetch";
/// Permissions the person installing a plugin must approve by name.
pub const APPROVED_PERMISSIONS: &[&str] = &[PERMISSION_WORKER_EXECUTE, PERMISSION_NETWORK_FETCH];
/// The worker plugin API this build runs.
pub const WORKER_PLUGIN_API_VERSION: i64 = 1;
/// The server plugin API this build runs: the WebAssembly interface in `crates/plugin-sdk/wit/plugin.wit`.
pub const SERVER_PLUGIN_API_VERSION: i64 = 2;
/// The file at the root of a plugin's source that holds its manifest.
pub const PLUGIN_MANIFEST_FILE: &str = "autopilot-plugin.json";
/// The slot a tracker's connection panel fills, in a project's Integrations tab.
pub const INTEGRATIONS_SLOT: &str = "autopilot.projects/integrations";

/// The permissions a manifest asks for that still need approving.
pub fn unapproved_permissions(manifest: &PluginManifest, approved: &[String]) -> Vec<String> {
    manifest
        .permissions
        .iter()
        .filter(|permission| APPROVED_PERMISSIONS.contains(&permission.as_str()) && !approved.contains(permission))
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
    for contribution in value.get("contributes").and_then(Value::as_array).into_iter().flatten() {
        let id = contribution.get("id").and_then(Value::as_str).unwrap_or_default();
        if !seen.insert(id.to_string()) {
            issues.push(Issue::custom(Vec::new(), format!("Contribution \"{id}\" is declared twice")));
        }
    }
    issues
}

#[contract(refine = contributions_unique)]
pub struct PluginManifest {
    /// The manifest format; absent means 1.
    #[contract(min = 1, default = 1)]
    pub manifest_version: i64,
    /// The plugin's id, such as `acme.kanban`. It namespaces everything the plugin contributes.
    #[contract(schema = plugin_id())]
    pub id: String,
    /// The name people see in Settings → Plugins.
    #[contract(trim, min = 1, max = 80)]
    pub name: String,
    /// The plugin's own version, free-form.
    #[contract(trim, min = 1, max = 40)]
    pub version: String,
    /// One or two sentences on what the plugin does.
    #[contract(trim, max = 400, default)]
    pub description: String,
    /// Where the code comes from: `builtin`, `git` (a url and revision) or `path` (a folder on the
    /// control plane).
    pub source: PluginSource,
    /// What the plugin asks to be allowed to do, as `<area>:<action>` names.
    #[contract(max = 64, items(trim, min = 1, max = 80), default)]
    pub permissions: Vec<String>,
    /// Other plugins this one needs enabled.
    #[contract(max = 64, items(trim, regex("^[a-z0-9]+(?:[.-][a-z0-9]+)*$", "", "A plugin id is lowercase words joined by dots or dashes"), max = 80), default)]
    pub requires: Vec<String>,
    /// The native half: a Rust crate built into the app on each computer that approves it.
    pub client: Option<PluginClient>,
    /// The control-plane half: the module whose default export has `setup(host)`.
    pub server: Option<PluginServer>,
    /// The worker half: code loaded into the worker process. Needs the `worker:execute` permission.
    pub worker: Option<PluginWorker>,
    /// What the plugin provides; each entry is named `<plugin id>/<contribution id>`.
    #[contract(max = 200, default)]
    pub contributes: Vec<PluginContribution>,
    #[contract(rest)]
    pub rest: Map<String, Value>,
}

impl PluginServer {
    /// Whether its code is compiled into the server rather than loaded by the plugin host.
    pub fn is_native(&self) -> bool {
        self.runtime == Some(PluginServerRuntime::Native)
    }

    /// Whether it is a WebAssembly component the plugin runner runs.
    pub fn is_wasm(&self) -> bool {
        self.runtime == Some(PluginServerRuntime::Wasm)
    }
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
    if let Some(server) = manifest.server.as_ref().filter(|server| server.api > SERVER_PLUGIN_API_VERSION) {
        return Some(format!(
            "\"{name}\" needs server plugin API {}; this Autopilot provides {SERVER_PLUGIN_API_VERSION}. Update Autopilot to install it.",
            server.api
        ));
    }
    if let Some(worker) = manifest.worker.as_ref().filter(|worker| worker.api > WORKER_PLUGIN_API_VERSION) {
        return Some(format!(
            "\"{name}\" needs worker plugin API {}; this Autopilot provides {WORKER_PLUGIN_API_VERSION}. Update Autopilot to install it.",
            worker.api
        ));
    }
    if manifest.server.as_ref().is_some_and(PluginServer::is_native) && manifest.source.kind != "builtin" {
        return Some(format!("\"{name}\" has a native server half, which only a plugin built into Autopilot can have."));
    }
    if manifest.server.as_ref().is_some_and(|server| !server.network.is_empty()) && !manifest.permissions.iter().any(|permission| permission == PERMISSION_NETWORK_FETCH) {
        return Some(format!(
            "\"{name}\" sends HTTP requests (server.network), so its manifest must ask for the \"{PERMISSION_NETWORK_FETCH}\" permission."
        ));
    }
    if manifest.server.as_ref().is_some_and(|server| !server.network.is_empty() && server.runtime != Some(PluginServerRuntime::Wasm)) {
        return Some(format!("\"{name}\" lists hosts for its server half (server.network), which only a WebAssembly one can be limited to."));
    }
    if manifest.worker.is_some() && !manifest.permissions.iter().any(|permission| permission == PERMISSION_WORKER_EXECUTE) {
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
    /// Why it failed, in a sentence.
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
    /// The trackers a project can connect: the provider id a connection is saved under, and its
    /// name.
    #[contract(optional)]
    pub trackers: Option<Vec<PluginTracker>>,
}

#[view]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    pub enabled: bool,
    /// Shipped with the app: it can be disabled but not uninstalled.
    pub builtin: bool,
    /// How the plugin's server half is doing, when it has one.
    #[contract(optional)]
    pub server: Option<PluginServerStatus>,
    /// What its server half registered that a client lists by name. Absent when nothing.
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
    let views = value.get("views").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut issues = Vec::new();
    let mut ids = HashSet::new();
    for view in &views {
        let id = view.get("id").and_then(Value::as_str).unwrap_or_default();
        if !ids.insert(id.to_string()) {
            issues.push(Issue::custom(Vec::new(), format!("View \"{id}\" is listed twice")));
        }
    }
    if !views.iter().any(|view| view.get("placement").and_then(Value::as_str) == Some("main")) {
        issues.push(Issue::custom(Vec::new(), "A layout needs at least one view in the main window"));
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
    DEFAULTS.get_or_init(|| serde_json::from_str(DEFAULTS_JSON).expect("workspace.defaults.json parses"))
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
    let mut active: Vec<&InstalledPlugin> = plugins.iter().filter(|plugin| plugin.enabled).collect();
    loop {
        let ids: HashSet<&str> = active.iter().map(|plugin| plugin.manifest.id.as_str()).collect();
        let next: Vec<&InstalledPlugin> =
            active.iter().copied().filter(|plugin| plugin.manifest.requires.iter().all(|id| ids.contains(id.as_str()))).collect();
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
            available.insert(contribution_ref(&plugin.manifest.id, &contribution.id), contribution);
        }
    }
    available
}

/// Every default slot entry a saved layout has been offered, so one the user removed stays removed.
pub const OFFERED_DEFAULTS_KEY: &str = "offeredDefaults";

/// A saved layout with the default slot entries it has not been offered yet, each after its nearest predecessor in the default order.
pub fn with_new_defaults(layout: &Layout) -> Layout {
    let offered: BTreeSet<String> = layout
        .rest
        .get(OFFERED_DEFAULTS_KEY)
        .and_then(Value::as_array)
        .map(|entries| entries.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let mut slots = layout.slots.clone();
    for (slot, defaults) in &default_layout().slots {
        let Some(entries) = slots.get_mut(slot) else { continue };
        for (index, entry) in defaults.iter().enumerate() {
            if entries.contains(entry) || offered.contains(entry) || entries.len() >= 64 {
                continue;
            }
            let at = defaults[..index]
                .iter()
                .rev()
                .find_map(|earlier| entries.iter().position(|present| present == earlier))
                .map_or(0, |position| position + 1);
            entries.insert(at, entry.clone());
        }
    }
    let mut all = offered;
    all.extend(default_layout().slots.values().flatten().cloned());
    let mut rest = layout.rest.clone();
    rest.insert(OFFERED_DEFAULTS_KEY.to_owned(), Value::Array(all.into_iter().map(Value::String).collect()));
    Layout { slots, rest, ..layout.clone() }
}

/// The layout a client renders: entries of a disabled or gone plugin are dropped; with no main view left it falls back to the default views still available.
pub fn resolve_layout(layout: &Layout, plugins: &[InstalledPlugin]) -> Layout {
    let available = enabled_contributions(plugins);
    let provides = |view: &LayoutView| available.get(&view.contribution).is_some_and(|contribution| contribution.kind == "view");

    let mut views: Vec<LayoutView> = layout.views.iter().filter(|view| provides(view)).cloned().collect();
    if !views.iter().any(|view| view.placement == ViewPlacement::Main) {
        let kept: HashSet<String> = views.iter().map(|view| view.id.clone()).collect();
        views.extend(default_layout().views.iter().filter(|view| provides(view) && !kept.contains(&view.id)).cloned());
    }

    let main: Vec<&LayoutView> = views.iter().filter(|view| view.placement == ViewPlacement::Main).collect();
    let default_view = if main.iter().any(|view| view.id == layout.default_view) {
        layout.default_view.clone()
    } else {
        main.first().map(|view| view.id.clone()).unwrap_or_else(|| layout.default_view.clone())
    };

    let slots = layout
        .slots
        .iter()
        .map(|(slot, entries)| (slot.clone(), entries.iter().filter(|entry| available.contains_key(*entry)).cloned().collect()))
        .collect();

    // A target that no longer declares the intent is dropped like a missing one.
    let declares = |intent: &str, view_id: &str| {
        views
            .iter()
            .find(|view| view.id == view_id)
            .and_then(|view| available.get(&view.contribution))
            .is_some_and(|contribution| contribution.handles.iter().any(|handled| handled == intent))
    };
    let mut intents: IndexMap<String, String> =
        layout.intents.iter().filter(|(intent, view)| declares(intent, view)).map(|(k, v)| (k.clone(), v.clone())).collect();
    // An intent whose view went away moves to the first view that declares it.
    for view in &views {
        for intent in available.get(&view.contribution).map(|contribution| contribution.handles.as_slice()).unwrap_or_default() {
            intents.entry(intent.clone()).or_insert_with(|| view.id.clone());
        }
    }

    Layout { version: 1, views, default_view, slots, intents, rest: layout.rest.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DETAIL: &str = "autopilot.engineering/detail";

    fn tabs(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| format!("autopilot.engineering/{id}")).collect()
    }

    fn with_detail(layout: &Layout, ids: &[&str]) -> Layout {
        let mut layout = layout.clone();
        layout.slots.insert(DETAIL.into(), tabs(ids));
        layout
    }

    #[test]
    fn a_layout_saved_before_a_tab_existed_gains_it_after_its_predecessor_once() {
        let saved = with_detail(default_layout(), &["activity", "task", "changes", "memory", "ci"]);
        let upgraded = with_new_defaults(&saved);
        assert_eq!(upgraded.slots[DETAIL], tabs(&["activity", "task", "stages", "changes", "memory", "ci", "terminal", "desktop"]));
        let offered = upgraded.rest[OFFERED_DEFAULTS_KEY].as_array().unwrap();
        assert!(offered.contains(&json!("autopilot.engineering/stages")));

        let removed = with_detail(&upgraded, &["activity", "task", "changes", "memory", "ci"]);
        assert_eq!(with_new_defaults(&removed).slots[DETAIL], tabs(&["activity", "task", "changes", "memory", "ci"]));
    }

    #[test]
    fn new_defaults_leave_the_default_layout_and_unlisted_slots_as_they_are() {
        assert_eq!(with_new_defaults(default_layout()).slots, default_layout().slots);
        let mut unlisted = default_layout().clone();
        unlisted.slots.shift_remove(DETAIL);
        assert!(!with_new_defaults(&unlisted).slots.contains_key(DETAIL));
        let wire = serde_json::to_value(with_new_defaults(default_layout())).unwrap();
        let back: Layout = crate::parse(&wire).expect("the record survives the schema");
        assert!(back.rest[OFFERED_DEFAULTS_KEY].is_array());
    }

    fn installed(manifest: &PluginManifest, enabled: bool) -> InstalledPlugin {
        InstalledPlugin { manifest: manifest.clone(), enabled, builtin: true, server: None, provides: None }
    }

    #[test]
    fn the_defaults_parse_and_resolve_to_themselves() {
        let plugins: Vec<InstalledPlugin> = builtin_plugins().iter().map(|manifest| installed(manifest, true)).collect();
        let resolved = resolve_layout(default_layout(), &plugins);
        assert_eq!(resolved.views, default_layout().views);
        assert_eq!(resolved.default_view, default_layout().default_view);
    }

    #[test]
    fn a_disabled_plugins_view_drops_out() {
        let plugins: Vec<InstalledPlugin> =
            builtin_plugins().iter().map(|manifest| installed(manifest, manifest.id != "autopilot.design")).collect();
        let resolved = resolve_layout(default_layout(), &plugins);
        assert!(resolved.views.iter().all(|view| !view.contribution.starts_with("autopilot.design/")));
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
        assert!(manifest_problem(&manifest).unwrap().contains("worker:execute"));
        assert_eq!(unapproved_permissions(&manifest, &[]), Vec::<String>::new());
    }

    #[test]
    fn a_wasm_server_half_reaches_only_listed_hosts_once_approved() {
        let manifest = |permissions: Value, server: Value| {
            crate::parse::<PluginManifest>(&json!({
                "id": "acme.tool", "name": "Acme", "version": "1.0.0", "source": { "kind": "path", "path": "." },
                "permissions": permissions, "server": server,
            }))
        };
        let quiet = manifest(json!([]), json!({ "runtime": "wasm", "entry": "server.wasm", "api": 2 })).unwrap();
        assert!(quiet.server.as_ref().unwrap().is_wasm());
        assert_eq!(manifest_problem(&quiet), None);

        let fetching = json!({ "runtime": "wasm", "entry": "server.wasm", "api": 2, "network": [" api.linear.app "] });
        let unasked = manifest(json!([]), fetching.clone()).unwrap();
        assert!(manifest_problem(&unasked).unwrap().contains("network:fetch"));
        let asked = manifest(json!(["network:fetch"]), fetching).unwrap();
        assert_eq!(asked.server.as_ref().unwrap().network, ["api.linear.app"]);
        assert_eq!(manifest_problem(&asked), None);
        assert_eq!(unapproved_permissions(&asked, &[]), ["network:fetch"]);

        assert!(manifest(json!(["network:fetch"]), json!({ "runtime": "wasm", "entry": "server.wasm", "api": 2, "network": ["https://x/y"] })).is_err());
        assert!(manifest(json!([]), json!({ "runtime": "wasm", "api": 2 })).is_err(), "a wasm half names its component");
        let node = manifest(json!(["network:fetch"]), json!({ "entry": "server.mjs", "api": 1, "network": ["x.test"] })).unwrap();
        assert!(manifest_problem(&node).unwrap().contains("only a WebAssembly one"));
    }

    #[test]
    fn a_native_server_half_has_no_entry_and_is_built_in_only() {
        let manifest = |source: Value, server: Value| {
            crate::parse::<PluginManifest>(&json!({ "id": "acme.tool", "name": "Acme", "version": "1.0.0", "source": source, "server": server }))
        };
        let builtin = json!({ "kind": "builtin" });
        let native = manifest(builtin.clone(), json!({ "runtime": "native", "api": 1 })).unwrap();
        assert!(native.server.as_ref().unwrap().is_native());
        assert_eq!(manifest_problem(&native), None);
        assert!(manifest(builtin.clone(), json!({ "runtime": "native", "entry": "server.ts", "api": 1 })).is_err());
        assert!(manifest(builtin.clone(), json!({ "api": 1 })).is_err());
        let node = manifest(builtin, json!({ "entry": "server.ts", "api": 1 })).unwrap();
        assert!(!node.server.as_ref().unwrap().is_native());
        let installed = manifest(json!({ "kind": "path", "path": "/p" }), json!({ "runtime": "native", "api": 1 })).unwrap();
        assert!(manifest_problem(&installed).unwrap().contains("native server half"));
    }

    fn builtins(disabled: &[&str]) -> Vec<InstalledPlugin> {
        builtin_plugins().iter().map(|manifest| installed(manifest, !disabled.contains(&manifest.id.as_str()))).collect()
    }

    fn plugin(manifest: Value) -> InstalledPlugin {
        InstalledPlugin { manifest: crate::parse(&manifest).unwrap(), enabled: true, builtin: false, server: None, provides: None }
    }

    fn kanban() -> InstalledPlugin {
        plugin(json!({
            "id": "acme.kanban", "name": "Kanban", "version": "0.1.0",
            "source": { "kind": "git", "url": "https://example.test/kanban.git", "rev": "main" },
            "contributes": [{ "id": "view", "kind": "view", "title": "Kanban", "handles": ["task.open", "board.open"] }]
        }))
    }

    /// The default layout with `change` applied to its JSON, parsed back.
    fn layout_with(change: impl FnOnce(&mut Value)) -> Layout {
        let mut value = serde_json::to_value(default_layout()).unwrap();
        change(&mut value);
        crate::parse(&value).unwrap()
    }

    fn view_ids(layout: &Layout) -> Vec<&str> {
        layout.views.iter().map(|view| view.id.as_str()).collect()
    }

    /// A manifest written for a later Autopilot.
    fn future() -> Value {
        json!({
            "id": "acme.future", "name": "Future", "version": "2.0.0",
            "source": { "kind": "registry", "name": "acme/future", "channel": "stable" },
            "client": { "crate": "acme-future", "sdk": 3, "features": ["gpu"] },
            "marketplace": { "category": "boards" },
            "contributes": [
                { "id": "view", "kind": "view", "title": "Future", "icon": "spark" },
                { "id": "dock", "kind": "dock.item", "title": "Dock", "position": "left" }
            ]
        })
    }

    fn with(mut value: Value, extra: Value) -> Value {
        value.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        value
    }

    #[test]
    fn the_default_layout_names_only_what_the_built_ins_provide() {
        let plugins = builtins(&[]);
        let available = enabled_contributions(&plugins);
        let layout = default_layout();
        for view in &layout.views {
            assert_eq!(available.get(&view.contribution).map(|contribution| contribution.kind.as_str()), Some("view"), "{}", view.contribution);
        }
        for (slot, entries) in &layout.slots {
            for entry in entries {
                assert_eq!(available.get(entry).and_then(|contribution| contribution.slot.as_deref()), Some(slot.as_str()), "{entry}");
            }
        }
        for (intent, view) in &layout.intents {
            assert!(layout.views.iter().any(|candidate| &candidate.id == view), "{intent} targets {view}");
        }
        assert_eq!(&resolve_layout(layout, &plugins), layout);
    }

    #[test]
    fn a_disabled_plugins_views_tabs_and_intents_leave_the_layout() {
        let resolved = resolve_layout(default_layout(), &builtins(&["autopilot.engineering"]));
        assert_eq!(view_ids(&resolved), ["design", "planning", "projects", "settings"]);
        assert_eq!(resolved.default_view, "design");
        assert_eq!(resolved.slots.get(DETAIL), Some(&Vec::new()));
        assert_eq!(resolved.intents.get("workstream.open"), None);
    }

    #[test]
    fn swapping_a_views_contribution_keeps_its_route_and_intents_follow_their_handlers() {
        let swapped = layout_with(|value| {
            for view in value["views"].as_array_mut().unwrap() {
                if view["id"] == "planning" {
                    view["contribution"] = json!("acme.kanban/view");
                }
            }
        });
        let mut plugins = builtins(&[]);
        plugins.push(kanban());
        let resolved = resolve_layout(&swapped, &plugins);
        assert_eq!(resolved.views.iter().find(|view| view.id == "planning").map(|view| view.contribution.as_str()), Some("acme.kanban/view"));
        assert_eq!(resolved.intents.get("task.open").map(String::as_str), Some("planning"));

        let added = layout_with(|value| value["views"].as_array_mut().unwrap().push(json!({ "id": "kanban", "contribution": "acme.kanban/view" })));
        let mut plugins = builtins(&["autopilot.planning"]);
        plugins.push(kanban());
        let resolved = resolve_layout(&added, &plugins);
        assert_eq!(resolved.intents.get("task.open").map(String::as_str), Some("kanban"));
        assert_eq!(resolved.intents.get("notes.open"), None);

        // A layout saved when the Head of Product lived in Planning.
        let stale = layout_with(|value| value["intents"]["supervisor.open"] = json!("planning"));
        let resolved = resolve_layout(&stale, &builtins(&[]));
        assert_eq!(resolved.intents.get("supervisor.open").map(String::as_str), Some("projects"));
        assert_eq!(resolved.intents.get("pm.open").map(String::as_str), Some("planning"));
    }

    #[test]
    fn a_layout_without_a_main_view_falls_back_and_an_invalid_one_is_refused() {
        let orphan: Layout = crate::parse(&json!({ "version": 1, "views": [{ "id": "kanban", "contribution": "acme.kanban/view" }], "defaultView": "kanban" })).unwrap();
        let resolved = resolve_layout(&orphan, &builtins(&[]));
        assert_eq!(view_ids(&resolved), view_ids(default_layout()));
        assert_eq!(resolved.default_view, "engineering");
        assert!(crate::parse::<Layout>(&json!({
            "version": 1, "defaultView": "settings",
            "views": [{ "id": "settings", "contribution": "autopilot.settings/view", "placement": "preferences" }]
        }))
        .is_err());
        assert!(crate::parse::<Layout>(&json!({
            "version": 1, "defaultView": "a",
            "views": [{ "id": "a", "contribution": "autopilot.design/view" }, { "id": "a", "contribution": "autopilot.planning/view" }]
        }))
        .is_err());
        assert!(crate::parse::<PluginManifest>(&json!({
            "id": "acme.dup", "name": "Dup", "version": "1", "source": { "kind": "builtin" },
            "contributes": [{ "id": "view", "kind": "view", "title": "A" }, { "id": "view", "kind": "view", "title": "B" }]
        }))
        .is_err());
    }

    #[test]
    fn a_later_manifest_keeps_what_this_build_does_not_know_and_never_fills_a_view_with_it() {
        let manifest: PluginManifest = crate::parse(&future()).unwrap();
        assert_eq!(manifest.manifest_version, 1, "absent means 1");
        let stored = serde_json::to_value(&manifest).unwrap();
        for field in ["source", "client", "marketplace"] {
            assert_eq!(stored[field], future()[field], "{field} survives storage");
        }
        assert_eq!(stored["contributes"][1]["kind"], "dock.item");
        assert_eq!(stored["contributes"][1]["position"], "left");
        assert_eq!(stored["contributes"][0]["icon"], "spark");
        let layout = layout_with(|value| value["views"].as_array_mut().unwrap().push(json!({ "id": "dock", "contribution": "acme.future/dock" })));
        let mut plugins = builtins(&[]);
        plugins.push(plugin(future()));
        assert!(!resolve_layout(&layout, &plugins).views.iter().any(|view| view.id == "dock"));
    }

    #[test]
    fn only_a_newer_format_or_api_is_refused_and_worker_code_must_ask() {
        let parse = |value: Value| crate::parse::<PluginManifest>(&value).unwrap();
        assert_eq!(manifest_problem(&parse(future())), None);
        assert!(manifest_problem(&parse(with(future(), json!({ "manifestVersion": MANIFEST_VERSION + 1 })))).unwrap().contains("Update Autopilot"));
        let server = parse(with(future(), json!({ "server": { "runtime": "wasm", "entry": "server.wasm", "api": 99 } })));
        assert!(manifest_problem(&server).unwrap().contains("server plugin API 99"));
        let worker = json!({ "entry": "worker.mjs", "api": 1 });
        assert!(manifest_problem(&parse(with(future(), json!({ "worker": worker })))).unwrap().contains("worker:execute"));
        let asks = parse(with(future(), json!({ "worker": worker, "permissions": ["worker:execute", "tasks:write"] })));
        assert_eq!(manifest_problem(&asks), None);
        assert_eq!(unapproved_permissions(&asks, &[]), ["worker:execute"]);
        assert!(unapproved_permissions(&asks, &["worker:execute".to_string()]).is_empty());
        let later = parse(with(future(), json!({ "worker": { "entry": "worker.mjs", "api": 99 }, "permissions": ["worker:execute"] })));
        assert!(manifest_problem(&later).unwrap().contains("worker plugin API 99"));
    }

    #[test]
    fn a_plugin_whose_requirement_is_off_is_out_of_effect_and_so_is_what_needs_it() {
        let needs = |id: &str, requires: &[&str]| plugin(json!({ "id": id, "name": id, "version": "1", "source": { "kind": "builtin" }, "requires": requires }));
        let mut plugins = builtins(&["autopilot.planning"]);
        plugins.extend([needs("acme.cards", &["autopilot.planning"]), needs("acme.stats", &["acme.cards"]), needs("acme.notes", &["autopilot.design"])]);
        let active: Vec<&str> = active_plugins(&plugins).iter().map(|plugin| plugin.manifest.id.as_str()).collect();
        assert!(!active.contains(&"acme.cards") && !active.contains(&"acme.stats"));
        assert!(active.contains(&"acme.notes"));
    }
}
