//! Text entries: the user's prompt, the agent's answer, system lines and
//! reasoning.

use super::tone_line;
use crate::registry::{kinds, ChatWidget, WidgetCx};
use autopilot_shared::chat::{latest_thinking_line, ChatEntry};
use autopilot_shared::present::Tone;
use autopilot_ui::markdown;
use autopilot_ui::theme::{color, text, theme};
use gpui::{div, prelude::*, px, AnyElement, App, Window};

fn markdown_id(entry: &ChatEntry) -> String {
    format!("md-{}", entry.key)
}

/// The user's message (or the opening objective) in a panel, as Markdown.
pub struct Prompt;

impl ChatWidget for Prompt {
    fn kind(&self) -> &'static str {
        kinds::PROMPT
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let base = theme().base;
        let attachments = entry.attachments.len();
        div()
            .flex_1()
            .min_w_0()
            .px(px(12.))
            .py(px(8.))
            .rounded(theme().radius())
            .bg(color(base.panel_2))
            .border_1()
            .border_color(color(base.line))
            .flex()
            .flex_col()
            .gap(px(6.))
            .line_height(px(19.))
            .children(markdown::render(
                entry.text(),
                &markdown_id(entry),
                ctx.links,
            ))
            .when(attachments > 0, |el| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(format!(
                            "{attachments} attachment{} · open in web to view",
                            if attachments == 1 { "" } else { "s" }
                        )),
                )
            })
            .into_any_element()
    }
}

/// The agent's prose, as Markdown.
pub struct Answer;

impl ChatWidget for Answer {
    fn kind(&self) -> &'static str {
        kinds::ANSWER
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .line_height(px(19.))
            .children(markdown::render(
                entry.text(),
                &markdown_id(entry),
                ctx.links,
            ))
            .into_any_element()
    }
}

/// A system line: lifecycle events, routing, merges.
pub struct Line;

impl Line {
    fn tone(event_type: Option<&str>) -> Tone {
        match event_type {
            Some("workstream.integrated") => Tone::Green,
            Some("run.queued" | "run.leased" | "attention.resolved" | "workstream.archived") => {
                Tone::Faint
            }
            _ => Tone::Normal,
        }
    }
}

impl ChatWidget for Line {
    fn kind(&self) -> &'static str {
        kinds::LINE
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        tone_line(Self::tone(entry.event_type.as_deref()))
            .child(entry.text().to_owned())
            .into_any_element()
    }
}

/// Reasoning: its latest line, or the whole chain clamped when expanded.
pub struct Thinking;

impl ChatWidget for Thinking {
    fn kind(&self) -> &'static str {
        kinds::THINKING
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let text = if ctx.nested {
            entry.text().trim().to_owned()
        } else {
            latest_thinking_line(entry.text())
        };
        div()
            .flex_1()
            .min_w_0()
            .text_size(text::control())
            .italic()
            .text_color(color(theme().base.dim))
            .line_clamp(4)
            .child(text)
            .into_any_element()
    }
}
