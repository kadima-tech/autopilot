use crate::theme::{color, text, theme, MONO_FONT};
use gpui::{div, prelude::*, px, Div, SharedString};

pub fn code_block(text: impl Into<SharedString>) -> Div {
    code_frame().px(px(12.)).py(px(10.)).child(text.into())
}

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
