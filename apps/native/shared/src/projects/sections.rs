//! Where everything about a project lives: the project page's areas
//! (Overview, Design), the settings pages (the Settings tab of the Planning
//! view) grouped by what they
//! affect, and the scope each page writes to. The Projects view renders
//! this; it decides nothing about the structure itself.
//!
//! The project page's tabs ([`DetailTab`]) keep their keys, so layouts and
//! state files from before the grouping still open the same content.

use super::DetailTab;

/// The cross-project home: what the Projects view shows when no project is
/// open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Home {
    /// The Head of Product, who supervises every project. Its one front door.
    #[default]
    HeadOfProduct,
    /// Every project, grouped by stage.
    Portfolio,
}

impl Home {
    pub const ALL: [Home; 2] = [Home::HeadOfProduct, Home::Portfolio];

    pub fn label(self) -> &'static str {
        match self {
            Home::HeadOfProduct => "Head of Product",
            Home::Portfolio => "All projects",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Home::HeadOfProduct => "head-of-product",
            Home::Portfolio => "portfolio",
        }
    }

    pub fn parse(value: Option<&str>) -> Home {
        Home::ALL
            .into_iter()
            .find(|home| Some(home.key()) == value)
            .unwrap_or_default()
    }
}

/// A project page's top-level areas, in the order they are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    /// What the project is and what is happening in it.
    Overview,
    /// The project's design reviews.
    Design,
    /// How the project is configured.
    Settings,
}

impl Area {
    pub fn label(self) -> &'static str {
        match self {
            Area::Overview => "Overview",
            Area::Design => "Design",
            Area::Settings => "Settings",
        }
    }
}

/// A page of the project page: one of its tabs, or Settings' General page,
/// which every project has whatever the layout lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectPage {
    Tab(DetailTab),
    General,
}

impl Default for ProjectPage {
    fn default() -> Self {
        ProjectPage::Tab(DetailTab::Overview)
    }
}

impl From<DetailTab> for ProjectPage {
    fn from(tab: DetailTab) -> Self {
        ProjectPage::Tab(tab)
    }
}

impl ProjectPage {
    pub const GENERAL_KEY: &'static str = "general";

    pub fn key(self) -> &'static str {
        match self {
            ProjectPage::Tab(tab) => tab.key(),
            ProjectPage::General => Self::GENERAL_KEY,
        }
    }

    pub fn parse(value: &str) -> Option<ProjectPage> {
        if value == Self::GENERAL_KEY {
            return Some(ProjectPage::General);
        }
        DetailTab::parse(value).map(ProjectPage::Tab)
    }

    pub fn tab(self) -> Option<DetailTab> {
        match self {
            ProjectPage::Tab(tab) => Some(tab),
            ProjectPage::General => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ProjectPage::Tab(tab) => tab.label(),
            ProjectPage::General => "General",
        }
    }

    pub fn area(self) -> Area {
        match self {
            ProjectPage::Tab(DetailTab::Overview) => Area::Overview,
            ProjectPage::Tab(DetailTab::Design) => Area::Design,
            _ => Area::Settings,
        }
    }

    /// The settings group the page belongs to; `None` outside Settings.
    pub fn group(self) -> Option<SettingsGroup> {
        Some(match self {
            ProjectPage::General
            | ProjectPage::Tab(DetailTab::Repositories)
            | ProjectPage::Tab(DetailTab::Vault)
            | ProjectPage::Tab(DetailTab::Environments) => SettingsGroup::Project,
            ProjectPage::Tab(DetailTab::Harnesses)
            | ProjectPage::Tab(DetailTab::Routing)
            | ProjectPage::Tab(DetailTab::Agents) => SettingsGroup::Agents,
            ProjectPage::Tab(DetailTab::Integrations) => SettingsGroup::Connections,
            ProjectPage::Tab(DetailTab::Rules) | ProjectPage::Tab(DetailTab::Skills) => {
                SettingsGroup::Guidance
            }
            ProjectPage::Tab(DetailTab::Overview) | ProjectPage::Tab(DetailTab::Design) => {
                return None
            }
        })
    }

    /// Whom a change on this page reaches.
    pub fn scope(self) -> Scope {
        match self {
            ProjectPage::Tab(DetailTab::Harnesses) => Scope::OverridesAccount,
            ProjectPage::Tab(DetailTab::Integrations) | ProjectPage::Tab(DetailTab::Agents) => {
                Scope::ProjectWithAccount
            }
            ProjectPage::Tab(DetailTab::Rules) => Scope::Platform,
            _ => Scope::Project,
        }
    }

    /// One line on what the page changes, under its title.
    pub fn summary(self) -> &'static str {
        match self {
            ProjectPage::General => {
                "Name, description, stage and where the project sits in the list."
            }
            ProjectPage::Tab(DetailTab::Repositories) => "The checkouts this project owns.",
            ProjectPage::Tab(DetailTab::Vault) => {
                "Local configuration files kept encrypted and restored into every run's checkout."
            }
            ProjectPage::Tab(DetailTab::Environments) => {
                "Where the project is deployed, what each environment runs and releases."
            }
            ProjectPage::Tab(DetailTab::Harnesses) => {
                "Which harnesses, accounts and models runs in this project use."
            }
            ProjectPage::Tab(DetailTab::Routing) => {
                "Named policies that pick a model for each kind of run."
            }
            ProjectPage::Tab(DetailTab::Agents) => {
                "External agents' access to this project, and the tools runs here may use."
            }
            ProjectPage::Tab(DetailTab::Integrations) => {
                "Issue trackers, forges and repository links for this project."
            }
            ProjectPage::Tab(DetailTab::Rules) => {
                "The guardrails every run in this project follows."
            }
            ProjectPage::Tab(DetailTab::Skills) => {
                "Reusable instructions attached to this project."
            }
            ProjectPage::Tab(DetailTab::Overview) => {
                "What the project is and what is happening in it."
            }
            ProjectPage::Tab(DetailTab::Design) => "Design reviews for this project.",
        }
    }
}

