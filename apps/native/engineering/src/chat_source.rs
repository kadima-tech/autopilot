//! The workstream chat: its transcript from `/api/workstreams/:id/events`
//! plus the live stream, its writes as `/api/commands`.

use autopilot_chat::widgets::{APPROVE, DENY};
use autopilot_chat::{ChatSource, ChatViewModel, HarnessChoice, Outcome, SendMode};
use autopilot_shared::actions::{self, Command};
use autopilot_shared::api::{ApiClient, ApiResult, EventPage, Harness, StoredEvent, Workstream};
use autopilot_shared::attachments::Attachment;
use autopilot_shared::chat::{
    workstream_composer, workstream_entries, ChatEntry, ChatEntryKind, ChatRole, ChatTurnState,
    ChatWidgetData, ComposerSpec, WidgetKind,
};
use autopilot_shared::present::merge_events;
use autopilot_shared::projects::harness::normalize_model;
use gpui::{Context, Task};
use serde_json::json;

const EVENT_PAGE: u32 = 500;

pub const RETRY: &str = "retry";
/// The engineering widget for a pinned attention item that is not an approval.
pub const ATTENTION: &str = "attention";

/// The pure state behind [`WorkstreamChatSource`].
pub struct WorkstreamChat {
    workstream: Workstream,
    events: Vec<StoredEvent>,
    view: ChatViewModel,
}

impl WorkstreamChat {
    pub fn new(workstream: Workstream) -> Self {
        let mut chat = Self {
            workstream,
            events: Vec::new(),
            view: ChatViewModel {
                loading: true,
                ..Default::default()
            },
        };
        chat.rebuild();
        chat
    }

    pub fn workstream(&self) -> &Workstream {
        &self.workstream
    }

    pub fn view(&self) -> &ChatViewModel {
        &self.view
    }

    pub fn oldest_seq(&self) -> Option<i64> {
        self.events.first().map(|event| event.seq)
    }

    /// A newer copy of the workstream (status, attention, archive).
    pub fn set_workstream(&mut self, workstream: Workstream) {
        if workstream.id == self.workstream.id {
            self.workstream = workstream;
            self.rebuild();
        }
    }

    /// A live event; false when it belongs to another workstream.
    pub fn apply_event(&mut self, event: StoredEvent) -> bool {
        if event.workstream_id.as_deref() != Some(self.workstream.id.as_str()) {
            return false;
        }
        merge_events(&mut self.events, [event]);
        self.rebuild();
        true
    }

    /// A fetched page, the newest or one before the oldest.
    pub fn apply_page(&mut self, page: ApiResult<EventPage>) {
        self.view.loading = false;
        match page {
            Ok(page) => {
                self.view.has_older = page.has_more;
                merge_events(&mut self.events, page.events);
                self.view.error = None;
            }
            Err(error) => self.view.error = Some(error.to_string()),
        }
        self.rebuild();
    }

    pub fn begin_older(&mut self) -> Option<i64> {
        if self.view.loading {
            return None;
        }
        let oldest = self.oldest_seq()?;
        self.view.loading = true;
        Some(oldest)
    }

    fn rebuild(&mut self) {
        let ws = &self.workstream;
        let running = ws.run_active();
        self.view.entries = workstream_entries(&self.events, running);
        self.view.turn = ws.latest_run.as_ref().map(|run| ChatTurnState {
            id: run.id.clone(),
            status: run.status.clone(),
            adapter: run.adapter.clone(),
            model: run.model.clone().unwrap_or_default(),
            error: run.error.clone(),
        });
        self.view.locked = ws.archived;
        self.view.open_decisions = ws
            .attentions
            .iter()
            .filter_map(|item| item.approval_id.clone())
            .chain(
                ws.attentions
                    .iter()
                    .filter(|item| item.action == "retry")
                    .filter_map(|_| ws.latest_run.as_ref().map(|run| run.id.clone())),
            )
            .collect();
        self.view.pinned = if ws.archived {
            Vec::new()
        } else {
            ws.attentions.iter().map(|item| pinned(ws, item)).collect()
        };
    }
}

/// An open attention item as a pinned entry: the approval widget for an
/// approval, the engineering attention widget otherwise.
fn pinned(ws: &Workstream, item: &autopilot_shared::api::Attention) -> ChatEntry {
    let (kind, data) = match &item.approval_id {
        Some(approval) if item.kind == "approval" => (
            WidgetKind::Approval,
            json!({
                "approvalId": approval, "title": item.title, "detail": item.detail,
                "severity": item.severity,
            }),
        ),
        _ => (
            WidgetKind::Other(ATTENTION.to_owned()),
            json!({
                "id": item.id, "kind": item.kind, "title": item.title, "detail": item.detail,
                "severity": item.severity, "action": item.action,
                "runId": ws.latest_run.as_ref().map(|run| run.id.clone()),
            }),
        ),
    };
    ChatEntry {
        key: format!("attention:{}", item.id),
        created_at: item.created_at.clone(),
        role: ChatRole::System,
        kind: ChatEntryKind::Widget,
        widget: Some(ChatWidgetData { kind, data }),
        ..Default::default()
    }
}

