//! The Projects screen's rules, ported from the web so both read the same:
//! the portfolio (`ProjectsOverview.tsx`), the project page
//! (`ProjectDetail.tsx`), the harness policy it saves ([`harness`]), and the
//! create/edit dialog and tab order ([`form`]), the Integrations tab's
//! tracker connections ([`integrations`], [`github`]), and the New task
//! dialog ([`new_task`]).

pub mod checkout;
pub mod conductor;
pub mod fork;
pub mod form;
pub mod github;
pub mod harness;
pub mod integrations;
pub mod mcp;
pub mod new_design;
pub mod new_task;
pub mod node_harness;
pub mod playbook;
pub mod sections;
pub mod services;
pub mod tools;
pub mod vault;
pub mod virtual_desktop;
pub mod vault_scan;
pub mod workflow;
pub mod workflow_editor;

use crate::api::{Project, Repository, Workstream};
use crate::design::ProjectTask;
use crate::present::plural;
use crate::present::{relative_time, Tone};

/// `PROJECT_STAGES`, in portfolio order: early ideas first, dormant last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stage {
    Concept,
    Planning,
    Active,
    Maintenance,
    Paused,
    Archived,
}

impl Stage {
    pub const ALL: [Stage; 6] = [
        Stage::Concept,
        Stage::Planning,
        Stage::Active,
        Stage::Maintenance,
        Stage::Paused,
        Stage::Archived,
    ];

    pub fn parse(value: &str) -> Option<Stage> {
        Stage::ALL.into_iter().find(|stage| stage.key() == value)
    }

    /// A project's stage. The server always sends a known one; anything else
    /// reads as active, the stage `project.create` defaults to.
    pub fn of(project: &Project) -> Stage {
        Stage::parse(&project.stage).unwrap_or(Stage::Active)
    }

    pub fn key(self) -> &'static str {
        match self {
            Stage::Concept => "concept",
            Stage::Planning => "planning",
            Stage::Active => "active",
            Stage::Maintenance => "maintenance",
            Stage::Paused => "paused",
            Stage::Archived => "archived",
        }
    }

    /// `PROJECT_STAGE_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            Stage::Concept => "Concept",
            Stage::Planning => "Planning",
            Stage::Active => "Active",
            Stage::Maintenance => "Maintenance",
            Stage::Paused => "Paused",
            Stage::Archived => "Archived",
        }
    }

    /// The group head's hint (`stageHint`).
    pub fn hint(self) -> &'static str {
        match self {
            Stage::Concept => "Ideas worth keeping",
            Stage::Planning => "Being shaped",
            Stage::Active => "In flight",
            Stage::Maintenance => "Shipped and tended",
            Stage::Paused => "On hold",
            Stage::Archived => "No longer active",
        }
    }
}

/* -------------------------------------------------------------------- */
/* Portfolio                                                             */
/* -------------------------------------------------------------------- */

/// The line under the title and the summary chips.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Portfolio {
    pub projects: usize,
    pub active: usize,
    pub early: usize,
    pub repositories: i64,
    pub active_workstreams: i64,
    pub planning_tasks: i64,
}

impl Portfolio {
    pub fn of(projects: &[Project]) -> Self {
        let count = |pred: &dyn Fn(Stage) -> bool| {
            projects
                .iter()
                .filter(|project| pred(Stage::of(project)))
                .count()
        };
        Self {
            projects: projects.len(),
            active: count(&|stage| stage == Stage::Active),
            early: count(&|stage| matches!(stage, Stage::Concept | Stage::Planning)),
            repositories: projects.iter().map(Project::repository_total).sum(),
            active_workstreams: projects.iter().map(|p| p.active_workstreams).sum(),
            planning_tasks: projects.iter().map(|p| p.task_count.unwrap_or(0)).sum(),
        }
    }

    /// `3 projects · 1 active · 2 early stage`.
    pub fn subtitle(&self) -> String {
        format!(
            "{} project{} · {} active · {} early stage",
            self.projects,
            plural(self.projects),
            self.active,
            self.early
        )
    }
}

/// How many projects sit in each stage, in portfolio order.
pub fn stage_counts(projects: &[Project]) -> Vec<(Stage, usize)> {
    Stage::ALL
        .into_iter()
        .map(|stage| {
            let count = projects.iter().filter(|p| Stage::of(p) == stage).count();
            (stage, count)
        })
        .collect()
}

