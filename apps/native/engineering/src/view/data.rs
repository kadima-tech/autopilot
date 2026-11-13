//! The engineering view's data: the snapshot, the live stream and control
//! channel, the workstream list and selection, and the state file.

use super::{Detail, EngineeringView, Tab};
use crate::chat_source::WorkstreamChatSource;
use crate::control::ControlInput;
use crate::desktop;
use crate::shell::Connection;
use autopilot_chat::chat_view;
use autopilot_shared::api::{ApiClient, ApiResult, Snapshot, StoredEvent, Workstream};
use autopilot_shared::attention;
use autopilot_shared::present::ProjectScope;
use autopilot_shared::stream::{self, LiveUpdate, StreamMessage};
use autopilot_shared::surface::{Control, Screen, ViewState};
use autopilot_ui::harness;
use gpui::{prelude::*, App, Context, Window};
use std::time::Duration;

pub(super) enum Inbound {
    Live(LiveUpdate),
    Control(ControlInput),
}

impl EngineeringView {
    pub(super) fn sync_attention(&mut self) {
        let change = self.attention.update(attention::collect(&self.workstreams));
        desktop::apply(&change);
    }

    pub(super) fn fetch<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        request: impl FnOnce(ApiClient) -> ApiResult<T> + Send + 'static,
        apply: impl FnOnce(&mut Self, ApiResult<T>, &mut Context<Self>) + 'static,
    ) {
        crate::screen::fetch(&self.client, cx, request, apply);
    }

    pub(super) fn load_snapshot(&mut self, cx: &mut Context<Self>) {
        self.fetch(
            cx,
            |client| client.snapshot(),
            |this, result, cx| match result {
                Ok(snapshot) => {
                    let cursor = snapshot.cursor;
                    this.apply_snapshot(snapshot, cx);
                    this.start_stream(cursor);
                }
                Err(error) => {
                    this.load_error = Some(error.to_string());
                    this.connection = Connection::Offline(error.to_string());
                    // Retry: the shell can launch the view before the API is up.
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_secs(2)).await;
                        let _ = this.update(cx, |this, cx| this.load_snapshot(cx));
                    })
                    .detach();
                }
            },
        );
    }

    pub(super) fn start_stream(&mut self, cursor: i64) {
        if self.stream.is_some() {
            return;
        }
        let sender = self.inbound.clone();
        self.stream = Some(stream::subscribe(&self.client, cursor, move |update| {
            let _ = sender.unbounded_send(Inbound::Live(update));
        }));
    }

    pub(super) fn apply_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.loaded = true;
        self.load_error = None;
        if matches!(self.connection, Connection::Offline(_)) {
            self.connection = Connection::Connecting;
        }
        self.cursor = self.cursor.max(snapshot.cursor);
        self.runtimes = snapshot.runtimes;
        self.project_order = snapshot.projects.clone();
        self.projects = snapshot
            .projects
            .into_iter()
            .map(|project| (project.id.clone(), project))
            .collect();
        // A project removed from the catalog loses its tab; the selected tab
        // falls back to All Work. A project selected from an older state file
        // opens here so the scope always has a tab.
        let mut changed = self.open.retain_known(&self.project_order);
        if let Some(id) = self.scope.project_id().map(str::to_owned) {
            if self.projects.contains_key(&id) {
                changed |= self.open.open(id);
            } else {
                self.scope = ProjectScope::All;
                changed = true;
            }
        }
        if changed {
            self.save_state(cx);
        }
        self.workstreams = snapshot.workstreams;
        self.sort();
        self.sync_attention();
        self.sync_screens(cx);
        self.sync_capture_projects(cx);
        if let Some(ws) = self.selected_workstream().cloned() {
            self.forward_workstream(ws, cx);
        }
        let wanted = self
            .pending_selection
            .take()
            .or_else(|| self.selected.clone())
            .filter(|id| self.workstreams.iter().any(|ws| &ws.id == id))
            .or_else(|| self.workstreams.first().map(|ws| ws.id.clone()));
        if let Some(id) = wanted {
            if self.selected.as_deref() != Some(id.as_str()) {
                self.select(id, cx);
            }
        }
    }

    pub(super) fn sort(&mut self) {
        self.workstreams
            .sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    }

    /// An archived workstream leaves the list, except the selected one, which
    /// stays (marked archived) so it can be restored from the detail.
    pub(super) fn upsert(&mut self, workstream: Workstream, cx: &mut Context<Self>) {
        let selected = self.selected.as_deref() == Some(workstream.id.as_str());
        let archive_changed = self
            .workstreams
            .iter()
            .chain(self.archived.iter().flatten())
            .find(|ws| ws.id == workstream.id)
            .is_none_or(|ws| ws.archived != workstream.archived);
        if archive_changed && self.archived.is_some() {
            self.load_archived(cx);
        }
        if workstream.archived && !selected {
            self.workstreams.retain(|ws| ws.id != workstream.id);
            return;
        }
        if selected {
            self.forward_workstream(workstream.clone(), cx);
        }
        let review_changed = match self
            .workstreams
            .iter_mut()
            .find(|ws| ws.id == workstream.id)
        {
            Some(existing) => {
                let changed =
                    existing.status != workstream.status || existing.pr_url != workstream.pr_url;
                *existing = workstream;
                changed
            }
            None => {
                self.workstreams.push(workstream);
                true
            }
        };
        self.sort();
        if selected && review_changed {
            self.load_change(cx);
        }
    }

    /// The chat keys its composer and pinned items on the workstream.
    pub(super) fn forward_workstream(&self, workstream: Workstream, cx: &mut Context<Self>) {
        if let Some(detail) = self.detail.as_ref() {
            detail
                .source(cx)
                .update(cx, |source, cx| source.set_workstream(workstream, cx));
        }
    }

    pub(super) fn selected_workstream(&self) -> Option<&Workstream> {
        let id = self.selected.as_deref()?;
        self.workstreams.iter().find(|ws| ws.id == id)
    }

    pub(super) fn select(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(id.as_str()) {
            return;
        }
        self.workstreams.retain(|ws| !ws.archived || ws.id == id);
        self.selected = Some(id.clone());
        let workstream = self
            .workstreams
            .iter()
            .find(|ws| ws.id == id)
            .cloned()
            .unwrap_or_else(|| Workstream {
                id: id.clone(),
                ..Default::default()
            });
        let client = self.client.clone();
        let source = cx.new(|cx| WorkstreamChatSource::new(client, workstream, cx));
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        self.detail = Some(Detail::new(id, chat));
        if self.tab == Tab::Changes {
            self.load_diff(cx);
        }
        if self.tab == Tab::Memory {
            self.load_memory_context(cx);
        }
        self.load_change(cx);
        self.save_state(cx);
        cx.notify();
    }

    pub(super) fn save_state(&self, cx: &App) {
        let Some(path) = &self.state_path else {
            return;
        };
        if let Err(error) = self.current_state(cx).save(path) {
            eprintln!("[native] could not save {}: {error}", path.display());
        }
    }

    /// What the window shows now, as the state file records it.
    pub(super) fn current_state(&self, cx: &App) -> ViewState {
        ViewState {
            project_id: self.scope.project_id().map(str::to_owned),
            open_projects: self.open.ids().to_vec(),
            groups: self.groups.clone(),
            workstream_id: self.selected.clone(),
            tab: Some(
                match self.tab {
                    Tab::Activity => "activity",
                    Tab::Changes => "changes",
                    Tab::Memory => "memory",
                }
                .to_owned(),
            ),
            screen: (self.screen != Screen::Engineering).then_some(self.screen),
            planning_conversations: match &self.planning {
                Some(planning) => planning.read(cx).remembered().clone(),
                None => self.saved.planning_conversations.clone(),
            },
            design_task_id: match &self.design {
                Some(design) => design.read(cx).selected().map(str::to_owned),
                None => self.saved.design_task_id.clone(),
            },
            project_detail_id: match &self.portfolio {
                Some(screen) => screen.read(cx).opened().map(|(id, _)| id.to_owned()),
                None => self.saved.project_detail_id.clone(),
            },
            project_tab: match &self.portfolio {
                Some(screen) => screen
                    .read(cx)
                    .opened()
                    .map(|(_, tab)| tab.key().to_owned()),
                None => self.saved.project_tab.clone(),
            },
            planning_tab: match &self.planning {
                Some(planning) => Some(planning.read(cx).tab().key().to_owned()),
                None => self.saved.planning_tab.clone(),
            },
            design_tab: match &self.design {
                Some(design) => Some(design.read(cx).tab().key().to_owned()),
                None => self.saved.design_tab.clone(),
            },
            planning_context_hidden: match &self.planning {
                Some(planning) => planning.read(cx).context_hidden(),
                None => self.saved.planning_context_hidden,
            },
            planning_board: match &self.planning {
                Some(planning) => planning.read(cx).board_filters().clone(),
                None => self.saved.planning_board.clone(),
            },
        }
    }

    pub(super) fn apply_event(&mut self, event: StoredEvent, cx: &mut Context<Self>) {
        self.cursor = self.cursor.max(event.seq);
        let tab = self.tab;
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if event.workstream_id.as_deref() != Some(detail.workstream_id.as_str()) {
            return;
        }
        let touches_diff = matches!(
            event.kind.as_str(),
            "file.changed" | "git.commit" | "run.completed" | "workstream.integrated"
        );
        detail
            .source(cx)
            .update(cx, |source, cx| source.apply_event(event, cx));
        if touches_diff {
            detail.diff_stale = true;
            if tab == Tab::Changes {
                self.load_diff(cx);
            }
        }
    }

    pub(super) fn handle_inbound(
        &mut self,
        message: Inbound,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match message {
            Inbound::Live(LiveUpdate::Connected) => {
                self.connection = Connection::Live;
                self.capture.update(cx, |capture, cx| capture.refresh(cx));
            }
            Inbound::Live(LiveUpdate::Disconnected(error)) => {
                self.connection = Connection::Reconnecting(error)
            }
            Inbound::Live(LiveUpdate::Message(message)) => match message {
                StreamMessage::Snapshot(snapshot) => self.apply_snapshot(*snapshot, cx),
                StreamMessage::Workstream(workstream) => {
                    self.upsert(*workstream, cx);
                    self.sync_attention();
                    self.sync_workers(cx);
                }
                StreamMessage::Event(event) => self.apply_event(*event, cx),
                message => {
                    match &message {
                        StreamMessage::Other(kind) if kind == "projects" => {
                            self.load_snapshot(cx);
                            self.load_tasks(cx);
                        }
                        StreamMessage::Other(kind) if kind == "board" => self.load_tasks(cx),
                        StreamMessage::Other(kind) if kind == "runtime" => self.load_machines(cx),
                        _ => {}
                    }
                    self.capture
                        .update(cx, |capture, cx| capture.on_stream(&message, cx));
                    if let Some(screen) = &self.portfolio {
                        screen.update(cx, |screen, cx| screen.on_stream(&message, cx));
                    }
                    if let Some(planning) = &self.planning {
                        planning.update(cx, |screen, cx| screen.on_stream(&message, cx));
                    }
                    if let Some(design) = &self.design {
                        design.update(cx, |screen, cx| screen.on_stream(&message, cx));
                    }
                    return true;
                }
            },
            Inbound::Control(ControlInput::Message(Control::Show { route })) => {
                self.show_route(route, window, cx)
            }
            Inbound::Control(ControlInput::Message(Control::Hide)) => window.minimize_window(),
            Inbound::Control(ControlInput::Message(Control::TestInput { input })) => {
                if self.test_input {
                    harness::dispatch(input, window, cx);
                }
            }
            Inbound::Control(ControlInput::Message(Control::Capture { path })) => {
                harness::report_capture(window, std::path::Path::new(&path));
            }
            Inbound::Control(ControlInput::Message(Control::Quit))
            | Inbound::Control(ControlInput::Gone) => {
                cx.quit();
                return false;
            }
        }
        cx.notify();
        true
    }
}
