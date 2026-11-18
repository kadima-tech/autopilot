//! What an agent did besides its tool calls, one line each: a progress note,
//! a commit and a test result. They fill the expanded activity group on
//! every surface.

use super::tone_line;
use crate::registry::{ChatWidget, WidgetCx};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::present::Tone;
use autopilot_ui::mono;
use autopilot_ui::theme::{color, theme};
use gpui::{div, prelude::*, AnyElement, App, Window};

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
