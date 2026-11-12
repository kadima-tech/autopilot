//! The explicit open-project set behind the top bar's project tabs.
//!
//! A tab means "the user opened this project", not "this project exists". The
//! set is navigation state only: opening or closing a tab never writes to a
//! project, starts or stops work, or changes what another person sees. The
//! full catalog stays reachable through the switcher regardless.

use crate::api::{Project, Workstream};

/// Statuses with work the user has not finished. A tab that belongs to one of
/// these must not disappear silently.
const IN_FLIGHT: [&str; 5] = [
    "queued",
    "running",
    "needs_action",
    "ready_for_review",
    "ready_to_merge",
];

/// The user's open projects, in tab order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenProjects {
    ids: Vec<String>,
}

impl OpenProjects {
    /// Build a set from persisted ids, dropping duplicates while preserving
    /// the recorded order.
    pub fn from_ids(ids: impl IntoIterator<Item = String>) -> Self {
        let mut open = Self::default();
        for id in ids {
            open.open(id);
        }
        open
    }

    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|open| open == id)
    }

    /// Open a project at the end of the strip. `true` when the set changed.
    pub fn open(&mut self, id: impl Into<String>) -> bool {
        let id = id.into();
        if self.contains(&id) {
            return false;
        }
        self.ids.push(id);
        true
    }

    /// Close a project's tab. `true` when it was open.
    ///
    /// This only edits the set; the project and its work are untouched.
    pub fn close(&mut self, id: &str) -> bool {
        let before = self.ids.len();
        self.ids.retain(|open| open != id);
        self.ids.len() != before
    }

    /// Drop ids that are no longer in the catalog. `true` when the set
    /// changed.
    pub fn retain_known(&mut self, projects: &[Project]) -> bool {
        let before = self.ids.len();
        self.ids
            .retain(|id| projects.iter().any(|project| &project.id == id));
        self.ids.len() != before
    }

    /// The open projects in tab order, skipping ids that are not in the
    /// catalog.
    pub fn projects<'a>(&self, projects: &'a [Project]) -> Vec<&'a Project> {
        self.ids
            .iter()
            .filter_map(|id| projects.iter().find(|project| &project.id == id))
            .collect()
    }

    /// Every catalog project for the switcher, in catalog order, with its
    /// open state. `query` narrows the list with the same name, organisation,
    /// slug and repository matching as the project filter.
    pub fn switcher<'a>(&self, projects: &'a [Project], query: &str) -> Vec<SwitcherItem<'a>> {
        super::projects::filter_projects(
            projects,
            &super::projects::ProjectFilters {
                query: query.to_owned(),
                ..Default::default()
            },
            &[],
        )
        .into_iter()
        .map(|project| SwitcherItem {
            project,
            open: self.contains(&project.id),
        })
        .collect()
    }
}

/// One row of the project switcher.
#[derive(Debug, Clone, Copy)]
pub struct SwitcherItem<'a> {
    pub project: &'a Project,
    pub open: bool,
}

/// What closing a project's tab would hide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseGuard {
    /// No running or active work.
    Clear,
    /// The control plane or the workstream list knows about running work.
    Running {
        workstreams: usize,
        workspaces: usize,
    },
    /// The project is marked active but the snapshot does not say why, which
    /// is still enough to warn rather than hide it silently.
    Unknown,
}

impl CloseGuard {
    pub fn blocks(&self) -> bool {
        !matches!(self, CloseGuard::Clear)
    }

