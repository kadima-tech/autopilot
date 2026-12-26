use super::{relative_time, status_label, GroupKey, Tone};
use crate::api::{Project, Workstream};
use crate::branch;
use crate::pending::{Destination, Request};
use crate::planning::{BreakoutState, PlanningBreakout};
use crate::shell::AgentRef;
use autopilot_contracts::pending::{ActivityState, PendingKind};
use autopilot_contracts::views::WorkstreamKind;
use std::collections::{BTreeMap, HashMap};

pub const IDLE: &str = "Nothing running";
const AGENTS_SHOWN: usize = 12;
const OLDER_SHOWN: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Subagents,
    Imported,
    Archived,
}

impl Section {
    pub fn key(self) -> &'static str {
        match self {
            Section::Subagents => "subagents",
            Section::Imported => "imported",
            Section::Archived => "archived",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Section::Subagents => "Subagents",
            Section::Imported => "From Conductor",
            Section::Archived => "Archived",
        }
    }

    fn open_by_default(self) -> bool {
        self == Section::Subagents
    }

    fn shown(self) -> usize {
        if self == Section::Subagents { AGENTS_SHOWN } else { OLDER_SHOWN }
    }

    pub fn fold(self, project: &str) -> String {
        format!("{project}/{}", self.key())
    }

    pub fn all_shown(self, project: &str) -> String {
        format!("{project}/{}/all", self.key())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Project {
        name: String,
        activity: String,
        dot: Option<Tone>,
        pending: usize,
        open: bool,
        /// Its manager or one of its agents is on show.
        current: bool,
    },
    Request {
        id: String,
        kind: Option<PendingKind>,
        title: String,
        age: String,
        detail: String,
    },
    Quiet,
    Section {
        section: Section,
        count: Option<usize>,
        open: bool,
    },
    Agent {
        agent: AgentRef,
        title: String,
        note: String,
        tone: Tone,
        detail: String,
        last: bool,
    },
    Note(String),
    More {
        section: Section,
        hidden: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    pub project: String,
    pub selected: bool,
    pub kind: RowKind,
}

#[derive(Debug, Clone, Default)]
pub struct Selected<'a> {
    pub project: Option<&'a str>,
    pub agent: Option<AgentRef>,
    pub request: Option<&'a str>,
}

pub struct Tree<'a> {
    pub projects: Vec<&'a Project>,
    pub workstreams: &'a [Workstream],
    /// `None` until the archive was read.
    pub archived: Option<&'a [Workstream]>,
    pub breakouts: &'a HashMap<String, Vec<PlanningBreakout>>,
    /// `None` until the feed was read.
    pub pending: Option<&'a [Request]>,
    pub folds: &'a BTreeMap<String, bool>,
    pub selected: Selected<'a>,
    pub ticket: &'a dyn Fn(&str) -> Option<String>,
    pub now: i64,
}

pub fn is_open(folds: &BTreeMap<String, bool>, key: &str, default: bool) -> bool {
    folds.get(key).copied().unwrap_or(default)
}

pub fn collapse_all(folds: &mut BTreeMap<String, bool>, projects: &[String]) {
    let open = !any_open(folds, projects);
    for project in projects {
        folds.insert(project.clone(), open);
    }
}

pub fn any_open(folds: &BTreeMap<String, bool>, projects: &[String]) -> bool {
    projects.iter().any(|project| is_open(folds, project, true))
}

pub fn age(since: &str, now: i64) -> String {
    let text = relative_time(since, now);
    match text.strip_suffix(" ago") {
        Some(age) if !age.ends_with('s') => age.to_owned(),
        _ if text.is_empty() => text,
        _ => "now".to_owned(),
    }
}

pub fn elsewhere<'a>(pending: &'a [Request], open: &[String]) -> Vec<&'a Request> {
    pending.iter().filter(|request| !open.contains(&request.project_id)).collect()
}

struct Agent {
    rank: u8,
    agent: AgentRef,
    title: String,
    note: String,
    tone: Tone,
    detail: String,
}

fn titled(title: &str) -> String {
    match title.trim() {
        "" => "Untitled".to_owned(),
        title => title.to_owned(),
    }
}

