//! Lays out `autopilot_shared::markdown` blocks with the workbench's
//! `.markdown` look: 13px body, 19px line height, bold headings, mono code
//! wells on `--bg`, accent links.
//!
//! What a link click does belongs to the host ([`LinkHandler`]): a hosted
//! surface asks the shell, a standalone one asks the platform.
//!
//! A reference id (task, workstream, run, planning action, note) is looked up
//! as it is laid out and shows the thing's name as a link that opens it; the
//! id itself is only in the tooltip.

use crate::selection::{self, SelectableText, TranscriptSelection};
use crate::theme::{color, theme, MONO_FONT};
use crate::tooltip::tooltip;
pub use autopilot_shared::markdown::is_openable;
use autopilot_shared::bug_report::FailingCall;
use autopilot_shared::markdown::{self, Alignment, Block, Span};
use autopilot_shared::refs::{RefDirectory, Reference, Resolved, TaskSummary};
use std::borrow::Cow;
use gpui::{
    div, prelude::*, px, AnyElement, App, ElementId, FontStyle, FontWeight, HighlightStyle,
    InteractiveText, SharedString, StrikethroughStyle, StyledText, TextAlign, UnderlineStyle,
    Window,
};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

type Open = Rc<dyn Fn(&str, &mut App)>;
type Navigate = Rc<dyn Fn(&mut App)>;
type Report = Rc<dyn Fn(FailingCall, &mut App)>;
type OpenReference = Rc<dyn Fn(Reference, &mut App)>;
type Wake = Rc<dyn Fn()>;

/// What a click on rendered text does, and the directory references resolve
/// against. Clones share the same live directory.
#[derive(Clone)]
pub struct LinkHandler {
    open_url: Open,
    open_task: Option<Open>,
    open_board: Option<Navigate>,
    open_workstream: Option<Open>,
    report: Option<Report>,
    open_reference: Option<OpenReference>,
    /// Told when a layout queued ids for the host to look up.
    wake: Option<Wake>,
    tasks: Rc<RefCell<RefDirectory>>,
}

impl LinkHandler {
    /// `open_url` gets the http(s) links the user clicks; only openable ones
    /// reach it. Without [`Self::with_tasks`] and [`Self::with_references`],
    /// references have nothing to resolve against and read as unavailable.
    pub fn new(open_url: impl Fn(&str, &mut App) + 'static) -> Self {
        let mut tasks = RefDirectory::default();
        tasks.set_failed();
        Self {
            open_url: Rc::new(open_url),
            open_task: None,
            open_board: None,
            open_workstream: None,
            report: None,
            open_reference: None,
            wake: None,
            tasks: Rc::new(RefCell::new(tasks)),
        }
    }

    /// Resolve references against `tasks`; `open_task` gets the id of a
    /// clicked, resolved task reference.
    pub fn with_tasks(
        mut self,
        tasks: Rc<RefCell<RefDirectory>>,
        open_task: impl Fn(&str, &mut App) + 'static,
    ) -> Self {
        self.tasks = tasks;
        self.open_task = Some(Rc::new(open_task));
        self
    }

    /// Where a board reference goes, and where a workstream reference goes.
    /// Both are optional: a surface that cannot navigate leaves the reference
    /// inert rather than showing a link that does nothing.
    pub fn with_destinations(
        mut self,
        open_board: impl Fn(&mut App) + 'static,
        open_workstream: impl Fn(&str, &mut App) + 'static,
    ) -> Self {
        self.open_board = Some(Rc::new(open_board));
        self.open_workstream = Some(Rc::new(open_workstream));
        self
    }

    /// Look up the workstreams, runs, actions and notes references name, and
    /// open them. `wake` is told (during layout, so it only queues work) when
    /// ids wait in the directory for the host to look up with
    /// [`RefDirectory::take_wanted`]; `open` gets a clicked, resolved one.
    /// Call after [`Self::with_tasks`], on the directory it set.
    pub fn with_references(
        mut self,
        wake: impl Fn() + 'static,
        open: impl Fn(Reference, &mut App) + 'static,
    ) -> Self {
        self.tasks.borrow_mut().enable_lookup();
        self.wake = Some(Rc::new(wake));
        self.open_reference = Some(Rc::new(open));
        self
    }

