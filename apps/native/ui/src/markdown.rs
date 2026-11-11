//! Lays out `autopilot_shared::markdown` blocks with the workbench's
//! `.markdown` look: 13px body, 19px line height, bold headings, mono code
//! wells on `--bg`, accent links.
//!
//! What a link click does belongs to the host ([`LinkHandler`]): a hosted
//! surface asks the shell, a standalone one asks the platform.

use crate::theme::{color, theme, MONO_FONT};
use autopilot_shared::markdown::{self, Block, Span};
use gpui::{
    div, prelude::*, px, AnyElement, App, FontStyle, FontWeight, HighlightStyle, InteractiveText,
    SharedString, StrikethroughStyle, StyledText, UnderlineStyle, Window,
};
use std::ops::Range;
use std::rc::Rc;

/// Opens an http(s) link the user clicked. Only openable links reach it.
pub type LinkHandler = Rc<dyn Fn(&str, &mut App)>;

/// Text past this many characters is cut, like the web's long-message guard.
pub const MAX_CHARS: usize = 6000;

/// The blocks of `text`, for a flex column the caller styles. `id` keeps the
/// element ids of clickable text unique across messages.
pub fn render(text: &str, id: &str, on_link: &LinkHandler) -> Vec<AnyElement> {
    let text = clipped(text, MAX_CHARS);
    let mut counter = 0;
    markdown::parse(&text)
        .iter()
        .map(|block| render_block(block, id, on_link, &mut counter))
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

fn render_block(block: &Block, id: &str, on_link: &LinkHandler, counter: &mut usize) -> AnyElement {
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
                .child(rich(spans, id, on_link, counter))
                .into_any_element()
        }
        Block::Paragraph(spans) => div()
            .child(rich(spans, id, on_link, counter))
            .into_any_element(),
        Block::Code { text, .. } => div()
            .px(px(10.))
            .py(px(8.))
            .rounded(theme().radius())
            .bg(color(theme().base.bg))
            .border_1()
            .border_color(color(theme().base.line_soft))
            .font_family(MONO_FONT)
            .text_size(px(11.5))
            .line_height(px(17.))
            .text_color(color(theme().code.block_fg))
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
            .border_color(color(theme().base.line))
            .text_color(color(theme().base.dim))
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(blocks.iter().map(|b| render_block(b, id, on_link, counter)))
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
                            .text_color(color(theme().base.faint))
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .children(item.iter().map(|b| render_block(b, id, on_link, counter))),
                    )
            }))
            .into_any_element(),
        Block::Rule => div()
            .h(px(1.))
            .my(px(4.))
            .bg(color(theme().base.line))
            .into_any_element(),
    }
}

fn rich(spans: &[Span], id: &str, on_link: &LinkHandler, counter: &mut usize) -> AnyElement {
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
            style.background_color = Some(color(theme().base.panel_3).into());
            style.color = Some(color(theme().code.inline_fg).into());
        }
        if let Some(url) = span.link.as_ref().filter(|url| markdown::is_openable(url)) {
            style.color = Some(color(theme().base.accent).into());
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
    let on_link = on_link.clone();
    InteractiveText::new(element_id, styled)
        .on_click(ranges, move |ix, _: &mut Window, cx: &mut App| {
            if let Some(url) = urls.get(ix) {
                on_link(url.trim(), cx);
            }
        })
        .into_any_element()
}