impl Tree<'_> {
    fn agent(&self, ws: &Workstream) -> Agent {
        let shown = branch::presentation(ws);
        let queued = shown.group.as_str() == GroupKey::Queued.key();
        let rank = match ws.status.as_str() {
            "done" | "cancelled" => 3,
            _ if queued => 2,
            _ => 0,
        };
        let ticket = ws.project_task_id.as_deref().and_then(|id| (self.ticket)(id));
        let note = match (rank, ws.kind(), ticket) {
            (0, WorkstreamKind::Work, Some(ticket)) => ticket,
            (0, WorkstreamKind::Work, None) | (2.., _, _) => status_label(&ws.status).to_owned(),
            (_, kind, _) => kind.label().to_owned(),
        };
        Agent {
            rank,
            agent: AgentRef::Workstream(ws.id.clone()),
            title: titled(&ws.title),
            note,
            tone: branch::tone_of(shown.tone),
            detail: [ws.title.as_str(), ws.kind().label(), &shown.label, &ws.branch].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "),
        }
    }

    fn breakout(&self, breakout: &PlanningBreakout) -> Agent {
        Agent {
            rank: 1,
            agent: AgentRef::Breakout(breakout.conversation_id.clone()),
            title: titled(&breakout.title),
            note: "Breakout".into(),
            tone: Tone::Normal,
            detail: [breakout.title.as_str(), breakout.problem.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "),
        }
    }

    fn section(&self, project: &str, section: Section) -> Option<Vec<Agent>> {
        let imported = |ws: &&Workstream| branch::presentation(ws).group.as_str() == GroupKey::Backlog.key();
        let own = |list: &[Workstream], wanted: &dyn Fn(&&Workstream) -> bool| -> Vec<Agent> {
            let mut found: Vec<&Workstream> = list.iter().filter(|ws| ws.project_id == project && wanted(ws)).collect();
            found.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
            found.into_iter().map(|ws| self.agent(ws)).collect()
        };
        Some(match section {
            Section::Subagents => {
                let mut agents = own(self.workstreams, &|ws| !ws.archived && !imported(ws));
                let open = self.breakouts.get(project).into_iter().flatten().filter(|breakout| BreakoutState::parse(&breakout.status) == BreakoutState::Open);
                agents.extend(open.map(|breakout| self.breakout(breakout)));
                agents.sort_by_key(|agent| agent.rank);
                agents
            }
            Section::Imported => own(self.workstreams, &|ws| !ws.archived && imported(ws)),
            Section::Archived => own(self.archived?, &|ws| ws.archived),
        })
    }

    fn push_section(&self, rows: &mut Vec<TreeRow>, project: &str, section: Section) {
        let agents = self.section(project, section);
        if section != Section::Archived && agents.as_ref().is_none_or(Vec::is_empty) {
            return;
        }
        let row = |kind| TreeRow { project: project.to_owned(), selected: false, kind };
        let open = is_open(self.folds, &section.fold(project), section.open_by_default());
        rows.push(row(RowKind::Section { section, count: agents.as_ref().map(Vec::len), open }));
        if !open {
            return;
        }
        let Some(agents) = agents else {
            rows.push(row(RowKind::Note("Loading…".into())));
            return;
        };
        if agents.is_empty() {
            rows.push(row(RowKind::Note(GroupKey::Archived.empty_note().into())));
            return;
        }
        let chosen = self.selected.request.is_none().then_some(self.selected.agent.as_ref()).flatten();
        let past_the_limit = agents.iter().skip(section.shown()).any(|agent| Some(&agent.agent) == chosen);
        let limit = if past_the_limit || is_open(self.folds, &section.all_shown(project), false) { agents.len() } else { section.shown() };
        let count = agents.len();
        for (ix, agent) in agents.into_iter().take(limit).enumerate() {
            let selected = Some(&agent.agent) == chosen;
            let kind = RowKind::Agent {
                agent: agent.agent,
                title: agent.title,
                note: agent.note,
                tone: agent.tone,
                detail: agent.detail,
                last: ix + 1 == count.min(limit),
            };
            rows.push(TreeRow { selected, ..row(kind) });
        }
        if count > limit {
            rows.push(row(RowKind::More { section, hidden: count - limit }));
        }
    }

    pub fn rows(&self) -> Vec<TreeRow> {
        let mut rows = Vec::new();
        for project in &self.projects {
            let requests: Vec<&Request> = self.pending.into_iter().flatten().filter(|request| request.project_id == project.id).collect();
            let open = is_open(self.folds, &project.id, true);
            let here = self.selected.project == Some(project.id.as_str());
            let activity = project.activity.as_ref();
            let dot = activity.and_then(|activity| match activity.state {
                ActivityState::Working | ActivityState::Delegating => Some(Tone::Green),
                ActivityState::Waiting => Some(Tone::Amber),
                ActivityState::Tracking => None,
            });
            rows.push(TreeRow {
                project: project.id.clone(),
                selected: here && self.selected.agent.is_none() && self.selected.request.is_none(),
                kind: RowKind::Project {
                    name: project.name.clone(),
                    activity: activity.map_or(IDLE, |activity| activity.text.as_str()).to_owned(),
                    dot,
                    pending: requests.len(),
                    open,
                    current: here,
                },
            });
            if !open {
                continue;
            }
            rows.extend(requests.iter().map(|request| TreeRow {
                project: project.id.clone(),
                selected: self.selected.request == Some(request.id.as_str()),
                kind: RowKind::Request {
                    id: request.id.clone(),
                    kind: request.kind,
                    title: request.title.clone(),
                    age: age(&request.since, self.now),
                    detail: [Some(request.title.as_str()), request.subject.as_deref(), Some(request.detail.as_str())]
                        .into_iter()
                        .flatten()
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · "),
                },
            }));
            if requests.is_empty() && self.pending.is_some() {
                rows.push(TreeRow { project: project.id.clone(), selected: false, kind: RowKind::Quiet });
            }
            for section in [Section::Subagents, Section::Imported, Section::Archived] {
                self.push_section(&mut rows, &project.id, section);
            }
        }
        rows
    }
}