    /// Where "Report" on a failed call goes: the host's bug reporter. A
    /// surface without one shows no Report action.
    pub fn with_report(mut self, report: impl Fn(FailingCall, &mut App) + 'static) -> Self {
        self.report = Some(Rc::new(report));
        self
    }

    pub fn can_report(&self) -> bool {
        self.report.is_some()
    }

    /// Open the bug reporter on a failed call, when this surface has one.
    pub fn report(&self, call: FailingCall, cx: &mut App) {
        if let Some(report) = &self.report {
            report(call, cx);
        }
    }

    /// The resolved title of a task reference, when the directory knows it.
    pub fn task(&self, id: &str) -> Option<TaskSummary> {
        self.tasks.borrow().get(id).cloned()
    }

    /// Open an http(s) URL through the host.
    pub fn open_url(&self, url: &str, cx: &mut App) {
        if markdown::is_openable(url) {
            (self.open_url)(url.trim(), cx);
        }
    }

    /// A task reference's readable state: its title, `loading task…`, or
    /// `unavailable task`. Never the raw id while the directory can answer.
    pub fn task_text(&self, id: &str) -> Option<String> {
        Some(self.tasks.borrow().label(id).into_owned())
    }

    /// Open a resolved workstream, run, action or note reference.
    pub fn open_reference(&self, id: &str, cx: &mut App) {
        let item = self.tasks.borrow().item(id).cloned();
        if let (Some(item), Some(open)) = (item, &self.open_reference) {
            open(item, cx);
        }
    }

    /// Queue the ids a layout could not name, and tell the host once.
    fn want(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let wake = self.tasks.borrow_mut().want(ids.iter().map(String::as_str));
        if let (true, Some(wake)) = (wake, &self.wake) {
            wake();
        }
    }

    /// Open a task reference, when this surface can and the task is visible.
    pub fn open_task(&self, id: &str, cx: &mut App) {
        if self.tasks.borrow().get(id).is_some() {
            if let Some(open_task) = &self.open_task {
                open_task(id, cx);
            }
        }
    }

    /// Whether a task reference can navigate from here.
    pub fn can_open_task(&self) -> bool {
        self.open_task.is_some()
    }

    /// Whether a board or workstream reference can navigate from here.
    pub fn can_open_board(&self) -> bool {
        self.open_board.is_some()
    }

    pub fn can_open_workstream(&self) -> bool {
        self.open_workstream.is_some()
    }

    /// Open the board, when this surface has one.
    pub fn open_board(&self, cx: &mut App) {
        if let Some(open_board) = &self.open_board {
            open_board(cx);
        }
    }

    /// Open a workstream, when this surface can navigate to one.
    pub fn open_workstream(&self, id: &str, cx: &mut App) {
        if let Some(open_workstream) = &self.open_workstream {
            open_workstream(id, cx);
        }
    }

    /// Replace every resolved reference id in a generated sentence with its
    /// name, so a card never shows a raw id while a name exists.
    pub fn reference_labels(&self, text: &str) -> String {
        let tasks = self.tasks.borrow();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for range in autopilot_shared::refs::find(text) {
            out.push_str(&text[at..range.start]);
            let id = &text[range.clone()];
            match tasks.resolve(id) {
                Resolved::Task(_) | Resolved::Item(_) => out.push_str(&tasks.label(id)),
                _ => out.push_str(id),
            }
            at = range.end;
        }
        out.push_str(&text[at..]);
        out
    }
}

#[derive(Clone)]
enum Target {
    Url(String),
    Task(String),
    Reference(String),
}

impl Target {
    fn open(&self, on_link: &LinkHandler, cx: &mut App) {
        match self {
            Target::Url(url) => on_link.open_url(url, cx),
            Target::Task(id) => on_link.open_task(id, cx),
            Target::Reference(id) => on_link.open_reference(id, cx),
        }
    }
}

