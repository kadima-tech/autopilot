//! The transcript: entries oldest first, each with its local time, a "Load
//! older" control while history remains, and stick-to-bottom scrolling.

use crate::registry::WidgetCx;
use crate::source::ChatViewModel;
use autopilot_shared::chat::{transcript_items, ChatEntry, TranscriptItem, TurnPhase};
use autopilot_shared::present;
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{Button, Collapsible, CountTone, DotTone, EmptyNote, StatusDot};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, Pixels, Point, ScrollHandle,
    SharedString, Size, Window,
};
use std::rc::Rc;

/// How close to the end still counts as "at the bottom".
const FOLLOW_SLACK: f32 = 24.;

/// Whether a transcript scrolled to `offset` (GPUI's negative y) within
/// `max` is showing its end, so new entries should keep it there.
pub fn at_bottom(offset: Point<Pixels>, max: Size<Pixels>) -> bool {
    -offset.y >= max.height - px(FOLLOW_SLACK)
}

pub type LoadOlder = Rc<dyn Fn(&mut Window, &mut App)>;

pub fn render(
    model: &ChatViewModel,
    ctx: &WidgetCx,
    scroll: &ScrollHandle,
    load_older: LoadOlder,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if model.entries.is_empty() {
        let text = if model.loading {
            "Loading activity…".to_owned()
        } else if let Some(error) = &model.error {
            format!("Could not load activity: {error}")
        } else {
            "No activity yet.".to_owned()
        };
        return EmptyNote::new(text).into_any_element();
    }
    let older = model.has_older.then(|| {
        div().flex().justify_center().py(px(6.)).child(
            Button::new("load-older", "Load older events")
                .pending(model.loading)
                .pending_label("Loading…")
                .on_click(move |_: &ClickEvent, window, cx| load_older(window, cx)),
        )
    });
    div()
        .id("chat-timeline")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .px(px(20.))
        .py(px(12.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .children(older)
        .children(
            transcript_items(&model.entries)
                .into_iter()
                .map(|item| match item {
                    TranscriptItem::Entry(entry) => row(
                        &present::clock(&entry.created_at),
                        ctx.render(entry, window, cx),
                    ),
                    TranscriptItem::Decisions(entries) => {
                        let clock = entries
                            .first()
                            .map(|entry| present::clock(&entry.created_at))
                            .unwrap_or_default();
                        row(&clock, decision_stack(&entries, ctx, window, cx))
                    }
                }),
        )
        .children(turn_status_row(model, ctx))
        .children(refresh_row(model.refreshing, model.error.as_deref()).map(|note| row("", note)))
        .children(model.turn_error.clone().map(|error| {
            row(
                "",
                div()
                    .text_size(text::control())
                    .text_color(color(theme().base.red))
                    .child(error)
                    .into_any_element(),
            )
        }))
        .into_any_element()
}

/// Under cached content: that fresh content is being fetched, or that it
/// could not be. Nothing once fresh content has arrived. Every screen that
/// paints cached reads shows this one note.
pub fn refresh_row(refreshing: bool, error: Option<&str>) -> Option<AnyElement> {
    let (tone, text, red) = if refreshing {
        (DotTone::Idle, "Refreshing…".to_owned(), false)
    } else {
        (DotTone::Error, format!("Could not refresh: {}", error?), true)
    };
    let base = &theme().base;
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(text::control())
            .text_color(color(if red { base.red } else { base.dim }))
            .child(StatusDot::new(tone))
            .child(text)
            .into_any_element(),
    )
}

/// Key of the turn status's clock in the chat view's clocks.
pub const STATUS_CLOCK: &str = "turn-status";

fn phase_tone(phase: TurnPhase) -> DotTone {
    match phase {
        TurnPhase::Queued => DotTone::Idle,
        TurnPhase::Working => DotTone::Live,
        TurnPhase::Waiting => DotTone::Warning,
        TurnPhase::Completed => DotTone::Accent,
        TurnPhase::Failed => DotTone::Error,
        TurnPhase::Interrupted => DotTone::Warning,
    }
}

/// One row under the transcript: the state of the latest turn, what it did
/// last, and how long it has run (or ran). Live states say why when the
/// control plane does; a stopped turn never shows a live clock.
fn turn_status_row(model: &ChatViewModel, ctx: &WidgetCx) -> Option<AnyElement> {
    let status = model.turn_status.as_ref()?;
    let phase = status.phase;
    let label = match (&model.status, phase) {
        (Some(line), TurnPhase::Queued | TurnPhase::Working) => line.clone(),
        _ => phase.label().to_owned(),
    };
    let faint = color(theme().base.faint);
    let body = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(text::control())
        .text_color(color(theme().base.dim))
        .child(StatusDot::new(phase_tone(phase)))
        .child(label)
        .children(ctx.clocks.get(STATUS_CLOCK).cloned())
        .children(
            status
                .recent
                .clone()
                .filter(|_| phase != TurnPhase::Failed)
                .map(|recent| {
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_color(faint)
                        .child(format!("· {recent}"))
                }),
        );
    Some(row("", body.into_any_element()))
}

/// A folded run of PM reports that ask for a decision: one row with the
/// count, opening into the full cards.
fn decision_stack(
    entries: &[&ChatEntry],
    ctx: &WidgetCx,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(first) = entries.first() else {
        return div().into_any_element();
    };
    let key = format!("decisions:{}", first.key);
    let open = ctx.is_expanded(&key);
    let toggle = ctx.actions.toggle.clone();
    let click_key = key.clone();
    let nested = ctx.nested();
    let body = div()
        .pl(px(12.))
        .pb(px(6.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(entries.iter().map(|entry| nested.render(entry, window, cx)));
    let mut stack = Collapsible::new(
        ElementId::Name(SharedString::from(format!("decision-stack-{}", first.key))),
        "Decision logs",
    )
    .open(open)
    .count(entries.len())
    .count_tone(CountTone::Warning)
    .on_toggle(move |_, window, cx| toggle(&click_key, window, cx));
    stack.extend([body.into_any_element()]);
    div().flex_1().min_w_0().child(stack).into_any_element()
}

fn row(clock: &str, body: AnyElement) -> AnyElement {
    div()
        .flex()
        .gap(px(10.))
        .child(
            div()
                .flex_none()
                .w(px(40.))
                .pt(px(1.))
                .font_family(MONO_FONT)
                .text_size(px(10.5))
                .text_color(color(theme().base.faint))
                .child(clock.to_owned()),
        )
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn the_end_of_the_transcript_counts_as_the_bottom() {
        let max = size(px(0.), px(500.));
        assert!(at_bottom(point(px(0.), px(-500.)), max));
        assert!(at_bottom(point(px(0.), px(-480.)), max));
        assert!(!at_bottom(point(px(0.), px(-300.)), max));
        assert!(at_bottom(point(px(0.), px(0.)), size(px(0.), px(0.))));
    }
}
