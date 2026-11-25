//! A folded burst of work as the transcript's activity group: its header
//! and the calls in it that are still running.

use super::tool::ToolCall;
use super::{ChatActivity, ChatEntry, ChatEntryKind, ChatRole, WidgetKind};
use crate::present::{count_noun, one_paragraph, short, summary_line};

fn failed_calls(entries: &[ChatEntry]) -> usize {
    entries
        .iter()
        .filter(|entry| ToolCall::of(entry).is_some_and(|call| !call.ok()))
        .count()
}

/// A failed tool call or test, which marks the group.
pub fn activity_failed(entries: &[ChatEntry]) -> bool {
    failed_calls(entries) > 0
        || entries.iter().any(|entry| {
            entry.widget.as_ref().is_some_and(|widget| {
                widget.kind == WidgetKind::TestResult && widget.text("status") == "failed"
            })
        })
}

/// What the agent said it was doing: the burst's latest progress line.
fn intent(activity: &ChatActivity) -> Option<String> {
    activity.entries.iter().rev().find_map(|entry| {
        let widget = entry.widget.as_ref()?;
        let message = one_paragraph(&widget.text("message"));
        (widget.kind == WidgetKind::RunProgress && !message.is_empty()).then_some(message)
    })
}

/// `Inspect conversation · 4 activities`. Without a progress line the
/// server's label leads, and its own `N actions` count is not repeated.
pub fn group_title(activity: &ChatActivity) -> String {
    let count = activity.events.max(0) as usize;
    let activities = if count == 1 {
        "1 activity".to_owned()
    } else {
        format!("{count} activities")
    };
    let actions = count_noun(count, "action");
    let mut parts = match intent(activity) {
        Some(intent) => vec![intent, activities],
        None => {
            let label: Vec<&str> = activity
                .label
                .split(" · ")
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect();
            if label.first() == Some(&actions.as_str()) {
                let mut parts = vec![activities];
                parts.extend(label[1..].iter().map(|part| (*part).to_owned()));
                parts
            } else {
                let mut parts: Vec<String> = label.iter().map(|part| (*part).to_owned()).collect();
                parts.push(activities);
                parts
            }
        }
    };
    match failed_calls(&activity.entries) {
        0 => {}
        failed => parts.push(format!("{failed} failed")),
    }
    parts.join(" · ")
}

/// The group's own span still advances: its burst is live and a call in it is
/// still running. Once every call has its result the span stops where the
/// last action ended, even while the turn goes on.
pub fn activity_ticking(activity: &ChatActivity) -> bool {
    let mut calls = activity.entries.iter().filter_map(ToolCall::of).peekable();
    activity.live && (calls.peek().is_none() || calls.any(|call| call.started()))
}

/// The longest line `latest_line` returns.
const LATEST_LINE_MAX: usize = 160;

/// What the agent did last, as one line, for a surface that shows its
/// progress without the transcript: the newest progress note, tool call or
/// reply since the user's last message. `None` when the agent has not acted
/// since then.
pub fn latest_line(entries: &[ChatEntry]) -> Option<String> {
    for entry in entries.iter().rev() {
        if entry.role == ChatRole::User {
            return None;
        }
        let line = if let Some(activity) = entry.activity.as_deref() {
            intent(activity)
                .or_else(|| Some(activity.latest.clone()))
                .filter(|line| !line.trim().is_empty())
                .unwrap_or_else(|| activity.label.clone())
        } else if let Some(call) = ToolCall::of(entry) {
            call.title()
        } else if let Some(widget) = entry.widget.as_ref() {
            match widget.kind {
                WidgetKind::RunProgress => widget.text("message"),
                _ => String::new(),
            }
        } else if entry.kind == ChatEntryKind::Text && entry.role == ChatRole::Agent {
            summary_line(entry.text())
        } else {
            String::new()
        };
        let line = short(&line, LATEST_LINE_MAX);
        if !line.is_empty() {
            return Some(line);
        }
    }
    None
}