/// The blocks of `text`, for a flex column the caller styles. `id` keeps the
/// element ids of clickable text unique across messages.
///
/// Messages are laid out in full: a transcript the native app shows is the
/// complete transcript, not a preview that points at the web for the rest.
pub fn render(text: &str, id: &str, on_link: &LinkHandler) -> Vec<AnyElement> {
    render_inner(text, id, on_link, None)
}

/// The same blocks, selectable and copyable as one message. `message_id` names
/// the selection group; `id` keeps element ids unique.
pub fn render_selectable(
    text: &str,
    id: &str,
    message_id: &str,
    on_link: &LinkHandler,
    selection: &TranscriptSelection,
) -> Vec<AnyElement> {
    render_inner(text, id, on_link, Some((message_id, selection)))
}

/// Render a message with selection when the chat has it, or as inert text
/// everywhere else (a fixture, a standalone screen).
pub fn render_message(
    text: &str,
    id: &str,
    message_id: &str,
    on_link: &LinkHandler,
    selection: Option<&TranscriptSelection>,
) -> Vec<AnyElement> {
    match selection {
        Some(selection) => render_selectable(text, id, message_id, on_link, selection),
        None => render(text, id, on_link),
    }
}

/// One inline link in a card or row, in the same accent/underline style as a
/// link inside Markdown. `id` must be unique in the window; a caller that has
/// no target should render plain text instead.
pub fn link(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let label = label.into();
    if label.is_empty() {
        return div().into_any_element();
    }
    let len = label.len();
    let style = HighlightStyle {
        color: Some(color(theme().base.accent).into()),
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: None,
            wavy: false,
        }),
        ..Default::default()
    };
    let styled = StyledText::new(label).with_highlights([(0..len, style)]);
    InteractiveText::new(id, styled)
        .on_click(std::iter::once(0..len).collect(), move |_, window, cx| {
            on_click(window, cx)
        })
        .into_any_element()
}

fn render_inner(
    text: &str,
    id: &str,
    on_link: &LinkHandler,
    selection: Option<(&str, &TranscriptSelection)>,
) -> Vec<AnyElement> {
    let mut ctx = Ctx {
        id,
        on_link,
        counter: 0,
        selection,
        message: Rc::new(RefCell::new(String::new())),
        offset: 0,
    };
    document(text)
        .iter()
        .map(|block| render_block(block, &mut ctx))
        .collect()
}

/// The blocks a message is built from. Kept as its own step so the transcript
/// rule — no character cap, no truncation marker — is covered by a test.
fn document(text: &str) -> Vec<Block> {
    markdown::parse(text)
}

/// A message's flat copy text, and the running offset of the block being laid
/// out. Separators are copied but never selectable.
struct Ctx<'a> {
    id: &'a str,
    on_link: &'a LinkHandler,
    counter: usize,
    selection: Option<(&'a str, &'a TranscriptSelection)>,
    message: Rc<RefCell<String>>,
    offset: usize,
}

impl Ctx<'_> {
    fn next_id(&mut self) -> (String, SharedString) {
        self.counter += 1;
        let id = format!("{}-md-{}", self.id, self.counter);
        (id.clone(), SharedString::from(id))
    }

    /// Append a rendered run, returning its absolute byte offset.
    fn advance(&mut self, text: &str) -> usize {
        let base = self.offset;
        self.message.borrow_mut().push_str(text);
        self.offset += text.len();
        base
    }

    fn separator(&mut self, text: &str) {
        self.message.borrow_mut().push_str(text);
        self.offset += text.len();
    }

    fn selectable(&self) -> Option<(SharedString, TranscriptSelection)> {
        self.selection
            .map(|(id, state)| (SharedString::from(id.to_owned()), state.clone()))
    }
}

