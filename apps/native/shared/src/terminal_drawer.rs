use crate::api::{Project, Workstream};
use crate::terminal::TerminalScope;

pub const TITLE: &str = "Terminal";
pub const WHERE: &str = "On the server";
pub const WHERE_HINT: &str = "Shells run in the checkout on the server, not on the computer an agent runs on";
pub const SHORTCUT: &str = "ctrl-`";
pub const KEYCAP: &str = "⌃`";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    pub scope: TerminalScope,
    pub label: String,
}

pub fn repositories(project: &Project) -> impl Iterator<Item = Spot> + '_ {
    project.repositories.iter().map(|repository| Spot {
        scope: TerminalScope::Repository(repository.id.clone()),
        label: format!("{} (repository)", repository.name),
    })
}

/// The project that is open comes first; `projects` gives the order of the others.
pub fn spots(
    projects: &[&Project],
    current: Option<&str>,
    workstreams: &[Workstream],
    ticket: &dyn Fn(&str) -> Option<String>,
) -> Vec<Spot> {
    let (own, others): (Vec<&Project>, Vec<&Project>) = projects.iter().partition(|project| Some(project.id.as_str()) == current);
    let mut spots = Vec::new();
    for project in own.into_iter().chain(others) {
        let elsewhere = Some(project.id.as_str()) != current;
        let named = |label: String| if elsewhere { format!("{} · {label}", project.name) } else { label };
        let mut agents: Vec<&Workstream> = workstreams.iter().filter(|ws| ws.project_id == project.id && !ws.archived).collect();
        agents.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
        spots.extend(agents.into_iter().map(|ws| {
            let key = ws.project_task_id.as_deref().and_then(ticket);
            let label = key.map_or_else(|| ws.title.clone(), |key| format!("{key} · {}", ws.title));
            Spot { scope: TerminalScope::Workstream(ws.id.clone()), label: named(label) }
        }));
        spots.extend(repositories(project).map(|spot| Spot { label: named(spot.label), ..spot }));
    }
    spots
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    pub id: String,
    pub spot: Spot,
}

/// The shells that are open, and the spot a new one opens in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shells {
    spots: Vec<Spot>,
    chosen: Option<TerminalScope>,
    open: Vec<Shell>,
    active: Option<String>,
}

impl Shells {
    /// A spot that is no longer listed stays while it is chosen or a shell is open in it.
    pub fn list(&mut self, listed: Vec<Spot>) -> bool {
        let before = self.clone();
        let chosen = self.chosen().cloned();
        for shell in &mut self.open {
            if let Some(spot) = listed.iter().find(|spot| spot.scope == shell.spot.scope) {
                shell.spot = spot.clone();
            }
        }
        self.spots = listed;
        for spot in self.open.iter().map(|shell| shell.spot.clone()).chain(chosen).collect::<Vec<_>>() {
            self.keep(spot);
        }
        *self != before
    }

    fn keep(&mut self, spot: Spot) {
        if self.position(&spot.scope).is_none() {
            self.spots.push(spot);
        }
    }

    fn position(&self, scope: &TerminalScope) -> Option<usize> {
        self.spots.iter().position(|spot| spot.scope == *scope)
    }

    pub fn spots(&self) -> &[Spot] {
        &self.spots
    }

    pub fn open(&self) -> &[Shell] {
        &self.open
    }

    pub fn chosen(&self) -> Option<&Spot> {
        self.spots.get(self.chosen_index()?)
    }

    pub fn chosen_index(&self) -> Option<usize> {
        self.position(self.chosen.as_ref()?)
    }

    /// The shell on screen: the last one used in the chosen spot, if it has any.
    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn choose(&mut self, spot: Spot) {
        let scope = spot.scope.clone();
        self.keep(spot);
        self.chosen = Some(scope.clone());
        let here = |shell: &&Shell| shell.spot.scope == scope;
        if !self.open.iter().filter(here).any(|shell| Some(&shell.id) == self.active.as_ref()) {
            self.active = self.open.iter().rev().find(here).map(|shell| shell.id.clone());
        }
    }

    pub fn show(&mut self, id: &str) {
        if let Some(shell) = self.open.iter().find(|shell| shell.id == id) {
            self.chosen = Some(shell.spot.scope.clone());
            self.active = Some(shell.id.clone());
        }
    }

    pub fn opened(&mut self, id: &str, spot: Spot) {
        if self.open.iter().any(|shell| shell.id == id) {
            return;
        }
        self.keep(spot.clone());
        let shown = self.active.is_none() && self.chosen.as_ref() == Some(&spot.scope);
        self.open.push(Shell { id: id.to_owned(), spot });
        if shown {
            self.active = Some(id.to_owned());
        }
    }

