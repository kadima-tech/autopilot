use super::{Detail, EngineeringScreen, Tab};
use crate::backend::WorkstreamBackend;
use autopilot_chat::{chat_view, ApiChatSource};
use autopilot_plugin::Workspace;
use autopilot_shared::api::{ApiClient, ApiResult, StoredEvent, Workstream};
use std::sync::Arc;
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
            StreamMessage::Event(event) => self.on_event(event, cx),
            StreamMessage::Chat { .. } => {}
            _ => return,
        }
        // After the list, so the chat's refetch reads the workstream this message brought.
        if let Some(detail) = self.detail.as_ref() {
            detail
                .source(cx)
                .update(cx, |source, cx| source.on_stream(message, cx));
        }
        cx.notify();
    }

    fn set_workstreams(&mut self, list: Vec<Workstream>, cx: &mut Context<Self>) {
        let before = self.selected_status();
        self.workstreams = workstreams::merge_snapshot(&self.workstreams, list);
        if let Some(ws) = self.selected_workstream().cloned() {
            self.forward_workstream(ws);
        }
        self.restore_selection(cx);
        self.refresh_steps(before, cx);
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
            if let Some((tab, focus)) = self.pending_landing.take() {
                self.land(tab, focus, cx);
            }
        }
    }

    /// Linked steps are often archived; resolve their names without opening the archive group.
    fn load_archive_for_links(&mut self, ws: &Workstream, cx: &mut Context<Self>) {
        if self.archived.is_none() && !(ws.previous.is_empty() && ws.next.is_empty()) {
            self.load_archived(cx);
        }
    }

    fn upsert(&mut self, workstream: Workstream, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(workstream.id.as_str()) {
            self.load_archive_for_links(&workstream, cx);
        }
        let before = self.selected_status();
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
            self.forward_workstream(workstream.clone());
        }
        let review_changed =
            workstreams::upsert(&mut self.workstreams, workstream, self.selected.as_deref());
        if selected {
            self.refresh_steps(before, cx);
            if self.current_tab() == Tab::Stages {
                self.stages.update(cx, |stages, cx| stages.refresh(cx));
            }
        }
        if selected && review_changed {
            self.load_change(cx);
        }
    }

    fn forward_workstream(&self, workstream: Workstream) {
        if let Some(detail) = self.detail.as_ref() {
            detail.backend.set_workstream(workstream);
        }
    }

    pub(super) fn open_connections(&self, host: &autopilot_plugin::Host) {
        let Some(ws) = self.selected_workstream() else { return };
        host.intent(
            autopilot_plugin::Intent::new(autopilot_plugin::intents::PROJECT_OPEN)
                .with("id", ws.project_id.clone()),
        );
    }

    fn selected_status(&self) -> Option<String> {
        self.selected_workstream().map(|ws| ws.status.clone())
    }

    pub(super) fn selected_workstream(&self) -> Option<&Workstream> {
        let id = self.selected.as_deref()?;
        self.workstreams.iter().find(|ws| ws.id == id)
    }

    /// Open the workstream on `tab` (Activity when unset); `focus` is the key of the Activity entry, such
    /// as the decision it asked for, to scroll to and highlight.
    pub(super) fn open_workstream(&mut self, id: String, tab: Option<Tab>, focus: Option<String>, cx: &mut Context<Self>) {
        if self.app.loaded {
            self.select(id, cx);
            self.land(tab, focus, cx);
        } else {
            self.pending_selection = Some(id);
            self.pending_landing = Some((tab, focus));
        }
    }

    fn land(&mut self, tab: Option<Tab>, focus: Option<String>, cx: &mut Context<Self>) {
        self.set_tab(tab.unwrap_or(Tab::Activity), cx);
        if let Some(detail) = &self.detail {
            detail.chat.update(cx, |chat, cx| chat.focus_entry(focus, cx));
        }
    }

    pub(super) fn select(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(id.as_str()) {
            return;
        }
        if !self.workstreams.iter().any(|ws| ws.id == id) {
            if let Some(ws) = self.archived.iter().flatten().find(|ws| ws.id == id).cloned() {
                self.workstreams.push(ws);
            }
        }
        let missing = !self.workstreams.iter().any(|ws| ws.id == id);
        if let Some(ws) = self.workstreams.iter().find(|ws| ws.id == id).cloned() {
            self.load_archive_for_links(&ws, cx);
        }
        self.workstreams.retain(|ws| !ws.archived || ws.id == id);
        self.selected = Some(id.clone());
        self.viewer = None;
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
        let backend = Arc::new(WorkstreamBackend::new(workstream));
        let source = cx.new(|cx| ApiChatSource::new(client, backend.clone(), cx));
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        self.detail = Some(Detail::new(id.clone(), chat, backend));
        self.load_usage(cx);
        self.load_watches(cx);
        match self.current_tab() {
            Tab::Changes => self.load_diff(cx),
            Tab::Memory => self.load_memory_context(cx),
            Tab::Task => self.load_task(cx),
            Tab::Activity | Tab::Stages | Tab::Verify | Tab::Ci | Tab::Terminal | Tab::Desktop => {}
        }
        self.load_change(cx);
        self.host.changed();
        cx.notify();
        if missing {
            let wanted = id.clone();
            self.fetch(
                cx,
                move |client| client.workstream(&wanted),
                |this, result, cx| {
                    if let Ok(workstream) = result {
                        this.upsert(workstream, cx);
                    }
                },
            );
        }
    }

    fn on_event(&mut self, event: &StoredEvent, cx: &mut Context<Self>) {
        let tab = self.current_tab();
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if event.workstream_id.as_deref() != Some(detail.workstream_id.as_str()) {
            return;
        }
        if tab == Tab::Task && event.kind.starts_with("run.") {
            self.load_task(cx);
        }
        if tab == Tab::Stages && event.kind.starts_with("run.") {
            self.stages.update(cx, |stages, cx| stages.refresh(cx));
        }
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        let touches_diff = matches!(
            event.kind.as_str(),
            "file.changed" | "git.commit" | "run.completed" | "workstream.integrated"
        );
        if touches_diff {
            detail.diff_stale = true;
            if tab == Tab::Changes {
                self.load_diff(cx);
            }
        }
        if event.kind.starts_with("run.") {
            self.load_usage(cx);
        }
        if autopilot_shared::investigate::touches_watches(&event.kind) || matches!(event.kind.as_str(), "run.completed" | "run.failed" | "run.cancelled") {
            self.load_watches(cx);
        }
    }
}
