//! Lays out `autopilot_shared::markdown` blocks with the workbench's
//! `.markdown` look: 13px body, 19px line height, bold headings, mono code
//! wells on `--bg`, accent links.
//!
//! What a link click does belongs to the host ([`LinkHandler`]): a hosted
//! surface asks the shell, a standalone one asks the platform.
//!
//! A task id in prose is looked up as it is laid out and shows the task's
//! title as a link that opens it; the id itself is only in the tooltip.

use crate::theme::{color, theme, MONO_FONT};
use crate::tooltip::tooltip;
use autopilot_shared::markdown::{self, Alignment, Block, Span};
use autopilot_shared::task_refs::{Resolved, TaskDirectory};
use gpui::{
    div, prelude::*, px, AnyElement, App, FontStyle, FontWeight, HighlightStyle, InteractiveText,
    SharedString, StrikethroughStyle, StyledText, TextAlign, UnderlineStyle, Window,
};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

type Open = Rc<dyn Fn(&str, &mut App)>;

/// What a click on rendered text does, and the tasks references resolve
/// against. Clones share the same live directory.
#[derive(Clone)]
pub struct LinkHandler {
    open_url: Open,
    open_task: Option<Open>,
    tasks: Rc<RefCell<TaskDirectory>>,
}

impl LinkHandler {
    /// `open_url` gets the http(s) links the user clicks; only openable ones
    /// reach it. Without [`Self::with_tasks`], task references have nothing
    /// to resolve against and read as unavailable.
    pub fn new(open_url: impl Fn(&str, &mut App) + 'static) -> Self {
        let mut tasks = TaskDirectory::default();
        tasks.set_failed();
        Self {
            open_url: Rc::new(open_url),
            open_task: None,
            tasks: Rc::new(RefCell::new(tasks)),
        }
    }

    /// Resolve task references against `tasks`; `open_task` gets the id of a
    /// clicked, resolved reference.
    pub fn with_tasks(
        mut self,
        tasks: Rc<RefCell<TaskDirectory>>,
        open_task: impl Fn(&str, &mut App) + 'static,
    ) -> Self {
        self.tasks = tasks;
        self.open_task = Some(Rc::new(open_task));
        self
    }
}

#[derive(Clone)]
enum Target {
    Url(String),
    Task(String),
}

/// The blocks of `text`, for a flex column the caller styles. `id` keeps the
/// element ids of clickable text unique across messages.
///
/// Messages are laid out in full: a transcript the native app shows is the
/// complete transcript, not a preview that points at the web for the rest.
pub fn render(text: &str, id: &str, on_link: &LinkHandler) -> Vec<AnyElement> {
    let mut counter = 0;
    document(text)
        .iter()
        .map(|block| render_block(block, id, on_link, &mut counter))
        .collect()
}

/// The blocks a message is built from. Kept as its own step so the transcript
/// rule — no character cap, no truncation marker — is covered by a test.
fn document(text: &str) -> Vec<Block> {
    markdown::parse(text)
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
                .w_full()
                .min_w_0()
                .pt(px(4.))
                .text_size(px(size))
                .font_weight(FontWeight::SEMIBOLD)
                .child(rich(spans, id, on_link, counter))
                .into_any_element()
        }
        Block::Paragraph(spans) => div()
            .w_full()
            .min_w_0()
            .child(rich(spans, id, on_link, counter))
            .into_any_element(),
        Block::Code { text, .. } => div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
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
                div().child(if line.is_empty() {
                    " ".to_owned()
                } else {
                    line.replace('\t', "    ")
                })
            }))
            .into_any_element(),
        Block::Quote(blocks) => div()
            .w_full()
            .min_w_0()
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
            .w_full()
            .min_w_0()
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
        Block::Table {
            alignments,
            header,
            rows,
        } => table(alignments, header, rows, id, on_link, counter),
        Block::Rule => div()
            .w_full()
            .h(px(1.))
            .my(px(4.))
            .bg(color(theme().base.line))
            .into_any_element(),
    }
}

