//! The workspace configuration the control plane serves (`GET /api/workspace`):
//! the installed plugins and the layout of their contributions, mirrored from
//! `packages/contracts/src/workspace.ts`. The server resolves the layout
//! against the enabled plugins; a client only decides whether it has the code
//! for each contribution.
//!
//! The defaults are read from the contract's own `workspace.defaults.json`,
//! so the built-in setup is declared once.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const DEFAULTS: &str = include_str!("../../../../packages/contracts/src/workspace.defaults.json");

pub const KIND_VIEW: &str = "view";
pub const KIND_NODE: &str = "node";
pub const KIND_TAB: &str = "tab";
pub const KIND_COMMAND: &str = "command";
pub const KIND_WIDGETS: &str = "widgets";
pub const KIND_PANEL: &str = "panel";

/// The host's own slot: the commands the palette lists, in order.
pub const PALETTE_SLOT: &str = "autopilot/palette";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginContribution {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    pub handles: Vec<String>,
    /// The view a node container opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// What a node container provides. A built-in id takes this from the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    /// Event types a node container emits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emits: Vec<String>,
    /// Event types a node container subscribes to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscribes: Vec<String>,
    /// Settings a node container declares (`NodeOption`), as written.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub options: serde_json::Value,
    /// A node container that runs agent turns on a harness chosen per node
    /// on the workflow screen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub harness_choice: bool,
    /// A command's type column in the palette.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// Where a plugin's code comes from. A kind this build does not know reads
/// as `Other`, so a newer control plane's plugin list still loads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PluginSource {
    #[default]
    Builtin,
    Git {
        url: String,
        rev: String,
    },
    /// A folder on the control plane's own disk, for developing a plugin.
    Path {
        path: String,
    },
    #[serde(other)]
    Other,
}

/// The native client's half of a plugin: a Rust crate built into the app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginClient {
    #[serde(rename = "crate")]
    pub crate_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The plugin SDK version it was written against.
    pub sdk: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginManifest {
    pub manifest_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub source: PluginSource,
    pub permissions: Vec<String>,
    /// Other plugins this one needs enabled.
    pub requires: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<PluginClient>,
    pub contributes: Vec<PluginContribution>,
}

