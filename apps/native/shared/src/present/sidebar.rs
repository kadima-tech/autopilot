use crate::api::Workstream;
use crate::needs_action::{self, NeedsAction};
use crate::present::plural;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupKey {
    Ready,
    NeedsAction,
    Running,
    Backlog,
    Queued,
    Archived,
}

impl GroupKey {
    pub const ORDER: [GroupKey; 6] = [
        GroupKey::Ready,
        GroupKey::NeedsAction,
        GroupKey::Running,
        GroupKey::Backlog,
        GroupKey::Queued,
        GroupKey::Archived,
    ];

    /// Persisted open/closed state is keyed by this.
    pub fn key(self) -> &'static str {
        match self {
            GroupKey::Ready => "ready",
            GroupKey::NeedsAction => "needs_action",
            GroupKey::Running => "running",
            GroupKey::Backlog => "backlog",
            GroupKey::Queued => "queued",
            GroupKey::Archived => "archived",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ORDER.into_iter().find(|group| group.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            GroupKey::NeedsAction => "Needs Action",
            GroupKey::Running => "Running",
            GroupKey::Backlog => "Backlog",
            GroupKey::Ready => "Review & Merge",
            GroupKey::Queued => "Queued",
            GroupKey::Archived => "Archived",
        }
    }

    pub fn empty_note(self) -> &'static str {
        match self {
            GroupKey::Ready => "Nothing ready to review or merge.",
            GroupKey::NeedsAction => "Nothing needs you right now.",
            GroupKey::Running => "Nothing running.",
            GroupKey::Backlog => "No backlog.",
            GroupKey::Queued => "Queue is empty.",
            GroupKey::Archived => "Nothing archived.",
        }
    }

    pub fn open_by_default(self) -> bool {
        matches!(
            self,
            GroupKey::NeedsAction | GroupKey::Running | GroupKey::Backlog
        )
    }

    pub fn is_attention(self) -> bool {
        self == GroupKey::NeedsAction
    }

    fn holds(self, ws: &Workstream) -> bool {
        !matches!(self, GroupKey::NeedsAction | GroupKey::Archived) && crate::branch::presentation(ws).group.as_str() == self.key()
    }
}

/// A workstream with two waits has two Needs Action rows, each the shared needs-action record.
#[derive(Debug, Clone)]
pub struct SidebarRow<'a> {
    pub workstream: &'a Workstream,
    pub needs: Option<NeedsAction>,
}

impl SidebarRow<'_> {
    pub fn title(&self) -> &str {
        &self.workstream.title
    }

    /// The project, then what the wait asks for, as the ticket strip names it.
    pub fn short(&self, project: impl Fn(&str) -> String) -> String {
        match &self.needs {
            Some(item) => format!("{} \u{b7} {}", project(&self.workstream.project_id), item.variant.label()),
            None => project(&self.workstream.project_id),
        }
    }
}

impl SidebarRow<'_> {
    /// `project` maps a project id to its name.
    pub fn sub(&self, key: GroupKey, project: impl Fn(&str) -> String) -> String {
        let ws = self.workstream;
        let model = || {
            ws.latest_run
                .as_ref()
                .and_then(|run| run.model.as_deref())
                .map(|model| model.split('/').next().unwrap_or(model).to_owned())
                .unwrap_or_else(|| "—".to_owned())
        };
        match key {
            GroupKey::Ready => {
                let lead = if ws.status == "ready_for_review" {
                    "Ready for review"
                } else {
                    "Ready to merge"
                };
                let commits = ws.stats.commits;
                format!(
                    "{lead} · +{} −{} · {commits} commit{}",
                    ws.stats.additions,
                    ws.stats.deletions,
                    plural(commits)
                )
            }
            GroupKey::NeedsAction => match &self.needs {
                Some(item) => item.headline.clone(),
                None => ws.title.clone(),
            },
            GroupKey::Running => match &ws.imported_session {
                Some(session) => format!(
                    "{} · {}",
                    session.harness.clone().unwrap_or_default(),
                    session
                        .model
                        .clone()
                        .unwrap_or_else(|| "default model".to_owned())
                ),
                None => format!("{} · {}", model(), project(&ws.project_id)),
            },
            GroupKey::Backlog => format!("From Conductor · {}", ws.branch),
            GroupKey::Queued => project(&ws.project_id),
            GroupKey::Archived => ws.branch.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SidebarGroup<'a> {
    pub key: GroupKey,
    pub rows: Vec<SidebarRow<'a>>,
}

impl SidebarGroup<'_> {
    pub fn label(&self) -> &'static str {
        self.key.label()
    }

    pub fn count(&self) -> usize {
        self.rows.len()
    }
}