/// What the portfolio search matches: name, slug, description, organisation
/// and repository names (`projectHaystack`).
pub fn haystack(project: &Project) -> String {
    let mut parts = vec![
        project.name.as_str(),
        project.slug.as_str(),
        project.description.as_deref().unwrap_or(""),
        project.organization_label(),
    ];
    parts.extend(project.repositories.iter().map(|repo| repo.name.as_str()));
    parts.join(" ").to_lowercase()
}

/// The portfolio filter: a stage (`None` is All) and the search box.
pub fn filter_portfolio<'a>(
    projects: &'a [Project],
    query: &str,
    stage: Option<Stage>,
) -> Vec<&'a Project> {
    let needle = query.trim().to_lowercase();
    projects
        .iter()
        .filter(|project| stage.is_none_or(|stage| Stage::of(project) == stage))
        .filter(|project| needle.is_empty() || haystack(project).contains(&needle))
        .collect()
}

/// The filtered projects grouped by stage; empty stages are left out.
pub fn stage_groups<'a>(filtered: &[&'a Project]) -> Vec<(Stage, Vec<&'a Project>)> {
    Stage::ALL
        .into_iter()
        .map(|stage| {
            let rows = filtered
                .iter()
                .copied()
                .filter(|project| Stage::of(project) == stage)
                .collect::<Vec<_>>();
            (stage, rows)
        })
        .filter(|(_, rows)| !rows.is_empty())
        .collect()
}

/// The card footer: last activity, else an update, else creation.
pub fn card_activity(project: &Project, now: i64) -> String {
    if let Some(at) = &project.last_active_at {
        return format!("Active {}", relative_time(at, now));
    }
    match (&project.updated_at, &project.created_at) {
        (Some(updated), created) if created.as_ref() != Some(updated) => {
            format!("Updated {}", relative_time(updated, now))
        }
        (_, Some(created)) => format!("Created {}", relative_time(created, now)),
        _ => "No activity yet".to_owned(),
    }
}

pub fn description(project: &Project) -> Option<&str> {
    project
        .description
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Cards show the first three repositories and a `+N` chip.
pub const CARD_REPOSITORIES: usize = 3;

pub fn card_repositories(project: &Project) -> (&[Repository], usize) {
    let shown = project.repositories.len().min(CARD_REPOSITORIES);
    (
        &project.repositories[..shown],
        project.repositories.len() - shown,
    )
}

/* -------------------------------------------------------------------- */
/* Project page                                                          */
/* -------------------------------------------------------------------- */

/// The project page's tabs, by the keys layouts and state files use.
/// Where each one is shown is [`sections`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DetailTab {
    #[default]
    Overview,
    Environments,
    Design,
    Routing,
    Repositories,
    Harnesses,
    Integrations,
    Agents,
    Rules,
    Skills,
    Vault,
}

impl DetailTab {
    pub const ALL: [DetailTab; 11] = [
        DetailTab::Overview,
        DetailTab::Environments,
        DetailTab::Design,
        DetailTab::Routing,
        DetailTab::Repositories,
        DetailTab::Vault,
        DetailTab::Harnesses,
        DetailTab::Integrations,
        DetailTab::Agents,
        DetailTab::Rules,
        DetailTab::Skills,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DetailTab::Overview => "Overview",
            DetailTab::Environments => "Environments",
            DetailTab::Design => "Design",
            DetailTab::Routing => "Model routing",
            DetailTab::Repositories => "Repositories",
            DetailTab::Harnesses => "Harnesses",
            DetailTab::Integrations => "Integrations",
            DetailTab::Agents => "Agents & tools",
            DetailTab::Rules => "Rules",
            DetailTab::Skills => "Skills",
            DetailTab::Vault => "Vault",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            DetailTab::Overview => "overview",
            DetailTab::Environments => "environments",
            DetailTab::Design => "design",
            DetailTab::Routing => "routing",
            DetailTab::Repositories => "repositories",
            DetailTab::Harnesses => "harnesses",
            DetailTab::Integrations => "integrations",
            DetailTab::Agents => "agents",
            DetailTab::Rules => "rules",
            DetailTab::Skills => "skills",
            DetailTab::Vault => "vault",
        }
    }

    pub fn parse(value: &str) -> Option<DetailTab> {
        DetailTab::ALL.into_iter().find(|tab| tab.key() == value)
    }
}

