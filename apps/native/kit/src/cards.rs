//! Pieces the planning and design widgets share: the transcript card and a
//! button that decides on a target through the chat.

use autopilot_chat::{decide_key, WidgetCx};
use autopilot_ui::markdown;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Button;
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Div, FontWeight, SharedString};

/// A bordered block in the transcript (a proposal, a refinement session, a
/// breakout).
pub fn card() -> Div {
    let theme = theme();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(12.))
        .py(px(9.))
        .rounded(theme.radius())
        .bg(color(theme.base.panel))
        .border_1()
        .border_color(color(theme.base.line))
        .text_size(text::control())
}

pub fn title(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme().base.text))
        .child(text.into())
}

pub fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(text::small())
        .text_color(color(theme().base.faint))
        .child(text.into())
}

pub fn dim(text: impl Into<SharedString>) -> Div {
    div().text_color(color(theme().base.dim)).child(text.into())
}

pub fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.))
}

/// Agent prose as Markdown, keyed so its layout state survives a refresh.
pub fn prose(ctx: &WidgetCx, text: &str, id: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .line_height(px(19.))
        .text_size(text::body())
        .children(markdown::render_message(
            text,
            id,
            id,
            ctx.links,
            ctx.selection,
        ))
}

/// A button that decides `target` with `decision`; pending while that write
/// runs, disabled while any write runs.
pub fn decide(ctx: &WidgetCx, target: &str, decision: &'static str, label: &str) -> Button {
    let key = decide_key(target, decision);
    let action = ctx.actions.decide.clone();
    let target = target.to_owned();
    Button::new(
        SharedString::from(format!("{key}:{label}")),
        label.to_owned(),
    )
    .pending(ctx.write.is_pending(&key))
    .disabled(ctx.write.busy())
    .on_click(move |_: &ClickEvent, window, cx| action(&target, decision, window, cx))
}

pub fn buttons(items: Vec<AnyElement>) -> Div {
    div().flex().flex_wrap().gap(px(6.)).children(items)
}

/// A status in its tone: `attention` waits on someone, `good` is settled.
pub fn tone_badge(label: &str, tone: &str) -> AnyElement {
    let base = theme().base;
    let fg = match tone {
        "attention" => base.amber,
        "good" => base.green,
        _ => base.accent,
    };
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(color(base.panel_3))
        .text_size(text::small())
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(fg))
        .child(label.to_owned())
        .into_any_element()
}