    pub fn closed(&mut self, id: &str) {
        self.open.retain(|shell| shell.id != id);
        if self.active.as_deref() == Some(id) {
            self.active = None;
            if let Some(chosen) = self.chosen().cloned() {
                self.choose(chosen);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Repository;

    fn project(id: &str, name: &str, repository: &str) -> Project {
        Project {
            id: id.into(),
            name: name.into(),
            repositories: vec![Repository { id: repository.into(), name: format!("{repository}-name"), ..Default::default() }],
            ..Default::default()
        }
    }

    fn ws(id: &str, project: &str, created: &str) -> Workstream {
        Workstream { id: id.into(), project_id: project.into(), title: format!("Work {id}"), created_at: created.into(), ..Default::default() }
    }

    fn agent(id: &str) -> TerminalScope {
        TerminalScope::Workstream(id.into())
    }

    fn spot(id: &str) -> Spot {
        Spot { scope: agent(id), label: id.to_uppercase() }
    }

    fn ids(shells: &Shells) -> Vec<&str> {
        shells.open().iter().map(|shell| shell.id.as_str()).collect()
    }

    #[test]
    fn the_picker_lists_the_open_projects_agents_and_repositories_first() {
        let (one, two) = (project("p1", "Notes", "r1"), project("p2", "Shop", "r2"));
        let mut ticketed = ws("a", "p2", "2026-01-01");
        ticketed.project_task_id = Some("t1".into());
        let mut old = ws("gone", "p2", "2026-01-05");
        old.archived = true;
        let work = [ws("x", "p1", "2026-01-01"), ticketed, ws("b", "p2", "2026-01-02"), old, ws("y", "closed", "2026-01-02")];
        let ticket = |id: &str| (id == "t1").then(|| "KAD-1".to_owned());
        let listed = spots(&[&one, &two], Some("p2"), &work, &ticket);
        let labels: Vec<&str> = listed.iter().map(|spot| spot.label.as_str()).collect();
        assert_eq!(labels, ["Work b", "KAD-1 · Work a", "r2-name (repository)", "Notes · Work x", "Notes · r1-name (repository)"]);
        assert_eq!(listed[2].scope, TerminalScope::Repository("r2".into()));
    }

    #[test]
    fn the_drawer_keeps_its_sessions_across_view_changes() {
        let mut shells = Shells::default();
        shells.list(vec![spot("a"), spot("b")]);
        shells.choose(spot("a"));
        shells.opened("t1", spot("a"));
        shells.opened("t2", spot("a"));
        assert_eq!(shells.active(), Some("t1"));

        shells.choose(spot("b"));
        assert_eq!(shells.active(), None, "a spot without a shell shows none");
        shells.opened("t3", spot("b"));
        assert_eq!(shells.active(), Some("t3"));
        assert_eq!(ids(&shells), ["t1", "t2", "t3"]);

        shells.list(vec![spot("c")]);
        assert_eq!(ids(&shells), ["t1", "t2", "t3"], "another project ends nothing");
        assert_eq!(shells.active(), Some("t3"));
        assert_eq!(shells.spots().len(), 3, "an agent that left the list is reachable while its shell runs");
        shells.choose(spot("a"));
        assert_eq!(shells.active(), Some("t2"));
        shells.show("t1");
        shells.choose(spot("a"));
        assert_eq!(shells.active(), Some("t1"), "choosing the same spot keeps the shell on screen");
    }

    #[test]
    fn showing_a_shell_moves_the_picker_to_where_it_runs() {
        let mut shells = Shells::default();
        shells.list(vec![spot("a"), spot("b")]);
        shells.opened("t1", spot("a"));
        assert_eq!(shells.active(), None, "a shell found on the server does not take the screen");
        shells.show("t1");
        assert_eq!(shells.chosen(), Some(&spot("a")));
        assert_eq!(shells.chosen_index(), Some(0));
        shells.show("unknown");
        assert_eq!(shells.active(), Some("t1"));
        shells.choose(spot("archived"));
        assert_eq!(shells.chosen(), Some(&spot("archived")), "an agent outside the list can be asked for");
        assert_eq!(shells.active(), None);
    }

    #[test]
    fn closing_shows_the_next_shell_in_the_same_spot_and_forgets_a_spot_that_left() {
        let mut shells = Shells::default();
        shells.list(vec![spot("a")]);
        shells.choose(spot("a"));
        shells.opened("t1", spot("a"));
        shells.opened("t2", spot("a"));
        shells.opened("t2", spot("a"));
        shells.closed("t1");
        assert_eq!(shells.active(), Some("t2"));
        shells.list(Vec::new());
        assert_eq!(shells.spots().len(), 1);
        shells.closed("t2");
        assert!(shells.active().is_none());
        assert!(!shells.list(Vec::new()), "nothing changed");
        assert_eq!(shells.chosen(), Some(&spot("a")), "the picker does not move by itself");
        shells.choose(spot("b"));
        assert!(shells.list(vec![spot("b")]));
        assert_eq!(shells.spots(), [spot("b")]);
    }

    #[test]
    fn a_renamed_agent_is_renamed_on_its_open_shell() {
        let mut shells = Shells::default();
        shells.list(vec![spot("a")]);
        shells.opened("t1", spot("a"));
        shells.list(vec![Spot { scope: agent("a"), label: "New name".into() }]);
        assert_eq!(shells.open()[0].spot.label, "New name");
    }
}
