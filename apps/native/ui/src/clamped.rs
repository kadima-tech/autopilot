use autopilot_shared::present::one_paragraph;
use gpui::{div, prelude::*, Div};

/// GPUI 0.2.2's `line_clamp` underflows (a debug panic) when the text's own line breaks wrap beyond the clamp, so raw text is never clamped.
pub fn clamped(text: &str, lines: usize) -> Div {
    div().line_clamp(lines).child(one_paragraph(text))
}

/// GPUI 0.2.2 keeps the first, width-less measure of text that may not wrap, so in a column `truncate` cuts without its "…".
pub fn one_line(text: &str) -> Div {
    clamped(text, 1).overflow_hidden().text_ellipsis()
}
