//! Editing the saved layout: what can be placed, and the changes the Layout
//! settings make before sending `layout.save`. Every function works on the
//! layout as saved ([`WorkspaceConfig::layout`]), never the resolved one, so a
//! view kept for a disabled plugin survives an unrelated edit.

use crate::layout::{
    contribution_ref, Layout, LayoutView, PluginManifest, WorkspaceConfig, KIND_COMMAND, KIND_VIEW,
    KIND_WIDGETS, PALETTE_SLOT, PLACEMENT_MAIN,
};
use std::collections::BTreeSet;

/// A view contribution the layout can place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewChoice {
    pub reference: String,
    pub title: String,
    /// The plugin's name, to tell two views with the same title apart.
    pub plugin: String,
}

impl ViewChoice {
    /// The choice in a list: the view's title, with its plugin when the two
    /// differ.
    pub fn label(&self) -> String {
        if self.title == self.plugin {
            self.title.clone()
        } else {
            format!("{} ({})", self.title, self.plugin)
        }
    }
}

/// Whether this computer lacks the code for something a plugin contributes
/// to the client. `has` answers for one contribution, by kind and reference;
/// kinds the client does not render are not asked about.
pub fn missing_here(manifest: &PluginManifest, has: impl Fn(&str, &str) -> bool) -> bool {
    manifest
        .contributes
        .iter()
        .filter(|contribution| CLIENT_KINDS.contains(&contribution.kind.as_str()))
        .any(|contribution| {
            !has(
                &contribution.kind,
                &contribution_ref(&manifest.id, &contribution.id),
            )
        })
}

/// The contribution kinds the native client has code for. A view's own tabs
/// are part of the view, so `tab` is asked about only for other plugins'.
const CLIENT_KINDS: [&str; 3] = [KIND_VIEW, KIND_COMMAND, KIND_WIDGETS];

/// Every view an enabled plugin provides.
pub fn view_choices(config: &WorkspaceConfig) -> Vec<ViewChoice> {
    config
        .plugins
        .iter()
        .filter(|plugin| plugin.enabled)
        .flat_map(|plugin| {
            plugin
                .manifest
                .contributes
                .iter()
                .filter(|contribution| contribution.kind == KIND_VIEW)
                .map(|contribution| ViewChoice {
                    reference: contribution_ref(&plugin.manifest.id, &contribution.id),
                    title: contribution.title.clone(),
                    plugin: plugin.manifest.name.clone(),
                })
        })
        .collect()
}

/// One thing that can fill a slot, and whether the layout shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotEntry {
    pub reference: String,
    pub title: String,
    pub shown: bool,
    /// Hiding it would leave the slot's own view without a tab.
    pub required: bool,
}

/// A slot and everything that can fill it: what the layout shows first, in
/// its order, then what it leaves out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotChoices {
    pub slot: String,
    pub label: String,
    pub entries: Vec<SlotEntry>,
}

fn owner(reference: &str) -> &str {
    reference.split('/').next().unwrap_or(reference)
}

/// What a slot is called in the settings: the palette by name, a view's slot
/// by its plugin and slot id.
fn slot_label(config: &WorkspaceConfig, slot: &str) -> String {
    if slot == PALETTE_SLOT {
        return "Command palette".to_owned();
    }
    let name = config
        .plugins
        .iter()
        .find(|plugin| plugin.manifest.id == owner(slot))
        .map(|plugin| plugin.manifest.name.clone())
        .unwrap_or_else(|| owner(slot).to_owned());
    match slot.split_once('/') {
        Some((_, id)) => format!("{name} {id}"),
        None => name,
    }
}

