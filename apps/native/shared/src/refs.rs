//! References in chat text: the ids a message mentions (`ptask_…`, `ws_…`,
//! `run_…`, `paction_…`, `pnote_…`), and what each shows once it is looked
//! up. The id stays the key. The label is the thing's current name, or an
//! honest placeholder ("loading workstream…", "unavailable note") while it
//! cannot be named. Raw ids are only ever in the tooltip.
//!
//! Tasks come from the board read ([`RefDirectory::set`]), which a live board
//! event repeats, so a rename shows on the next render. The other kinds are
//! looked up on demand: laying out a message asks for the ids it cannot name
//! ([`RefDirectory::want`]), and the host answers them in one batch through
//! `GET /api/references` ([`ApiClient::references`]).

use crate::api::{encode, ApiClient, ApiResult};
use crate::de;
use crate::design::{ProjectTask, BOARD_COLUMNS};
use crate::planning::action_operation;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub const LOADING: &str = "loading task…";
pub const UNAVAILABLE: &str = "unavailable task";

/// The most ids one lookup asks for; the server refuses more.
pub const LOOKUP_BATCH: usize = 100;

/// What a reference points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Task,
    Workstream,
    Run,
    Action,
    Note,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Task,
        Kind::Workstream,
        Kind::Run,
        Kind::Action,
        Kind::Note,
    ];

    /// The id prefix, underscore included.
    pub fn prefix(self) -> &'static str {
        match self {
            Kind::Task => "ptask_",
            Kind::Workstream => "ws_",
            Kind::Run => "run_",
            Kind::Action => "paction_",
            Kind::Note => "pnote_",
        }
    }

    /// How a placeholder names the kind.
    pub fn noun(self) -> &'static str {
        match self {
            Kind::Task => "task",
            Kind::Workstream => "workstream",
            Kind::Run => "run",
            Kind::Action => "action",
            Kind::Note => "note",
        }
    }

    /// The `kind` the server answers with.
    fn from_wire(kind: &str) -> Option<Kind> {
        Kind::ALL
            .into_iter()
            .find(|candidate| candidate.noun() == kind)
    }

    /// The kind an id names, by its prefix.
    pub fn of(id: &str) -> Option<Kind> {
        Kind::ALL
            .into_iter()
            .find(|kind| id.starts_with(kind.prefix()))
    }

    pub fn loading(self) -> String {
        format!("loading {}…", self.noun())
    }

    pub fn unavailable(self) -> String {
        format!("unavailable {}", self.noun())
    }
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Where the id body that starts at `from` ends, or `None` when there is none.
///
/// A task id is one or more `[A-Za-z0-9]` segments joined by `_` (seeded and
/// older tasks have readable ids), with a trailing `_` left outside. The other
/// kinds share their prefix with ordinary words (`run_tests`, `ws_url`), so
/// their body is what the control plane generates: at least eight lowercase
/// hex characters, ending at a word boundary.
fn body_end(bytes: &[u8], from: usize, kind: Kind) -> Option<usize> {
    let mut end = from;
    if kind == Kind::Task {
        while end < bytes.len() && is_word(bytes[end]) {
            end += 1;
        }
        while end > from && bytes[end - 1] == b'_' {
            end -= 1;
        }
        return (end > from).then_some(end);
    }
    while end < bytes.len() && matches!(bytes[end], b'0'..=b'9' | b'a'..=b'f') {
        end += 1;
    }
    let bounded = end == bytes.len() || !is_word(bytes[end]);
    (bounded && end - from >= 8).then_some(end)
}

/// Byte ranges of the reference ids in `text`, of every kind, in order. An
/// id is never glued to a preceding word, so surrounding punctuation stays
/// outside it.
pub fn find(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if at > 0 && is_word(bytes[at - 1]) {
            at += 1;
            continue;
        }
        let rest = &bytes[at..];
        let hit = Kind::ALL.into_iter().find_map(|kind| {
            rest.starts_with(kind.prefix().as_bytes())
                .then(|| body_end(bytes, at + kind.prefix().len(), kind))
                .flatten()
        });
        match hit {
            Some(end) => {
                found.push(at..end);
                at = end;
            }
            None => at += 1,
        }
    }
    found
}

