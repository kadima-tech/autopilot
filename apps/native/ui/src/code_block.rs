//! Recorded text shown as it was: a command and its output, a file excerpt.

use crate::theme::{color, text, theme, MONO_FONT};
use gpui::{div, prelude::*, px, Div, SharedString};

/// A bordered `--panel` block of wrapping mono text, as tall as its content.
/// Callers bound the text; the block never scrolls on its own.
pub fn code_block(text: impl Into<SharedString>) -> Div {
    code_frame().px(px(12.)).py(px(10.)).child(text.into())
}

/// The block's frame alone, for rows that are not plain text (a diff).
pub fn code_frame() -> Div {
    let base = theme().base;
    div()
        .min_w_0()
        .w_full()
        .cursor_text()
        .overflow_hidden()
        .rounded(theme().radius())
        .border_1()
        .border_color(color(base.line))
        .bg(color(base.panel))
        .font_family(MONO_FONT)
        .text_size(text::control())
        .line_height(px(20.))
        .text_color(color(base.text))
}
