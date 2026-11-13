//! The design chat's widgets: the brief, stage outputs, questions, gate
//! records, the options summary (choosing happens on the Options tab) and
//! the review's next step.

use super::questions::Slot;
use crate::cards::{self, card, decide, hint, prose, row, speaker, title};
use autopilot_chat::widgets::{tone_line, AttentionCard};
use autopilot_chat::{ChatWidget, WidgetCx, WidgetRegistry};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::design::questions::{ANSWERED, ANSWER_QUESTIONS, FORM_LABEL, OPEN, WAITING};
use autopilot_shared::design::{stage_label, APPROVE, NEXT_STEP, OPEN_OPTIONS, START};
use autopilot_shared::present::{plural, Tone};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Button;
use gpui::{div, prelude::*, px, AnyElement, App, ClickEvent, SharedString, Window};
use serde_json::Value;
use std::rc::Rc;

pub(super) fn registry(form: Slot) -> Rc<WidgetRegistry> {
    Rc::new(
        crate::widgets::engineering()
            .with(Brief)
            .with(Stage { question: false })
            .with(Stage { question: true })
            .with(Gate)
            .with(Options)
            .with(Failure)
            .with(Next)
            .with(Answers { form }),
    )
}

/// `design.answer`: the open questions' answer form, pinned above the composer.
struct Answers {
    form: Slot,
}

impl ChatWidget for Answers {
    fn kind(&self) -> &'static str {
        ANSWER_QUESTIONS
    }

    fn render(&self, _: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        match self.form.borrow().clone() {
            Some(form) => form.into_any_element(),
            None => AttentionCard::new(FORM_LABEL, WAITING).into_any_element(),
        }
    }
}

/// `design.brief`: the user's brief, its first line with the rest on demand.
struct Brief;

impl ChatWidget for Brief {
    fn kind(&self) -> &'static str {
        "design.brief"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let body = data.text("body");
        let lead = body
            .lines()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim_start_matches('#').trim().to_owned())
            .unwrap_or_else(|| "Your brief".to_owned());
        let expanded = ctx.is_expanded(&entry.key);
        let toggle = ctx.actions.toggle.clone();
        let key = entry.key.clone();
        let base = theme().base;
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .py(px(8.))
            .rounded(theme().radius())
            .bg(color(base.panel_2))
            .border_1()
            .border_color(color(base.line))
            .child(speaker("YOU · BRIEF"))
            .child(div().text_size(text::body()).child(lead))
            .when(expanded, |el| {
                el.child(prose(ctx, &body, &entry.markdown_id()))
            })
            .child(
                div().flex().child(
                    Button::new(
                        SharedString::from(format!("brief-{}", entry.key)),
                        if expanded {
                            "Hide the brief"
                        } else {
                            "Read the full brief"
                        },
                    )
                    .on_click(move |_: &ClickEvent, window, cx| toggle(&key, window, cx)),
                ),
            )
            .into_any_element()
    }
}

/// `design.stage` / `design.question`: the agent's summary of a stage.
struct Stage {
    question: bool,
}

impl ChatWidget for Stage {
    fn kind(&self) -> &'static str {
        if self.question {
            "design.question"
        } else {
            "design.stage"
        }
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let stage = stage_label(&data.text("stage"));
        let label = if stage.is_empty() {
            "DESIGN AGENT".to_owned()
        } else {
            format!("DESIGN AGENT · {}", stage.to_uppercase())
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(speaker(label))
            .child(prose(ctx, &data.text("body"), &entry.markdown_id()))
            .when(self.question, |el| {
                let answered = data.data["answered"].as_bool() == Some(true);
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(if answered {
                            theme().base.dim
                        } else {
                            theme().base.amber
                        }))
                        .child(if answered { ANSWERED } else { OPEN }),
                )
            })
            .into_any_element()
    }
}

/// `design.gate`: a recorded gate decision or the hand-off.
struct Gate;

impl ChatWidget for Gate {
    fn kind(&self) -> &'static str {
        "design.gate"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let body = data.text("body");
        let tone = if data.text("kind") == "handoff" || body.contains("approved") {
            Tone::Green
        } else {
            Tone::Normal
        };
        tone_line(tone).child(body).into_any_element()
    }
}

/// `design.options`: the set's names and summaries; the Options tab shows
/// the cards and their Choose buttons.
struct Options;

impl ChatWidget for Options {
    fn kind(&self) -> &'static str {
        "design.options"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let options = data.data["options"].as_array().cloned().unwrap_or_default();
        let field = |option: &Value, key: &str| {
            option
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        card()
            .child(
                row()
                    .child(title(format!(
                        "{} design{}",
                        options.len(),
                        plural(options.len())
                    )))
                    .child(div().flex_1())
                    .child(decide(ctx, "canvas", OPEN_OPTIONS, "Open the options")),
            )
            .children(options.iter().enumerate().map(|(ix, option)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(title(format!("{}. {}", ix + 1, field(option, "name"))))
                    .when(!field(option, "summary").is_empty(), |el| {
                        el.child(cards::dim(field(option, "summary")))
                    })
            }))
            .child(hint("Compare and choose one on the Options tab."))
            .into_any_element()
    }
}

/// `error`: a failed stage, as the web's alert line.
struct Failure;

impl ChatWidget for Failure {
    fn kind(&self) -> &'static str {
        "error"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        tone_line(Tone::Red)
            .child(entry.widget_data().text("body"))
            .into_any_element()
    }
}

/// The review's next step, pinned above the composer.
struct Next;

impl ChatWidget for Next {
    fn kind(&self) -> &'static str {
        NEXT_STEP
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let target = data.text("target");
        let decision = match data.text("decision").as_str() {
            START => START,
            APPROVE => APPROVE,
            OPEN_OPTIONS => OPEN_OPTIONS,
            _ => OPEN_OPTIONS,
        };
        let button = decide(ctx, &target, decision, &data.text("label"));
        AttentionCard::new("next step", data.text("text"))
            .action(if matches!(decision, START | APPROVE) {
                button.primary()
            } else {
                button
            })
            .into_any_element()
    }
}