pub fn open_request<'a>(pending: &'a [Request], opened: Option<&str>, agent: Option<&AgentRef>) -> Option<&'a str> {
    let request = pending.iter().find(|request| Some(request.id.as_str()) == opened)?;
    let there = match (request.destination(), agent) {
        (Destination::Workstream(id), Some(AgentRef::Workstream(shown))) => &id == shown,
        (Destination::Conversation(id), Some(AgentRef::Breakout(shown))) => &id == shown,
        (Destination::Workstream(_), _) | (_, Some(_)) => false,
        (_, None) => true,
    };
    there.then_some(request.id.as_str())
}

pub fn step(rows: &[TreeRow], delta: isize) -> Option<&TreeRow> {
    let stops: Vec<&TreeRow> = rows.iter().filter(|row| matches!(row.kind, RowKind::Project { .. } | RowKind::Request { .. } | RowKind::Agent { .. })).collect();
    let last = stops.len().checked_sub(1)?;
    let ix = match stops.iter().position(|row| row.selected) {
        Some(current) => current.saturating_add_signed(delta).min(last),
        None => 0,
    };
    Some(stops[ix])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::present::parse_iso_seconds;
    use autopilot_contracts::pending::ProjectActivity;
    use serde_json::json;

    fn project(id: &str) -> Project {
        Project { id: id.into(), name: format!("{id} name"), ..Default::default() }
    }

    fn ws(id: &str, status: &str, created: &str) -> Workstream {
        Workstream { id: id.into(), project_id: "p".into(), title: id.to_uppercase(), status: status.into(), created_at: created.into(), ..Default::default() }
    }

    fn breakout(id: &str, status: &str) -> PlanningBreakout {
        PlanningBreakout { conversation_id: id.into(), title: id.to_uppercase(), status: status.into(), ..Default::default() }
    }

    fn request(id: &str, project: &str, workstream: Option<&str>) -> Request {
        serde_json::from_value(json!({ "id": id, "kind": "approval", "projectId": project, "title": id, "since": "2026-01-01T10:00:00Z", "links": { "workstreamId": workstream } })).unwrap()
    }

    #[derive(Default)]
    struct Data {
        projects: Vec<Project>,
        workstreams: Vec<Workstream>,
        archived: Option<Vec<Workstream>>,
        breakouts: HashMap<String, Vec<PlanningBreakout>>,
        pending: Option<Vec<Request>>,
        folds: BTreeMap<String, bool>,
    }

    impl Data {
        fn rows(&self, selected: Selected) -> Vec<TreeRow> {
            Tree {
                projects: self.projects.iter().collect(),
                workstreams: &self.workstreams,
                archived: self.archived.as_deref(),
                breakouts: &self.breakouts,
                pending: self.pending.as_deref(),
                folds: &self.folds,
                selected,
                ticket: &|id| (id == "t1").then(|| "KAD-1".to_owned()),
                now: parse_iso_seconds("2026-01-01T10:09:00Z").unwrap(),
            }
            .rows()
        }
    }

    fn line(row: &TreeRow) -> String {
        let text = match &row.kind {
            RowKind::Project { activity, pending, open, .. } => format!("{} [{activity}] {pending} {open}", row.project),
            RowKind::Request { title, age, .. } => format!("! {title} {age}"),
            RowKind::Quiet => "quiet".into(),
            RowKind::Section { section, count, open } => format!("{} {count:?} {open}", section.label()),
            RowKind::Agent { title, note, last, .. } => format!("- {title} ({note}){}", if *last { " end" } else { "" }),
            RowKind::Note(text) => text.clone(),
            RowKind::More { hidden, .. } => format!("+{hidden}"),
        };
        if row.selected { format!("> {text}") } else { text }
    }

    fn lines(rows: &[TreeRow]) -> Vec<String> {
        rows.iter().map(line).collect()
    }

    #[test]
    fn a_project_lists_its_requests_and_then_engineers_and_breakouts_together() {
        let mut busy = project("p");
        busy.activity = Some(ProjectActivity { state: ActivityState::Working, text: "Releasing v2".into(), since: String::new(), conversation_id: None });
        let mut ticketed = ws("a", "running", "2026-01-02");
        ticketed.project_task_id = Some("t1".into());
        let mut review = ws("r", "running", "2026-01-01");
        review.kind = Some("review".into());
        let data = Data {
            projects: vec![busy, project("q")],
            workstreams: vec![ws("done", "done", "2026-01-09"), ws("later", "queued", "2026-01-08"), review, ticketed],
            breakouts: HashMap::from([("p".to_owned(), vec![breakout("b", "open"), breakout("old", "returned")])]),
            pending: Some(vec![request("ask", "p", None), request("else", "z", None)]),
            ..Default::default()
        };
        let rows = data.rows(Selected { project: Some("p"), ..Default::default() });
        assert_eq!(
            lines(&rows),
            [
                "> p [Releasing v2] 1 true",
                "! ask 9m",
                "Subagents Some(5) true",
                "- A (KAD-1)",
                "- R (Review)",
                "- B (Breakout)",
                "- LATER (Queued)",
                "- DONE (Merged) end",
                "Archived None false",
                "q [Nothing running] 0 true",
                "quiet",
                "Archived None false",
            ]
        );
        assert_eq!(elsewhere(data.pending.as_deref().unwrap(), &["p".into(), "q".into()]).len(), 1, "a project that is not open still counts");
    }

    #[test]
    fn a_folded_project_keeps_only_its_own_line_and_its_count() {
        let mut data = Data { projects: vec![project("p")], workstreams: vec![ws("a", "running", "")], pending: Some(vec![request("ask", "p", None)]), ..Default::default() };
        let ids = ["p".to_owned()];
        collapse_all(&mut data.folds, &ids);
        assert_eq!(lines(&data.rows(Selected::default())), ["p [Nothing running] 1 false"]);
        assert!(!any_open(&data.folds, &ids));
        collapse_all(&mut data.folds, &ids);
        assert!(data.rows(Selected::default()).len() > 1);
    }

    #[test]
    fn imported_and_archived_work_stay_in_sections_of_their_own() {
        let mut old = ws("old", "done", "");
        old.archived = true;
        let mut data = Data { projects: vec![project("p")], workstreams: vec![ws("branch", "backlog", "")], ..Default::default() };
        data.folds.insert(Section::Archived.fold("p"), true);
        assert_eq!(lines(&data.rows(Selected::default()))[1..], ["From Conductor Some(1) false", "Archived None true", "Loading…"]);
        data.archived = Some(vec![old]);
        let rows = data.rows(Selected { project: Some("p"), agent: Some(AgentRef::Workstream("old".into())), request: None });
        assert!(line(rows.last().unwrap()).starts_with("> - OLD"));
        assert!(matches!(rows[0], TreeRow { selected: false, kind: RowKind::Project { current: true, .. }, .. }), "its project is still marked");
        data.archived = Some(Vec::new());
        assert_eq!(line(data.rows(Selected::default()).last().unwrap()), "Nothing archived.");
    }

    #[test]
    fn a_long_list_is_cut_unless_the_open_agent_is_further_down() {
        let many: Vec<Workstream> = (0..AGENTS_SHOWN + 3).map(|ix| ws(&format!("w{ix:02}"), "running", "")).collect();
        let mut data = Data { projects: vec![project("p")], workstreams: many, ..Default::default() };
        let agents = |rows: &[TreeRow]| rows.iter().filter(|row| matches!(row.kind, RowKind::Agent { .. })).count();
        let rows = data.rows(Selected::default());
        assert_eq!(agents(&rows), AGENTS_SHOWN);
        assert!(lines(&rows).contains(&"+3".to_owned()));
        let rows = data.rows(Selected { agent: Some(AgentRef::Workstream("w14".into())), ..Default::default() });
        assert_eq!(agents(&rows), AGENTS_SHOWN + 3);
        data.folds.insert(Section::Subagents.all_shown("p"), true);
        assert_eq!(agents(&data.rows(Selected::default())), AGENTS_SHOWN + 3);
    }

    #[test]
    fn an_open_request_stays_lit_while_its_place_is_shown() {
        let pending = [request("ask", "p", Some("a"))];
        let on = |id: &str| Some(AgentRef::Workstream(id.to_owned()));
        assert_eq!(open_request(&pending, Some("ask"), on("a").as_ref()), Some("ask"));
        assert_eq!(open_request(&pending, Some("ask"), on("b").as_ref()), None);
        assert_eq!(open_request(&pending, Some("ask"), None), None);
        assert_eq!(open_request(&[], Some("ask"), on("a").as_ref()), None, "it was handled");
        assert_eq!(open_request(&[request("plan", "p", None)], Some("plan"), None), Some("plan"));
    }

    #[test]
    fn the_arrow_keys_walk_projects_requests_and_agents() {
        let data = Data { projects: vec![project("p"), project("q")], workstreams: vec![ws("a", "running", "")], pending: Some(vec![request("ask", "p", None)]), ..Default::default() };
        let walk = |selected: Selected, delta| line(step(&data.rows(selected), delta).unwrap());
        let start = || Selected { project: Some("p"), ..Default::default() };
        assert!(walk(start(), 1).starts_with("! ask"));
        assert!(walk(Selected { request: Some("ask"), ..start() }, 1).starts_with("- A"));
        assert!(walk(Selected { agent: Some(AgentRef::Workstream("a".into())), ..start() }, 1).starts_with("q "));
        assert!(walk(start(), -1).starts_with("> p"));
        assert!(step(&[], 1).is_none());
    }

    #[test]
    fn ages_are_short() {
        let now = parse_iso_seconds("2026-01-03T10:00:00Z").unwrap();
        for (since, expected) in [("2026-01-03T09:59:58Z", "now"), ("2026-01-03T09:59:20Z", "now"), ("2026-01-03T09:29:00Z", "31m"), ("2026-01-03T07:00:00Z", "3h"), ("2026-01-01T10:00:00Z", "2d"), ("", "")] {
            assert_eq!(age(since, now), expected);
        }
    }
}