/// The entries the layout shows in `slot`, in order. A slot whose owner's
/// tabs are all unlisted shows every one of them (`Layout::slot_tabs`), so
/// those come first here too, ahead of what other plugins add.
fn shown_entries(
    config: &WorkspaceConfig,
    slot: &str,
    candidates: &[(String, String)],
) -> Vec<String> {
    let listed: Vec<String> = config
        .layout
        .slot(slot)
        .iter()
        .filter(|reference| {
            candidates
                .iter()
                .any(|(candidate, _)| candidate == *reference)
        })
        .cloned()
        .collect();
    let owned = |reference: &String| owner(reference) == owner(slot);
    if slot == PALETTE_SLOT || listed.iter().any(owned) {
        return listed;
    }
    candidates
        .iter()
        .map(|(reference, _)| reference.clone())
        .filter(owned)
        .chain(listed)
        .collect()
}

/// Every slot an enabled plugin's contributions name, with its candidates.
pub fn slot_choices(config: &WorkspaceConfig) -> Vec<SlotChoices> {
    let mut slots: Vec<String> = Vec::new();
    let mut candidates: Vec<(String, String, String)> = Vec::new();
    for plugin in config.plugins.iter().filter(|plugin| plugin.enabled) {
        for contribution in &plugin.manifest.contributes {
            let Some(slot) = &contribution.slot else {
                continue;
            };
            if !slots.contains(slot) {
                slots.push(slot.clone());
            }
            candidates.push((
                slot.clone(),
                contribution_ref(&plugin.manifest.id, &contribution.id),
                contribution.title.clone(),
            ));
        }
    }
    slots
        .into_iter()
        .map(|slot| {
            let own: Vec<(String, String)> = candidates
                .iter()
                .filter(|(target, _, _)| *target == slot)
                .map(|(_, reference, title)| (reference.clone(), title.clone()))
                .collect();
            let shown = shown_entries(config, &slot, &own);
            let owned_shown = shown
                .iter()
                .filter(|reference| owner(reference) == owner(&slot))
                .count();
            let title = |reference: &String| {
                own.iter()
                    .find(|(candidate, _)| candidate == reference)
                    .map(|(_, title)| title.clone())
                    .unwrap_or_default()
            };
            let entries = shown
                .iter()
                .map(|reference| SlotEntry {
                    title: title(reference),
                    shown: true,
                    required: slot != PALETTE_SLOT
                        && owner(reference) == owner(&slot)
                        && owned_shown == 1,
                    reference: reference.clone(),
                })
                .chain(
                    own.iter()
                        .filter(|(reference, _)| !shown.contains(reference))
                        .map(|(reference, title)| SlotEntry {
                            reference: reference.clone(),
                            title: title.clone(),
                            shown: false,
                            required: false,
                        }),
                )
                .collect();
            SlotChoices {
                label: slot_label(config, &slot),
                slot,
                entries,
            }
        })
        .collect()
}

fn shown_in(choices: &SlotChoices) -> Vec<String> {
    choices
        .entries
        .iter()
        .filter(|entry| entry.shown)
        .map(|entry| entry.reference.clone())
        .collect()
}

/// Show or hide one entry of a slot. The slot's list is written out in full,
/// so what was shown by default stays shown.
pub fn set_slot_entry(layout: &mut Layout, choices: &SlotChoices, reference: &str, shown: bool) {
    let mut entries = shown_in(choices);
    entries.retain(|entry| entry != reference);
    if shown {
        entries.push(reference.to_owned());
    }
    layout.slots.insert(choices.slot.clone(), entries);
}

/// Move a shown entry one place earlier (`-1`) or later (`1`).
pub fn move_slot_entry(layout: &mut Layout, choices: &SlotChoices, reference: &str, delta: isize) {
    let mut entries = shown_in(choices);
    let Some(from) = entries.iter().position(|entry| entry == reference) else {
        return;
    };
    let Some(to) = from
        .checked_add_signed(delta.signum())
        .filter(|to| *to < entries.len())
    else {
        return;
    };
    entries.swap(from, to);
    layout.slots.insert(choices.slot.clone(), entries);
}

fn main_positions(layout: &Layout) -> Vec<usize> {
    layout
        .views
        .iter()
        .enumerate()
        .filter(|(_, view)| view.placement == PLACEMENT_MAIN)
        .map(|(ix, _)| ix)
        .collect()
}