    /// The dialog body. It always points at the two ways back to the work.
    pub fn message(&self, project_name: &str) -> String {
        match self {
            CloseGuard::Clear => format!("{project_name} has no running work."),
            CloseGuard::Running {
                workstreams,
                workspaces,
            } => {
                let mut parts = Vec::new();
                if *workstreams > 0 {
                    parts.push(format!(
                        "{workstreams} active workstream{}",
                        if *workstreams == 1 { "" } else { "s" }
                    ));
                }
                if *workspaces > 0 {
                    parts.push(format!(
                        "{workspaces} open Conductor workspace{}",
                        if *workspaces == 1 { "" } else { "s" }
                    ));
                }
                format!(
                    "{project_name} still has {}. Closing this tab only removes it from the bar: nothing is stopped, cancelled or archived, and the project stays in Open project and All Work.",
                    parts.join(" and ")
                )
            }
            CloseGuard::Unknown => format!(
                "{project_name} is marked active by the control plane, but its running work is not in this snapshot. Closing this tab does not stop it; the project stays in Open project and All Work."
            ),
        }
    }
}

/// Whether closing this project's tab needs a warning.
pub fn close_guard(project: &Project, workstreams: &[Workstream]) -> CloseGuard {
    let in_flight = workstreams
        .iter()
        .filter(|ws| {
            ws.project_id == project.id && !ws.archived && IN_FLIGHT.contains(&ws.status.as_str())
        })
        .count();
    let known = in_flight.max(project.active_workstreams.max(0) as usize);
    let workspaces = project.open_workspaces.max(0) as usize;
    if known > 0 || workspaces > 0 {
        CloseGuard::Running {
            workstreams: known,
            workspaces,
        }
    } else if project.active {
        // The server says the project is active (often an open Conductor
        // workspace) without a count this snapshot can name.
        CloseGuard::Unknown
    } else {
        CloseGuard::Clear
    }
}

