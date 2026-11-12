//! The workstream chat: `workstreamProjection` / `WORKSTREAM_COMPOSER` from
//! the contracts and the web, ported so the native transcript and composer
//! read the same as the web's.

use super::project::{base, project, text_entry, widget_entry, ChatEventRow, ProjectionStrategy};
use super::{ChatEntry, ChatEntryKind, ChatRole, ComposerPlaceholder, ComposerSpec, WidgetKind};
use crate::api::StoredEvent;
use serde_json::{json, Value};
use std::collections::HashSet;

pub fn workstream_composer() -> ComposerSpec {
    ComposerSpec {
        attachments: true,
        queue_while_running: true,
        interrupt: true,
        stop: false,
        harness_picker: false,
        placeholder: ComposerPlaceholder {
            idle: "Message the agent…".to_owned(),
            running: "Steer this run — sent when the current turn ends…".to_owned(),
            locked: "This workstream is read-only.".to_owned(),
        },
    }
}

/// `chatEntriesFromWorkstreamEvents`: `live` while the workstream's run is
/// still going, so its trailing activity burst shows the latest action.
pub fn workstream_entries(events: &[StoredEvent], live: bool) -> Vec<ChatEntry> {
    let rows: Vec<ChatEventRow> = events.iter().map(ChatEventRow::from).collect();
    project(&Workstream, &rows, live)
}

struct Workstream;

struct State {
    first_task_seq: Option<i64>,
    answered_turns: HashSet<String>,
}

const ACTIVITY: [&str; 6] = [
    "run.progress",
    "agent.thinking",
    "tool.call",
    "file.changed",
    "git.commit",
    "test.result",
];

impl ProjectionStrategy for Workstream {
    type State = State;

    fn is_activity(&self, kind: &str) -> bool {
        ACTIVITY.contains(&kind)
    }

    fn prepare(&self, rows: &[ChatEventRow]) -> State {
        // The first task is the opening prompt unless a user message came
        // first (an imported transcript, or a follow-up's trigger).
        let first_task_seq = rows
            .iter()
            .find(|row| row.kind == "task.created")
            .map(|task| task.seq)
            .filter(|seq| {
                !rows
                    .iter()
                    .any(|row| row.kind == "user.message" && row.seq < *seq)
            });
        let answered_turns = rows
            .iter()
            .filter(|row| row.kind == "agent.message" && !row.text("text").trim().is_empty())
            .filter_map(|row| row.turn_id.clone())
            .collect();
        State {
            first_task_seq,
            answered_turns,
        }
    }

    fn entries(&self, row: &ChatEventRow, state: &State) -> Vec<ChatEntry> {
        let p = &row.payload;
        let payload = Value::Object(p.clone());
        let entry = match row.kind.as_str() {
            "user.message" => {
                text_entry(row, ChatRole::User, row.text("text"), p.get("attachments"))
            }
            "task.created" => {
                let objective = row.text("objective");
                let prompt = if objective.trim().is_empty() {
                    row.text("title").trim().to_owned()
                } else {
                    objective.trim().to_owned()
                };
                if Some(row.seq) == state.first_task_seq && !prompt.is_empty() {
                    text_entry(row, ChatRole::User, prompt, p.get("attachments"))
                } else {
                    text_entry(row, ChatRole::System, line(row), None)
                }
            }
            "agent.message" => text_entry(row, ChatRole::Agent, row.text("text"), None),
            "agent.thinking" => ChatEntry {
                text: Some(row.text("text")),
                ..base(row, ChatRole::Agent, ChatEntryKind::Thinking)
            },
            "agent.image" => widget_entry(
                row,
                ChatRole::Agent,
                WidgetKind::Image,
                json!({ "image": p.get("image").cloned().unwrap_or(Value::Null) }),
            ),
            "tool.call" => widget_entry(row, ChatRole::Agent, WidgetKind::ToolCall, payload),
            "run.progress" => widget_entry(row, ChatRole::System, WidgetKind::RunProgress, payload),
            "file.changed" | "git.commit" | "test.result" => {
                widget_entry(row, ChatRole::Agent, WidgetKind::parse(&row.kind), payload)
            }
            "run.completed" => {
                let answered = row
                    .turn_id
                    .as_ref()
                    .is_some_and(|turn| state.answered_turns.contains(turn));
                run_status(
                    row,
                    json!({ "status": "completed", "hasAnswer": answered, "payload": payload }),
                )
            }
            "run.failed" => run_status(
                row,
                json!({ "status": "failed", "error": row.text("error"), "payload": payload }),
            ),
            "run.stalled" => run_status(
                row,
                json!({ "status": "stalled", "reason": row.text("reason"), "payload": payload }),
            ),
            "run.cancelled" => run_status(
                row,
                json!({ "status": "cancelled", "reason": row.text("reason"), "payload": payload }),
            ),
            "approval.requested" | "approval.resolved" => {
                widget_entry(row, ChatRole::System, WidgetKind::Approval, payload)
            }
            "change.requested" | "change.opened" | "change.ready" | "change.failed" => {
                widget_entry(row, ChatRole::System, WidgetKind::Change, payload)
            }
            _ => text_entry(row, ChatRole::System, line(row), None),
        };
        vec![entry]
    }
}

