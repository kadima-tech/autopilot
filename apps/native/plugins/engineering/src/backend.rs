//! The workstream chat's backend: the transcript is the server's projection
//! at `/api/chat/workstream/:id`, the workstream's open attention items are
//! pinned beside it, and its writes are `/api/commands`.

use autopilot_chat::widgets::approval_command;
use autopilot_chat::{ChatBackend, Extras, Outcome, SendRequest};
use autopilot_kit::widgets::{ATTENTION, DISCARD_UNPUSHED, PUSH_UNPUSHED, RETRY};
use autopilot_shared::actions::{self, Command};
use autopilot_shared::api::{ApiClient, ApiResult, Attention, Workstream};
use autopilot_shared::harness::RequestFields;
use autopilot_shared::chat::{
    workstream_composer, ChatEntry, ChatEntryKind, ChatRef, ChatRole, ChatSurface, ChatView,
    ChatWidgetData, ComposerSpec, WidgetKind,
};
use autopilot_shared::stream::StreamMessage;
use serde_json::json;
use std::sync::{Mutex, PoisonError};

const FIXED_REASON: &str =
    "This workstream keeps its harness and model. Fork the transcript to continue on another harness.";

pub struct WorkstreamBackend {
    id: String,
    /// The screen's newest copy, read on the fetch thread.
    workstream: Mutex<Workstream>,
}

impl WorkstreamBackend {
    pub fn new(workstream: Workstream) -> Self {
        Self {
            id: workstream.id.clone(),
            workstream: Mutex::new(workstream),
        }
    }

    /// A newer copy of the workstream (status, attention, archive).
    pub fn set_workstream(&self, workstream: Workstream) {
        if workstream.id == self.id {
            *self.workstream.lock().unwrap_or_else(PoisonError::into_inner) = workstream;
        }
    }

    fn workstream(&self) -> Workstream {
        self.workstream
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl ChatBackend for WorkstreamBackend {
    fn chat(&self) -> ChatRef {
        ChatRef {
            surface: ChatSurface::Workstream,
            id: self.id.clone(),
        }
    }

    fn project_id(&self) -> Option<String> {
        Some(self.workstream().project_id)
    }

    fn composer(&self) -> ComposerSpec {
        workstream_composer()
    }

    fn fixed_harness(&self) -> Option<&'static str> {
        Some(FIXED_REASON)
    }

    fn working(&self) -> &'static str {
        "Agent is working…"
    }

    fn extras(&self, _: &ApiClient, _: &ChatView) -> ApiResult<Extras> {
        Ok(extras(&self.workstream()))
    }

    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome {
        let ws = self.workstream();
        let result = Command::message(
            &self.id,
            &request.text,
            request.mode.interrupts(),
            &request.attachments,
        )
        .run(client)?;
        let noun = actions::change_noun(ws.pr_provider.as_deref());
        Ok(actions::success_note(
            "workstream.message",
            result.as_ref(),
            &ws,
            noun,
            false,
        ))
    }

    fn stop(&self, client: &ApiClient) -> Outcome {
        Command::stop(&self.chat()).run(client).map(|_| None)
    }

    fn decide(
        &self,
        client: &ApiClient,
        target: &str,
        decision: &str,
        _: &RequestFields,
    ) -> Outcome {
        let command = match (approval_command(target, decision), decision) {
            (Some(command), _) => command,
            (None, RETRY) => Command::retry(target),
            (None, DISCARD_UNPUSHED) => Command::discard_unpushed(target),
            (None, PUSH_UNPUSHED) => Command::retry_unpushed(target),
            (None, other) => return Err(format!("Unknown decision {other}.")),
        };
        command.run(client).map(|_| None)
    }

    fn changed(&self, message: &StreamMessage) -> bool {
        match message {
            StreamMessage::Event(event) => event.workstream_id.as_deref() == Some(self.id.as_str()),
            StreamMessage::Workstream(workstream) => workstream.id == self.id,
            StreamMessage::Chat { surface, id, .. } => surface == "workstream" && *id == self.id,
            // A reconnect starts with a snapshot; events may have passed meanwhile.
            StreamMessage::Snapshot(_) => true,
            _ => false,
        }
    }
}