pub struct WorkstreamChatSource {
    client: ApiClient,
    chat: WorkstreamChat,
    composer: ComposerSpec,
    harnesses: Vec<Harness>,
    /// The effective harness/model for the next turn. A workstream keeps its
    /// harness, so this is shown read-only; the composer spec owns that rule.
    harness: String,
    model: String,
    harness_touched: bool,
    model_touched: bool,
}

impl WorkstreamChatSource {
    pub fn new(client: ApiClient, workstream: Workstream, cx: &mut Context<Self>) -> Self {
        let mut source = Self {
            client,
            chat: WorkstreamChat::new(workstream),
            composer: workstream_composer(),
            harnesses: Vec::new(),
            harness: String::new(),
            model: String::new(),
            harness_touched: false,
            model_touched: false,
        };
        source.sync_choice();
        source.load_harnesses(cx);
        source.load(None, cx);
        source
    }

    /// Show the harness/model the current workstream runs on until the user
    /// chooses another. A workstream's composer spec disables the picker, so
    /// this is descriptive, not an override.
    fn sync_choice(&mut self) {
        let Some(run) = self.chat.workstream().latest_run.as_ref() else {
            return;
        };
        if !self.harness_touched {
            self.harness = run.adapter.clone();
        }
        if !self.model_touched {
            self.model = normalize_model(run.model.as_deref().unwrap_or(""), &self.harness)
                .unwrap_or_default();
        }
    }

