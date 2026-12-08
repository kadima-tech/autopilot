//! The Engineering view's sidebar: the status groups, j/k through their rows
//! and the archive. Rendering lives in `crate::shell`.

use super::EngineeringScreen;
use autopilot_kit::nav::{self, RowRef};
use autopilot_kit::sidebar::Sidebar;
use autopilot_kit::sidebar::{Group, Row};
use autopilot_plugin::HostRequest;
use autopilot_shared::api::Workstream;
use autopilot_shared::present::{project_filter, sidebar_groups, GroupKey, ProjectFilters, SidebarGroup};
use autopilot_ui::list;
use gpui::Context;
use std::rc::Rc;

/// How often the listed workstreams' CI is read again. The server reuses a
/// read for a minute, so asking sooner would not be fresher.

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
        self.open_listed(row.workstream_id.clone(), cx);
    }

    /// Open a listed workstream, archived ones included.
    pub(super) fn open_listed(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.workstreams.iter().any(|ws| ws.id == id) {
            if let Some(ws) = self.archived.iter().flatten().find(|ws| ws.id == id) {
                self.workstreams.push(ws.clone());
            }
        }
        self.select(id, cx);
        cx.notify();
    }

    /// A listed workstream by id, archived ones included.
    pub(super) fn listed(&self, id: &str) -> Option<&Workstream> {
        self.workstreams.iter().chain(self.archived.iter().flatten()).find(|ws| ws.id == id)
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
                    .map(|row| crate::marks::sidebar_row(group.key, row, &project_name))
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

        let (toggle, select) = (cx.entity().downgrade(), cx.entity().downgrade());
        let (search, new_task) = (self.host.clone(), self.host.clone());
        Sidebar {
            on_search: Rc::new(move |_, _| search.request(HostRequest::OpenPalette)),
            on_new_task: Rc::new(move |_, _| new_task.request(HostRequest::NewTask)),
            groups: models,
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
