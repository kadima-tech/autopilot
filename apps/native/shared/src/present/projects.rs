//! Project tabs as a filter, a port of `filterProjects` / `visibleProjects`
//! / `visibleWorkstreams` in `apps/web/src/lib/store.ts` and the
//! organisation list in `ProjectTabs.tsx`.
//!
//! "Active" is the server's word (`Project::active`) or in-flight work; the
//! UI never invents another definition.

use crate::api::{Project, Workstream};

/// Statuses that make a project count as active without the server's flag.
const IN_FLIGHT: [&str; 5] = [
    "queued",
    "running",
    "needs_action",
    "ready_for_review",
    "ready_to_merge",
];

/// The persisted tab filters (`ProjectFilters`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectFilters {
    /// Empty means every organisation; several may be selected.
    pub organizations: Vec<String>,
    pub active_only: bool,
    pub query: String,
}

/// Which tab is selected: All Work or one project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ProjectScope {
    #[default]
    All,
    Project(String),
}

impl ProjectScope {
    pub fn project_id(&self) -> Option<&str> {
        match self {
            ProjectScope::All => None,
            ProjectScope::Project(id) => Some(id),
        }
    }

    /// The scope to keep once `visible` changes: a project whose tab was
    /// filtered away falls back to All Work, as the web store does.
    pub fn resolve(self, visible: &[&Project]) -> ProjectScope {
        match &self {
            ProjectScope::Project(id) if !visible.iter().any(|p| &p.id == id) => ProjectScope::All,
            _ => self,
        }
    }
}

/// The projects whose tabs pass `filters`, in the order given.
pub fn filter_projects<'a>(
    projects: &'a [Project],
    filters: &ProjectFilters,
    workstreams: &[Workstream],
) -> Vec<&'a Project> {
    let query = filters.query.trim().to_lowercase();
    // An organisation that disappeared from the catalog must not silently hide
    // every tab.
    let org_filter_active = filters
        .organizations
        .iter()
        .any(|org| projects.iter().any(|p| p.organization_label() == org));

    projects
        .iter()
        .filter(|project| {
            if filters.active_only {
                let in_flight = workstreams.iter().any(|ws| {
                    ws.project_id == project.id && IN_FLIGHT.contains(&ws.status.as_str())
                });
                if !project.active && !in_flight {
                    return false;
                }
            }
            if org_filter_active
                && !filters
                    .organizations
                    .iter()
                    .any(|org| org == project.organization_label())
            {
                return false;
            }
            if !query.is_empty() {
                let repositories: Vec<&str> = project
                    .repositories
                    .iter()
                    .map(|repo| repo.name.as_str())
                    .collect();
                let haystack = format!(
                    "{} {} {} {}",
                    project.name,
                    project.organization_label(),
                    project.slug,
                    repositories.join(" ")
                )
                .to_lowercase();
                if !haystack.contains(&query) {
                    return false;
                }
            }
            true
        })
        .collect()
}

/// The workstreams the lists show: those in a visible project, narrowed to
/// the selected one.
pub fn project_filter<'a>(
    workstreams: &'a [Workstream],
    projects: &[Project],
    filters: &ProjectFilters,
    scope: &ProjectScope,
) -> Vec<&'a Workstream> {
    let visible = filter_projects(projects, filters, workstreams);
    workstreams
        .iter()
        .filter(|ws| visible.iter().any(|p| p.id == ws.project_id))
        .filter(|ws| scope.project_id().is_none_or(|id| ws.project_id == id))
        .collect()
}