/// Whether `text` is nothing but reference ids and the separators between
/// them (`ptask_a`, `ptask_a, ptask_b`), as an agent writes an id in a code
/// span. A command line that merely contains an id is not.
pub fn only_references(text: &str) -> bool {
    let found = find(text);
    if found.is_empty() {
        return false;
    }
    let mut at = 0;
    for range in found
        .iter()
        .chain(std::iter::once(&(text.len()..text.len())))
    {
        if text[at..range.start].bytes().any(is_word) {
            return false;
        }
        at = range.end;
    }
    true
}

/// What a task reference renders as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSummary {
    pub id: String,
    pub project_id: String,
    pub kind: String,
    pub title: String,
    pub status: String,
    /// The tracker's identifier ("COR-4262"), which is how a ticket is named aloud.
    pub identifier: Option<String>,
    /// An imported ticket the viewer has ignored.
    pub ignored: bool,
}

impl TaskSummary {
    pub fn from_task(task: &ProjectTask) -> Self {
        Self {
            id: task.id.clone(),
            project_id: task.project_id.clone(),
            kind: task.kind.clone(),
            title: task.title.clone(),
            status: task.status.clone(),
            identifier: task.external_identifier.clone(),
            ignored: task.ignored,
        }
    }

    pub fn is_design(&self) -> bool {
        self.kind == "design"
    }

    pub fn status_label(&self) -> String {
        BOARD_COLUMNS
            .iter()
            .find(|column| column.status == self.status)
            .map(|column| column.label.to_owned())
            .unwrap_or_else(|| self.status.replace('_', " "))
    }

    /// The hover text: what the link does, then the id for deliberate use.
    pub fn tooltip(&self) -> String {
        tooltip(self.label(), &self.status_label(), &self.id)
    }

    /// The visible label. A task without a title still never shows its id.
    pub fn label(&self) -> &str {
        match self.title.trim() {
            "" => "untitled task",
            title => title,
        }
    }
}

fn tooltip(label: &str, status: &str, id: &str) -> String {
    match status {
        "" => format!("Open {label}\n{id}"),
        status => format!("Open {label} · {status}\n{id}"),
    }
}

/// A workstream, run, planning action or note, as `GET /api/references`
/// names it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Reference {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    /// `workstream`, `run`, `action` or `note`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    /// The workstream's or note's title; for a run, its workstream's title.
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    /// The workstream a run belongs to.
    #[serde(deserialize_with = "de::opt_string")]
    pub workstream_id: Option<String>,
    /// The conversation a planning action was proposed in.
    #[serde(deserialize_with = "de::opt_string")]
    pub conversation_id: Option<String>,
    /// A run's place in its workstream, from 1.
    #[serde(deserialize_with = "de::opt_number")]
    pub number: Option<i64>,
    /// A planning action's input, which names what it does.
    pub action: Option<Value>,
}

impl Reference {
    pub fn kind(&self) -> Option<Kind> {
        Kind::from_wire(&self.kind)
    }

    /// The visible label. `tasks` names the task an action acts on when the
    /// action itself does not.
    pub fn label(&self, tasks: &[(String, String)]) -> String {
        let titled = |noun: &str| match self.title.trim() {
            "" => format!("untitled {noun}"),
            title => title.to_owned(),
        };
        match self.kind() {
            Some(Kind::Run) => match self.number {
                Some(number) => format!("{} · run {number}", titled("workstream")),
                None => format!("{} · run", titled("workstream")),
            },
            Some(Kind::Action) => match &self.action {
                Some(action) if action.is_object() => action_operation(action, tasks),
                _ => "Project change".to_owned(),
            },
            Some(kind) => titled(kind.noun()),
            None => titled("item"),
        }
    }

