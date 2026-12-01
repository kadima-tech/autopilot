//! The transcript: entries oldest first, each with its local time, a "Load
//! older" control while history remains, and stick-to-bottom scrolling.

use crate::arrivals::Arrivals;
use crate::clock::{Clock, Face};
use crate::registry::WidgetCx;
use crate::source::ChatViewModel;
use autopilot_shared::chat::{
    transcript_items, ChatEntry, StatusFacts, StatusKind, StatusLine, TranscriptItem,
};
use autopilot_shared::present::{self, now_seconds};
use autopilot_ui::motion::fade_in;
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{Button, Collapsible, CountTone, DotTone, Ring, StatusDot};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, Entity, FontWeight, Pixels,
    Point, ScrollHandle, SharedString, Size, Window,
};
use std::rc::Rc;

/// How close to the end still counts as "at the bottom".
const FOLLOW_SLACK: f32 = 24.;

/// Whether a transcript scrolled to `offset` (GPUI's negative y) within
/// `max` is showing its end, so new entries should keep it there.
pub fn at_bottom(offset: Point<Pixels>, max: Size<Pixels>) -> bool {
    -offset.y >= max.height - px(FOLLOW_SLACK)
}

/// A read the transcript asks its source for: an older page, or the newest
/// page again.
pub type Reader = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct Reads {
    pub older: Reader,
    pub newest: Reader,
}

/// The status line as a clock: its wording follows the time while a turn
/// runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusFace(pub StatusFacts);

impl Face for StatusFace {
    fn live(&self) -> bool {
        self.0.ticks()
    }

    fn render(&self, now: i64) -> AnyElement {
        status_line(&self.0.line(now)).into_any_element()
    }
}

pub type StatusClock = Clock<StatusFace>;

/// The ring and label, the mono clock beside them, and the detail under.
fn status_line(line: &StatusLine) -> gpui::Div {
    let base = theme().base;
    let small = |el: gpui::Div| el.text_size(text::control()).text_color(color(base.dim));
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .line_height(px(23.))
        .child(
            div()
                .flex()
                .items_center()
                .child(Ring::new(line.running))
                .child(
                    div()
                        .ml(px(9.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color(base.text))
                        .child(line.label),
                )
                .when(!line.clock.is_empty(), |el| {
                    el.child(
                        small(div())
                            .ml(px(12.))
                            .font_family(MONO_FONT)
                            .child(line.clock.clone()),
                    )
                }),
        )
        .when(!line.detail.is_empty(), |el| {
            el.child(small(div()).pl(px(21.)).child(line.detail.clone()))
        })
}

/// A transcript with nothing in it: the status line says whether it is
/// empty, still loading, or could not be read, and offers the read again.
fn empty_state(model: &ChatViewModel, reload: Reader) -> AnyElement {
    let kind = if model.loading {
        StatusKind::Loading
    } else if model.error.is_some() {
        StatusKind::HistoryError
    } else {
        StatusKind::Empty
    };
    let cause = model.error.clone().filter(|_| kind == StatusKind::HistoryError);
    div()
        .flex_1()
        .min_h_0()
        .px(px(20.))
        .py(px(12.))
        .flex()
        .flex_col()
        .items_start()
        .gap(px(8.))
        .child(status_line(&StatusFacts::bare(kind).line(now_seconds())))
        .when_some(cause, |el, cause| {
            el.child(
                div()
                    .pl(px(21.))
                    .text_size(text::control())
                    .text_color(color(theme().base.faint))
                    .child(cause),
            )
            .child(
                Button::new("retry-history", "Retry history")
                    .on_click(move |_: &ClickEvent, window, cx| reload(window, cx)),
            )
        })
        .into_any_element()
}

pub fn render(
    model: &ChatViewModel,
    ctx: &WidgetCx,
    scroll: &ScrollHandle,
    status: Option<&Entity<StatusClock>>,
    arrivals: &Arrivals,
    reads: Reads,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if model.entries.is_empty() {
        return empty_state(model, reads.newest);
    }
    let load_older = reads.older;
    let older = model.has_older.then(|| {
        div().flex().justify_center().py(px(6.)).child(
            Button::new("load-older", "Load older events")
                .pending(model.loading)
                .pending_label("Loading…")
                .on_click(move |_: &ClickEvent, window, cx| load_older(window, cx)),
        )
    });
    let list = div()
        .id("chat-timeline")
        .overflow_y_scroll()
        .overflow_x_hidden()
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
                    TranscriptItem::Entry(entry) => arriving(
                        arrivals,
                        &entry.key,
                        row(
                            &present::clock(&entry.created_at),
                            ctx.render(entry, window, cx),
                        ),
                    ),
                    TranscriptItem::Decisions(entries) => {
                        let clock = entries
                            .first()
                            .map(|entry| present::clock(&entry.created_at))
                            .unwrap_or_default();
                        let body = row(&clock, decision_stack(&entries, ctx, window, cx));
                        match entries.first() {
                            Some(first) => arriving(arrivals, &first.key, body),
                            None => body,
                        }
                    }
                }),
        )
        .children(status.map(|status| row("", status.clone().into_any_element())))
        .children(
            // The status line already says a cached transcript is being restored.
            refresh_row(
                model.refreshing && status.is_none(),
                model.error.as_deref(),
            )
            .map(|note| row("", note)),
        )
        .children(model.turn_error.clone().map(|error| {
            row(
                "",
                div()
                    .text_size(text::control())
                    .text_color(color(theme().base.red))
                    .child(error)
                    .into_any_element(),
            )
        }));
    // The list fills a slot it is positioned in, so it is laid out only at
    // the slot's final size. A host that sizes the chat from its content (a
    // `flex_1` column in a row, as the Activity tab and Planning do) would
    // otherwise measure every entry at a near-zero width first, and GPUI
    // 0.2.2 reuses that text measure: each row kept the height of its text
    // wrapped word by word, a blank screen tall below it (issue #548).
    div()
        .flex_1()
        .w_full()
        .min_h_0()
        .min_w_0()
        .relative()
        .child(list.absolute().inset_0())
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

