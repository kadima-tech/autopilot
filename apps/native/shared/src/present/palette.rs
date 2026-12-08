//! The sidebar's search and the command palette behind it, a port of the
//! former workbench `CommandPalette`: actions, then projects, then workstreams,
//! filtered by a case-insensitive substring of the label.

use crate::api::{Project, Workstream};
use crate::layout::{WorkspaceConfig, KIND_COMMAND, PALETTE_SLOT};

pub const SEARCH_PLACEHOLDER: &str = "Find anything…";
pub const PALETTE_PLACEHOLDER: &str = "Search workstreams, projects, actions…";
pub const NO_MATCHES: &str = "No matches.";
pub const NEW_TASK: &str = "New task";
pub const NEW_DESIGN: &str = "New design";
pub const PALETTE_LIMIT: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteTarget {
    NewTask,
    CaptureNote,
    /// Every sidebar and panel back to its default width in this project.
    ResetPanels,
    /// A plugin's command, by contribution reference.
    Command(String),
    Project(String),
    Workstream {
        id: String,
        project_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub id: String,
    pub label: String,
    /// The type column: Action, Project, View, Workstream or a command's group.
    pub kind: String,
    pub target: PaletteTarget,
}

/// A plugin's command as the palette lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteCommand {
    pub reference: String,
    pub title: String,
    pub group: Option<String>,
}

/// The commands the layout lists for the palette, in its order, with the
/// titles their manifests give. `has_code` says whether this build can run
/// one; a command it cannot run is not offered.
pub fn palette_commands(
    config: &WorkspaceConfig,
    has_code: impl Fn(&str) -> bool,
) -> Vec<PaletteCommand> {
    config
        .resolved
        .slot(PALETTE_SLOT)
        .iter()
        .filter(|reference| has_code(reference))
        .filter_map(|reference| {
            let (_, contribution) = config.contribution(reference)?;
            (contribution.kind == KIND_COMMAND).then(|| PaletteCommand {
                reference: reference.clone(),
                title: contribution.title.clone(),
                group: contribution.group.clone(),
            })
        })
        .collect()
}

/// Every item the palette can offer: the app's own actions, the plugins'
/// commands, then projects and workstreams.
pub fn palette_items(
    commands: &[PaletteCommand],
    projects: &[Project],
    workstreams: &[Workstream],
) -> Vec<PaletteItem> {
    let item = |id: String, label: &str, kind: &str, target| PaletteItem {
        id,
        label: label.to_owned(),
        kind: kind.to_owned(),
        target,
    };
    let mut items = vec![
        item(
            "new-task".into(),
            NEW_TASK,
            "Action",
            PaletteTarget::NewTask,
        ),
        item(
            "capture-note".into(),
            "Capture a note",
            "Action",
            PaletteTarget::CaptureNote,
        ),
        item(
            "reset-panels".into(),
            crate::panel_sizes::RESET_PANELS,
            "Action",
            PaletteTarget::ResetPanels,
        ),
    ];
    items.extend(commands.iter().map(|command| {
        item(
            format!("command-{}", command.reference),
            &command.title,
            command.group.as_deref().unwrap_or("Action"),
            PaletteTarget::Command(command.reference.clone()),
        )
    }));
    items.extend(projects.iter().map(|p| {
        item(
            format!("project-{}", p.id),
            &p.name,
            "Project",
            PaletteTarget::Project(p.id.clone()),
        )
    }));
    let workstream_item = |w: &Workstream, kind: &str| {
        item(
            format!("ws-{}", w.id),
            &w.title,
            kind,
            PaletteTarget::Workstream {
                id: w.id.clone(),
                project_id: w.project_id.clone(),
            },
        )
    };
    items.extend(workstreams.iter().filter(|w| !w.archived).map(|w| workstream_item(w, "Workstream")));
    items.extend(workstreams.iter().filter(|w| w.archived).map(|w| workstream_item(w, "Archived")));
    items
}