    fn load_harnesses(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let harnesses = cx
                .background_executor()
                .spawn(async move { client.harnesses() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(harnesses) = harnesses {
                    this.harnesses = autopilot_chat::api_source::ready_harnesses(&harnesses);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn set_workstream(&mut self, workstream: Workstream, cx: &mut Context<Self>) {
        self.chat.set_workstream(workstream);
        self.sync_choice();
        cx.notify();
    }

    pub fn apply_event(&mut self, event: StoredEvent, cx: &mut Context<Self>) {
        if self.chat.apply_event(event) {
            cx.notify();
        }
    }

    fn load(&mut self, before: Option<i64>, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let id = self.chat.workstream().id.clone();
        cx.spawn(async move |this, cx| {
            let page = cx
                .background_executor()
                .spawn(async move { client.workstream_events(&id, before, EVENT_PAGE) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.chat.apply_page(page);
                cx.notify();
            });
        })
        .detach();
    }

    /// Run `command` off the UI thread; `ok` is the confirmation to show.
    fn command(
        &self,
        command: Command,
        cx: &mut Context<Self>,
        ok: impl FnOnce(&autopilot_shared::api::CommandResponse) -> Option<String> + Send + 'static,
    ) -> Task<Outcome> {
        let client = self.client.clone();
        cx.background_executor().spawn(async move {
            let Command {
                kind,
                payload,
                fallback_error,
            } = command;
            match client.command(kind, payload) {
                Ok(response) if response.ok => Ok(ok(&response)),
                Ok(response) => Err(response.error.unwrap_or(fallback_error)),
                Err(error) => Err(error.to_string()),
            }
        })
    }
}

impl ChatSource for WorkstreamChatSource {
    fn view(&self) -> &ChatViewModel {
        self.chat.view()
    }

    fn composer(&self) -> &ComposerSpec {
        &self.composer
    }

    fn harness(&self) -> Option<HarnessChoice> {
        Some(HarnessChoice {
            options: self.harnesses.clone(),
            selected: self.harness.clone(),
            model: self.model.clone(),
        })
    }

    fn pick_harness(&mut self, adapter: String, cx: &mut Context<Self>) {
        if adapter != self.harness {
            self.harness = adapter;
            self.model.clear();
            self.harness_touched = true;
            self.model_touched = true;
            cx.notify();
        }
    }

    fn pick_model(&mut self, model: String, cx: &mut Context<Self>) {
        if model != self.model {
            self.model = model;
            self.model_touched = true;
            cx.notify();
        }
    }

    fn send(
        &mut self,
        text: String,
        attachments: Vec<Attachment>,
        mode: SendMode,
        cx: &mut Context<Self>,
    ) -> Task<Outcome> {
        let ws = self.chat.workstream().clone();
        let command = Command::message(&ws.id, &text, mode.interrupts(), &attachments);
        self.command(command, cx, move |response| {
            let noun = actions::change_noun(ws.pr_provider.as_deref());
            actions::success_note(
                "workstream.message",
                response.result.as_ref(),
                &ws,
                noun,
                false,
            )
        })
    }

    fn decide(&mut self, target: &str, decision: &str, cx: &mut Context<Self>) -> Task<Outcome> {
        let command = match decision {
            APPROVE => Command::resolve_approval(target, true),
            DENY => Command::resolve_approval(target, false),
            RETRY => Command::retry(target),
            other => {
                let error = format!("Unknown decision {other}.");
                return Task::ready(Err(error));
            }
        };
        self.command(command, cx, |_| None)
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        if let Some(oldest) = self.chat.begin_older() {
            cx.notify();
            self.load(Some(oldest), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::api::ApiError;

    fn ws(value: serde_json::Value) -> Workstream {
        serde_json::from_value(value).expect("workstream")
    }

    fn event(seq: i64, workstream: &str, kind: &str) -> StoredEvent {
        serde_json::from_value(json!({
            "seq": seq, "workstreamId": workstream, "type": kind, "payload": {},
            "createdAt": "2026-03-04T09:05:00.000Z",
        }))
        .expect("event")
    }

    fn page(events: Vec<StoredEvent>, has_more: bool) -> ApiResult<EventPage> {
        Ok(EventPage { events, has_more })
    }

    #[test]
    fn pages_load_merge_and_report_older_history() {
        let mut chat = WorkstreamChat::new(ws(json!({ "id": "ws1", "status": "done" })));
        assert!(chat.view().loading && chat.view().entries.is_empty());
        chat.apply_page(page(vec![event(5, "ws1", "run.started")], true));
        assert!(!chat.view().loading && chat.view().has_older);
        assert_eq!(chat.begin_older(), Some(5));
        assert_eq!(chat.begin_older(), None, "one page at a time");
        chat.apply_page(page(vec![event(2, "ws1", "run.queued")], false));
        assert!(!chat.view().has_older);
        let seqs: Vec<_> = chat.view().entries.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![Some(2), Some(5)]);
    }

    #[test]
    fn a_failed_page_keeps_the_transcript_and_reports_the_error() {
        let mut chat = WorkstreamChat::new(ws(json!({ "id": "ws1" })));
        chat.apply_page(page(vec![event(1, "ws1", "run.started")], false));
        chat.apply_page(Err(ApiError::Status {
            status: 500,
            message: "boom".into(),
        }));
        assert_eq!(chat.view().entries.len(), 1);
        assert!(chat.view().error.is_some());
    }

    #[test]
    fn live_events_for_other_workstreams_are_ignored() {
        let mut chat = WorkstreamChat::new(ws(json!({ "id": "ws1" })));
        assert!(!chat.apply_event(event(1, "ws2", "run.started")));
        assert!(chat.apply_event(event(1, "ws1", "run.started")));
        assert_eq!(chat.view().entries.len(), 1);
    }

    #[test]
    fn attention_is_pinned_and_open_for_a_decision() {
        let mut chat = WorkstreamChat::new(ws(json!({ "id": "ws1", "status": "needs_action" })));
        assert!(chat.view().pinned.is_empty());
        chat.set_workstream(ws(json!({
            "id": "ws1", "status": "needs_action",
            "latestRun": { "id": "run_1", "status": "failed", "adapter": "scripted" },
            "attentions": [
                { "id": "att_1", "kind": "approval", "title": "Approve execution: x", "approvalId": "apv_1", "action": "approve" },
                { "id": "att_2", "kind": "failure", "title": "Run failed", "action": "retry" },
            ],
        })));
        let pinned: Vec<_> = chat
            .view()
            .pinned
            .iter()
            .map(|entry| entry.widget.as_ref().unwrap().kind.as_str().to_owned())
            .collect();
        assert_eq!(pinned, vec!["approval", "attention"]);
        assert!(chat.view().open_decisions.contains("apv_1"));
        assert!(chat.view().open_decisions.contains("run_1"));
        assert!(!chat.view().running());
    }

    #[test]
    fn a_running_workstream_is_running_and_an_archived_one_locked() {
        let mut chat = WorkstreamChat::new(ws(json!({
            "id": "ws1", "status": "running",
            "latestRun": { "id": "run_1", "status": "running", "adapter": "scripted" },
        })));
        assert!(chat.view().running() && !chat.view().locked);
        chat.set_workstream(ws(json!({ "id": "ws1", "status": "done", "archived": true,
            "attentions": [{ "id": "att_1", "kind": "failure", "title": "x", "action": "retry" }] })));
        assert!(chat.view().locked && !chat.view().running());
        assert!(chat.view().pinned.is_empty());
        chat.set_workstream(ws(json!({ "id": "other", "status": "running" })));
        assert!(chat.view().locked, "another workstream's update is ignored");
    }
}