/// A Markdown table as a quiet grid: bordered cells, a `--panel` header and
/// equal-width columns so long text wraps instead of pushing the row offscreen.
fn table(
    alignments: &[Alignment],
    header: &[Vec<Span>],
    rows: &[Vec<Vec<Span>>],
    id: &str,
    on_link: &LinkHandler,
    counter: &mut usize,
) -> AnyElement {
    let columns = alignments.len().max(header.len());
    let mut children: Vec<AnyElement> = Vec::with_capacity(rows.len() + 1);
    children.push(table_row(
        TableRow {
            cells: header,
            alignments,
            columns,
            header: true,
            last_row: rows.is_empty(),
        },
        id,
        on_link,
        counter,
    ));
    for (index, row) in rows.iter().enumerate() {
        children.push(table_row(
            TableRow {
                cells: row,
                alignments,
                columns,
                header: false,
                last_row: index + 1 == rows.len(),
            },
            id,
            on_link,
            counter,
        ));
    }
    div()
        .my(px(7.))
        .w_full()
        .flex()
        .flex_col()
        .rounded(theme().radius())
        .border_1()
        .border_color(color(theme().base.line))
        .overflow_hidden()
        .children(children)
        .into_any_element()
}

struct TableRow<'a> {
    cells: &'a [Vec<Span>],
    alignments: &'a [Alignment],
    columns: usize,
    header: bool,
    last_row: bool,
}

fn table_row(
    row: TableRow<'_>,
    id: &str,
    on_link: &LinkHandler,
    counter: &mut usize,
) -> AnyElement {
    let last_column = row.columns.saturating_sub(1);
    div()
        .w_full()
        .flex()
        .children((0..row.columns).map(|column| {
            let spans = row.cells.get(column).map(Vec::as_slice).unwrap_or(&[]);
            let align = row.alignments.get(column).copied().unwrap_or_default();
            div()
                .flex_1()
                .min_w_0()
                .px(px(8.))
                .py(px(4.))
                .text_size(px(12.))
                .line_height(px(17.))
                .text_align(match align {
                    Alignment::Center => TextAlign::Center,
                    Alignment::Right => TextAlign::Right,
                    Alignment::Left => TextAlign::Left,
                })
                .when(column < last_column, |el| {
                    el.border_r_1().border_color(color(theme().base.line))
                })
                .when(!row.last_row, |el| {
                    el.border_b_1().border_color(color(theme().base.line))
                })
                .when(row.header, |el| {
                    el.bg(color(theme().base.panel))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(theme().base.text))
                })
                .child(rich(spans, id, on_link, counter))
        }))
        .into_any_element()
}

/// What a span shows: its own text, or for a task reference the resolved
/// label — never the raw id.
fn shown<'a>(span: &'a Span, tasks: &'a TaskDirectory) -> (&'a str, Option<Resolved<'a>>) {
    match span.task.as_deref() {
        Some(task) => {
            let resolved = tasks.resolve(task);
            (resolved.label(), Some(resolved))
        }
        None => (span.text.as_str(), None),
    }
}

