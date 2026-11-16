//! The Engineering view's data: its workstream list, the selection and the
//! live events of the workstream on show.

use super::{Detail, EngineeringScreen, Tab};
use crate::chat_source::WorkstreamChatSource;
use autopilot_chat::chat_view;
use autopilot_plugin::Workspace;
use autopilot_shared::api::{ApiClient, ApiResult, StoredEvent, Workstream};
use autopilot_shared::present::workstreams;
use autopilot_shared::stream::StreamMessage;
use gpui::{prelude::*, Context};

impl EngineeringScreen {
    pub(super) fn fetch<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        request: impl FnOnce(ApiClient) -> ApiResult<T> + Send + 'static,
        apply: impl FnOnce(&mut Self, ApiResult<T>, &mut Context<Self>) + 'static,
    ) {
        autopilot_kit::screen::fetch(&self.client, cx, request, apply);
    }

    /// The app's data changed: a new project list, scope, providers or layout.
    pub(super) fn sync(&mut self, app: Workspace, cx: &mut Context<Self>) {
        let providers_changed = app.providers.len() != self.app.providers.len();
        if app.scope != self.app.scope {
            self.row_cursor = None;
        }
        self.app = app;
        self.others.sync(&self.app.config);
        if providers_changed {
            self.load_change(cx);
        }
        cx.notify();
    }

    pub(super) fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        self.others.on_stream(message, cx);
        match message {
            StreamMessage::Snapshot(snapshot) => {
                self.set_workstreams(snapshot.workstreams.clone(), cx)
            }
            StreamMessage::Workstream(workstream) => self.upsert((**workstream).clone(), cx),
            StreamMessage::Event(event) => self.apply_event((**event).clone(), cx),
            _ => return,
        }
        cx.notify();
    }

    /// A fresh list from a snapshot. The selection survives it; with none,
    /// the saved or first workstream is selected.
    fn set_workstreams(&mut self, mut list: Vec<Workstream>, cx: &mut Context<Self>) {
        workstreams::sort_recent(&mut list);
        self.workstreams = list;
        if let Some(ws) = self.selected_workstream().cloned() {
            self.forward_workstream(ws, cx);
        }
        self.restore_selection(cx);
    }

    pub(super) fn restore_selection(&mut self, cx: &mut Context<Self>) {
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

    fn upsert(&mut self, workstream: Workstream, cx: &mut Context<Self>) {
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
        if selected {
            self.forward_workstream(workstream.clone(), cx);
        }
        let review_changed =
            workstreams::upsert(&mut self.workstreams, workstream, self.selected.as_deref());
        if selected && review_changed {
            self.load_change(cx);
        }
    }

    /// The chat keys its composer and pinned items on the workstream.
    fn forward_workstream(&self, workstream: Workstream, cx: &mut Context<Self>) {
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

    /// Select a workstream, or remember it until the first snapshot arrives.
    pub(super) fn open_workstream(&mut self, id: String, cx: &mut Context<Self>) {
        if self.app.loaded {
            self.select(id, cx);
        } else {
            self.pending_selection = Some(id);
        }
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
        match self.current_tab() {
            Tab::Changes => self.load_diff(cx),
            Tab::Memory => self.load_memory_context(cx),
            Tab::Activity => {}
        }
        self.load_change(cx);
        self.host.changed();
        cx.notify();
    }

    fn apply_event(&mut self, event: StoredEvent, cx: &mut Context<Self>) {
        let tab = self.current_tab();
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
}