/// The archive is not project-scoped on load, so it is filtered to `project` here.
pub fn sidebar_groups<'a>(
    workstreams: &'a [Workstream],
    archived: &'a [Workstream],
    project: Option<&str>,
) -> Vec<SidebarGroup<'a>> {
    GroupKey::ORDER
        .into_iter()
        .map(|key| {
            let rows = match key {
                GroupKey::NeedsAction => workstreams
                    .iter()
                    .flat_map(|ws| {
                        if !ws.attentions.is_empty() {
                            return needs_action::of_workstream(ws)
                                .into_iter()
                                .map(|item| SidebarRow {
                                    workstream: ws,
                                    needs: Some(item),
                                })
                                .collect();
                        }
                        if crate::branch::presentation(ws).group.as_str() == key.key() {
                            vec![plain_row(ws)]
                        } else {
                            Vec::new()
                        }
                    })
                    .collect(),
                GroupKey::Archived => archived
                    .iter()
                    .filter(|ws| project.is_none_or(|id| ws.project_id == id))
                    .map(plain_row)
                    .collect(),
                _ => workstreams
                    .iter()
                    .filter(|ws| key.holds(ws))
                    .map(plain_row)
                    .collect(),
            };
            SidebarGroup { key, rows }
        })
        .collect()
}

