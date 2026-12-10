use autopilot_shared::present::StateMark;
use autopilot_ui::theme::{color, text, theme};
use gpui::{div, prelude::*, px, Div, FontWeight};

/// Its shape carries the state, so it never relies on colour.
pub fn state_glyph(mark: &StateMark) -> Div {
    div()
        .flex_none()
        .text_size(text::small())
        .text_color(color(theme().tone(mark.tone)))
        .child(mark.glyph)
}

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
