//! A live elapsed time for one activity row.
//!
//! The transcript is rebuilt whenever the chat changes, never once a second:
//! each activity row owns a tiny entity that ticks itself while the burst is
//! live. When the burst finishes the timer stops and the stored duration
//! takes over, so late or duplicate transcript state can only settle to the
//! same value.

use autopilot_shared::present::{format_elapsed, now_seconds, parse_iso_seconds};
use autopilot_ui::theme::{color, theme};
use gpui::{div, prelude::*, Context, Render, SharedString, Task, Window};
use std::time::Duration;

const TICK: Duration = Duration::from_secs(1);

/// What the clock shows for a given `now`. Kept apart from the entity so the
/// ticking rules are testable without a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElapsedDisplay {
    start: Option<i64>,
    live: bool,
    finished: SharedString,
}

impl ElapsedDisplay {
    pub fn new(started_at: &str, live: bool, finished: &str) -> Self {
        Self {
            start: parse_iso_seconds(started_at),
            live,
            finished: SharedString::from(finished.to_owned()),
        }
    }

    pub fn text(&self, now: i64) -> SharedString {
        if self.live {
            self.start
                .map(|start| SharedString::from(format_elapsed(start, now)))
                .unwrap_or_default()
        } else {
            self.finished.clone()
        }
    }
}

/// The ticking span in an activity row.
pub struct ActivityClock {
    display: ElapsedDisplay,
    timer: Option<Task<()>>,
}

impl ActivityClock {
    pub fn new(started_at: &str, live: bool, finished: &str, cx: &mut Context<Self>) -> Self {
        let mut clock = Self {
            display: ElapsedDisplay::new(started_at, live, finished),
            timer: None,
        };
        clock.arm(cx);
        clock
    }

    /// Follow the activity entry: a new start, a new final text, or a live
    /// burst that just ended. The parent only calls this when the chat
    /// changes, not on every tick.
    pub fn sync(&mut self, started_at: &str, live: bool, finished: &str, cx: &mut Context<Self>) {
        let next = ElapsedDisplay::new(started_at, live, finished);
        if next != self.display {
            self.display = next;
            cx.notify();
        }
        self.arm(cx);
    }

    fn arm(&mut self, cx: &mut Context<Self>) {
        if !self.display.live {
            self.timer = None;
            return;
        }
        if self.timer.is_some() {
            return;
        }
        self.timer = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(TICK).await;
            let Ok(live) = this.update(cx, |clock, cx| {
                if clock.display.live {
                    cx.notify();
                }
                clock.display.live
            }) else {
                break;
            };
            if !live {
                break;
            }
        }));
    }
}

impl Render for ActivityClock {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_none()
            .text_color(color(theme().base.faint))
            .child(self.display.text(now_seconds()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: u32) -> String {
        format!("2026-01-01T00:00:{second:02}Z")
    }

    #[test]
    fn a_live_span_advances_with_each_now() {
        let start = parse_iso_seconds(&at(0)).unwrap();
        let display = ElapsedDisplay::new(&at(0), true, "");
        assert_eq!(display.text(start), "");
        assert_eq!(display.text(start + 5), "5s");
        assert_eq!(display.text(start + 65), "1m 5s");
        assert_eq!(display.text(start + 3600), "1h 0m");
    }

    #[test]
    fn a_finished_span_ignores_the_clock_and_keeps_its_value() {
        let display = ElapsedDisplay::new(&at(0), false, "42s");
        assert_eq!(display.text(5), "42s");
        assert_eq!(display.text(3600), "42s");
    }

    #[test]
    fn a_late_event_cannot_restart_or_rewind_a_finished_span() {
        let start = parse_iso_seconds(&at(10)).unwrap();
        let mut display = ElapsedDisplay::new(&at(10), true, "");
        assert_eq!(display.text(start + 10), "10s");
        // Finished by an event stored before the last tick: the stored span
        // wins, and it is still ten seconds.
        display = ElapsedDisplay::new(&at(10), false, "10s");
        assert_eq!(display.text(start + 30), "10s");
    }
}