fn plain_row(workstream: &Workstream) -> SidebarRow<'_> {
    SidebarRow {
        workstream,
        needs: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(id: &str, project: &str, status: &str) -> Workstream {
        Workstream {
            id: id.into(),
            project_id: project.into(),
            title: format!("{id} title"),
            status: status.into(),
            ..Default::default()
        }
    }

    fn attention(id: &str, kind: &str, title: &str) -> crate::api::Attention {
        crate::api::Attention {
            id: id.into(),
            kind: kind.into(),
            title: title.into(),
            ..Default::default()
        }
    }

    fn group<'a>(groups: &'a [SidebarGroup<'a>], key: GroupKey) -> &'a SidebarGroup<'a> {
        groups.iter().find(|g| g.key == key).expect("group")
    }

    fn ids(group: &SidebarGroup) -> Vec<String> {
        group.rows.iter().map(|r| r.workstream.id.clone()).collect()
    }

    #[test]
    fn review_and_merge_is_the_first_group_above_needs_action() {
        let groups = sidebar_groups(&[], &[], None);
        let labels: Vec<_> = groups.iter().map(SidebarGroup::label).collect();
        assert_eq!(
            labels,
            [
                "Review & Merge",
                "Needs Action",
                "Running",
                "Backlog",
                "Queued",
                "Archived"
            ]
        );
    }

    #[test]
    fn workstreams_are_grouped_by_status_in_their_given_order() {
        let list = [
            ws("a", "p", "running"),
            ws("b", "p", "ready_for_review"),
            ws("c", "p", "done"),
            ws("d", "p", "ready_to_merge"),
            ws("e", "p", "queued"),
            ws("f", "p", "backlog"),
            ws("g", "p", "failed"),
            ws("h", "p", "cancelled"),
            ws("i", "p", "needs_action"),
            ws("j", "p", "running"),
        ];
        let groups = sidebar_groups(&list, &[], None);
        assert_eq!(ids(group(&groups, GroupKey::Ready)), ["b", "d"]);
        assert_eq!(ids(group(&groups, GroupKey::Running)), ["a", "j"]);
        assert_eq!(ids(group(&groups, GroupKey::Backlog)), ["f"]);
        assert_eq!(ids(group(&groups, GroupKey::Queued)), ["e"]);
        assert_eq!(ids(group(&groups, GroupKey::NeedsAction)), ["c", "g", "h", "i"]);
    }

    #[test]
    fn needs_action_has_one_row_per_attention_item() {
        let mut first = ws("a", "p", "needs_action");
        first.attentions = vec![
            attention("x", "approval", "Run rm -rf build?"),
            attention("y", "clarification", "Which database?"),
        ];
        let mut second = ws("b", "p", "running");
        second.attentions = vec![attention("z", "failure", "Tests failed")];
        let list = [first, second];
        let groups = sidebar_groups(&list, &[], None);
        let needs = group(&groups, GroupKey::NeedsAction);
        assert_eq!(needs.count(), 3);
        let shorts: Vec<_> = needs.rows.iter().map(|row| row.short(|id| id.to_owned())).collect();
        assert_eq!(
            shorts,
            ["p \u{b7} Approval needed", "p \u{b7} Answer a question", "p \u{b7} Failed"]
        );
        let headlines: Vec<_> = needs.rows.iter().map(|row| row.sub(GroupKey::NeedsAction, |id| id.to_owned())).collect();
        assert_eq!(headlines, ["Run rm -rf build?", "Which database?", "Tests failed"]);
        assert_eq!(ids(needs), ["a", "a", "b"]);
        assert!(needs.key.is_attention());
        assert_eq!(ids(group(&groups, GroupKey::Running)), ["b"]);
    }

    #[test]
    fn the_archive_is_filtered_to_the_selected_project() {
        let archived = [ws("a", "p1", "done"), ws("b", "p2", "failed")];
        let all = sidebar_groups(&[], &archived, None);
        assert_eq!(ids(group(&all, GroupKey::Archived)), ["a", "b"]);
        let one = sidebar_groups(&[], &archived, Some("p2"));
        assert_eq!(ids(group(&one, GroupKey::Archived)), ["b"]);
    }

    #[test]
    fn keys_round_trip_and_defaults_match_the_web_store() {
        for key in GroupKey::ORDER {
            assert_eq!(GroupKey::from_key(key.key()), Some(key));
        }
        let open: Vec<_> = GroupKey::ORDER
            .into_iter()
            .filter(|key| key.open_by_default())
            .collect();
        assert_eq!(
            open,
            [GroupKey::NeedsAction, GroupKey::Running, GroupKey::Backlog]
        );
        assert_eq!(GroupKey::Queued.empty_note(), "Queue is empty.");
    }

    #[test]
    fn row_subtitles_follow_the_web_groups() {
        let mut ready = ws("a", "p1", "ready_for_review");
        ready.stats.additions = 4;
        ready.stats.commits = 1;
        let row = SidebarRow {
            workstream: &ready,
            needs: None,
        };
        let project = |id: &str| format!("Project {id}");
        assert_eq!(
            row.sub(GroupKey::Ready, project),
            "Ready for review · +4 −0 · 1 commit"
        );
        assert_eq!(row.sub(GroupKey::Queued, project), "Project p1");
        assert_eq!(row.sub(GroupKey::Running, project), "— · Project p1");
        assert_eq!(row.sub(GroupKey::NeedsAction, project), "a title");
        let mut done = ws("b", "p1", "done");
        done.branch = "agent/merged".into();
        let row = SidebarRow {
            workstream: &done,
            needs: None,
        };
        assert_eq!(row.sub(GroupKey::Archived, project), "agent/merged");
    }
}