/// Move a main-window view one place earlier (`-1`) or later (`1`) among the
/// main-window views.
pub fn move_view(layout: &mut Layout, id: &str, delta: isize) {
    let main = main_positions(layout);
    let Some(at) = main.iter().position(|ix| layout.views[*ix].id == id) else {
        return;
    };
    let Some(to) = at
        .checked_add_signed(delta.signum())
        .filter(|to| *to < main.len())
    else {
        return;
    };
    layout.views.swap(main[at], main[to]);
}

/// Whether a view can be removed: the main window keeps at least one.
pub fn can_remove_view(layout: &Layout, id: &str) -> bool {
    let main = main_positions(layout);
    main.len() > 1 && main.iter().any(|ix| layout.views[*ix].id == id)
}

/// Take a view out of the main window. Intents it received are dropped (the
/// control plane hands each to another view that handles it), and the
/// default moves on if this was it.
pub fn remove_view(layout: &mut Layout, id: &str) {
    if !can_remove_view(layout, id) {
        return;
    }
    layout.views.retain(|view| view.id != id);
    layout.intents.retain(|_, view| view != id);
    if layout.default_view == id {
        if let Some(first) = main_positions(layout).first() {
            layout.default_view = layout.views[*first].id.clone();
        }
    }
}

/// Put another contribution behind a view. Its id, place and shortcut stay,
/// so links, the saved view and muscle memory still land there.
pub fn set_view_contribution(layout: &mut Layout, id: &str, reference: &str) {
    if let Some(view) = layout.views.iter_mut().find(|view| view.id == id) {
        view.contribution = reference.to_owned();
    }
}

pub fn set_default_view(layout: &mut Layout, id: &str) {
    if main_positions(layout)
        .iter()
        .any(|ix| layout.views[*ix].id == id)
    {
        layout.default_view = id.to_owned();
    }
}