impl Default for PluginManifest {
    fn default() -> Self {
        Self {
            manifest_version: 1,
            id: String::new(),
            name: String::new(),
            version: String::new(),
            description: String::new(),
            source: PluginSource::default(),
            permissions: Vec::new(),
            requires: Vec::new(),
            client: None,
            contributes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    pub enabled: bool,
    pub builtin: bool,
    /// How the plugin's server half is doing, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<PluginServerStatus>,
    /// What its server half registered that a client lists by name.
    #[serde(skip_serializing_if = "PluginProvides::is_empty")]
    pub provides: PluginProvides,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginProvides {
    /// The trackers a project can connect.
    pub trackers: Vec<ProvidedTracker>,
}

impl PluginProvides {
    fn is_empty(&self) -> bool {
        self.trackers.is_empty()
    }
}

/// A tracker by the provider id its connections are saved under.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProvidedTracker {
    pub id: String,
    pub label: String,
}

/// A tracker a project can connect, and the panel its plugin draws for the
/// connection, when it contributes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackerEntry {
    pub tracker: ProvidedTracker,
    pub panel: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginServerStatus {
    /// `running`, `failed` or `off`.
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl InstalledPlugin {
    /// Why the plugin's server half is not working, for a plugin that is on.
    pub fn server_problem(&self) -> Option<String> {
        let server = self
            .server
            .as_ref()
            .filter(|server| server.state == "failed")?;
        Some(match &server.error {
            Some(error) => format!("Its server code could not start: {error}"),
            None => "Its server code could not start.".to_owned(),
        })
    }
}

/// Where a view is shown. A placement a later build added is kept as
/// written; such a view is in neither window here.
pub const PLACEMENT_MAIN: &str = "main";
pub const PLACEMENT_PREFERENCES: &str = "preferences";

fn main_placement() -> String {
    PLACEMENT_MAIN.to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutView {
    /// The view's route id (`autopilot://<id>`).
    #[serde(default)]
    pub id: String,
    /// `<plugin>/<contribution>`.
    #[serde(default)]
    pub contribution: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default = "main_placement")]
    pub placement: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    /// Fields a later build added, kept so saving a layout from this build
    /// does not strip them.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl LayoutView {
    pub fn main(id: impl Into<String>, contribution: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            contribution: contribution.into(),
            title: None,
            placement: main_placement(),
            shortcut: None,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Layout {
    pub version: u32,
    pub views: Vec<LayoutView>,
    pub default_view: String,
    pub slots: BTreeMap<String, Vec<String>>,
    pub intents: BTreeMap<String, String>,
    /// Fields a later build added, kept so saving a layout from this build
    /// does not strip them.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkspaceConfig {
    pub plugins: Vec<InstalledPlugin>,
    /// The layout as saved, which is what an editor changes.
    pub layout: Layout,
    /// The layout to render: already without anything a disabled plugin provides.
    pub resolved: Layout,
    pub revision: i64,
}

impl Default for WorkspaceConfig {
    /// The built-in setup, shown until the control plane's answer arrives.
    fn default() -> Self {
        #[derive(Deserialize)]
        struct Defaults {
            plugins: Vec<PluginManifest>,
            layout: Layout,
        }
        let defaults: Defaults =
            serde_json::from_str(DEFAULTS).expect("workspace.defaults.json is valid");
        Self {
            plugins: defaults
                .plugins
                .into_iter()
                .map(|manifest| InstalledPlugin {
                    manifest,
                    enabled: true,
                    builtin: true,
                    server: None,
                    provides: PluginProvides::default(),
                })
                .collect(),
            layout: defaults.layout.clone(),
            resolved: defaults.layout,
            revision: 0,
        }
    }
}

/// A tab one plugin contributes into another's slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContributedTab {
    pub reference: String,
    pub title: String,
}

/// `<plugin>/<contribution>`.
pub fn contribution_ref(plugin: &str, contribution: &str) -> String {
    format!("{plugin}/{contribution}")
}

impl WorkspaceConfig {
    /// A layout the server sent with no usable main view is not renderable;
    /// the built-in setup stands in so the window is never empty.
    pub fn usable(self) -> Self {
        if self.resolved.main_views().next().is_some() {
            self
        } else {
            Self::default()
        }
    }

    pub fn contribution(&self, reference: &str) -> Option<(&PluginManifest, &PluginContribution)> {
        let (plugin, id) = reference.split_once('/')?;
        let manifest = &self
            .plugins
            .iter()
            .find(|installed| installed.manifest.id == plugin)?
            .manifest;
        let contribution = manifest.contributes.iter().find(|c| c.id == id)?;
        Some((manifest, contribution))
    }

    /// The panels enabled plugins contribute into `slot`. A panel follows
    /// its plugin: it needs no layout entry to show. The layout's order is
    /// used for the ones it lists; the rest follow in plugin order.
    pub fn panels(&self, slot: &str) -> Vec<String> {
        let mut found: Vec<String> = self
            .plugins
            .iter()
            .filter(|plugin| plugin.enabled)
            .flat_map(|plugin| {
                plugin
                    .manifest
                    .contributes
                    .iter()
                    .filter(|c| c.kind == KIND_PANEL && c.slot.as_deref() == Some(slot))
                    .map(|c| contribution_ref(&plugin.manifest.id, &c.id))
            })
            .collect();
        let listed = self.resolved.slot(slot);
        let place = |reference: &String| {
            listed
                .iter()
                .position(|entry| entry == reference)
                .unwrap_or(usize::MAX)
        };
        found.sort_by_key(place);
        found
    }

    /// The trackers the enabled plugins provide, each with the panel its
    /// plugin contributes into `slot`. A plugin with several trackers and
    /// one panel draws them all in it, so the panel is listed once.
    pub fn trackers(&self, slot: &str) -> Vec<TrackerEntry> {
        let panels = self.panels(slot);
        let mut drawn: Vec<&String> = Vec::new();
        let mut entries = Vec::new();
        for plugin in self.plugins.iter().filter(|plugin| plugin.enabled) {
            let prefix = format!("{}/", plugin.manifest.id);
            let panel = panels
                .iter()
                .find(|reference| reference.starts_with(&prefix));
            for tracker in &plugin.provides.trackers {
                if let Some(panel) = panel {
                    if drawn.contains(&panel) {
                        continue;
                    }
                    drawn.push(panel);
                }
                entries.push(TrackerEntry {
                    tracker: tracker.clone(),
                    panel: panel.cloned(),
                });
            }
        }
        entries
    }

    /// The tabs other plugins contribute into `slot`, in the layout's order.
    /// `owner` is the plugin whose slot it is; its own tabs are not these.
    pub fn contributed_tabs(&self, slot: &str, owner: &str) -> Vec<ContributedTab> {
        self.resolved
            .slot(slot)
            .iter()
            .filter(|reference| reference.split('/').next() != Some(owner))
            .filter_map(|reference| {
                let (_, contribution) = self.contribution(reference)?;
                (contribution.kind == KIND_TAB).then(|| ContributedTab {
                    reference: reference.clone(),
                    title: contribution.title.clone(),
                })
            })
            .collect()
    }

    /// A view's name in navigation: the layout's override, else the
    /// contribution's title, else its id.
    pub fn view_title(&self, view: &LayoutView) -> String {
        view.title
            .clone()
            .or_else(|| {
                self.contribution(&view.contribution)
                    .map(|(_, contribution)| contribution.title.clone())
            })
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| view.id.clone())
    }

    /// The plugin a contribution comes from, by name, for the notice shown
    /// when this machine does not have its code.
    pub fn plugin_name(&self, reference: &str) -> String {
        self.contribution(reference)
            .map(|(manifest, _)| manifest.name.clone())
            .unwrap_or_else(|| reference.split('/').next().unwrap_or(reference).to_owned())
    }
}

impl Layout {
    pub fn view(&self, id: &str) -> Option<&LayoutView> {
        self.views.iter().find(|view| view.id == id)
    }

    /// The views of the main window, in navigation order.
    pub fn main_views(&self) -> impl Iterator<Item = &LayoutView> {
        self.views
            .iter()
            .filter(|view| view.placement == PLACEMENT_MAIN)
    }

    pub fn preferences_view(&self) -> Option<&LayoutView> {
        self.views
            .iter()
            .find(|view| view.placement == PLACEMENT_PREFERENCES)
    }

    /// The view a window opens on: `wanted` when the layout still has it as a
    /// main view, else the layout's default, else the first main view.
    pub fn start_view(&self, wanted: Option<&str>) -> Option<&LayoutView> {
        let main = |id: &str| self.main_views().find(|view| view.id == id);
        wanted
            .and_then(main)
            .or_else(|| main(&self.default_view))
            .or_else(|| self.main_views().next())
    }

    /// The view that receives `intent`.
    pub fn intent_view(&self, intent: &str) -> Option<&LayoutView> {
        self.view(self.intents.get(intent)?)
    }

    pub fn slot(&self, slot: &str) -> &[String] {
        self.slots.get(slot).map(Vec::as_slice).unwrap_or_default()
    }

    /// A view's own tabs as the layout orders them: the members of `all`
    /// listed in the plugin's `slot`. A layout that lists none of them shows
    /// them all, so a view is never left without tabs.
    pub fn slot_tabs<T: Copy>(
        &self,
        plugin: &str,
        slot: &str,
        all: &[T],
        key: impl Fn(T) -> &'static str,
    ) -> Vec<T> {
        let listed: Vec<T> = self
            .slot_ids(&contribution_ref(plugin, slot), plugin)
            .into_iter()
            .filter_map(|id| all.iter().copied().find(|tab| key(*tab) == id))
            .collect();
        if listed.is_empty() {
            all.to_vec()
        } else {
            listed
        }
    }

    /// The entries of `slot` that `plugin` itself provides, by their local
    /// id and in the layout's order: what a view asks to know which of its
    /// own tabs to show.
    pub fn slot_ids<'a>(&'a self, slot: &str, plugin: &str) -> Vec<&'a str> {
        self.slot(slot)
            .iter()
            .filter_map(|entry| entry.split_once('/'))
            .filter(|(owner, _)| *owner == plugin)
            .map(|(_, id)| id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker_plugin(id: &str, trackers: &[&str], panel: bool, enabled: bool) -> InstalledPlugin {
        let contributes = if panel {
            r#"[{"id":"connection","kind":"panel","title":"T","slot":"autopilot.projects/integrations"}]"#
        } else {
            "[]"
        };
        let trackers: Vec<String> = trackers
            .iter()
            .map(|t| format!(r#"{{"id":"{t}","label":"{t}"}}"#))
            .collect();
        serde_json::from_str(&format!(
            r#"{{"manifest":{{"id":"{id}","name":"{id}","version":"1","contributes":{contributes}}},
                "enabled":{enabled},"provides":{{"trackers":[{}]}}}}"#,
            trackers.join(",")
        ))
        .expect("a plugin")
    }

    #[test]
    fn a_tracker_gets_its_plugins_panel_or_none_and_follows_its_plugin() {
        const SLOT: &str = "autopilot.projects/integrations";
        let mut config = WorkspaceConfig::default();
        assert!(config.trackers(SLOT).is_empty());
        config.plugins.extend([
            tracker_plugin("autopilot.linear", &["linear"], true, true),
            tracker_plugin(
                "acme.tickets",
                &["acme.tickets.a", "acme.tickets.b"],
                false,
                true,
            ),
            tracker_plugin("acme.multi", &["acme.multi.a", "acme.multi.b"], true, true),
            tracker_plugin("acme.off", &["acme.off.a"], true, false),
        ]);
        assert_eq!(
            config.panels(SLOT),
            ["autopilot.linear/connection", "acme.multi/connection"]
        );
        let listed: Vec<(String, Option<String>)> = config
            .trackers(SLOT)
            .into_iter()
            .map(|entry| (entry.tracker.id, entry.panel))
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "linear".to_owned(),
                    Some("autopilot.linear/connection".to_owned())
                ),
                ("acme.tickets.a".to_owned(), None),
                ("acme.tickets.b".to_owned(), None),
                // One panel draws both of its plugin's trackers.
                (
                    "acme.multi.a".to_owned(),
                    Some("acme.multi/connection".to_owned())
                ),
            ]
        );
        config.resolved.slots.insert(
            SLOT.to_owned(),
            vec![
                "acme.multi/connection".to_owned(),
                "autopilot.linear/connection".to_owned(),
            ],
        );
        assert_eq!(
            config.panels(SLOT),
            ["acme.multi/connection", "autopilot.linear/connection"]
        );
    }

    #[test]
    fn the_defaults_are_the_built_in_setup() {
        let config = WorkspaceConfig::default();
        let main: Vec<&str> = config
            .resolved
            .main_views()
            .map(|view| view.id.as_str())
            .collect();
        assert_eq!(main, ["engineering", "design", "planning", "projects"]);
        assert_eq!(
            config.resolved.preferences_view().map(|v| v.id.as_str()),
            Some("settings")
        );
        for view in &config.resolved.views {
            let (_, contribution) = config
                .contribution(&view.contribution)
                .expect("a built-in plugin provides every default view");
            assert_eq!(contribution.kind, KIND_VIEW);
        }
        assert_eq!(
            config.view_title(config.resolved.view("planning").unwrap()),
            "Planning"
        );
        assert_eq!(
            config
                .resolved
                .intent_view("task.open")
                .map(|v| v.id.as_str()),
            Some("planning")
        );
        assert_eq!(
            config
                .resolved
                .slot_ids("autopilot.engineering/detail", "autopilot.engineering"),
            ["activity", "task", "stages", "changes", "memory", "ci", "terminal", "desktop"]
        );
        assert!(config
            .resolved
            .slot_ids("autopilot.engineering/detail", "acme.kanban")
            .is_empty());
    }

    #[test]
    fn a_views_tabs_follow_the_layout_and_never_come_out_empty() {
        let mut layout = WorkspaceConfig::default().resolved;
        // The Check tab is contributed but left out of the default layout.
        let all = [
            "activity", "task", "stages", "changes", "memory", "verify", "ci", "terminal",
        ];
        let tabs =
            |layout: &Layout| layout.slot_tabs("autopilot.engineering", "detail", &all, |tab| tab);
        assert_eq!(
            tabs(&layout),
            ["activity", "task", "stages", "changes", "memory", "ci", "terminal"]
        );
        layout.slots.insert(
            "autopilot.engineering/detail".into(),
            vec![
                "autopilot.engineering/memory".into(),
                "acme.kanban/cards".into(),
                "autopilot.engineering/activity".into(),
                "autopilot.engineering/gone".into(),
            ],
        );
        assert_eq!(tabs(&layout), ["memory", "activity"]);
        layout.slots.clear();
        assert_eq!(tabs(&layout), all);
    }

    #[test]
    fn another_plugins_tabs_in_a_slot_are_listed_apart_from_the_owners() {
        let mut config = WorkspaceConfig::default();
        config.plugins.push(InstalledPlugin {
            manifest: PluginManifest {
                id: "acme.kanban".into(),
                name: "Kanban".into(),
                contributes: vec![
                    PluginContribution {
                        id: "cards".into(),
                        kind: KIND_TAB.into(),
                        title: "Cards".into(),
                        ..Default::default()
                    },
                    PluginContribution {
                        id: "view".into(),
                        kind: KIND_VIEW.into(),
                        title: "Kanban".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            enabled: true,
            builtin: false,
            server: None,
            provides: Default::default(),
        });
        let slot = "autopilot.planning/tabs";
        assert_eq!(
            config.contributed_tabs(slot, "autopilot.planning"),
            [ContributedTab {
                reference: "autopilot.projects/settings".into(),
                title: "Project settings".into()
            }],
            "the Projects plugin's settings tab"
        );
        config.resolved.slots.get_mut(slot).unwrap().extend([
            "acme.kanban/cards".to_owned(),
            "acme.kanban/view".to_owned(),
            "acme.missing/tab".to_owned(),
        ]);
        assert_eq!(
            config.contributed_tabs(slot, "autopilot.planning"),
            [
                ContributedTab {
                    reference: "autopilot.projects/settings".into(),
                    title: "Project settings".into()
                },
                ContributedTab {
                    reference: "acme.kanban/cards".into(),
                    title: "Cards".into()
                }
            ],
            "only another plugin's tab contributions"
        );
    }

    #[test]
    fn a_window_starts_on_a_view_the_layout_still_has() {
        let layout = WorkspaceConfig::default().resolved;
        let start = |wanted| layout.start_view(wanted).map(|view| view.id.as_str());
        assert_eq!(start(Some("design")), Some("design"));
        assert_eq!(start(Some("gone")), Some("engineering"));
        assert_eq!(
            start(Some("settings")),
            Some("engineering"),
            "not a main view"
        );
        assert_eq!(start(None), Some("engineering"));
    }

    #[test]
    fn the_served_configuration_parses_and_names_a_missing_plugin() {
        let config: WorkspaceConfig = serde_json::from_str(
            r#"{
              "plugins": [{
                "manifest": {
                  "id": "acme.kanban", "name": "Kanban", "version": "0.1.0",
                  "source": { "kind": "git", "url": "https://example.test/k.git", "rev": "main" },
                  "contributes": [{ "id": "view", "kind": "view", "title": "Kanban" }]
                },
                "enabled": true, "builtin": false
              }],
              "layout": { "version": 1, "views": [], "defaultView": "x" },
              "resolved": {
                "version": 1,
                "views": [{ "id": "planning", "contribution": "acme.kanban/view", "placement": "main", "title": "Board" }],
                "defaultView": "planning", "slots": {}, "intents": { "task.open": "planning" }
              },
              "revision": 4
            }"#,
        )
        .expect("workspace");
        assert_eq!(config.revision, 4);
        let view = config.resolved.view("planning").unwrap();
        assert_eq!(config.view_title(view), "Board");
        assert_eq!(config.plugin_name(&view.contribution), "Kanban");
        assert_eq!(config.plugin_name("other.plugin/view"), "other.plugin");
        assert_eq!(
            config.plugins[0].manifest.source,
            PluginSource::Git {
                url: "https://example.test/k.git".into(),
                rev: "main".into()
            }
        );
    }

    #[test]
    fn a_configuration_from_a_newer_control_plane_still_loads() {
        let config: WorkspaceConfig = serde_json::from_str(
            r#"{
              "plugins": [{
                "manifest": {
                  "manifestVersion": 1, "id": "acme.future", "name": "Future", "version": "2.0.0",
                  "source": { "kind": "registry", "name": "acme/future" },
                  "client": { "crate": "acme-future", "sdk": 3, "features": ["gpu"] },
                  "marketplace": { "category": "boards" },
                  "requires": ["autopilot.planning"],
                  "contributes": [
                    { "id": "dock", "kind": "dock.item", "title": "Dock", "position": "left" }
                  ]
                },
                "enabled": true, "builtin": false, "verified": true
              }],
              "resolved": {
                "version": 1, "theme": "paper",
                "views": [
                  { "id": "planning", "contribution": "autopilot.planning/view", "placement": "main" },
                  { "id": "dock", "contribution": "acme.future/dock", "placement": "sidebar", "pinned": true }
                ],
                "defaultView": "planning", "slots": {}, "intents": {}
              },
              "revision": 2
            }"#,
        )
        .expect("workspace");
        let manifest = &config.plugins[0].manifest;
        assert_eq!(manifest.source, PluginSource::Other);
        assert_eq!(manifest.client.as_ref().map(|c| c.sdk), Some(3));
        assert_eq!(manifest.contributes[0].kind, "dock.item");
        assert_eq!(manifest.requires, ["autopilot.planning"]);
        let main: Vec<&str> = config
            .resolved
            .main_views()
            .map(|v| v.id.as_str())
            .collect();
        assert_eq!(
            main,
            ["planning"],
            "a placement this build lacks is not a main view"
        );
        assert_eq!(config.resolved.preferences_view(), None);
        let saved = serde_json::to_value(&config.resolved).expect("json");
        assert_eq!(
            saved["theme"], "paper",
            "fields this build does not know survive a save"
        );
        assert_eq!(saved["views"][1]["pinned"], true);
        assert_eq!(saved["views"][1]["placement"], "sidebar");
    }

    #[test]
    fn a_failed_server_half_is_explained_and_a_running_or_absent_one_is_not() {
        let plugin = |server: &str| -> InstalledPlugin {
            serde_json::from_str(&format!(
                r#"{{ "manifest": {{ "id": "acme.kanban" }}, "enabled": true, "builtin": false{server} }}"#
            ))
            .expect("plugin")
        };
        assert_eq!(plugin("").server_problem(), None);
        assert_eq!(
            plugin(r#", "server": { "state": "running" }"#).server_problem(),
            None
        );
        assert_eq!(
            plugin(r#", "server": { "state": "off" }"#).server_problem(),
            None
        );
        assert_eq!(
            plugin(r#", "server": { "state": "failed", "error": "no entry module" }"#)
                .server_problem(),
            Some("Its server code could not start: no entry module".to_owned())
        );
    }

    #[test]
    fn a_configuration_without_a_main_view_falls_back_to_the_built_in_one() {
        let empty = WorkspaceConfig {
            plugins: Vec::new(),
            layout: Layout::default(),
            resolved: Layout::default(),
            revision: 9,
        };
        assert_eq!(empty.usable(), WorkspaceConfig::default());
    }
}
