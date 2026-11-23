//! One tool call: a row that opens into what the call recorded — the
//! command and its output, the lines a read returned, or an edit's diff.

use super::{meta, summary_text};
use crate::registry::{ChatWidget, WidgetCx};
use autopilot_shared::chat::tool::{
    clip, excerpt_text, output_summary, Clipped, ToolEdit, CHANGE_CONTEXT, COMMAND, DIFF_ROWS,
    EXCERPT_CAPTION, FULL, PREVIEW,
};
use autopilot_shared::bug_report::{self, FailingCall};
use autopilot_shared::chat::{ChatEntry, ToolBody, ToolCall};
use autopilot_shared::present::{count_noun, parse_patch};
use autopilot_ui::disclosure::nested;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{code_block, code_frame, diff_row, Disclosure};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Div, ElementId, SharedString, Window,
};

pub struct ToolCallRow;

fn element_id(key: &str, part: &str) -> ElementId {
    ElementId::Name(SharedString::from(format!("tool-{part}-{key}")))
}

/// A sentence under a row: why there is nothing to show, or how it ended.
fn sentence(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(text::control())
        .text_color(color(theme().base.dim))
        .child(text.into())
}

/// The clipped text in a block, with the line that says what was left out.
fn clipped_block(clipped: Clipped) -> Div {
    let note = clipped.note();
    code_block(clipped.text).when_some(note, |el, note| {
        el.child(div().text_color(color(theme().base.faint)).child(note))
    })
}

/// A row inside this call's own level: `Output · 2 lines`, `Change context`.
fn inner_row(
    key: String,
    id: ElementId,
    label: impl Into<SharedString>,
    ctx: &WidgetCx,
    body: impl FnOnce() -> Vec<AnyElement>,
) -> Div {
    let open = ctx.is_expanded(&key);
    let toggle = ctx.actions.toggle.clone();
    let row = Disclosure::new(id, summary_text(label))
        .open(open)
        .on_toggle(move |_, window, cx| toggle(&key, window, cx))
        .children(if open { body() } else { Vec::new() });
    nested(row)
}

fn command_body(
    call: &ToolCall,
    command: Option<&str>,
    output: &str,
    finished: bool,
    entry: &ChatEntry,
    ctx: &WidgetCx,
) -> Vec<AnyElement> {
    let mut preview = clip(output, PREVIEW);
    let hidden = preview.note().is_some();
    if let Some(command) = command {
        let command = clip(command, COMMAND);
        let rest = if command.more_lines > 0 { "\n…" } else { "" };
        let output = std::mem::take(&mut preview.text);
        let gap = if output.is_empty() { "" } else { "\n" };
        preview.text = format!("$ {}{rest}{gap}{output}", command.text);
    }
    let mut body = Vec::new();
    if !preview.text.is_empty() {
        body.push(clipped_block(preview).into_any_element());
    }
    if finished {
        let outcome = call.outcome();
        body.push(
            inner_row(
                format!("{}:output", entry.key),
                element_id(&entry.key, "output"),
                output_summary(output),
                ctx,
                || {
                    let mut rows = vec![sentence(outcome).into_any_element()];
                    if hidden {
                        rows.push(clipped_block(clip(output, FULL)).into_any_element());
                    }
                    rows
                },
            )
            .into_any_element(),
        );
    }
    body
}

fn edit_body(call: &ToolCall, edit: ToolEdit, entry: &ChatEntry, ctx: &WidgetCx) -> Vec<AnyElement> {
    let parsed = parse_patch(edit.diff);
    let shown = parsed.lines.len().min(DIFF_ROWS);
    let more = parsed.lines.len() - shown;
    // The id scopes the rows' own ids, which repeat from one diff to the next.
    let diff = code_frame()
        .id(element_id(&entry.key, "diff"))
        .children((0..shown).map(|ix| diff_row(&parsed, ix)))
        .when(more > 0, |el| {
            el.child(
                div()
                    .px(px(12.))
                    .text_color(color(theme().base.faint))
                    .child(format!("… {}", count_noun(more, "more line"))),
            )
        });
    let mut body = vec![diff.into_any_element()];
    if let Some(path) = call.change_context() {
        let path = path.to_owned();
        body.push(
            inner_row(
                format!("{}:context", entry.key),
                element_id(&entry.key, "context"),
                CHANGE_CONTEXT,
                ctx,
                || vec![sentence(path).into_any_element()],
            )
            .into_any_element(),
        );
    }
    body
}

