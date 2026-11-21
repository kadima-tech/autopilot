//! State at a glance: a [`StateMark`] drawn as its glyph, with or without
//! its label. The selector rows, the CI tab and the project's default-branch
//! CI draw state through these, so one state reads the same everywhere.

use autopilot_shared::present::StateMark;
use autopilot_ui::theme::{color, text, theme};
use gpui::{div, prelude::*, px, Div, FontWeight};

/// The glyph alone, in its tone. Its shape carries the state, so it never
/// relies on colour; callers put the label in a tooltip or beside it.
pub fn state_glyph(mark: &StateMark) -> Div {
    div()
        .flex_none()
        .text_size(text::small())
        .text_color(color(theme().tone(mark.tone)))
        .child(mark.glyph)
}

/// The glyph and its label: "◆ Failed".
pub fn state_label(mark: &StateMark) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .whitespace_nowrap()
        .text_size(text::small())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(theme().tone(mark.tone)))
        .child(mark.glyph)
        .child(mark.label.clone())
}
