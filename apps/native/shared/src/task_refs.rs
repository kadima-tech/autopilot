//! Task references in agent text: the `ptask_…` ids a message mentions, and
//! what each one shows once looked up. Ids stay the key; the label is the
//! task's current title, or an honest placeholder when it cannot be found.

use crate::design::{ProjectTask, BOARD_COLUMNS};
use std::collections::HashMap;
use std::ops::Range;

pub const PREFIX: &str = "ptask_";
pub const LOADING: &str = "loading task…";
pub const UNAVAILABLE: &str = "unavailable task";

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Byte ranges of the task ids in `text`. An id is `ptask_` and one or more
/// `[A-Za-z0-9]` segments joined by `_`, not glued to a preceding word, so
/// surrounding punctuation and a trailing `_` stay outside it.
pub fn find(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find(PREFIX) {
        let start = from + offset;
        from = start + PREFIX.len();
        if start > 0 && is_word(bytes[start - 1]) {
            continue;
        }
        let mut end = from;
        while end < bytes.len() && is_word(bytes[end]) {
            end += 1;
        }
        while end > from && bytes[end - 1] == b'_' {
            end -= 1;
        }
        if end > from {
            found.push(start..end);
            from = end;
        }
    }
    found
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
        let title = self.label();
        match self.status_label() {
            status if status.is_empty() => format!("Open {title}\n{}", self.id),
            status => format!("Open {title} · {status}\n{}", self.id),
        }
    }

    /// The visible label. A task without a title still never shows its id.
    pub fn label(&self) -> &str {
        match self.title.trim() {
            "" => "untitled task",
            title => title,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved<'a> {
    Task(&'a TaskSummary),
    /// The tasks have not been read yet.
    Loading,
    /// Deleted, never existed, or not visible to this user.
    Unavailable,
}

impl<'a> Resolved<'a> {
    pub fn label(&self) -> &'a str {
        match *self {
            Resolved::Task(task) => task.label(),
            Resolved::Loading => LOADING,
            Resolved::Unavailable => UNAVAILABLE,
        }
    }
}

/// The tasks the user can see, by id. Rebuilt whenever the board changes so
/// a rename shows on the next render.
#[derive(Debug, Clone, Default)]
pub struct TaskDirectory {
    loaded: bool,
    tasks: HashMap<String, TaskSummary>,
}

impl TaskDirectory {
    pub fn set(&mut self, tasks: &[ProjectTask]) {
        self.loaded = true;
        self.tasks = tasks
            .iter()
            .map(|task| (task.id.clone(), TaskSummary::from_task(task)))
            .collect();
    }

    /// A failed read resolves nothing rather than waiting forever.
    pub fn set_failed(&mut self) {
        self.loaded = true;
    }

    pub fn get(&self, id: &str) -> Option<&TaskSummary> {
        self.tasks.get(id)
    }

    pub fn all(&self) -> impl Iterator<Item = &TaskSummary> {
        self.tasks.values()
    }

    pub fn resolve(&self, id: &str) -> Resolved<'_> {
        match self.tasks.get(id) {
            Some(task) => Resolved::Task(task),
            None if self.loaded => Resolved::Unavailable,
            None => Resolved::Loading,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn ignores_ids_inside_words_and_bare_prefixes() {
        assert!(ids("myptask_abc and ptask_ and ptask_-x").is_empty());
        assert!(ids("no references here").is_empty());
    }

    #[test]
    fn resolves_titles_loading_and_unavailable() {
        let mut directory = TaskDirectory::default();
        assert_eq!(directory.resolve("ptask_a"), Resolved::Loading);
        directory.set(&[task("ptask_a", "Ship the login page", "in_progress")]);
        let Resolved::Task(found) = directory.resolve("ptask_a") else {
            panic!()
        };
        assert_eq!(found.label(), "Ship the login page");
        assert!(found.tooltip().ends_with("ptask_a"));
        assert_eq!(directory.resolve("ptask_gone"), Resolved::Unavailable);
        assert_eq!(directory.resolve("ptask_gone").label(), UNAVAILABLE);

        directory.set(&[task("ptask_a", "Renamed", "done")]);
        assert_eq!(directory.resolve("ptask_a").label(), "Renamed");
    }

    #[test]
    fn a_failed_read_is_unavailable_and_a_blank_title_is_not_the_id() {
        let mut directory = TaskDirectory::default();
        directory.set_failed();
        assert_eq!(directory.resolve("ptask_a"), Resolved::Unavailable);
        directory.set(&[task("ptask_b", "  ", "backlog")]);
        assert_eq!(directory.resolve("ptask_b").label(), "untitled task");
    }
}
