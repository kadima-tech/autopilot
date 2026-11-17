//! Small inline labels: status pills, tags, counts, keycaps and mono text.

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

/// Who is speaking, above their message: `YOU`, `ASSISTANT`,
/// `DESIGN AGENT · BRIEF`.
pub fn role_label(label: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(text::small())
        .text_color(color(theme().base.faint))
        .child(label.into())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CountTone {
    /// `.count`: how many items a group holds.
    #[default]
    Neutral,
    /// `.count.attention`: items that need the user.
    Attention,
    /// Amber: open attention items on a workstream row.
    Warning,
}

/// A rounded count badge (`.count`).
#[derive(IntoElement)]
pub struct Count {
    value: usize,
    tone: CountTone,
}

impl Count {
    pub fn new(value: usize) -> Self {
        Self {
            value,
            tone: CountTone::Neutral,
        }
    }

    pub fn tone(mut self, tone: CountTone) -> Self {
        self.tone = tone;
        self
    }
}

impl RenderOnce for Count {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let (bg, fg) = match self.tone {
            CountTone::Neutral => (theme.base.panel_3, theme.base.dim),
            CountTone::Attention => (theme.attention_count.bg, theme.attention_count.fg),
            CountTone::Warning => (theme.warning_count.bg, theme.warning_count.fg),
        };
        div()
            .flex_none()
            .min_w(px(18.))
            .px(px(5.))
            .rounded(px(9.))
            .bg(color(bg))
            .text_color(color(fg))
            .text_size(text::badge())
            .flex()
            .justify_center()
            .child(self.value.to_string())
    }
}

/// `.kbd`: a keyboard shortcut (`⌘K`).
#[derive(IntoElement)]
pub struct Keycap {
    keys: SharedString,
}

impl Keycap {
    pub fn new(keys: impl Into<SharedString>) -> Self {
        Self { keys: keys.into() }
    }
}

impl RenderOnce for Keycap {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        div()
            .flex_none()
            .px(px(5.))
            .py(px(1.))
            .rounded(px(4.))
            .border_1()
            .border_color(color(base.line))
            .text_color(color(base.faint))
            .text_size(text::badge())
            .child(self.keys)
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