/// "Report" beside a failed call: opens the bug reporter with the call as the
/// failing call. Clicking it does not open the row.
fn report_link(key: &str, call: FailingCall, ctx: &WidgetCx) -> AnyElement {
    let base = theme().base;
    let links = ctx.links.clone();
    div()
        .id(element_id(key, "report"))
        .flex_none()
        .px(px(4.))
        .rounded(px(3.))
        .cursor_pointer()
        .text_size(text::small())
        .text_color(color(base.faint))
        .hover(|el| el.text_color(color(base.text)).bg(color(base.panel_2)))
        .tooltip(autopilot_ui::tooltip(bug_report::REPORT_CALL_HINT))
        .on_click(move |_: &ClickEvent, _, cx| {
            cx.stop_propagation();
            links.report(call.clone(), cx);
        })
        .child(bug_report::REPORT_CALL)
        .into_any_element()
}

impl ChatWidget for ToolCallRow {
    fn kind(&self) -> &'static str {
        "tool.call"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let Some(call) = ToolCall::of(entry) else {
            return div().into_any_element();
        };
        let base = theme().base;
        // Only a started call in a live burst has a clock.
        let clock = ctx.clocks.get(&entry.key).cloned();
        let running = clock.is_some();
        let facts = call.meta(running);
        let body = call.body(running);
        let report = ctx
            .actions
            .chat
            .as_ref()
            .filter(|_| facts.failed && ctx.links.can_report())
            .and_then(|chat| bug_report::failing_call(chat, &call))
            .map(|failing| report_link(&entry.key, failing, ctx));
        let summary = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(summary_text(call.title()))
            .when_some(facts.changes, |el, (additions, deletions)| {
                el.child(
                    div()
                        .flex_none()
                        .text_color(color(base.green))
                        .child(format!("+{additions}")),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(color(base.red))
                        .child(format!("−{deletions}")),
                )
            })
            .when(!facts.text.is_empty(), |el| {
                let separator = if running { " ·" } else { "" };
                el.child(
                    meta(format!("{}{separator}", facts.text))
                        .ml(px(2.))
                        .when(facts.failed, |el| el.text_color(color(base.red))),
                )
            })
            .children(clock.map(meta))
            .children(report);
        let row = Disclosure::new(element_id(&entry.key, "call"), summary);
        if body == ToolBody::None {
            return div().flex_1().min_w_0().child(row).into_any_element();
        }
        let open = ctx.is_expanded(&entry.key);
        let toggle = ctx.actions.toggle.clone();
        let key = entry.key.clone();
        let children = match body {
            _ if !open => Vec::new(),
            ToolBody::None => Vec::new(),
            ToolBody::Command {
                command,
                output,
                finished,
            } => command_body(&call, command, output, finished, entry, ctx),
            ToolBody::Excerpt { start, output } => vec![
                clipped_block(clip(&excerpt_text(start, output), FULL)).into_any_element(),
                div()
                    .text_size(px(10.))
                    .text_color(color(base.dim))
                    .child(EXCERPT_CAPTION)
                    .into_any_element(),
            ],
            ToolBody::Edit(edit) => edit_body(&call, edit, entry, ctx),
            ToolBody::NotRecorded(why) => vec![sentence(why).into_any_element()],
        };
        div()
            .flex_1()
            .min_w_0()
            .child(
                row.open(open)
                    .on_toggle(move |_, window, cx| toggle(&key, window, cx))
                    .children(children),
            )
            .into_any_element()
    }
}
