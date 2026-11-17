//! What an agent did, one line each: a tool call, a progress note, a commit
//! and a test result. They fill the expanded activity group on every surface.

use super::{detail, tone_line};
use crate::registry::{ChatWidget, WidgetCx};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::present::{plural, Tone};
use autopilot_ui::mono;
use autopilot_ui::theme::{color, theme};
use gpui::{div, prelude::*, AnyElement, App, Window};

pub struct ToolCall;

impl ChatWidget for ToolCall {
    fn kind(&self) -> &'static str {
        "tool.call"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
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
                el.child(detail(format!("{lines} line{}", plural(lines))))
            })
            .into_any_element()
    }
}

pub struct RunProgress;

impl ChatWidget for RunProgress {
    fn kind(&self) -> &'static str {
        "run.progress"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let message = match entry.widget_data().text("message") {
            message if message.is_empty() => "Working".to_owned(),
            message => message,
        };
        tone_line(Tone::Faint).child(message).into_any_element()
    }
}

pub struct GitCommit;

impl ChatWidget for GitCommit {
    fn kind(&self) -> &'static str {
        "git.commit"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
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

pub struct TestResult;

impl ChatWidget for TestResult {
    fn kind(&self) -> &'static str {
        "test.result"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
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