/// Organisations with their project counts, alphabetically (the filter menu).
pub fn organizations(projects: &[Project]) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for project in projects {
        let org = project.organization_label();
        match counts.iter_mut().find(|(name, _)| name == org) {
            Some((_, count)) => *count += 1,
            None => counts.push((org.to_owned(), 1)),
        }
    }
    // localeCompare in the web: case folds before code points.
    counts.sort_by(|a, b| {
        a.0.to_lowercase()
            .cmp(&b.0.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Repository;

    fn project(id: &str, org: Option<&str>, active: bool) -> Project {
        Project {
            id: id.into(),
            name: format!("{id} name"),
            slug: id.into(),
            organization: org.map(str::to_owned),
            active,
            ..Default::default()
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

    fn catalog() -> Vec<Project> {
        let mut api = project("api", Some("kadima-tech"), false);
        api.repositories = vec![Repository {
            id: "r".into(),
            name: "billing-service".into(),
            ..Default::default()
        }];
        vec![
            api,
            project("web", Some("kadima-tech"), true),
            project("notes", None, false),
        ]
    }

    #[test]
    fn no_filters_keep_every_project_in_order() {
        let projects = catalog();
        let visible = filter_projects(&projects, &ProjectFilters::default(), &[]);
        assert_eq!(ids(&visible), ["api", "web", "notes"]);
    }

    #[test]
    fn active_only_uses_the_server_flag_or_in_flight_work() {
        let projects = catalog();
        let filters = ProjectFilters {
            active_only: true,
            ..Default::default()
        };
        assert_eq!(ids(&filter_projects(&projects, &filters, &[])), ["web"]);
        let work = [ws("1", "notes", "ready_to_merge"), ws("2", "api", "done")];
        assert_eq!(
            ids(&filter_projects(&projects, &filters, &work)),
            ["web", "notes"]
        );
    }

    #[test]
    fn organisations_are_multi_select_and_null_is_local() {
        let projects = catalog();
        let filters = ProjectFilters {
            organizations: vec!["Local".into()],
            ..Default::default()
        };
        assert_eq!(ids(&filter_projects(&projects, &filters, &[])), ["notes"]);
        let both = ProjectFilters {
            organizations: vec!["Local".into(), "kadima-tech".into()],
            ..Default::default()
        };
        assert_eq!(filter_projects(&projects, &both, &[]).len(), 3);
    }

    #[test]
    fn a_vanished_organisation_does_not_hide_every_tab() {
        let projects = catalog();
        let filters = ProjectFilters {
            organizations: vec!["gone-org".into()],
            ..Default::default()
        };
        assert_eq!(filter_projects(&projects, &filters, &[]).len(), 3);
    }

    #[test]
    fn the_query_matches_name_org_slug_and_repositories() {
        let projects = catalog();
        let query = |q: &str| {
            let filters = ProjectFilters {
                query: q.into(),
                ..Default::default()
            };
            ids(&filter_projects(&projects, &filters, &[]))
        };
        assert_eq!(query("  BILLING "), ["api"]);
        assert_eq!(query("local"), ["notes"]);
        assert_eq!(query("kadima"), ["api", "web"]);
        assert!(query("nothing").is_empty());
    }

    #[test]
    fn workstreams_follow_visible_projects_and_the_selected_tab() {
        let projects = catalog();
        let work = [
            ws("1", "api", "running"),
            ws("2", "web", "queued"),
            ws("3", "notes", "done"),
        ];
        let local = ProjectFilters {
            organizations: vec!["kadima-tech".into()],
            ..Default::default()
        };
        let ids = |list: Vec<&Workstream>| list.iter().map(|w| w.id.clone()).collect::<Vec<_>>();
        assert_eq!(
            ids(project_filter(&work, &projects, &local, &ProjectScope::All)),
            ["1", "2"]
        );
        assert_eq!(
            ids(project_filter(
                &work,
                &projects,
                &ProjectFilters::default(),
                &ProjectScope::Project("notes".into())
            )),
            ["3"]
        );
    }

    #[test]
    fn a_filtered_away_project_falls_back_to_all_work() {
        let projects = catalog();
        let visible: Vec<&Project> = projects.iter().filter(|p| p.id != "api").collect();
        assert_eq!(
            ProjectScope::Project("api".into()).resolve(&visible),
            ProjectScope::All
        );
        assert_eq!(
            ProjectScope::Project("web".into()).resolve(&visible),
            ProjectScope::Project("web".into())
        );
    }

    #[test]
    fn organisations_are_counted_alphabetically() {
        assert_eq!(
            organizations(&catalog()),
            [("kadima-tech".to_owned(), 2), ("Local".to_owned(), 1)]
        );
    }
}