fn render_block(block: &Block, ctx: &mut Ctx) -> AnyElement {
    let rendered = match block {
        Block::Heading { level, spans } => {
            let size = match level {
                1 => 16.,
                2 => 14.5,
                _ => 13.,
            };
            div()
                .w_full()
                .min_w_0()
                .cursor_text()
                .pt(px(4.))
                .text_size(px(size))
                .font_weight(FontWeight::SEMIBOLD)
                .child(rich(spans, ctx))
                .into_any_element()
        }
        Block::Paragraph(spans) => div()
            .w_full()
            .min_w_0()
            .cursor_text()
            .child(rich(spans, ctx))
            .into_any_element(),
        Block::Code { text, .. } => code(text, ctx),
        Block::Quote(blocks) => div()
            .w_full()
            .min_w_0()
            .cursor_text()
            .pl(px(10.))
            .border_l_2()
            .border_color(color(theme().base.line))
            .text_color(color(theme().base.dim))
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(blocks.iter().map(|b| render_block(b, ctx)))
            .into_any_element(),
        Block::List { start, items } => div()
            .w_full()
            .min_w_0()
            .cursor_text()
            .flex()
            .flex_col()
            .gap(px(3.))
            .children(items.iter().enumerate().map(|(ix, item)| {
                let marker = match start {
                    Some(first) => format!("{}.", first + ix as u64),
                    None => "•".to_owned(),
                };
                ctx.separator(&format!("{marker} "));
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
                            .children(item.iter().map(|b| render_block(b, ctx))),
                    )
            }))
            .into_any_element(),
        Block::Table {
            alignments,
            header,
            rows,
        } => table(alignments, header, rows, ctx),
        Block::Rule => div()
            .w_full()
            .h(px(1.))
            .my(px(4.))
            .bg(color(theme().base.line))
            .into_any_element(),
    };
    // Keep copied text readable when a selection crosses blocks.
    ctx.separator("\n");
    rendered
}

/// Fenced or indented code. It is selectable as one block in a transcript,
/// and otherwise keeps the exact look the screen had before selection.
fn code(text: &str, ctx: &mut Ctx) -> AnyElement {
    let text = text.replace('\t', "    ");
    let base = ctx.advance(&text);
    let well = div()
        .w_full()
        .min_w_0()
        .cursor_text()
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
        .text_color(color(theme().code.block_fg));
    match ctx.selectable() {
        Some((message_id, selection)) => {
            let (element_id, block_id) = ctx.next_id();
            let selected = selection
                .range_for(&message_id)
                .map(|range| range.start.max(base)..range.end.min(base + text.len()))
                .filter(|range| range.start < range.end)
                .map(|range| range.start - base..range.end - base);
            let styled = StyledText::new(text.clone()).with_highlights(merge_selection(
                Vec::new(),
                selected,
                text.len(),
            ));
            well.child(SelectableText::new(
                ElementId::Name(SharedString::from(element_id)),
                block_id,
                message_id,
                ctx.message.clone(),
                base,
                styled,
                selection.clone(),
                Vec::new(),
                None,
            ))
            .into_any_element()
        }
        None => well
            .children(text.lines().map(|line| {
                div().child(if line.is_empty() {
                    " ".to_owned()
                } else {
                    line.to_owned()
                })
            }))
            .into_any_element(),
    }
}

/// A Markdown table as a quiet grid: bordered cells, a `--panel` header and
/// equal-width columns so long text wraps instead of pushing the row offscreen.
fn table(
    alignments: &[Alignment],
    header: &[Vec<Span>],
    rows: &[Vec<Vec<Span>>],
    ctx: &mut Ctx,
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
        ctx,
    ));
    for (index, row) in rows.iter().enumerate() {
        ctx.separator("\n");
        children.push(table_row(
            TableRow {
                cells: row,
                alignments,
                columns,
                header: false,
                last_row: index + 1 == rows.len(),
            },
            ctx,
        ));
    }
    div()
        .my(px(7.))
        .w_full()
        .cursor_text()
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

fn table_row(row: TableRow<'_>, ctx: &mut Ctx) -> AnyElement {
    let last_column = row.columns.saturating_sub(1);
    div()
        .w_full()
        .flex()
        .children((0..row.columns).map(|column| {
            if column > 0 {
                ctx.separator("\t");
            }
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
                .child(rich(spans, ctx))
        }))
        .into_any_element()
}

