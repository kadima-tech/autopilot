//! Text cut to a number of lines.

use autopilot_shared::present::one_paragraph;
use gpui::{div, prelude::*, Div};

/// `text` shown on at most `lines` lines, as one paragraph. GPUI 0.2.2's
/// `line_clamp` subtracts past zero (a panic in debug builds) when the text's
/// own line breaks wrap beyond the clamp, so callers never clamp raw text.
pub fn clamped(text: &str, lines: usize) -> Div {
    div().line_clamp(lines).child(one_paragraph(text))
}