/// The metric tile's "last activity" source.
pub fn last_activity(project: &Project) -> Option<&str> {
    project
        .last_active_at
        .as_deref()
        .or(project.updated_at.as_deref())
        .or(project.created_at.as_deref())
}

pub fn source_label(project: &Project) -> &'static str {
    if project.source.as_deref() == Some("conductor") {
        "Imported from Conductor"
    } else {
        "Created in Autopilot"
    }
}

/// The project's workstreams, most recently updated first.
pub fn project_workstreams<'a>(
    workstreams: &'a [Workstream],
    project_id: &str,
) -> Vec<&'a Workstream> {
    let mut rows: Vec<&Workstream> = workstreams
        .iter()
        .filter(|ws| ws.project_id == project_id)
        .collect();
    rows.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    rows
}

/// The project's planning tasks in board order.
pub fn project_tasks<'a>(tasks: &'a [ProjectTask], project_id: &str) -> Vec<&'a ProjectTask> {
    let mut rows: Vec<&ProjectTask> = tasks
        .iter()
        .filter(|task| task.project_id == project_id)
        .collect();
    rows.sort_by(|a, b| {
        a.sort_order
            .partial_cmp(&b.sort_order)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
    rows
}

/// The dot before a planning task row.
pub fn task_tone(task: &ProjectTask) -> Tone {
    if task.progress.needs_action > 0 {
        Tone::Red
    } else if task.status == "done" {
        Tone::Green
    } else {
        Tone::Faint
    }
}

/// `status_label` on the web's project rows: the raw status, spaced.
pub fn spaced(status: &str) -> String {
    status.replace('_', " ")
}

/// `git@github.com:acme/x.git · base main`.
pub fn repository_sub(repo: &Repository) -> String {
    format!(
        "{} · base {}",
        repo.remote_url
            .as_deref()
            .unwrap_or("Local only — no remote"),
        repo.default_branch
    )
}

/// `github · 2 workstreams · 1 active · Checkout on Sam's MacBook Pro`.
pub fn repository_meta(repo: &Repository, with_provider: bool) -> String {
    let mut text = String::new();
    if with_provider {
        text.push_str(&repo.provider);
        text.push_str(" · ");
    }
    let count = repo.workstream_count.max(0) as usize;
    text.push_str(&format!("{count} workstream{}", plural(count)));
    if repo.active_workstreams > 0 {
        text.push_str(&format!(" · {} active", repo.active_workstreams));
    }
    if let Some(line) = vault::local_sources_line(&repo.local_sources) {
        text.push_str(&format!(" · {line}"));
    }
    text
}

/// The distinct default branches, for the Rules tab.
pub fn default_branches(project: &Project) -> Vec<&str> {
    let mut branches: Vec<&str> = Vec::new();
    for repo in &project.repositories {
        if !branches.contains(&repo.default_branch.as_str()) {
            branches.push(&repo.default_branch);
        }
    }
    branches
}

/// The Linear panel's status pill: (pill status, label).
pub fn linear_status(project: &Project) -> (&'static str, &'static str) {
    match project.integration("linear") {
        None => ("backlog", "Not connected"),
        Some(linear) if linear.status.state == "error" => ("failed", "Sync error"),
        Some(linear) if linear.configured => ("done", "Connected"),
        Some(_) => ("backlog", "Configured"),
    }
}

/// The GitHub Issues panel's status pill: (pill status, label).
pub fn github_status(project: &Project) -> (&'static str, &'static str) {
    let Some(github) = project.integration("github") else {
        return ("backlog", "Not connected");
    };
    let has_token = github.config.get("hasToken") == Some(&serde_json::Value::Bool(true));
    if github.auth.state == "needs_reauth" {
        ("failed", "Needs reauthorization")
    } else if github.status.state == "error" {
        ("failed", "Sync error")
    } else if has_token && !integrations::GithubAccount::read(Some(github)).missing_scopes.is_empty() {
        ("planned", "Reconnect for access")
    } else if github.configured {
        ("done", "Connected")
    } else if has_token {
        ("planned", "Choose repository")
    } else {
        ("backlog", "Needs setup")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ProjectIntegration;

    pub(crate) fn project(id: &str, stage: &str) -> Project {
        Project {
            id: id.into(),
            name: format!("{id} name"),
            slug: id.into(),
            stage: stage.into(),
            ..Default::default()
        }
    }

    fn repo(name: &str) -> Repository {
        Repository {
            id: format!("repo-{name}"),
            name: name.into(),
            default_branch: "main".into(),
            provider: "local".into(),
            ..Default::default()
        }
    }

    fn portfolio() -> Vec<Project> {
        let mut checkout = project("checkout", "active");
        checkout.organization = Some("acme".into());
        checkout.repositories = vec![repo("checkout-web"), repo("billing")];
        checkout.active_workstreams = 2;
        checkout.task_count = Some(4);
        let mut notes = project("notes", "concept");
        notes.description = Some("Field notes for the PM".into());
        let mut ops = project("ops", "planning");
        ops.repository_count = Some(5);
        vec![checkout, notes, ops, project("legacy", "archived")]
    }

    #[test]
    fn stages_keep_the_portfolio_order_and_labels() {
        let keys: Vec<_> = Stage::ALL.iter().map(|s| s.key()).collect();
        assert_eq!(
            keys,
            [
                "concept",
                "planning",
                "active",
                "maintenance",
                "paused",
                "archived"
            ]
        );
        assert_eq!(Stage::parse("maintenance"), Some(Stage::Maintenance));
        assert_eq!(Stage::parse("nope"), None);
        assert_eq!(Stage::Paused.label(), "Paused");
        assert_eq!(Stage::Concept.hint(), "Ideas worth keeping");
        assert_eq!(Stage::of(&project("x", "")), Stage::Active);
    }

    #[test]
    fn the_portfolio_line_counts_like_the_web() {
        let summary = Portfolio::of(&portfolio());
        assert_eq!(summary.subtitle(), "4 projects · 1 active · 2 early stage");
        assert_eq!(summary.repositories, 2 + 5);
        assert_eq!(summary.active_workstreams, 2);
        assert_eq!(summary.planning_tasks, 4);
        assert_eq!(
            Portfolio::of(&portfolio()[..1]).subtitle(),
            "1 project · 1 active · 0 early stage"
        );
    }

    #[test]
    fn stage_counts_cover_every_stage() {
        let counts = stage_counts(&portfolio());
        assert_eq!(counts.len(), 6);
        assert_eq!(counts[0], (Stage::Concept, 1));
        assert_eq!(counts[3], (Stage::Maintenance, 0));
        assert_eq!(counts[5], (Stage::Archived, 1));
    }

    #[test]
    fn search_matches_description_org_and_repositories() {
        let all = portfolio();
        let ids = |query: &str, stage: Option<Stage>| {
            filter_portfolio(&all, query, stage)
                .iter()
                .map(|p| p.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("", None).len(), 4);
        assert_eq!(ids(" BILLING ", None), ["checkout"]);
        assert_eq!(ids("field notes", None), ["notes"]);
        assert_eq!(ids("acme", None), ["checkout"]);
        assert_eq!(ids("local", None), ["notes", "ops", "legacy"]);
        assert_eq!(ids("", Some(Stage::Planning)), ["ops"]);
        assert!(ids("checkout", Some(Stage::Archived)).is_empty());
    }

    #[test]
    fn groups_follow_stage_order_and_skip_empty_stages() {
        let all = portfolio();
        let filtered = filter_portfolio(&all, "", None);
        let groups = stage_groups(&filtered);
        let stages: Vec<_> = groups.iter().map(|(stage, _)| *stage).collect();
        assert_eq!(
            stages,
            [
                Stage::Concept,
                Stage::Planning,
                Stage::Active,
                Stage::Archived
            ]
        );
    }

    #[test]
    fn card_activity_prefers_activity_then_update_then_creation() {
        let now = crate::present::parse_iso_seconds("2026-01-02T00:00:00Z").unwrap();
        let mut p = project("p", "active");
        assert_eq!(card_activity(&p, now), "No activity yet");
        p.created_at = Some("2026-01-01T00:00:00Z".into());
        p.updated_at = Some("2026-01-01T00:00:00Z".into());
        assert_eq!(card_activity(&p, now), "Created 1d ago");
        p.updated_at = Some("2026-01-01T23:00:00Z".into());
        assert_eq!(card_activity(&p, now), "Updated 1h ago");
        p.last_active_at = Some("2026-01-01T23:58:00Z".into());
        assert_eq!(card_activity(&p, now), "Active 2m ago");
    }

    #[test]
    fn cards_show_three_repositories_and_the_rest_as_more() {
        let mut p = project("p", "active");
        p.repositories = (0..5).map(|ix| repo(&format!("r{ix}"))).collect();
        let (shown, more) = card_repositories(&p);
        assert_eq!(shown.len(), 3);
        assert_eq!(more, 2);
    }

    #[test]
    fn detail_tabs_mirror_the_web() {
        let labels: Vec<_> = DetailTab::ALL.iter().map(|t| t.label()).collect();
        assert_eq!(
            labels,
            [
                "Overview",
                "Environments",
                "Design",
                "Model routing",
                "Repositories",
                "Vault",
                "Harnesses",
                "Integrations",
                "Agents & tools",
                "Rules",
                "Skills"
            ]
        );
        assert_eq!(DetailTab::parse("harnesses"), Some(DetailTab::Harnesses));
        assert_eq!(
            DetailTab::parse("environments"),
            Some(DetailTab::Environments)
        );
    }

    #[test]
    fn repository_lines_read_like_the_web() {
        let mut r = repo("checkout");
        assert_eq!(repository_sub(&r), "Local only — no remote · base main");
        assert_eq!(repository_meta(&r, true), "local · 0 workstreams");
        r.remote_url = Some("git@github.com:acme/checkout.git".into());
        r.workstream_count = 1;
        r.active_workstreams = 1;
        assert_eq!(
            repository_sub(&r),
            "git@github.com:acme/checkout.git · base main"
        );
        r.local_sources = vec![crate::api::RepositoryLocalSource {
            repo_id: "r".into(),
            machine_id: "mach_1".into(),
            computer_name: Some("Sam's MacBook Pro".into()),
            path: "/Users/me/checkout".into(),
        }];
        assert_eq!(
            repository_meta(&r, false),
            "1 workstream · 1 active · Checkout on Sam's MacBook Pro"
        );
        r.local_sources.clear();
        assert_eq!(repository_meta(&r, false), "1 workstream · 1 active");
    }

    #[test]
    fn rows_are_ordered_like_the_web() {
        let ws = |id: &str, project: &str, at: &str| Workstream {
            id: id.into(),
            project_id: project.into(),
            updated_at: at.into(),
            ..Default::default()
        };
        let list = [ws("a", "p", "1"), ws("b", "q", "3"), ws("c", "p", "2")];
        let ids: Vec<_> = project_workstreams(&list, "p")
            .iter()
            .map(|w| w.id.as_str())
            .collect();
        assert_eq!(ids, ["c", "a"]);

        let task = |id: &str, order: i32, created: &str| ProjectTask {
            id: id.into(),
            project_id: "p".into(),
            sort_order: order.into(),
            created_at: created.into(),
            ..Default::default()
        };
        let tasks = [task("x", 2, "a"), task("y", 1, "b"), task("z", 1, "a")];
        let ids: Vec<_> = project_tasks(&tasks, "p")
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(ids, ["z", "y", "x"]);
    }

    #[test]
    fn integration_pills_follow_the_panels() {
        let mut p = project("p", "active");
        assert_eq!(linear_status(&p), ("backlog", "Not connected"));
        assert_eq!(github_status(&p), ("backlog", "Not connected"));
        let mut linear = ProjectIntegration {
            provider: "linear".into(),
            configured: true,
            ..Default::default()
        };
        p.integrations = vec![linear.clone()];
        assert_eq!(linear_status(&p), ("done", "Connected"));
        linear.status.state = "error".into();
        let mut github = ProjectIntegration {
            provider: "github".into(),
            configured: true,
            ..Default::default()
        };
        github.auth.state = "needs_reauth".into();
        p.integrations = vec![linear, github];
        assert_eq!(linear_status(&p), ("failed", "Sync error"));
        assert_eq!(github_status(&p), ("failed", "Needs reauthorization"));
        let github = p.integrations.last_mut().unwrap();
        github.auth.state = "connected".into();
        github.config.insert("hasToken".into(), serde_json::json!(true));
        github
            .config
            .insert("oauthMissingScopes".into(), serde_json::json!(["read:packages"]));
        assert_eq!(github_status(&p), ("planned", "Reconnect for access"));
    }

    #[test]
    fn default_branches_are_distinct() {
        let mut p = project("p", "active");
        let mut dev = repo("b");
        dev.default_branch = "develop".into();
        p.repositories = vec![repo("a"), dev, repo("c")];
        assert_eq!(default_branches(&p), ["main", "develop"]);
    }
}