    pub fn tooltip(&self, tasks: &[(String, String)]) -> String {
        tooltip(&self.label(tasks), &self.status.replace('_', " "), &self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Resolved<'a> {
    Task(&'a TaskSummary),
    Item(&'a Reference),
    /// Not read yet.
    Loading(Kind),
    /// Deleted, never existed, or not visible to this user.
    Unavailable(Kind),
}

/// The references the user can see, by id, shared by every chat surface.
#[derive(Debug, Clone, Default)]
pub struct RefDirectory {
    tasks_loaded: bool,
    tasks: HashMap<String, TaskSummary>,
    /// Whether anyone answers [`Self::want`]. Without a lookup, a kind that
    /// is looked up on demand is unavailable rather than loading forever.
    lookup: bool,
    items: HashMap<String, Reference>,
    /// Looked up and not found, or the lookup failed.
    missing: HashSet<String>,
    /// Asked for and not answered yet.
    asked: HashSet<String>,
    /// Seen while laying out and not asked for yet.
    wanted: Vec<String>,
}

impl RefDirectory {
    pub fn set(&mut self, tasks: &[ProjectTask]) {
        self.tasks_loaded = true;
        self.tasks = tasks
            .iter()
            .map(|task| (task.id.clone(), TaskSummary::from_task(task)))
            .collect();
    }

    /// A failed board read resolves no task rather than waiting forever.
    pub fn set_failed(&mut self) {
        self.tasks_loaded = true;
    }

    pub fn get(&self, id: &str) -> Option<&TaskSummary> {
        self.tasks.get(id)
    }

    pub fn all(&self) -> impl Iterator<Item = &TaskSummary> {
        self.tasks.values()
    }

    /// The tasks as `(id, title)`, for naming the task an action acts on.
    pub fn task_titles(&self) -> Vec<(String, String)> {
        self.tasks
            .values()
            .map(|task| (task.id.clone(), task.label().to_owned()))
            .collect()
    }

    pub fn item(&self, id: &str) -> Option<&Reference> {
        self.items.get(id)
    }

    pub fn resolve(&self, id: &str) -> Resolved<'_> {
        let kind = Kind::of(id).unwrap_or(Kind::Task);
        if kind == Kind::Task {
            return match self.tasks.get(id) {
                Some(task) => Resolved::Task(task),
                None if self.tasks_loaded => Resolved::Unavailable(kind),
                None => Resolved::Loading(kind),
            };
        }
        match self.items.get(id) {
            Some(item) => Resolved::Item(item),
            None if !self.lookup || self.missing.contains(id) => Resolved::Unavailable(kind),
            None => Resolved::Loading(kind),
        }
    }

    /// The visible label of a reference: a name or a placeholder, never the id.
    pub fn label(&self, id: &str) -> Cow<'_, str> {
        match self.resolve(id) {
            Resolved::Task(task) => Cow::Borrowed(task.label()),
            Resolved::Item(item) => Cow::Owned(item.label(&self.task_titles())),
            Resolved::Loading(Kind::Task) => Cow::Borrowed(LOADING),
            Resolved::Unavailable(Kind::Task) => Cow::Borrowed(UNAVAILABLE),
            Resolved::Loading(kind) => Cow::Owned(kind.loading()),
            Resolved::Unavailable(kind) => Cow::Owned(kind.unavailable()),
        }
    }

    /// Let [`Self::want`] queue lookups: someone answers them.
    pub fn enable_lookup(&mut self) {
        self.lookup = true;
    }

    /// Note ids a layout could not name. Returns whether the queue went from
    /// empty to not, which is when the host should be told to look them up;
    /// everything queued before it does goes in the same batch.
    pub fn want<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) -> bool {
        if !self.lookup {
            return false;
        }
        let was_empty = self.wanted.is_empty();
        for id in ids {
            let looked_up = matches!(Kind::of(id), None | Some(Kind::Task))
                || self.items.contains_key(id)
                || self.missing.contains(id)
                || self.asked.contains(id)
                || self.wanted.iter().any(|wanted| wanted == id);
            if !looked_up {
                self.wanted.push(id.to_owned());
            }
        }
        was_empty && !self.wanted.is_empty()
    }

    /// The queued ids, now asked for.
    pub fn take_wanted(&mut self) -> Vec<String> {
        let wanted = std::mem::take(&mut self.wanted);
        self.asked.extend(wanted.iter().cloned());
        wanted
    }

    /// Every id looked up so far, to ask again so renames show.
    pub fn known(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.items.keys().chain(&self.missing).cloned().collect();
        ids.sort();
        ids
    }

    /// The answer to a lookup of `asked`: found ones are named, the rest are
    /// unavailable.
    pub fn answer(&mut self, asked: &[String], found: Vec<Reference>) {
        for id in asked {
            self.asked.remove(id);
            self.items.remove(id);
            self.missing.insert(id.clone());
        }
        for reference in found {
            self.missing.remove(&reference.id);
            self.items.insert(reference.id.clone(), reference);
        }
    }

    /// A failed lookup: what was already named keeps its name, the rest is
    /// unavailable until the next lookup.
    pub fn answer_failed(&mut self, asked: &[String]) {
        for id in asked {
            self.asked.remove(id);
            if !self.items.contains_key(id) {
                self.missing.insert(id.clone());
            }
        }
    }
}

impl ApiClient {
    /// Name the workstreams, runs, planning actions and notes `ids` refer
    /// to. Ids that name nothing the user can see are left out.
    pub fn references(&self, ids: &[String]) -> ApiResult<Vec<Reference>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            references: Vec<Reference>,
        }
        self.get_json::<Body>(&format!("/api/references?ids={}", encode(&ids.join(","))))
            .map(|body| body.references)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids(text: &str) -> Vec<&str> {
        find(text).into_iter().map(|range| &text[range]).collect()
    }

