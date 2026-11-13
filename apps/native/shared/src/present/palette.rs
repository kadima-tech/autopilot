//! The sidebar's search and the command palette behind it, a port of the
//! former workbench `CommandPalette`: actions, then projects, then workstreams,
//! filtered by a case-insensitive substring of the label.

use crate::api::{Project, Workstream};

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
    AllWork,
    ProjectsOverview,
    Project(String),
    Workstream { id: String, project_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub id: String,
    pub label: String,
    /// The web's type column: Action, Project, View or Workstream.
    pub kind: &'static str,
    pub target: PaletteTarget,
}

/// Every item the palette can offer, in the web's order.
pub fn palette_items(projects: &[Project], workstreams: &[Workstream]) -> Vec<PaletteItem> {
    let item = |id: String, label: &str, kind, target| PaletteItem {
        id,
        label: label.to_owned(),
        kind,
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
            "all-work".into(),
            "All Work",
            "Project",
            PaletteTarget::AllWork,
        ),
        item(
            "all-projects".into(),
            "Projects overview",
            "View",
            PaletteTarget::ProjectsOverview,
        ),
    ];
    items.extend(projects.iter().map(|p| {
        item(
            format!("project-{}", p.id),
            &p.name,
            "Project",
            PaletteTarget::Project(p.id.clone()),
        )
    }));
    items.extend(workstreams.iter().filter(|w| !w.archived).map(|w| {
        item(
            format!("ws-{}", w.id),
            &w.title,
            "Workstream",
            PaletteTarget::Workstream {
                id: w.id.clone(),
                project_id: w.project_id.clone(),
            },
        )
    }));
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
        let items = palette_items(
            &[project("p1", "Autopilot")],
            &[workstream("w1", "Fix login", "p1"), archived],
        );
        let rows: Vec<_> = items.iter().map(|i| (i.label.as_str(), i.kind)).collect();
        assert_eq!(
            rows,
            [
                ("New task", "Action"),
                ("Capture a note", "Action"),
                ("All Work", "Project"),
                ("Projects overview", "View"),
                ("Autopilot", "Project"),
                ("Fix login", "Workstream"),
            ]
        );
        assert_eq!(
            items[5].target,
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
        let items = palette_items(&[project("p1", "Autopilot")], &workstreams);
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
    fn active_row_is_clamped() {
        assert_eq!(step_active(0, -1, 5), 0);
        assert_eq!(step_active(0, 1, 5), 1);
        assert_eq!(step_active(4, 1, 5), 4);
        assert_eq!(step_active(3, 1, 0), 0);
    }
}
