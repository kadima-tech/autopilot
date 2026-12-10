use autopilot_shared::present::one_paragraph;
use gpui::{div, prelude::*, Div};

/// GPUI 0.2.2's `line_clamp` underflows (a debug panic) when the text's own line breaks wrap beyond the clamp, so raw text is never clamped.
pub fn clamped(text: &str, lines: usize) -> Div {
    div().line_clamp(lines).child(one_paragraph(text))
}