/// What a span shows: its own text, or for a reference the resolved label —
/// never the raw id.
fn shown<'a>(span: &'a Span, tasks: &'a RefDirectory) -> (Cow<'a, str>, Option<Resolved<'a>>) {
    match span.reference.as_deref() {
        Some(id) => (tasks.label(id), Some(tasks.resolve(id))),
        None => (Cow::Borrowed(span.text.as_str()), None),
    }
}

/// Merge style runs with the selection tint, splitting at every boundary so
/// the runs stay ordered and non-overlapping (which `StyledText` requires).
fn merge_selection(
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    selected: Option<Range<usize>>,
    len: usize,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(selected) = selected else {
        return highlights;
    };
    let tint = selection::selection_highlight();
    let mut spans: Vec<(usize, usize, Option<HighlightStyle>)> = highlights
        .into_iter()
        .map(|(range, style)| (range.start.min(len), range.end.min(len), Some(style)))
        .filter(|(start, end, _)| start < end)
        .collect();
    spans.push((selected.start.min(len), selected.end.min(len), None));
    let mut points: Vec<usize> = spans
        .iter()
        .flat_map(|(start, end, _)| [*start, *end])
        .collect();
    points.sort_unstable();
    points.dedup();
    let mut out = Vec::new();
    for pair in points.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let style = spans
            .iter()
            .find(|(a, b, _)| *a <= start && end <= *b)
            .and_then(|(_, _, style)| *style);
        let is_selected = selected.start <= start && end <= selected.end;
        match (style, is_selected) {
            (Some(mut style), true) => {
                style.background_color = tint.background_color;
                out.push((start..end, style));
            }
            (Some(style), false) => out.push((start..end, style)),
            (None, true) => out.push((start..end, tint)),
            (None, false) => {}
        }
    }
    out
}