/// The key and start of every call still running in a live burst, so the
/// chat can keep a clock for each.
pub fn running_calls(entries: &[ChatEntry]) -> Vec<(&str, &str)> {
    entries
        .iter()
        .filter_map(|entry| entry.activity.as_deref())
        .filter(|activity| activity.live)
        .flat_map(|activity| activity.entries.iter())
        .filter(|entry| ToolCall::of(entry).is_some_and(|call| call.started()))
        .map(|entry| (entry.key.as_str(), entry.created_at.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatEntryKind, ChatWidgetData};
    use serde_json::{json, Value};

    fn widget(key: &str, kind: WidgetKind, data: Value) -> ChatEntry {
        ChatEntry {
            key: key.into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            kind: ChatEntryKind::Widget,
            widget: Some(ChatWidgetData { kind, data }),
            ..Default::default()
        }
    }

    fn burst(label: &str, events: i64, live: bool, entries: Vec<ChatEntry>) -> ChatActivity {
        ChatActivity {
            label: label.into(),
            events,
            live,
            entries,
            ..Default::default()
        }
    }

    #[test]
    fn the_header_leads_with_the_intent_when_the_burst_has_one() {
        let entries = vec![
            widget("p", WidgetKind::RunProgress, json!({ "message": "Inspect conversation" })),
            widget("t", WidgetKind::ToolCall, json!({ "name": "Bash" })),
        ];
        assert_eq!(
            group_title(&burst("4 actions · 1 file", 4, false, entries)),
            "Inspect conversation · 4 activities"
        );
    }

    #[test]
    fn without_an_intent_the_summary_keeps_its_parts_and_one_count() {
        assert_eq!(
            group_title(&burst("3 actions · 1 file · 1 commit", 3, false, vec![])),
            "3 activities · 1 file · 1 commit"
        );
        assert_eq!(group_title(&burst("1 action", 1, false, vec![])), "1 activity");
        assert_eq!(
            group_title(&burst("Bash · 12 lines", 2, true, vec![])),
            "Bash · 12 lines · 2 activities"
        );
        assert_eq!(group_title(&burst("", 0, true, vec![])), "0 activities");
    }

    #[test]
    fn failed_calls_are_counted_in_words() {
        let entries = vec![
            widget("a", WidgetKind::ToolCall, json!({ "name": "Bash", "ok": false })),
            widget("b", WidgetKind::ToolCall, json!({ "name": "Read", "ok": true })),
        ];
        assert!(activity_failed(&entries));
        assert_eq!(
            group_title(&burst("2 actions", 2, false, entries)),
            "2 activities · 1 failed"
        );
        let tests = vec![widget("t", WidgetKind::TestResult, json!({ "status": "failed" }))];
        assert!(activity_failed(&tests));
        assert!(!activity_failed(&[widget(
            "t",
            WidgetKind::TestResult,
            json!({ "status": "passed" })
        )]));
    }

    #[test]
    fn only_started_calls_in_a_live_burst_are_running() {
        let calls = || {
            vec![
                widget("done", WidgetKind::ToolCall, json!({ "status": "completed" })),
                widget("open", WidgetKind::ToolCall, json!({ "status": "started" })),
            ]
        };
        let entry = |live| ChatEntry {
            key: "burst".into(),
            kind: ChatEntryKind::Activity,
            activity: Some(Box::new(burst("", 2, live, calls()))),
            ..Default::default()
        };
        assert_eq!(
            running_calls(&[entry(true)]),
            [("open", "2026-01-01T00:00:00Z")]
        );
        assert!(running_calls(&[entry(false)]).is_empty());
    }

    fn text(key: &str, role: ChatRole, text: &str) -> ChatEntry {
        ChatEntry {
            key: key.into(),
            role,
            kind: ChatEntryKind::Text,
            text: Some(text.into()),
            ..Default::default()
        }
    }

    #[test]
    fn the_latest_line_is_what_the_agent_did_last_since_the_user_spoke() {
        let asked = text("u", ChatRole::User, "Draft round 1");
        let reply = text("a", ChatRole::Agent, "I will read the **brief** first.\n\nThen draft.");
        assert_eq!(latest_line(&[asked.clone()]), None, "nothing since the request");
        assert_eq!(latest_line(&[]), None);
        assert_eq!(
            latest_line(&[asked.clone(), reply.clone()]).as_deref(),
            Some("I will read the brief first. · Then draft.")
        );
        let progress = vec![
            widget("p", WidgetKind::RunProgress, json!({ "message": "Drafting direction 2" })),
            widget("t", WidgetKind::ToolCall, json!({ "name": "Bash" })),
        ];
        let live = ChatEntry {
            key: "burst".into(),
            role: ChatRole::Agent,
            kind: ChatEntryKind::Activity,
            activity: Some(Box::new(burst("2 actions", 2, true, progress))),
            ..Default::default()
        };
        assert_eq!(
            latest_line(&[asked.clone(), reply, live.clone()]).as_deref(),
            Some("Drafting direction 2")
        );
        let call = widget("c", WidgetKind::ToolCall, json!({ "name": "canvas.read", "intent": "Read the canvas" }));
        assert_eq!(latest_line(&[asked.clone(), call]).as_deref(), Some("canvas.read · Read the canvas"));
        // A newer message from the user resets it.
        assert_eq!(latest_line(&[live, asked]), None);
    }

    #[test]
    fn the_latest_line_stays_one_short_line() {
        let long = "word ".repeat(100);
        let line = latest_line(&[text("a", ChatRole::Agent, &long)]).unwrap();
        assert!(line.chars().count() <= LATEST_LINE_MAX);
        assert!(line.ends_with('…'));
    }

    #[test]
    fn a_group_stops_ticking_once_all_its_calls_finished() {
        let done = || widget("done", WidgetKind::ToolCall, json!({ "status": "completed" }));
        let open = || widget("open", WidgetKind::ToolCall, json!({ "status": "started" }));
        assert!(!activity_ticking(&burst("", 1, true, vec![done()])));
        assert!(!activity_ticking(&burst("", 2, false, vec![open()])));
        assert!(activity_ticking(&burst("", 2, true, vec![done(), open()])));
        assert!(activity_ticking(&burst("", 0, true, vec![])));
    }
}