/// `row` fading in when its entry arrived after the conversation was shown.
fn arriving(arrivals: &Arrivals, key: &str, row: AnyElement) -> AnyElement {
    if !arrivals.is_fresh(key) {
        return row;
    }
    fade_in(
        div().w_full().flex_none().child(row),
        ElementId::NamedChild(Box::new("chat-arrival".into()), key.to_owned().into()),
    )
}

fn row(clock: &str, body: AnyElement) -> AnyElement {
    div()
        // A row is as tall as its entry: the scrolling column never shrinks
        // it below its content.
        .flex_none()
        .w_full()
        .min_w_0()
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
        // Every widget's body is a shrinking column beside the clock: one
        // long line (Markdown, a diff, a command) can never widen the row.
        // It paints inside its own row only: a panel laid out taller than
        // its row (a user message's gray panel) must not show behind every
        // later entry. Popovers and tooltips are deferred and not clipped.
        .child(div().flex_1().min_w_0().overflow_hidden().child(body))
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

    /// A widget whose panel is laid out taller than its row (the gray panel
    /// of a user message in issue #530) paints inside that row only, so the
    /// gray never shows behind the entries after it.
    #[gpui::test]
    fn an_entry_paints_inside_its_own_row(cx: &mut gpui::TestAppContext) {
        use gpui::{canvas, Bounds, Context, Render};
        use std::cell::RefCell;

        type Probe = Rc<RefCell<Option<Bounds<Pixels>>>>;

        struct Transcript {
            rows: Probe,
            painted: Probe,
        }

        impl Render for Transcript {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let painted = self.painted.clone();
                // 40px of row holding a 400px panel.
                let panel = div().h(px(40.)).child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            *painted.borrow_mut() =
                                Some(window.content_mask().bounds.intersect(&bounds));
                        },
                    )
                    .w_full()
                    .h(px(400.)),
                );
                let rows = self.rows.clone();
                div()
                    .w(px(600.))
                    .flex()
                    .flex_col()
                    .on_children_prepainted(move |bounds, _, _| {
                        *rows.borrow_mut() = bounds.first().copied();
                    })
                    .child(row("12:00", panel.into_any_element()))
                    .child(row("12:01", div().h(px(20.)).into_any_element()))
            }
        }

        let (rows, painted) = (Probe::default(), Probe::default());
        let (_, cx) = cx.add_window_view(|_, _| Transcript {
            rows: rows.clone(),
            painted: painted.clone(),
        });
        cx.run_until_parked();
        let row = rows.borrow().expect("the first row was laid out");
        let painted = painted.borrow().expect("the panel was painted");
        assert_eq!(row.size.height, px(40.));
        assert!(
            painted.bottom() <= row.bottom(),
            "the panel paints past its row: row ends at {:?}, paint ends at {:?}",
            row.bottom(),
            painted.bottom()
        );
    }
}
