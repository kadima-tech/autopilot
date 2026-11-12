//! The engineering chat's own widgets, registered on top of the chat
//! module's built-ins: tool calls, progress, commits, tests, images, pull
//! requests and attention items.

use crate::chat_source::{ATTENTION, RETRY};
use autopilot_chat::widgets::{builtins, detail, tone_line, AttentionCard, DiffSummary};
use autopilot_chat::{decide_key, ChatWidget, WidgetCx, WidgetRegistry};
use autopilot_shared::chat::{ChatEntry, ChatWidgetData};
use autopilot_shared::present::Tone;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{mono, Button};
use gpui::{div, prelude::*, AnyElement, App, ClickEvent, SharedString, Window};
use std::rc::Rc;

pub fn registry() -> Rc<WidgetRegistry> {
    Rc::new(engineering().with(Attention))
}

/// The built-ins plus the agent-stream widgets every surface's activity
/// groups can contain (tool calls, progress, files, commits, tests).
pub fn engineering() -> WidgetRegistry {
    builtins()
        .with(DiffSummary::file_changed())
        .with(ToolCall)
        .with(RunProgress)
        .with(GitCommit)
        .with(TestResult)
        .with(Image)
        .with(Change)
}

fn data(entry: &ChatEntry) -> ChatWidgetData {
    entry.widget.clone().unwrap_or_default()
}

struct ToolCall;

impl ChatWidget for ToolCall {
    fn kind(&self) -> &'static str {
        "tool.call"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = data(entry);
        let failed = matches!(data.data.get("ok"), Some(serde_json::Value::Bool(false)));
        let output = data.text("output");
        let lines = if output.is_empty() {
            0
        } else {
            output.lines().count()
        };
        let name = match data.text("name") {
            name if name.is_empty() => "tool".to_owned(),
            name => name,
        };
        tone_line(if failed { Tone::Red } else { Tone::Normal })
            .child(format!("› {name}"))
            .when(lines > 0, |el| {
                el.child(detail(format!(
                    "{lines} line{}",
                    if lines == 1 { "" } else { "s" }
                )))
            })
            .into_any_element()
    }
}

struct RunProgress;

impl ChatWidget for RunProgress {
    fn kind(&self) -> &'static str {
        "run.progress"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let message = match data(entry).text("message") {
            message if message.is_empty() => "Working".to_owned(),
            message => message,
        };
        tone_line(Tone::Faint).child(message).into_any_element()
    }
}

struct GitCommit;

impl ChatWidget for GitCommit {
    fn kind(&self) -> &'static str {
        "git.commit"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = data(entry);
        tone_line(Tone::Normal)
            .child(
                div()
                    .text_color(color(theme().base.dim))
                    .child(mono(data.text("sha").chars().take(7).collect::<String>())),
            )
            .child(data.text("subject"))
            .into_any_element()
    }
}

struct TestResult;

impl ChatWidget for TestResult {
    fn kind(&self) -> &'static str {
        "test.result"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = data(entry);
        let status = data.text("status");
        let tone = match status.as_str() {
            "passed" => Tone::Green,
            "failed" => Tone::Red,
            _ => Tone::Faint,
        };
        let name = match data.text("name") {
            name if name.is_empty() => "tests".to_owned(),
            name => name,
        };
        tone_line(tone)
            .child(format!("{name} {status}"))
            .into_any_element()
    }
}

struct Image;

impl ChatWidget for Image {
    fn kind(&self) -> &'static str {
        "image"
    }

    fn render(&self, _: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        tone_line(Tone::Faint)
            .child("Published an image (open in web to view)")
            .into_any_element()
    }
}

/// `change.*`: the pull/merge request lifecycle.
struct Change;

impl ChatWidget for Change {
    fn kind(&self) -> &'static str {
        "change"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = data(entry);
        let noun = if data.text("provider") == "gitlab" {
            "merge request"
        } else {
            "pull request"
        };
        let number = data.text("number");
        let row = match entry.event_type.as_deref() {
            Some("change.opened") => tone_line(Tone::Accent)
                .child(format!("Opened {noun} #{number}"))
                .child(detail(format!(
                    "{} → {}",
                    data.text("head"),
                    data.text("base")
                ))),
            Some("change.ready") => {
                tone_line(Tone::Accent).child(format!("Marked {noun} #{number} ready for review"))
            }
            Some("change.failed") => {
                let lead = if data.flag("automatic") {
                    "Could not open the pull request"
                } else {
                    "Could not update the pull request"
                };
                tone_line(Tone::Amber).child(format!("{lead}: {}", data.text("error")))
            }
            _ => tone_line(Tone::Faint).child(format!(
                "Pull request requested {}{}",
                data.text("title"),
                if data.flag("draft") { " · draft" } else { "" }
            )),
        };
        row.into_any_element()
    }
}

/// A pinned attention item that is not an approval: Retry a failed run,
/// Answer a question, or a pointer to the web for anything else.
struct Attention;

impl ChatWidget for Attention {
    fn kind(&self) -> &'static str {
        ATTENTION
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = data(entry);
        let (id, kind, action, title) = (
            data.text("id"),
            data.text("kind"),
            data.text("action"),
            data.text("title"),
        );
        let run = data.text("runId");
        let card = AttentionCard::new(kind.clone(), title.clone())
            .detail(data.text("detail"))
            .urgent(data.text("severity") == "urgent");
        let card = if action == RETRY && !run.is_empty() && ctx.is_open(&run) {
            let key = decide_key(&run, RETRY);
            let decide = ctx.actions.decide.clone();
            card.action(
                Button::new(SharedString::from(format!("retry:{id}")), "Retry")
                    .pending(ctx.write.is_pending(&key))
                    .disabled(ctx.write.busy())
                    .on_click(move |_: &ClickEvent, window, cx| decide(&run, RETRY, window, cx)),
            )
        } else if action == "answer" || kind == "clarification" {
            let answer = ctx.actions.answer.clone();
            card.action(
                Button::new(SharedString::from(format!("answer:{id}")), "Answer")
                    .primary()
                    .on_click(move |_: &ClickEvent, window, cx| answer(&title, window, cx)),
            )
        } else {
            card.action(tone_line(Tone::Faint).child(format!("{action} in web")))
        };
        card.into_any_element()
    }
}