fn run_status(row: &ChatEventRow, data: Value) -> ChatEntry {
    widget_entry(row, ChatRole::System, WidgetKind::RunStatus, data)
}

/// `workstreamLine`: the plain system line for lifecycle events.
fn line(row: &ChatEventRow) -> String {
    let t = |key: &str| row.text(key);
    match row.kind.as_str() {
        "workstream.created" => format!("Workstream created on {}", t("branch")),
        "workstream.imported" => {
            let workspace = match t("workspaceName") {
                name if name.is_empty() => t("workspaceId"),
                name => name,
            };
            let state = match t("state") {
                state if state.is_empty() => String::new(),
                state => format!(" · state: {state}"),
            };
            format!(
                "Imported from {} workspace {workspace} on {}{state}",
                t("source"),
                t("branch")
            )
        }
        "task.created" => format!("Task created · {} risk", t("risk")),
        "routing.decided" => {
            let reasons = row
                .payload
                .get("reasons")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|reason| !reason.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .unwrap_or_default();
            let mut reason = t("modelReason");
            if reason.is_empty() {
                reason = reasons;
            }
            let fallback = if matches!(row.payload.get("fallback"), Some(Value::Bool(true))) {
                " · fallback"
            } else {
                ""
            };
            let reason = if reason.is_empty() {
                String::new()
            } else {
                format!(" — {reason}")
            };
            format!(
                "Routed to {} / {}{reason}{fallback}",
                t("adapter"),
                t("model")
            )
        }
        "run.queued" => format!("Run queued (attempt {})", t("attempt")),
        "run.leased" => format!("Leased to {} · epoch {}", t("runtimeId"), t("epoch")),
        "run.started" => "Run started".to_owned(),
        "attention.resolved" => format!("Attention resolved · {}", t("dedupeKey")),
        "workstream.integrated" => format!("Merged into {}", t("branch")),
        "workstream.archived" => "Archived · hidden from the lists (branch kept)".to_owned(),
        "workstream.unarchived" => "Restored to the lists".to_owned(),
        other => other.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: i64, kind: &str, run: Option<&str>, payload: Value) -> StoredEvent {
        serde_json::from_value(json!({
            "seq": seq, "workstreamId": "ws", "runId": run, "type": kind, "payload": payload,
            "createdAt": format!("2026-03-04T09:05:{:02}.000Z", seq),
        }))
        .expect("event")
    }

    fn kinds(entries: &[ChatEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match (&entry.kind, &entry.widget) {
                (ChatEntryKind::Widget, Some(widget)) => format!("widget:{}", widget.kind),
                (kind, _) => format!("{:?}:{:?}", entry.role, kind).to_lowercase(),
            })
            .collect()
    }

    #[test]
    fn projects_a_workstream_like_the_contract() {
        let events = vec![
            event(1, "workstream.created", None, json!({ "branch": "ap/x" })),
            event(
                2,
                "task.created",
                None,
                json!({ "objective": " Add search ", "risk": "high" }),
            ),
            event(
                3,
                "approval.requested",
                Some("r1"),
                json!({ "approvalId": "apv_1", "title": "Approve execution: x" }),
            ),
            event(
                4,
                "approval.resolved",
                Some("r1"),
                json!({ "approvalId": "apv_1", "decision": "approved" }),
            ),
            event(5, "run.started", Some("r1"), json!({})),
            event(6, "agent.thinking", Some("r1"), json!({ "text": "Plan" })),
            event(
                7,
                "agent.thinking",
                Some("r1"),
                json!({ "text": "Plan\n- **read** files" }),
            ),
            event(
                8,
                "tool.call",
                Some("r1"),
                json!({ "name": "bash", "ok": false, "output": "a\nb" }),
            ),
            event(
                9,
                "file.changed",
                Some("r1"),
                json!({ "path": "src/a.rs", "additions": 3, "deletions": 1 }),
            ),
            event(
                10,
                "file.changed",
                Some("r1"),
                json!({ "path": "src/a.rs", "additions": 1, "deletions": 0 }),
            ),
            event(
                11,
                "test.result",
                Some("r1"),
                json!({ "name": "unit", "status": "failed" }),
            ),
            event(12, "agent.message", Some("r1"), json!({ "text": "Done." })),
            event(
                13,
                "run.completed",
                Some("r1"),
                json!({ "summary": "Done." }),
            ),
            event(
                14,
                "task.created",
                None,
                json!({ "objective": "Follow-up", "risk": "low" }),
            ),
        ];
        let entries = workstream_entries(&events, false);
        assert_eq!(
            kinds(&entries),
            vec![
                "system:text",
                "user:text",
                "widget:approval",
                "widget:approval",
                "system:text",
                "agent:activity",
                "agent:text",
                "widget:run.status",
                "system:text",
            ]
        );
        assert_eq!(entries[0].text(), "Workstream created on ap/x");
        assert_eq!(entries[1].text(), "Add search");
        assert_eq!(entries[4].text(), "Run started");
        let activity = entries[5].activity.as_ref().unwrap();
        assert_eq!(entries[5].key, "activity:r1:6");
        assert_eq!(activity.events, 5);
        assert_eq!(activity.summary, "5 actions · 1 file · 1 test, 1 failed");
        assert_eq!(activity.label, activity.summary);
        assert_eq!(activity.latest, "unit failed");
        assert_eq!(activity.duration, "6s");
        assert_eq!(activity.entries.len(), 6);
        assert_eq!(
            entries[7].widget.as_ref().unwrap().data["hasAnswer"],
            json!(true)
        );
        assert_eq!(entries[8].text(), "Task created · low risk");
    }

    #[test]
    fn a_live_trailing_burst_shows_the_latest_action() {
        let events = vec![
            event(1, "task.created", None, json!({ "title": "Fix it" })),
            event(
                2,
                "tool.call",
                Some("r1"),
                json!({ "name": "edit", "output": "x" }),
            ),
            event(3, "run.progress", Some("r1"), json!({})),
        ];
        let entries = workstream_entries(&events, true);
        let activity = entries[1].activity.as_ref().unwrap();
        assert!(activity.live);
        assert_eq!(activity.label, "Working");
        assert_eq!(entries[0].text(), "Fix it");
    }

    #[test]
    fn a_user_message_before_the_first_task_keeps_the_task_a_line() {
        let events = vec![
            event(
                1,
                "user.message",
                None,
                json!({ "text": "Imported ask", "attachments": [{ "id": "a" }] }),
            ),
            event(
                2,
                "task.created",
                None,
                json!({ "objective": "Objective", "risk": "low" }),
            ),
        ];
        let entries = workstream_entries(&events, false);
        assert_eq!(entries[0].role, ChatRole::User);
        assert_eq!(entries[0].attachments.len(), 1);
        assert_eq!(entries[1].role, ChatRole::System);
        assert_eq!(entries[1].text(), "Task created · low risk");
    }
}