fn rich(spans: &[Span], id: &str, on_link: &LinkHandler, counter: &mut usize) -> AnyElement {
    let mut text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut links: Vec<(Range<usize>, Target)> = Vec::new();
    let mut tips: Vec<(Range<usize>, SharedString)> = Vec::new();
    let tasks = on_link.tasks.borrow();
    for span in spans {
        let start = text.len();
        let (label, resolved) = shown(span, &tasks);
        text.push_str(label);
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
        let target = match resolved {
            Some(Resolved::Task(task)) if on_link.open_task.is_some() => {
                tips.push((range.clone(), task.tooltip().into()));
                Some(Target::Task(task.id.clone()))
            }
            Some(_) => {
                style.font_style = Some(FontStyle::Italic);
                style.color = Some(color(theme().base.faint).into());
                None
            }
            None => span
                .link
                .as_ref()
                .filter(|url| markdown::is_openable(url))
                .map(|url| Target::Url(url.trim().to_owned())),
        };
        if let Some(target) = target {
            style.color = Some(color(theme().base.accent).into());
            style.underline = Some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            });
            links.push((range.clone(), target));
        }
        if style != HighlightStyle::default() {
            highlights.push((range, style));
        }
    }
    drop(tasks);
    let styled = StyledText::new(text).with_highlights(highlights);
    if links.is_empty() {
        return styled.into_any_element();
    }
    *counter += 1;
    let element_id = SharedString::from(format!("{id}-md-{counter}"));
    let (ranges, targets): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    let on_link = on_link.clone();
    let interactive = InteractiveText::new(element_id, styled).on_click(
        ranges,
        move |ix, _: &mut Window, cx: &mut App| match targets.get(ix) {
            Some(Target::Url(url)) => (on_link.open_url)(url.as_str(), cx),
            Some(Target::Task(task_id)) => {
                if let Some(open_task) = &on_link.open_task {
                    open_task(task_id.as_str(), cx);
                }
            }
            None => {}
        },
    );
    if tips.is_empty() {
        return interactive.into_any_element();
    }
    interactive
        .tooltip(move |ix: usize, window: &mut Window, cx: &mut App| {
            tips.iter()
                .find(|(range, _)| range.contains(&ix))
                .map(|(_, tip)| tooltip(tip.clone())(window, cx))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Concatenated text of every block, so a test can assert what the
    /// transcript lays out.
    fn text(blocks: &[Block]) -> String {
        fn walk(block: &Block, out: &mut String) {
            match block {
                Block::Heading { spans, .. } | Block::Paragraph(spans) => {
                    out.push_str(&markdown::plain(spans));
                }
                Block::Code { text, .. } => out.push_str(text),
                Block::Quote(blocks) => {
                    for block in blocks {
                        walk(block, out);
                    }
                }
                Block::List { items, .. } => {
                    for item in items {
                        for block in item {
                            walk(block, out);
                        }
                    }
                }
                Block::Table { header, rows, .. } => {
                    for cell in header {
                        out.push_str(&markdown::plain(cell));
                    }
                    for row in rows {
                        for cell in row {
                            out.push_str(&markdown::plain(cell));
                        }
                    }
                }
                Block::Rule => {}
            }
        }
        let mut out = String::new();
        for block in blocks {
            walk(block, &mut out);
        }
        out
    }

    /// What the paragraphs of `markdown` show, references resolved.
    fn shown_text(markdown: &str, tasks: &TaskDirectory) -> Vec<String> {
        document(markdown)
            .iter()
            .map(|block| match block {
                Block::Paragraph(spans) => spans.iter().map(|s| shown(s, tasks).0).collect::<String>(),
                Block::Code { text, .. } => text.clone(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn directory(title: &str) -> TaskDirectory {
        let mut tasks = TaskDirectory::default();
        tasks.set(&[autopilot_shared::design::ProjectTask {
            id: "ptask_92e782f4a3".into(),
            title: title.into(),
            status: "planned".into(),
            ..Default::default()
        }]);
        tasks
    }

    #[test]
    fn task_references_show_titles_and_code_stays_literal() {
        let message = "Blocked by ptask_92e782f4a3 and ptask_0000000000; see (ptask_92e782f4a3).\n\n\
            Run `ptask_92e782f4a3` first.\n\n```\nptask_92e782f4a3\n```";
        let shown = shown_text(message, &directory("Ship login"));
        assert_eq!(
            shown,
            [
                "Blocked by Ship login and unavailable task; see (Ship login).",
                "Run ptask_92e782f4a3 first.",
                "ptask_92e782f4a3",
            ]
        );

        let renamed = shown_text(message, &directory("Ship sign-in"));
        assert_eq!(
            renamed[0],
            "Blocked by Ship sign-in and unavailable task; see (Ship sign-in)."
        );
        assert_eq!(
            shown_text(message, &TaskDirectory::default())[0],
            "Blocked by loading task… and loading task…; see (loading task…)."
        );
    }

    #[test]
    fn a_host_without_tasks_never_shows_the_id() {
        let links = LinkHandler::new(|_: &str, _: &mut App| {});
        let tasks = links.tasks.borrow();
        assert_eq!(
            shown_text("See ptask_92e782f4a3.", &tasks),
            ["See unavailable task."]
        );
    }

    #[test]
    fn a_long_message_lays_out_in_full() {
        // Longer than the 6,000-character preview the transcript used to cut
        // at, with a tail that must survive to the last block.
        let body = format!("{}\n\nfinal line", "a".repeat(12_000));
        let shown = text(&document(&body));
        assert!(shown.ends_with("final line"));
        assert!(!shown.contains("full message"));
    }
}