/// Split the open tabs into the ones the strip shows and the ones behind its
/// overflow control. Order is preserved, and `max` is the strip's capacity
/// when there is nothing to overflow.
pub fn tab_layout<T>(open: &[T], max: usize) -> (&[T], &[T]) {
    let max = max.max(1);
    if open.len() <= max {
        (open, &[])
    } else {
        open.split_at(max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str) -> Project {
        Project {
            id: id.into(),
            name: format!("{id} project"),
            slug: id.into(),
            ..Default::default()
        }
    }

    fn project_with(
        id: &str,
        active: bool,
        active_workstreams: i64,
        open_workspaces: i64,
    ) -> Project {
        Project {
            active,
            active_workstreams,
            open_workspaces,
            ..project(id)
        }
    }

    fn ws(id: &str, project: &str, status: &str) -> Workstream {
        Workstream {
            id: id.into(),
            project_id: project.into(),
            status: status.into(),
            ..Default::default()
        }
    }

    fn ids(projects: &[&Project]) -> Vec<String> {
        projects.iter().map(|p| p.id.clone()).collect()
    }

    #[test]
    fn opening_appends_once_and_closing_removes_only_the_tab() {
        let mut open = OpenProjects::default();
        assert!(open.is_empty());
        assert!(open.open("web"));
        assert!(open.open("api"));
        assert!(!open.open("web"), "opening an open project is a no-op");
        assert_eq!(open.ids(), ["web", "api"]);

        assert!(open.close("web"));
        assert!(!open.close("web"));
        assert_eq!(open.ids(), ["api"]);
        assert!(!open.contains("web"));
    }

    #[test]
    fn persisted_ids_keep_their_order_and_drop_duplicates() {
        let open = OpenProjects::from_ids(["b".to_owned(), "a".to_owned(), "b".to_owned()]);
        assert_eq!(open.ids(), ["b", "a"]);
        assert_eq!(
            open,
            OpenProjects::from_ids(["b".to_owned(), "a".to_owned()])
        );
    }

    #[test]
    fn resolving_keeps_the_open_order_and_skips_vanished_projects() {
        let catalog = [project("a"), project("b"), project("c")];
        let open = OpenProjects::from_ids(["c".to_owned(), "gone".to_owned(), "a".to_owned()]);
        assert_eq!(ids(&open.projects(&catalog)), ["c", "a"]);

        let mut open = open;
        assert!(open.retain_known(&catalog));
        assert_eq!(open.ids(), ["c", "a"]);
        assert!(!open.retain_known(&catalog));
    }

    #[test]
    fn the_switcher_lists_every_project_and_marks_the_open_ones() {
        let catalog = [project("a"), project("b"), project("c")];
        let open = OpenProjects::from_ids(["b".to_owned()]);
        let items = open.switcher(&catalog, "");
        assert_eq!(items.len(), 3, "an unopened project is still reachable");
        assert!(items
            .iter()
            .any(|item| item.project.id == "a" && !item.open));
        assert!(items.iter().any(|item| item.project.id == "b" && item.open));
        assert!(items
            .iter()
            .any(|item| item.project.id == "c" && !item.open));
    }

    #[test]
    fn the_switcher_searches_names_organisations_and_repositories() {
        let mut api = project_with("api", false, 0, 0);
        api.organization = Some("kadima-tech".into());
        api.repositories = vec![crate::api::Repository {
            id: "r".into(),
            name: "billing-service".into(),
            ..Default::default()
        }];
        let catalog = [api, project("notes")];
        let open = OpenProjects::default();
        let found = |query: &str| {
            open.switcher(&catalog, query)
                .iter()
                .map(|item| item.project.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(found(""), ["api", "notes"]);
        assert_eq!(found("kadima"), ["api"]);
        assert_eq!(found("BILLING"), ["api"]);
        assert!(found("nothing").is_empty());
    }

    #[test]
    fn an_idle_project_closes_without_a_warning() {
        let idle = project_with("idle", false, 0, 0);
        assert_eq!(close_guard(&idle, &[]), CloseGuard::Clear);
        assert_eq!(
            close_guard(&idle, &[ws("done", "idle", "done")]),
            CloseGuard::Clear
        );
        assert!(!close_guard(&idle, &[]).blocks());
    }

    #[test]
    fn running_work_blocks_a_silent_close() {
        let project = project_with("busy", true, 1, 0);
        assert_eq!(
            close_guard(&project, &[ws("run", "busy", "running")]),
            CloseGuard::Running {
                workstreams: 1,
                workspaces: 0
            }
        );
        assert!(close_guard(&project, &[]).blocks());
        assert!(close_guard(&project, &[])
            .message("Busy")
            .contains("Open project and All Work"));
    }

    #[test]
    fn queued_review_and_workspace_work_also_warns() {
        let idle = project_with("p", false, 0, 0);
        for status in [
            "queued",
            "needs_action",
            "ready_for_review",
            "ready_to_merge",
        ] {
            assert!(
                close_guard(&idle, &[ws("w", "p", status)]).blocks(),
                "{status} is still work"
            );
        }
        let conductor = project_with("p", false, 0, 2);
        assert_eq!(
            close_guard(&conductor, &[]),
            CloseGuard::Running {
                workstreams: 0,
                workspaces: 2
            }
        );
    }

    #[test]
    fn unknown_activity_still_warns() {
        let active = project_with("maybe", true, 0, 0);
        assert_eq!(close_guard(&active, &[]), CloseGuard::Unknown);
        assert!(close_guard(&active, &[])
            .message("Maybe")
            .contains("active"));
    }

    #[test]
    fn tabs_follow_their_order_and_split_at_the_overflow_point() {
        let catalog = [project("a"), project("b"), project("c"), project("d")];
        let (visible, overflow) = tab_layout(&catalog, 3);
        assert_eq!(ids(&visible.iter().collect::<Vec<_>>()), ["a", "b", "c"]);
        assert_eq!(ids(&overflow.iter().collect::<Vec<_>>()), ["d"]);

        let (visible, overflow) = tab_layout(&catalog, 8);
        assert_eq!(visible.len(), 4);
        assert!(overflow.is_empty());

        let empty: [Project; 0] = [];
        let (visible, overflow) = tab_layout(&empty, 4);
        assert!(visible.is_empty());
        assert!(overflow.is_empty());
    }
}
