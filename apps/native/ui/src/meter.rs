//! A small horizontal meter: a track and a filled portion, for a usage window.
//!
//! The status bar uses it for the 5-hour and weekly windows; the allowance
//! popover uses the same meter beside the percentage. A caller supplies the
//! fraction and tone, so severity stays in the data rules, not the drawing.

use crate::theme::{color, theme};
use autopilot_shared::present::Tone;
use gpui::{div, prelude::*, px, App, Pixels, Window};

#[derive(IntoElement)]
pub struct Meter {
    fraction: f64,
    width: Pixels,
    height: Pixels,
    tone: Tone,
}

impl Meter {
    /// A 36×4px meter in the accent tone; callers override both.
    pub fn new(fraction: f64) -> Self {
        Self {
            fraction,
            width: px(36.),
            height: px(4.),
            tone: Tone::Accent,
        }
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }
}

impl RenderOnce for Meter {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let fraction = self.fraction.clamp(0., 1.);
        let fill = px(f32::from(self.width) * fraction as f32);
        div()
            .flex_none()
            .w(self.width)
            .h(self.height)
            .rounded(self.height / 2.)
            .overflow_hidden()
            .bg(color(base.panel_3))
            .child(
                div()
                    .h_full()
                    .w(fill)
                    .rounded(self.height / 2.)
                    .bg(color(theme().tone(self.tone))),
            )
    }
}
