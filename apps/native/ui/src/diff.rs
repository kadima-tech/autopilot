//! A unified diff, one fixed-height row per line: file headers with their
//! totals, hunk headers, and added, removed and context lines with both line
//! numbers. The Changes tab and an edit in the transcript draw the same rows.

use crate::theme::{color, text, theme, MONO_FONT};
use autopilot_shared::present::{DiffLineKind, ParsedDiff};
use gpui::{div, prelude::*, px, AnyElement, FontWeight};

/// Every row's height, for a virtualised list of them.
pub const DIFF_ROW_HEIGHT: f32 = 19.0;

pub fn diff_row(parsed: &ParsedDiff, ix: usize) -> AnyElement {
    let line = &parsed.lines[ix];
    let number = |value: Option<u32>| value.map(|n| n.to_string()).unwrap_or_default();
    let (base, diff) = (theme().base, theme().diff);
    let (bg, fg, sign) = match line.kind {
        DiffLineKind::Add => (Some(diff.add_bg), diff.add_fg, "+"),
        DiffLineKind::Remove => (Some(diff.remove_bg), diff.remove_fg, "−"),
        DiffLineKind::Hunk => (Some(diff.hunk_bg), base.accent, ""),
        DiffLineKind::FileHeader => (Some(base.panel_2), base.text, ""),
        DiffLineKind::Meta => (None, base.faint, ""),
        DiffLineKind::Context => (None, base.dim, " "),
    };
    let gutter = |text: String| {
        div()
            .flex_none()
            .w(px(44.))
            .pr(px(6.))
            .flex()
            .justify_end()
            .text_color(color(base.faint))
            .child(text)
    };
    let row = div()
        .id(ix)
        .w_full()
        .h(px(DIFF_ROW_HEIGHT))
        .flex()
        .items_center()
        .font_family(MONO_FONT)
        .text_size(text::mono())
        .whitespace_nowrap()
        .overflow_hidden()
        .when_some(bg, |el, bg| el.bg(color(bg)));
    match line.kind {
        DiffLineKind::FileHeader => row
            .px(px(12.))
            .border_t_1()
            .border_color(color(base.line))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(fg))
            .child(line.text.clone())
            .when_some(
                parsed.files.iter().find(|file| file.first_line == ix),
                |el, file| {
                    el.child(div().flex_1())
                        .child(
                            div()
                                .pl(px(12.))
                                .text_color(color(base.green))
                                .child(format!("+{}", file.additions)),
                        )
                        .child(
                            div()
                                .pl(px(6.))
                                .text_color(color(base.red))
                                .child(format!("−{}", file.deletions)),
                        )
                },
            )
            .into_any_element(),
        _ => row
            .child(gutter(number(line.old)))
            .child(gutter(number(line.new)))
            .child(
                div()
                    .flex_none()
                    .w(px(14.))
                    .text_color(color(fg))
                    .child(sign),
            )
            .child(
                div()
                    .text_color(color(fg))
                    .child(line.text.replace('\t', "    ")),
            )
            .into_any_element(),
    }
}
