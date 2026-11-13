//! A small round state marker: connection, runtime and harness health.

use crate::theme::{color, theme};
use autopilot_shared::present::Tone;
use gpui::{div, prelude::*, px, App, Pixels, Window};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DotTone {
    /// Live, online, healthy.
    Live,
    /// Connecting, unknown, offline by choice.
    #[default]
    Idle,
    /// Reconnecting, degraded, stale.
    Warning,
    /// Failed, missing, rejected.
    Error,
    /// Selected or in progress.
    Accent,
}

impl From<Tone> for DotTone {
    fn from(tone: Tone) -> Self {
        match tone {
            Tone::Green => DotTone::Live,
            Tone::Red => DotTone::Error,
            Tone::Amber => DotTone::Warning,
            Tone::Accent => DotTone::Accent,
            Tone::Normal | Tone::Faint => DotTone::Idle,
        }
    }
}

#[derive(IntoElement)]
pub struct StatusDot {
    tone: DotTone,
    size: Pixels,
}

impl StatusDot {
    /// A 6px dot, the status bar's size.
    pub fn new(tone: DotTone) -> Self {
        Self { tone, size: px(6.) }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for StatusDot {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let fill = match self.tone {
            DotTone::Live => base.green,
            DotTone::Idle => base.faint,
            DotTone::Warning => base.amber,
            DotTone::Error => base.red,
            DotTone::Accent => base.accent,
        };
        div()
            .flex_none()
            .size(self.size)
            .rounded(self.size / 2.)
            .bg(color(fill))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tones_map_to_dots() {
        assert_eq!(DotTone::from(Tone::Green), DotTone::Live);
        assert_eq!(DotTone::from(Tone::Red), DotTone::Error);
        assert_eq!(DotTone::from(Tone::Amber), DotTone::Warning);
        assert_eq!(DotTone::from(Tone::Accent), DotTone::Accent);
        assert_eq!(DotTone::from(Tone::Faint), DotTone::Idle);
        assert_eq!(DotTone::from(Tone::Normal), DotTone::Idle);
    }
}
