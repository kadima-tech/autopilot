//! Small inline labels: status pills, tags and mono text.

use crate::theme::{color, text, theme, MONO_FONT};
use gpui::{div, prelude::*, px, App, FontWeight, SharedString, Window};

/// `.pill.<status>`: a rounded status label in the status's colours.
#[derive(IntoElement)]
pub struct Pill {
    status: SharedString,
    label: SharedString,
}

impl Pill {
    /// `status` picks the colours (`running`, `needs_action`…); unknown
    /// statuses get the neutral pill.
    pub fn new(status: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            status: status.into(),
            label: label.into(),
        }
    }
}

impl RenderOnce for Pill {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let colors = theme().pill(&self.status);
        div()
            .flex_none()
            .px(px(7.))
            .rounded(px(20.))
            .border_1()
            .border_color(color(colors.border))
            .text_color(color(colors.fg))
            .text_size(text::badge())
            .font_weight(FontWeight::SEMIBOLD)
            .when_some(colors.bg, |el, bg| el.bg(color(bg)))
            .child(self.label)
    }
}

/// A quiet `--panel-3` tag (`conductor`).
#[derive(IntoElement)]
pub struct Tag {
    label: SharedString,
}

impl Tag {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
        }
    }
}

impl RenderOnce for Tag {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        div()
            .flex_none()
            .px(px(5.))
            .rounded(px(3.))
            .bg(color(base.panel_3))
            .text_color(color(base.dim))
            .text_size(px(10.))
            .child(self.label)
    }
}

/// `.mono`: branches, SHAs, origins. Takes the surrounding text colour.
#[derive(IntoElement)]
pub struct Mono {
    text: SharedString,
}

pub fn mono(text: impl Into<SharedString>) -> Mono {
    Mono { text: text.into() }
}

impl RenderOnce for Mono {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        div()
            .font_family(MONO_FONT)
            .text_size(text::mono())
            .child(self.text)
    }
}