fn rich(spans: &[Span], ctx: &mut Ctx) -> AnyElement {
    let mut text = String::new();
    let base = ctx.offset;
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut links: Vec<(Range<usize>, Target)> = Vec::new();
    let mut tips: Vec<(Range<usize>, SharedString)> = Vec::new();
    let mut wanted: Vec<String> = Vec::new();
    let tasks = ctx.on_link.tasks.borrow();
    for span in spans {
        let start = text.len();
        let (label, resolved) = shown(span, &tasks);
        text.push_str(&label);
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
            Some(Resolved::Task(task)) if ctx.on_link.open_task.is_some() => {
                tips.push((range.clone(), task.tooltip().into()));
                Some(Target::Task(task.id.clone()))
            }
            Some(Resolved::Item(item)) if ctx.on_link.open_reference.is_some() => {
                tips.push((range.clone(), item.tooltip(&tasks.task_titles()).into()));
                Some(Target::Reference(item.id.clone()))
            }
            // A name with nowhere to go reads as plain text.
            Some(Resolved::Task(_) | Resolved::Item(_)) => None,
            Some(resolved) => {
                if let (Resolved::Loading(_), Some(id)) = (resolved, &span.reference) {
                    wanted.push(id.clone());
                }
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
    ctx.on_link.want(&wanted);
    let _ = ctx.advance(&text);
    let (element_id, block_id) = ctx.next_id();
    let selection = ctx.selectable();
    let selected = selection.as_ref().and_then(|(message_id, state)| {
        state
            .range_for(message_id)
            .map(|range| range.start.max(base)..range.end.min(base + text.len()))
            .filter(|range| range.start < range.end)
            .map(|range| range.start - base..range.end - base)
    });
    let highlights = merge_selection(highlights, selected, text.len());
    let styled = StyledText::new(text.clone()).with_highlights(highlights);
    let (ranges, targets): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    let on_link = ctx.on_link.clone();
    match selection {
        Some((message_id, state)) => {
            let click = (!ranges.is_empty()).then(|| {
                Rc::new(move |ix: usize, _: &mut Window, cx: &mut App| {
                    if let Some(target) = targets.get(ix) {
                        target.open(&on_link, cx);
                    }
                }) as Rc<dyn Fn(usize, &mut Window, &mut App)>
            });
            SelectableText::new(
                ElementId::Name(SharedString::from(element_id)),
                block_id,
                message_id,
                ctx.message.clone(),
                base,
                styled,
                state.clone(),
                ranges,
                click,
            )
            .into_any_element()
        }
        None => {
            if ranges.is_empty() {
                return styled.into_any_element();
            }
            let interactive = InteractiveText::new(SharedString::from(element_id), styled)
                .on_click(ranges, move |ix, _, cx| {
                    if let Some(target) = targets.get(ix) {
                        target.open(&on_link, cx);
                    }
                });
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
    }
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
    fn shown_text(markdown: &str, tasks: &RefDirectory) -> Vec<String> {
        document(markdown)
            .iter()
            .map(|block| match block {
                Block::Paragraph(spans) => {
                    spans.iter().map(|s| shown(s, tasks).0).collect::<String>()
                }
                Block::Code { text, .. } => text.clone(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn directory(title: &str) -> RefDirectory {
        let mut tasks = RefDirectory::default();
        tasks.set(&[autopilot_shared::design::ProjectTask {
            id: "ptask_92e782f4a3".into(),
            title: title.into(),
            status: "planned".into(),
            ..Default::default()
        }]);
        tasks
    }

    #[test]
    fn task_references_show_titles_and_commands_stay_literal() {
        let message =
            "Blocked by ptask_92e782f4a3 and ptask_0000000000; see (ptask_92e782f4a3).\n\n\
            Start `ptask_92e782f4a3`, then run `autopilot task show ptask_92e782f4a3`.\n\n\
            ```\nptask_92e782f4a3\n```";
        let shown = shown_text(message, &directory("Ship login"));
        assert_eq!(
            shown,
            [
                "Blocked by Ship login and unavailable task; see (Ship login).",
                "Start Ship login, then run autopilot task show ptask_92e782f4a3.",
                "ptask_92e782f4a3",
            ]
        );

        let renamed = shown_text(message, &directory("Ship sign-in"));
        assert_eq!(
            renamed[0],
            "Blocked by Ship sign-in and unavailable task; see (Ship sign-in)."
        );
        assert_eq!(
            shown_text(message, &RefDirectory::default())[0],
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

#[cfg(test)]
mod link_tests {
    use super::*;
    use autopilot_shared::design::ProjectTask;

    fn links() -> LinkHandler {
        let mut tasks = RefDirectory::default();
        tasks.set(&[
            ProjectTask {
                id: "ptask_known".into(),
                title: "Ship the readable transcript".into(),
                ..Default::default()
            },
            ProjectTask {
                id: "ptask_untitled".into(),
                title: "  ".into(),
                ..Default::default()
            },
        ]);
        LinkHandler::new(|_: &str, _: &mut App| {})
            .with_tasks(Rc::new(RefCell::new(tasks)), |_, _| {})
    }

    #[test]
    fn task_references_resolve_to_titles_and_unavailable_ids_stay_raw() {
        let handler = links();
        assert_eq!(
            handler.reference_labels("See ptask_known, ptask_untitled and ptask_gone."),
            "See Ship the readable transcript, untitled task and ptask_gone."
        );
        assert_eq!(
            handler.task("ptask_known").unwrap().label(),
            "Ship the readable transcript"
        );
        assert!(handler.task("ptask_gone").is_none());
    }

    #[test]
    fn selection_splits_style_runs_at_its_boundaries() {
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let merged = merge_selection(vec![(0..10, bold)], Some(3..7), 10);
        assert_eq!(
            merged
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            [0..3, 3..7, 7..10]
        );
        assert!(merged[1].1.background_color.is_some());
        assert!(merged[0].1.background_color.is_none());
    }

    #[test]
    fn only_http_links_are_openable() {
        assert!(markdown::is_openable(" https://example.com/pull/4 "));
        assert!(markdown::is_openable("http://localhost:3001"));
        assert!(!markdown::is_openable("file:///etc/passwd"));
        assert!(!markdown::is_openable("javascript:alert(1)"));
    }
}