/// Settings grouped by the object they affect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsGroup {
    /// The project itself: details, repositories, environments.
    Project,
    /// Who does the work: harnesses, models, agent access and tools.
    Agents,
    /// Outside services the project is linked to.
    Connections,
    /// What every run is told: rules and skills.
    Guidance,
}

impl SettingsGroup {
    pub const ALL: [SettingsGroup; 4] = [
        SettingsGroup::Project,
        SettingsGroup::Agents,
        SettingsGroup::Connections,
        SettingsGroup::Guidance,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsGroup::Project => "Project",
            SettingsGroup::Agents => "Harnesses & agents",
            SettingsGroup::Connections => "Connections",
            SettingsGroup::Guidance => "Rules & skills",
        }
    }
}

/// Whom a setting reaches when it is changed, stated where it is edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Only this project.
    Project,
    /// This project, overriding the account-wide defaults in Preferences.
    OverridesAccount,
    /// This project's own choices over connections the account shares.
    ProjectWithAccount,
    /// Platform-wide; shown here, changed nowhere in the project.
    Platform,
}

impl Scope {
    /// The short label on the page header.
    pub fn label(self) -> &'static str {
        match self {
            Scope::Project => "This project",
            Scope::OverridesAccount => "This project · overrides account defaults",
            Scope::ProjectWithAccount => "This project · uses account connections",
            Scope::Platform => "Platform · read-only",
        }
    }

    /// The sentence that says what a change here does and does not reach.
    pub fn explain(self) -> &'static str {
        match self {
            Scope::Project => "Changes here apply to this project only.",
            Scope::OverridesAccount => {
                "Changes here apply to this project only. Anything left unset follows the account-wide defaults in Preferences › Harnesses, and changing those is done there."
            }
            Scope::ProjectWithAccount => {
                "Choices here apply to this project only. Sign-ins and the shared library belong to the account; they are managed in Preferences and reach every project that uses them."
            }
            Scope::Platform => {
                "These rules apply to every project and cannot be changed per project."
            }
        }
    }
}

/// The areas the Projects view's project page shows for the tabs the layout
/// lists. Overview is always there. Settings is not one of them: it is the
/// Settings tab of the Planning view.
pub fn areas(tabs: &[DetailTab]) -> Vec<Area> {
    [Area::Overview, Area::Design]
        .into_iter()
        .filter(|area| {
            *area == Area::Overview
                || tabs
                    .iter()
                    .any(|tab| ProjectPage::Tab(*tab).area() == *area)
        })
        .collect()
}

/// The settings pages for the tabs the layout lists, grouped and in group
/// order, General first. Within a group the layout's order is kept.
pub fn settings_pages(tabs: &[DetailTab]) -> Vec<(SettingsGroup, Vec<ProjectPage>)> {
    let pages: Vec<ProjectPage> = std::iter::once(ProjectPage::General)
        .chain(tabs.iter().copied().map(ProjectPage::Tab))
        .filter(|page| page.area() == Area::Settings)
        .collect();
    SettingsGroup::ALL
        .into_iter()
        .map(|group| {
            let members = pages
                .iter()
                .copied()
                .filter(|page| page.group() == Some(group))
                .collect::<Vec<_>>();
            (group, members)
        })
        .filter(|(_, members)| !members.is_empty())
        .collect()
}

/// The page an area opens on: the page already selected when it is in that
/// area, else the area's first page.
pub fn area_page(area: Area, current: ProjectPage, tabs: &[DetailTab]) -> ProjectPage {
    if current.area() == area {
        return current;
    }
    let first = match area {
        Area::Overview => DetailTab::Overview.into(),
        Area::Design => DetailTab::Design.into(),
        Area::Settings => ProjectPage::General,
    };
    // A tab the layout does not list gives way to Overview, always present.
    if is_listed(first, tabs) {
        first
    } else {
        ProjectPage::default()
    }
}