/// What the workstream adds to its transcript: archived is read-only, and
/// every open attention item is pinned and open for its decision.
fn extras(ws: &Workstream) -> Extras {
    let run = ws.latest_run.as_ref().map(|run| run.id.clone());
    Extras {
        locked: ws.archived,
        open_decisions: ws
            .attentions
            .iter()
            .filter_map(|item| item.approval_id.clone())
            .chain(
                ws.attentions
                    .iter()
                    .filter(|item| item.action == RETRY)
                    .filter_map(|_| run.clone()),
            )
            .chain(
                ws.attentions
                    .iter()
                    .filter(|item| item.action == DISCARD_UNPUSHED || item.action == PUSH_UNPUSHED)
                    .map(|_| ws.id.clone()),
            )
            .collect(),
        pinned: if ws.archived {
            Vec::new()
        } else {
            ws.attentions
                .iter()
                .map(|item| pinned(item, run.as_deref(), &ws.id))
                .collect()
        },
        ..Default::default()
    }
}

/// An open attention item as a pinned entry: the approval widget for an
/// approval, the engineering attention widget otherwise.
fn pinned(item: &Attention, run: Option<&str>, workstream: &str) -> ChatEntry {
    let (kind, data) = match &item.approval_id {
        Some(approval) if item.kind == "approval" => (
            WidgetKind::Approval,
            json!({
                "approvalId": approval, "title": item.title, "detail": item.detail,
                "severity": item.severity, "action": item.approval_action,
                "scope": { "rule": item.approval_rule },
            }),
        ),
        _ => (
            WidgetKind::Other(ATTENTION.to_owned()),
            json!({
                "id": item.id, "kind": item.kind, "title": item.title, "detail": item.detail,
                "severity": item.severity, "action": item.action, "runId": run,
                "workstreamId": workstream,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(value: serde_json::Value) -> Workstream {
        serde_json::from_value(value).expect("workstream")
    }

    fn message(value: serde_json::Value) -> StreamMessage {
        StreamMessage::parse(&value.to_string()).expect("stream message")
    }

    #[test]
    fn attention_is_pinned_and_open_for_a_decision() {
        assert!(extras(&ws(json!({ "id": "ws1", "status": "needs_action" })))
            .pinned
            .is_empty());
        let extras = extras(&ws(json!({
            "id": "ws1", "status": "needs_action",
            "latestRun": { "id": "run_1", "status": "failed", "adapter": "scripted" },
            "attentions": [
                { "id": "att_1", "kind": "approval", "title": "Approve execution: x", "approvalId": "apv_1", "action": "approve" },
                { "id": "att_2", "kind": "failure", "title": "Run failed", "action": "retry" },
            ],
        })));
        let kinds: Vec<_> = extras
            .pinned
            .iter()
            .map(|entry| entry.widget_data().kind.as_str().to_owned())
            .collect();
        assert_eq!(kinds, vec!["approval", "attention"]);
        assert!(!extras.pinned[0].widget_data().is_tool_approval());
        assert_eq!(extras.pinned[1].widget_data().text("runId"), "run_1");
        assert!(extras.open_decisions.contains("apv_1"));
        assert!(extras.open_decisions.contains("run_1"));
        assert!(!extras.locked);
    }

    #[test]
    fn a_pinned_tool_approval_offers_always_allow_and_auto_approve() {
        let extras = extras(&ws(json!({
            "id": "ws1", "status": "needs_action",
            "attentions": [{
                "id": "att_1", "kind": "approval", "title": "Run `pnpm install`",
                "approvalId": "apv_1", "action": "approve",
                "approvalAction": "tool", "approvalRule": "bash:pnpm install",
            }],
        })));
        let approval = extras.pinned[0].widget_data();
        assert!(approval.is_tool_approval());
        assert_eq!(approval.always_allow_label().as_deref(), Some("pnpm install"));
    }

    /// Issue #827: the pinned choice card showed discovery's summary and
    /// "Write your own" but none of the options to choose from, because the
    /// attention item it is built from carries no scope.
    #[test]
    fn a_pinned_discovery_choice_shows_every_option_from_the_transcript() {
        use autopilot_shared::chat::choice::DiscoveryChoice;
        use autopilot_shared::chat::fill_pinned_scopes;
        let extras = extras(&ws(json!({
            "id": "ws1", "status": "needs_action",
            "attentions": [{
                "id": "att_1", "kind": "approval", "title": "Choose how to solve this ticket",
                "detail": "Issuer is nullable.", "approvalId": "apv_1", "action": "approve",
                "approvalAction": "discovery_choice",
            }],
        })));
        let requested = ChatEntry {
            key: "e1".into(),
            kind: ChatEntryKind::Widget,
            event_type: Some("approval.requested".into()),
            widget: Some(ChatWidgetData {
                kind: WidgetKind::Approval,
                data: json!({
                    "approvalId": "apv_1", "action": "discovery_choice", "title": "Choose how to solve this ticket",
                    "scope": {
                        "projectTaskId": "ptask_1", "answerLabel": "Write your own", "constraints": [],
                        "options": [
                            { "number": 1, "title": "Admin dry-run endpoint", "size": "Small", "changes": "Changes: a",
                              "manual": "You would still do by hand: call it", "hasManualSteps": true,
                              "repositories": "Repositories: veed-micro-ts", "risk": "Risk: Low", "breaks": null },
                            { "number": 2, "title": "Automatic fill on startup", "size": "Medium", "changes": "Changes: b",
                              "manual": "No manual steps: nothing is left for a person to do by hand.", "hasManualSteps": false,
                              "repositories": "Repositories: veed-micro-ts", "risk": null, "breaks": null }
                        ]
                    }
                }),
            }),
            ..Default::default()
        };
        let pinned = fill_pinned_scopes(&extras.pinned, &[requested]);
        let choice = DiscoveryChoice::from_data(&pinned[0].widget_data()).expect("a choice card");
        let titles: Vec<_> = choice.options.iter().map(|option| option.title.as_str()).collect();
        assert_eq!(titles, vec!["Admin dry-run endpoint", "Automatic fill on startup"]);
    }

    #[test]
    fn an_archived_workstream_is_locked_and_pins_nothing() {
        let extras = extras(&ws(json!({ "id": "ws1", "status": "done", "archived": true,
            "attentions": [{ "id": "att_1", "kind": "failure", "title": "x", "action": "retry" }] })));
        assert!(extras.locked);
        assert!(extras.pinned.is_empty());
    }

    #[test]
    fn another_workstreams_update_is_ignored() {
        let backend = WorkstreamBackend::new(ws(json!({ "id": "ws1", "projectId": "p1" })));
        backend.set_workstream(ws(json!({ "id": "other", "archived": true })));
        assert!(!extras(&backend.workstream()).locked);
        backend.set_workstream(ws(json!({ "id": "ws1", "projectId": "p1", "archived": true })));
        assert!(extras(&backend.workstream()).locked);
        assert_eq!(backend.project_id().as_deref(), Some("p1"));
    }

    #[test]
    fn the_chat_changes_on_its_own_events_workstream_and_hints() {
        let backend = WorkstreamBackend::new(ws(json!({ "id": "ws1" })));
        let event = |workstream: &str| {
            message(json!({ "kind": "event", "event": {
                "seq": 1, "workstreamId": workstream, "type": "tool.call", "payload": {},
                "createdAt": "2026-03-04T09:05:00.000Z",
            } }))
        };
        assert!(backend.changed(&event("ws1")));
        assert!(!backend.changed(&event("ws2")));
        assert!(backend.changed(&message(
            json!({ "kind": "workstream", "workstream": { "id": "ws1" } })
        )));
        assert!(!backend.changed(&message(
            json!({ "kind": "workstream", "workstream": { "id": "ws2" } })
        )));
        assert!(backend.changed(&message(
            json!({ "kind": "chat", "surface": "workstream", "id": "ws1" })
        )));
        assert!(!backend.changed(&message(
            json!({ "kind": "chat", "surface": "planning", "id": "ws1" })
        )));
    }

    #[test]
    fn the_harness_is_fixed_and_the_composer_is_the_workstreams() {
        let backend = WorkstreamBackend::new(ws(json!({ "id": "ws1" })));
        assert_eq!(backend.chat().surface, ChatSurface::Workstream);
        assert_eq!(backend.chat().id, "ws1");
        assert!(backend.fixed_harness().is_some());
        assert_eq!(backend.composer(), workstream_composer());
    }
}