/// Add a view for `reference` at the end of the main window and return its
/// id: the contribution's plugin, shortened, made unique. The intents it
/// handles that no view receives yet are routed to it.
pub fn add_view(layout: &mut Layout, config: &WorkspaceConfig, reference: &str) -> Option<String> {
    let (_, contribution) = config.contribution(reference)?;
    if contribution.kind != KIND_VIEW {
        return None;
    }
    let taken: BTreeSet<&str> = layout.views.iter().map(|view| view.id.as_str()).collect();
    let base = owner(reference).rsplit('.').next().unwrap_or("view");
    let id = std::iter::once(base.to_owned())
        .chain((2..).map(|n| format!("{base}-{n}")))
        .find(|candidate| !taken.contains(candidate.as_str()))?;
    for intent in &contribution.handles {
        layout
            .intents
            .entry(intent.clone())
            .or_insert_with(|| id.clone());
    }
    layout.views.push(LayoutView::main(id.clone(), reference));
    Some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{InstalledPlugin, PluginContribution, KIND_TAB};

    fn config() -> WorkspaceConfig {
        let mut config = WorkspaceConfig::default();
        config.plugins.push(InstalledPlugin {
            manifest: PluginManifest {
                id: "acme.kanban".into(),
                name: "Kanban".into(),
                contributes: vec![
                    PluginContribution {
                        id: "view".into(),
                        kind: KIND_VIEW.into(),
                        title: "Kanban".into(),
                        handles: vec!["task.open".into(), "cards.open".into()],
                        ..Default::default()
                    },
                    PluginContribution {
                        id: "cards".into(),
                        kind: KIND_TAB.into(),
                        title: "Cards".into(),
                        slot: Some("autopilot.planning/tabs".into()),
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
        config
    }

    fn main_ids(layout: &Layout) -> Vec<&str> {
        layout.main_views().map(|view| view.id.as_str()).collect()
    }

    fn slot<'a>(choices: &'a [SlotChoices], slot: &str) -> &'a SlotChoices {
        choices.iter().find(|c| c.slot == slot).expect("slot")
    }

    #[test]
    fn views_move_among_the_main_window_views_only() {
        let mut layout = config().layout;
        move_view(&mut layout, "planning", -1);
        assert_eq!(
            main_ids(&layout),
            ["engineering", "planning", "design", "projects"]
        );
        move_view(&mut layout, "engineering", -1);
        move_view(&mut layout, "projects", 1);
        move_view(&mut layout, "settings", -1);
        assert_eq!(
            main_ids(&layout),
            ["engineering", "planning", "design", "projects"]
        );
        assert_eq!(layout.views.last().map(|v| v.id.as_str()), Some("settings"));
    }

    #[test]
    fn removing_a_view_moves_the_default_on_and_keeps_one_view() {
        let mut layout = config().layout;
        remove_view(&mut layout, "engineering");
        assert_eq!(main_ids(&layout), ["design", "planning", "projects"]);
        assert_eq!(layout.default_view, "design");
        assert_eq!(layout.intents.get("workstream.open"), None);
        remove_view(&mut layout, "design");
        remove_view(&mut layout, "planning");
        assert!(!can_remove_view(&layout, "projects"));
        remove_view(&mut layout, "projects");
        assert_eq!(main_ids(&layout), ["projects"]);
        assert!(
            !can_remove_view(&layout, "settings"),
            "not a main-window view"
        );
    }

    #[test]
    fn swapping_a_views_contribution_keeps_its_id_place_and_shortcut() {
        let mut layout = config().layout;
        set_view_contribution(&mut layout, "planning", "acme.kanban/view");
        let view = layout.view("planning").expect("view");
        assert_eq!(view.contribution, "acme.kanban/view");
        assert_eq!(view.shortcut.as_deref(), Some("cmd-2"));
        assert_eq!(
            main_ids(&layout),
            ["engineering", "design", "planning", "projects"]
        );
        assert_eq!(
            layout.intents.get("task.open").map(String::as_str),
            Some("planning")
        );
    }

    #[test]
    fn an_added_view_gets_a_unique_id_and_only_unrouted_intents() {
        let config = config();
        let mut layout = config.layout.clone();
        assert_eq!(
            add_view(&mut layout, &config, "acme.kanban/view").as_deref(),
            Some("kanban")
        );
        assert_eq!(
            add_view(&mut layout, &config, "acme.kanban/view").as_deref(),
            Some("kanban-2")
        );
        assert_eq!(
            layout.intents.get("task.open").map(String::as_str),
            Some("planning")
        );
        assert_eq!(
            layout.intents.get("cards.open").map(String::as_str),
            Some("kanban")
        );
        assert_eq!(
            add_view(&mut layout, &config, "acme.kanban/cards"),
            None,
            "a tab is not a view"
        );
        set_default_view(&mut layout, "kanban");
        assert_eq!(layout.default_view, "kanban");
        set_default_view(&mut layout, "settings");
        assert_eq!(layout.default_view, "kanban");
    }

    #[test]
    fn the_choices_list_every_view_an_enabled_plugin_provides() {
        let mut config = config();
        let titles = |config: &WorkspaceConfig| -> Vec<String> {
            view_choices(config).into_iter().map(|c| c.title).collect()
        };
        assert_eq!(
            titles(&config),
            [
                "Engineering",
                "Design",
                "Planning",
                "Projects",
                "Settings",
                "Kanban"
            ]
        );
        config.plugins.last_mut().unwrap().enabled = false;
        assert!(!titles(&config).contains(&"Kanban".to_owned()));
    }

    #[test]
    fn a_plugin_is_missing_here_when_this_build_lacks_one_of_its_client_parts() {
        let config = config();
        let kanban = &config.plugins.last().unwrap().manifest;
        assert!(missing_here(kanban, |_, _| false));
        assert!(!missing_here(kanban, |kind, reference| {
            kind == KIND_VIEW && reference == "acme.kanban/view"
        }));
        let choice = &view_choices(&config)[5];
        assert_eq!(choice.label(), "Kanban");
        assert_eq!(
            ViewChoice {
                plugin: "Acme".into(),
                ..choice.clone()
            }
            .label(),
            "Kanban (Acme)"
        );
    }

    #[test]
    fn a_slot_lists_what_is_shown_then_what_is_left_out() {
        let config = config();
        let choices = slot_choices(&config);
        let planning = slot(&choices, "autopilot.planning/tabs");
        assert_eq!(planning.label, "Planning tabs");
        let rows: Vec<(&str, bool)> = planning
            .entries
            .iter()
            .map(|entry| (entry.title.as_str(), entry.shown))
            .collect();
        assert_eq!(
            rows,
            [
                ("Conversation", true),
                ("Breakouts", true),
                ("Board", true),
                ("Notes", true),
                ("Memory", true),
                ("MCPs", true),
                ("Terminal", true),
                ("Project settings", true),
                ("Cards", false),
            ]
        );
        assert_eq!(slot(&choices, PALETTE_SLOT).label, "Command palette");
    }

    #[test]
    fn showing_hiding_and_moving_write_the_slot_out_in_full() {
        let mut config = config();
        let tabs = "autopilot.planning/tabs";
        let edit = |config: &mut WorkspaceConfig, change: &dyn Fn(&mut Layout, &SlotChoices)| {
            let choices = slot_choices(config);
            change(&mut config.layout, slot(&choices, tabs));
        };
        edit(&mut config, &|layout, choices| {
            set_slot_entry(layout, choices, "acme.kanban/cards", true)
        });
        edit(&mut config, &|layout, choices| {
            set_slot_entry(layout, choices, "autopilot.planning/notes", false)
        });
        edit(&mut config, &|layout, choices| {
            move_slot_entry(layout, choices, "autopilot.planning/board", -1)
        });
        edit(&mut config, &|layout, choices| {
            move_slot_entry(layout, choices, "acme.kanban/cards", 1)
        });
        assert_eq!(
            config.layout.slot(tabs),
            [
                "autopilot.planning/conversation",
                "autopilot.planning/board",
                "autopilot.planning/breakouts",
                "autopilot.planning/memory",
                "autopilot.planning/mcps",
                "autopilot.planning/terminal",
                "autopilot.projects/settings",
                "acme.kanban/cards",
            ],
            "one place earlier is applied; a move past the end is ignored"
        );
    }

    #[test]
    fn a_views_last_own_tab_cannot_be_hidden_but_the_palette_can_be_emptied() {
        let mut config = config();
        let tabs = "autopilot.planning/tabs";
        config.layout.slots.insert(
            tabs.into(),
            vec![
                "autopilot.planning/board".into(),
                "acme.kanban/cards".into(),
            ],
        );
        let choices = slot_choices(&config);
        let required: Vec<(&str, bool)> = slot(&choices, tabs)
            .entries
            .iter()
            .filter(|entry| entry.shown)
            .map(|entry| (entry.title.as_str(), entry.required))
            .collect();
        assert_eq!(required, [("Board", true), ("Cards", false)]);
        assert!(slot(&choices, PALETTE_SLOT)
            .entries
            .iter()
            .all(|entry| !entry.required));
    }

    #[test]
    fn a_slot_with_only_another_plugins_tab_listed_still_shows_the_owners() {
        let mut config = config();
        let tabs = "autopilot.planning/tabs";
        config
            .layout
            .slots
            .insert(tabs.into(), vec!["acme.kanban/cards".into()]);
        let choices = slot_choices(&config);
        let shown: Vec<&str> = slot(&choices, tabs)
            .entries
            .iter()
            .filter(|entry| entry.shown)
            .map(|entry| entry.title.as_str())
            .collect();
        assert_eq!(
            shown,
            [
                "Conversation",
                "Breakouts",
                "Board",
                "Notes",
                "Memory",
                "MCPs",
                "Terminal",
                "Cards"
            ]
        );
    }
}