/// Whether a page is on show for the tabs the layout lists.
pub fn is_listed(page: ProjectPage, tabs: &[DetailTab]) -> bool {
    match page {
        ProjectPage::General | ProjectPage::Tab(DetailTab::Overview) => true,
        ProjectPage::Tab(tab) => tabs.contains(&tab),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tab_has_exactly_one_place() {
        for tab in DetailTab::ALL {
            let page = ProjectPage::Tab(tab);
            match page.area() {
                Area::Settings => assert!(page.group().is_some(), "{tab:?} needs a group"),
                _ => assert!(page.group().is_none(), "{tab:?} is not a setting"),
            }
        }
        let grouped: Vec<ProjectPage> = settings_pages(&DetailTab::ALL)
            .into_iter()
            .flat_map(|(_, pages)| pages)
            .collect();
        let settings = DetailTab::ALL
            .iter()
            .filter(|tab| ProjectPage::Tab(**tab).area() == Area::Settings)
            .count();
        assert_eq!(
            grouped.len(),
            settings + 1,
            "each setting once, plus General"
        );
    }

    #[test]
    fn settings_are_grouped_by_what_they_affect() {
        let groups = settings_pages(&DetailTab::ALL);
        let labels: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(group, pages)| (group.label(), pages.iter().map(|p| p.label()).collect()))
            .collect();
        assert_eq!(
            labels,
            [
                ("Project", vec!["General", "Environments", "Repositories", "Vault"]),
                (
                    "Harnesses & agents",
                    vec!["Model routing", "Harnesses", "Agents & tools"]
                ),
                ("Connections", vec!["Integrations"]),
                ("Rules & skills", vec!["Rules", "Skills"]),
            ]
        );
    }

    #[test]
    fn general_is_there_whatever_the_layout_lists() {
        let groups = settings_pages(&[DetailTab::Overview]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].1, vec![ProjectPage::General]);
        assert_eq!(areas(&[DetailTab::Overview]), vec![Area::Overview]);
        assert_eq!(
            areas(&[DetailTab::Design]),
            vec![Area::Overview, Area::Design]
        );
        assert_eq!(areas(&[]), vec![Area::Overview], "Overview is always there");
    }

    #[test]
    fn an_area_keeps_its_page_or_opens_on_its_first() {
        let tabs = DetailTab::ALL;
        let harnesses = ProjectPage::Tab(DetailTab::Harnesses);
        assert_eq!(area_page(Area::Settings, harnesses, &tabs), harnesses);
        assert_eq!(
            area_page(Area::Settings, DetailTab::Overview.into(), &tabs),
            ProjectPage::General
        );
        assert_eq!(
            area_page(Area::Design, harnesses, &tabs),
            ProjectPage::Tab(DetailTab::Design)
        );
        assert_eq!(
            area_page(Area::Design, harnesses, &[DetailTab::Overview]),
            ProjectPage::default()
        );
    }

    #[test]
    fn pages_round_trip_through_their_keys() {
        for page in std::iter::once(ProjectPage::General)
            .chain(DetailTab::ALL.into_iter().map(ProjectPage::Tab))
        {
            assert_eq!(ProjectPage::parse(page.key()), Some(page));
        }
        assert_eq!(ProjectPage::parse("nope"), None);
        assert_eq!(Home::parse(Some("portfolio")), Home::Portfolio);
        assert_eq!(Home::parse(None), Home::HeadOfProduct);
        assert_eq!(Home::parse(Some("stale")), Home::HeadOfProduct);
    }

    #[test]
    fn every_setting_states_its_scope() {
        assert_eq!(ProjectPage::General.scope(), Scope::Project);
        assert_eq!(
            ProjectPage::Tab(DetailTab::Harnesses).scope(),
            Scope::OverridesAccount
        );
        assert_eq!(
            ProjectPage::Tab(DetailTab::Integrations).scope(),
            Scope::ProjectWithAccount
        );
        assert_eq!(ProjectPage::Tab(DetailTab::Rules).scope(), Scope::Platform);
        for (_, pages) in settings_pages(&DetailTab::ALL) {
            for page in pages {
                assert!(!page.scope().label().is_empty());
                assert!(!page.summary().is_empty());
            }
        }
    }

    #[test]
    fn listed_pages_follow_the_layout() {
        assert!(is_listed(ProjectPage::General, &[]));
        assert!(!is_listed(
            DetailTab::Routing.into(),
            &[DetailTab::Overview]
        ));
        assert!(is_listed(DetailTab::Routing.into(), &DetailTab::ALL));
    }
}