    fn task(id: &str, title: &str, status: &str) -> ProjectTask {
        ProjectTask {
            id: id.into(),
            title: title.into(),
            status: status.into(),
            project_id: "p1".into(),
            kind: "feature".into(),
            ..Default::default()
        }
    }

    #[test]
    fn finds_ids_next_to_punctuation() {
        assert_eq!(
            ids("See ptask_92e782f4a3, (ptask_ab12cd34ef). Also \"ptask_x1\"!"),
            ["ptask_92e782f4a3", "ptask_ab12cd34ef", "ptask_x1"]
        );
        assert_eq!(ids("ptask_design_entry_ next"), ["ptask_design_entry"]);
        assert_eq!(ids("ptask_a/ptask_b"), ["ptask_a", "ptask_b"]);
    }

    #[test]
    fn finds_every_kind_the_control_plane_generates() {
        assert_eq!(
            ids("ws_40d8bfa532 ran run_0a1b2c3d4e for paction_e6b7833df3; see pnote_3580a4c83a."),
            [
                "ws_40d8bfa532",
                "run_0a1b2c3d4e",
                "paction_e6b7833df3",
                "pnote_3580a4c83a"
            ]
        );
        assert_eq!(Kind::of("paction_e6b7833df3"), Some(Kind::Action));
        assert_eq!(Kind::of("conv_1"), None);
    }

    #[test]
    fn ignores_ids_inside_words_bare_prefixes_and_ordinary_words() {
        assert!(ids("myptask_abc and ptask_ and ptask_-x").is_empty());
        assert!(ids("no references here").is_empty());
        assert!(ids("run_tests, ws_url, run_command, pnote_draft, xws_40d8bfa532").is_empty());
        assert!(
            ids("ws_40d8bfa532x run_0a1b").is_empty(),
            "glued or too short"
        );
    }

    #[test]
    fn only_references_is_ids_and_separators() {
        assert!(only_references("ptask_92e782f4a3"));
        assert!(only_references(" ws_40d8bfa532, run_0a1b2c3d4e "));
        assert!(!only_references("autopilot task show ptask_92e782f4a3"));
        assert!(!only_references("ptask_92e782f4a3 done"));
        assert!(!only_references("cargo test"));
    }

    #[test]
    fn resolves_titles_loading_and_unavailable() {
        let mut directory = RefDirectory::default();
        assert_eq!(directory.resolve("ptask_a"), Resolved::Loading(Kind::Task));
        directory.set(&[task("ptask_a", "Ship the login page", "in_progress")]);
        let Resolved::Task(found) = directory.resolve("ptask_a") else {
            panic!()
        };
        assert_eq!(found.label(), "Ship the login page");
        assert!(found.tooltip().ends_with("ptask_a"));
        assert_eq!(
            directory.resolve("ptask_gone"),
            Resolved::Unavailable(Kind::Task)
        );
        assert_eq!(directory.label("ptask_gone"), UNAVAILABLE);

        directory.set(&[task("ptask_a", "Renamed", "done")]);
        assert_eq!(directory.label("ptask_a"), "Renamed");
    }

