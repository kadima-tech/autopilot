//! Lays out `autopilot_shared::markdown` blocks with the workbench's
//! `.markdown` look: 13px body, 19px line height, bold headings, mono code
//! wells on `--bg`, accent links that open in the browser.

use crate::ipc;
use autopilot_shared::markdown::{self, Block, Span};
use autopilot_shared::surface::SurfaceToShell;
use autopilot_shared::theme::{DARK, MONO_FONT};
use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, FontStyle, FontWeight, HighlightStyle,
    InteractiveText, SharedString, StrikethroughStyle, StyledText, UnderlineStyle, Window,
};
use std::ops::Range;

/// Text past this many characters is cut, like the web's long-message guard.
pub const MAX_CHARS: usize = 6000;

pub fn render(text: &str, id: &str, hosted: bool) -> Vec<AnyElement> {
    let text = clipped(text, MAX_CHARS);
    let mut counter = 0;
    markdown::parse(&text)
        .iter()
        .map(|block| render_block(block, id, hosted, &mut counter))
        .collect()
}

fn clipped(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max).collect();
    cut.push_str("\n\n*… (open in web for the full message)*");
    cut
}

fn render_block(block: &Block, id: &str, hosted: bool, counter: &mut usize) -> AnyElement {
    match block {
        Block::Heading { level, spans } => {
            let size = match level {
                1 => 16.,
                2 => 14.5,
                _ => 13.,
            };
            div()
                .pt(px(4.))
                .text_size(px(size))
                .font_weight(FontWeight::SEMIBOLD)
                .child(rich(spans, id, hosted, counter))
                .into_any_element()
        }
        Block::Paragraph(spans) => div()
            .child(rich(spans, id, hosted, counter))
            .into_any_element(),
        Block::Code { text, .. } => div()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(DARK.radius_px))
            .bg(rgb(DARK.bg))
            .border_1()
            .border_color(rgb(DARK.line_soft))
            .font_family(MONO_FONT)
            .text_size(px(11.5))
            .line_height(px(17.))
            .text_color(rgb(0xc9cdd4))
            .children(text.lines().map(|line| {
                div().whitespace_nowrap().child(if line.is_empty() {
                    " ".to_owned()
                } else {
                    line.replace('\t', "    ")
                })
            }))
            .into_any_element(),
        Block::Quote(blocks) => div()
            .pl(px(10.))
            .border_l_2()
            .border_color(rgb(DARK.line))
            .text_color(rgb(DARK.dim))
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(blocks.iter().map(|b| render_block(b, id, hosted, counter)))
            .into_any_element(),
        Block::List { start, items } => div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .children(items.iter().enumerate().map(|(ix, item)| {
                let marker = match start {
                    Some(first) => format!("{}.", first + ix as u64),
                    None => "•".to_owned(),
                };
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(14.))
                            .text_color(rgb(DARK.faint))
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .children(item.iter().map(|b| render_block(b, id, hosted, counter))),
                    )
            }))
            .into_any_element(),
        Block::Rule => div()
            .h(px(1.))
            .my(px(4.))
            .bg(rgb(DARK.line))
            .into_any_element(),
    }
}

fn rich(spans: &[Span], id: &str, hosted: bool, counter: &mut usize) -> AnyElement {
    let mut text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut links: Vec<(Range<usize>, String)> = Vec::new();
    for span in spans {
        let start = text.len();
        text.push_str(&span.text);
        let range = start..text.len();
        let mut style = HighlightStyle::default();
        if span.bold {
            style.font_weight = Some(FontWeight::SEMIBOLD);
        }
        if span.italic {
            style.font_style = Some(FontStyle::Italic);
        }
        if span.strike {
            style.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            });
        }
        if span.code {
            style.background_color = Some(rgb(DARK.panel_3).into());
            style.color = Some(rgb(0xe6c07b).into());
        }
        if let Some(url) = span.link.as_ref().filter(|url| markdown::is_openable(url)) {
            style.color = Some(rgb(DARK.accent).into());
            style.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            });
            links.push((range.clone(), url.clone()));
        }
        if style != HighlightStyle::default() {
            highlights.push((range, style));
        }
    }
    let styled = StyledText::new(text).with_highlights(highlights);
    if links.is_empty() {
        return styled.into_any_element();
    }
    *counter += 1;
    let element_id = SharedString::from(format!("{id}-md-{counter}"));
    let (ranges, urls): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    InteractiveText::new(element_id, styled)
        .on_click(ranges, move |ix, _: &mut Window, cx: &mut App| {
            if let Some(url) = urls.get(ix) {
                open_link(url, hosted, cx);
            }
        })
        .into_any_element()
}

/// Hosted, the shell opens links (one path for the webview and native);
/// standalone, the platform does.
pub fn open_link(url: &str, hosted: bool, cx: &mut App) {
    if !markdown::is_openable(url) {
        return;
    }
    if hosted {
        ipc::send(&SurfaceToShell::OpenExternal {
            url: url.trim().to_owned(),
        });
    } else {
        cx.open_url(url.trim());
    }
}