/// The first twelve items whose label contains the trimmed query.
pub fn filter_palette<'a>(items: &'a [PaletteItem], query: &str) -> Vec<&'a PaletteItem> {
    let needle = query.trim().to_lowercase();
    items
        .iter()
        .filter(|item| needle.is_empty() || item.label.to_lowercase().contains(&needle))
        .take(PALETTE_LIMIT)
        .collect()
}

/// ↓/↑ in the palette: clamped at both ends.
pub fn step_active(active: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    active.saturating_add_signed(delta).min(len - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str, name: &str) -> Project {
        Project {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        }
    }

    fn workstream(id: &str, title: &str, project: &str) -> Workstream {
        Workstream {
            id: id.into(),
            title: title.into(),
            project_id: project.into(),
            ..Default::default()
        }
    }

    #[test]
    fn items_follow_the_web_order() {
        let mut archived = workstream("w9", "Gone", "p1");
        archived.archived = true;
        let commands = palette_commands(&WorkspaceConfig::default(), |_| true);
        let items = palette_items(
            &commands,
            &[project("p1", "Autopilot")],
            &[workstream("w1", "Fix login", "p1"), archived],
        );
        let rows: Vec<_> = items
            .iter()
            .map(|i| (i.label.as_str(), i.kind.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("New task", "Action"),
                ("Capture a note", "Action"),
                ("Reset panel sizes", "Action"),
                ("All Work", "Project"),
                ("Projects overview", "View"),
                ("Autopilot", "Project"),
                ("Fix login", "Workstream"),
                ("Gone", "Archived"),
            ]
        );
        assert_eq!(
            items[6].target,
            PaletteTarget::Workstream {
                id: "w1".into(),
                project_id: "p1".into()
            }
        );
    }

    #[test]
    fn filter_is_a_trimmed_case_insensitive_substring() {
        let workstreams: Vec<_> = (0..20)
            .map(|n| workstream(&format!("w{n}"), &format!("Task {n}"), "p1"))
            .collect();
        let items = palette_items(&[], &[project("p1", "Autopilot")], &workstreams);
        assert_eq!(filter_palette(&items, "").len(), PALETTE_LIMIT);
        let labels: Vec<_> = filter_palette(&items, "  AUTO ")
            .iter()
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(labels, ["Autopilot"]);
        assert_eq!(filter_palette(&items, "task 1").len(), 11);
        assert!(filter_palette(&items, "nothing like it").is_empty());
    }

    #[test]
    fn the_palette_offers_the_commands_the_layout_lists_and_this_build_can_run() {
        let mut config = WorkspaceConfig::default();
        let titles = |config: &WorkspaceConfig, has: &dyn Fn(&str) -> bool| -> Vec<String> {
            palette_commands(config, has)
                .into_iter()
                .map(|command| command.title)
                .collect()
        };
        assert_eq!(
            titles(&config, &|_| true),
            ["All Work", "Projects overview"]
        );
        assert_eq!(
            titles(&config, &|reference| reference
                .starts_with("autopilot.projects/")),
            ["Projects overview"],
            "no code here for the other"
        );
        config.resolved.slots.insert(
            PALETTE_SLOT.into(),
            vec!["autopilot.projects/portfolio".into()],
        );
        assert_eq!(titles(&config, &|_| true), ["Projects overview"]);
        config
            .resolved
            .slots
            .insert(PALETTE_SLOT.into(), vec!["autopilot.planning/view".into()]);
        assert!(
            titles(&config, &|_| true).is_empty(),
            "a view is not a command"
        );
    }

    #[test]
    fn active_row_is_clamped() {
        assert_eq!(step_active(0, -1, 5), 0);
        assert_eq!(step_active(0, 1, 5), 1);
        assert_eq!(step_active(4, 1, 5), 4);
        assert_eq!(step_active(3, 1, 0), 0);
    }
}