    #[test]
    fn a_failed_read_is_unavailable_and_a_blank_title_is_not_the_id() {
        let mut directory = RefDirectory::default();
        directory.set_failed();
        assert_eq!(
            directory.resolve("ptask_a"),
            Resolved::Unavailable(Kind::Task)
        );
        directory.set(&[task("ptask_b", "  ", "backlog")]);
        assert_eq!(directory.label("ptask_b"), "untitled task");
    }

    #[test]
    fn other_kinds_are_looked_up_once_in_one_batch() {
        let mut directory = RefDirectory::default();
        assert!(
            !directory.want(["ws_40d8bfa532"]),
            "no lookup, nothing queued"
        );
        assert_eq!(directory.label("ws_40d8bfa532"), "unavailable workstream");

        directory.enable_lookup();
        assert_eq!(directory.label("ws_40d8bfa532"), "loading workstream…");
        assert!(
            directory.want(["ws_40d8bfa532", "ptask_a"]),
            "the first want wakes the host"
        );
        assert!(
            !directory.want(["ws_40d8bfa532", "pnote_3580a4c83a"]),
            "later ones join the batch"
        );
        let asked = directory.take_wanted();
        assert_eq!(asked, ["ws_40d8bfa532", "pnote_3580a4c83a"]);
        assert!(
            !directory.want(["ws_40d8bfa532"]),
            "an asked id is not asked again"
        );

        directory.answer(
            &asked,
            vec![Reference {
                id: "ws_40d8bfa532".into(),
                kind: "workstream".into(),
                title: "Ids in chat show as names".into(),
                status: "running".into(),
                ..Default::default()
            }],
        );
        assert_eq!(
            directory.label("ws_40d8bfa532"),
            "Ids in chat show as names"
        );
        assert_eq!(directory.label("pnote_3580a4c83a"), "unavailable note");
        assert!(
            !directory.want(["pnote_3580a4c83a"]),
            "a missing id is not asked again"
        );
        assert_eq!(directory.known(), ["pnote_3580a4c83a", "ws_40d8bfa532"]);
    }

    #[test]
    fn a_failed_lookup_keeps_names_it_had() {
        let mut directory = RefDirectory::default();
        directory.enable_lookup();
        let asked = vec!["ws_40d8bfa532".to_owned(), "run_0a1b2c3d4e".to_owned()];
        directory.answer(
            &asked[..1],
            vec![Reference {
                id: "ws_40d8bfa532".into(),
                kind: "workstream".into(),
                title: "Named".into(),
                ..Default::default()
            }],
        );
        directory.answer_failed(&asked);
        assert_eq!(directory.label("ws_40d8bfa532"), "Named");
        assert_eq!(directory.label("run_0a1b2c3d4e"), "unavailable run");
    }

    #[test]
    fn labels_name_each_kind() {
        let tasks = vec![("ptask_a".to_owned(), "Ship login".to_owned())];
        let run = Reference {
            id: "run_0a1b2c3d4e".into(),
            kind: "run".into(),
            title: "Ship login".into(),
            status: "succeeded".into(),
            number: Some(2),
            ..Default::default()
        };
        assert_eq!(run.label(&tasks), "Ship login · run 2");
        assert_eq!(
            run.tooltip(&tasks),
            "Open Ship login · run 2 · succeeded\nrun_0a1b2c3d4e"
        );
        let action = Reference {
            id: "paction_e6b7833df3".into(),
            kind: "action".into(),
            action: Some(json!({ "kind": "update_task", "taskId": "ptask_a" })),
            ..Default::default()
        };
        assert_eq!(action.label(&tasks), "Update task: Ship login");
        let note = Reference {
            id: "pnote_3580a4c83a".into(),
            kind: "note".into(),
            ..Default::default()
        };
        assert_eq!(note.label(&tasks), "untitled note");
    }
}
