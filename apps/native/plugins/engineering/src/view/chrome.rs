//! The Engineering view's sidebar: the status groups, j/k through their rows
//! and the archive. Rendering lives in `crate::shell`.

use super::EngineeringScreen;
use autopilot_kit::nav::{self, RowRef, HARNESSES, RUNTIMES};
use autopilot_kit::sidebar::Sidebar;
use autopilot_kit::sidebar::{Group, Row};
use autopilot_plugin::HostRequest;
use autopilot_shared::api::Workstream;
use autopilot_shared::present::{
    harness_rows, project_filter, sidebar_groups, GroupKey, ProjectFilters, SidebarGroup,
};
use autopilot_ui::{list, DotTone};
use gpui::Context;
use std::rc::Rc;

impl EngineeringScreen {
    pub(super) fn group_open(&self, key: &str) -> bool {
        nav::is_open(key, &self.groups)
    }

    fn visible(&self) -> Vec<Workstream> {
        project_filter(
            &self.workstreams,
            &self.app.projects,
            &ProjectFilters::default(),
            &self.app.scope,
        )
        .into_iter()
        .cloned()
        .collect()
    }

    fn sidebar_groups<'a>(
        &self,
        visible: &'a [Workstream],
        archived: &'a [Workstream],
    ) -> Vec<SidebarGroup<'a>> {
        sidebar_groups(visible, archived, self.app.scope.project_id())
    }

    fn navigable_rows(&self) -> Vec<RowRef> {
        let visible = self.visible();
        let archived = self.archived.clone().unwrap_or_default();
        let groups = self.sidebar_groups(&visible, &archived);
        nav::navigable(&groups, |key| self.group_open(key.key()))
    }

    pub(super) fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.navigable_rows();
        let current = nav::current_row(&rows, self.row_cursor, self.selected.as_deref());
        if let Some(next) = list::step(current, delta, rows.len()) {
            self.select_row(&rows, next, cx);
        }
    }

    fn select_row(&mut self, rows: &[RowRef], ix: usize, cx: &mut Context<Self>) {
        let Some(row) = rows.get(ix) else { return };
        self.row_cursor = Some(ix);
        let id = row.workstream_id.clone();
        if !self.workstreams.iter().any(|ws| ws.id == id) {
            if let Some(ws) = self.archived.iter().flatten().find(|ws| ws.id == id) {
                self.workstreams.push(ws.clone());
            }
        }
        self.select(id, cx);
        cx.notify();
    }

    fn toggle_group(&mut self, key: &str, open: bool, cx: &mut Context<Self>) {
        self.groups.insert(key.to_owned(), open);
        if key == GroupKey::Archived.key() && open && self.archived.is_none() {
            self.load_archived(cx);
        }
        self.host.changed();
        cx.notify();
    }

    pub(super) fn load_archived(&mut self, cx: &mut Context<Self>) {
        if self.archived_loading {
            return;
        }
        self.archived_loading = true;
        self.fetch(
            cx,
            |client| client.workstreams(true),
            |this, result, _| {
                this.archived_loading = false;
                match result {
                    Ok(list) => this.archived = Some(list),
                    Err(error) => this.host.request(HostRequest::Note(format!(
                        "Could not load the archive: {error}"
                    ))),
                }
            },
        );
    }

    pub(super) fn render_sidebar(&self, cx: &mut Context<Self>) -> Sidebar {
        let visible = self.visible();
        let archived = self.archived.clone().unwrap_or_default();
        let groups = self.sidebar_groups(&visible, &archived);
        let rows = nav::navigable(&groups, |key| self.group_open(key.key()));
        let current = nav::current_row(&rows, self.row_cursor, self.selected.as_deref());
        let project_name = |id: &str| {
            self.app
                .project(id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "—".to_owned())
        };

        let mut offset = 0;
        let models: Vec<Group> = groups
            .iter()
            .map(|group| {
                let open = self.group_open(group.key.key());
                let rows: Vec<Row> = group
                    .rows
                    .iter()
                    .map(|row| Row {
                        title: row.title().to_owned().into(),
                        sub: row.sub(group.key, project_name).into(),
                        dot: row_dot(group.key, row.workstream, row.attention),
                    })
                    .collect();
                let selected = current
                    .filter(|ix| open && (offset..offset + rows.len()).contains(ix))
                    .map(|ix| ix - offset);
                let model = Group {
                    key: group.key,
                    open,
                    selected,
                    offset,
                    loading: group.key == GroupKey::Archived && self.archived_loading,
                    rows: Rc::new(rows),
                };
                if open {
                    offset += model.rows.len();
                }
                model
            })
            .collect();

        let (harnesses, instances, sign_in) = harness_rows(&self.app.harnesses);
        let (toggle, select) = (cx.entity().downgrade(), cx.entity().downgrade());
        let (search, new_task) = (self.host.clone(), self.host.clone());
        Sidebar {
            on_search: Rc::new(move |_, _| search.request(HostRequest::OpenPalette)),
            on_new_task: Rc::new(move |_, _| new_task.request(HostRequest::NewTask)),
            groups: models,
            runtimes: self.app.runtimes.clone(),
            runtimes_open: self.group_open(RUNTIMES),
            harnesses,
            harness_instances: instances,
            harness_sign_in: sign_in,
            harnesses_open: self.group_open(HARNESSES),
            on_toggle: Rc::new(move |key, open, _, cx| {
                let _ = toggle.update(cx, |this, cx| this.toggle_group(key, open, cx));
            }),
            on_select: Rc::new(move |ix, window, cx| {
                let _ = select.update(cx, |this, cx| {
                    let rows = this.navigable_rows();
                    this.select_row(&rows, ix, cx);
                    window.focus(&this.focus);
                });
            }),
        }
    }
}

/// The dot the web draws before a row: green while running or merged, the
/// attention tone for an item that needs the user.
fn row_dot(
    key: GroupKey,
    ws: &Workstream,
    attention: Option<&autopilot_shared::api::Attention>,
) -> Option<DotTone> {
    match key {
        GroupKey::NeedsAction => Some(match attention {
            Some(item) if item.severity == "urgent" => DotTone::Error,
            _ => DotTone::Warning,
        }),
        GroupKey::Running => Some(DotTone::Live),
        GroupKey::Recent => Some(if ws.status == "done" {
            DotTone::Live
        } else {
            DotTone::Idle
        }),
        GroupKey::Ready => Some(DotTone::Accent),
        GroupKey::Backlog | GroupKey::Queued | GroupKey::Archived => Some(DotTone::Idle),
    }
}
