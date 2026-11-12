//! The transcript: entries oldest first, each with its local time, a "Load
//! older" control while history remains, and stick-to-bottom scrolling.

use crate::registry::WidgetCx;
use crate::source::ChatViewModel;
use autopilot_shared::present;
use autopilot_ui::theme::{color, text, theme, MONO_FONT};
use autopilot_ui::{Button, DotTone, EmptyNote, StatusDot};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Pixels, Point, ScrollHandle, Size, Window,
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
        .children(model.entries.iter().map(|entry| {
            row(
                &present::clock(&entry.created_at),
                ctx.render(entry, window, cx),
            )
        }))
        .children(model.status.clone().map(|status| {
            row(
                "",
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(text::control())
                    .text_color(color(theme().base.dim))
                    .child(StatusDot::new(DotTone::Live))
                    .child(status)
                    .into_any_element(),
            )
        }))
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
