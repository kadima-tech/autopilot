//! The status bar: connection health on the left, one combined harness and
//! allowance control beside it, and the online runtimes on the right. The
//! combined control shows the active instance's plan and its daily/weekly
//! windows in one line; pressing it opens the allowance of every harness
//! instance in an anchored popover.
//!
//! Occasional actions do not live here: Report bug is in the command palette
//! and the Help menu, the event cursor is not shown at all, and the control
//! plane's origin is in the connection tooltip.

use autopilot_shared::usage::HarnessHealth;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{tooltip, DotTone, StatusDot};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};
use std::rc::Rc;

/// A status-bar control's press handler.
pub type OnPress = Rc<dyn Fn(&mut Window, &mut App)>;

/// The combined harness + allowance control: the active instance's name,
/// model, health and its own plan and windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessSegment {
    pub label: String,
    pub model: Option<String>,
    pub health: HarnessHealth,
    pub detail: String,
    /// The active instance's plan and daily/weekly meters, or a plain
    /// statement that it reported none.
    pub allowance: String,
    pub allowance_tone: DotTone,
    pub stale: bool,
}

impl HarnessSegment {
    fn tone(&self) -> DotTone {
        self.health.tone().into()
    }

    fn text(&self) -> String {
        let mut text_ = self.label.clone();
        if let Some(model) = &self.model {
            text_.push_str(&format!(" · {model}"));
        }
        text_
    }

    /// Healthy is the default, so only a problem needs a word beside the dot.
    fn health_word(&self) -> Option<&'static str> {
        (self.health != HarnessHealth::Healthy).then(|| self.health.label())
    }

    fn allowance_color(&self) -> u32 {
        let base = theme().base;
        match self.allowance_tone {
            DotTone::Live => base.green,
            DotTone::Warning => base.amber,
            DotTone::Error => base.red,
            DotTone::Idle | DotTone::Accent => base.dim,
        }
    }

    fn tooltip(&self) -> String {
        let mut parts = vec![self.text(), self.allowance.clone()];
        if self.stale {
            parts.push("stale".to_owned());
        }
        if !self.detail.trim().is_empty() {
            parts.push(self.detail.clone());
        }
        parts.push("Press to see every account's allowance.".to_owned());
        parts.join(" · ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Live,
    Reconnecting(String),
    /// The control plane has not answered yet.
    Offline(String),
}

impl Connection {
    fn dot(&self) -> (DotTone, &'static str) {
        match self {
            Connection::Live => (DotTone::Live, "live"),
            Connection::Connecting => (DotTone::Idle, "connecting"),
            Connection::Reconnecting(_) => (DotTone::Warning, "reconnecting"),
            Connection::Offline(_) => (DotTone::Error, "offline"),
        }
    }

    /// The web store's connection word.
    pub fn label(&self) -> &'static str {
        self.dot().1
    }

    fn problem(&self) -> Option<&str> {
        match self {
            Connection::Reconnecting(error) | Connection::Offline(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(IntoElement)]
pub struct StatusBar {
    pub connection: Connection,
    pub runtimes: String,
    pub origin: SharedString,
    pub note: Option<SharedString>,
    pub harness: Option<HarnessSegment>,
    pub on_harness: Option<OnPress>,
    /// The anchored allowance panel, rendered above the combined control.
    pub usage_popover: Vec<AnyElement>,
}

impl RenderOnce for StatusBar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let StatusBar {
            connection,
            runtimes,
            origin,
            note,
            harness,
            on_harness,
            usage_popover,
        } = self;
        let (connection_tone, connection_label) = connection.dot();
        let problem = connection.problem().map(str::to_owned);
        let connection_hint = match &problem {
            Some(problem) => format!("Control plane: {origin} · {problem}"),
            None => format!("Control plane: {origin}"),
        };
        let connection_block = div()
            .id("status-connection")
            .flex_none()
            .min_w_0()
            .max_w(px(360.))
            .flex()
            .items_center()
            .gap(px(5.))
            .tooltip(tooltip(connection_hint))
            .child(StatusDot::new(connection_tone))
            .child(connection_label)
            .when_some(problem, |el, problem| {
                el.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(color(base.amber))
                        .child(problem),
                )
            });

        let harness = harness.map(|harness| {
            let press = on_harness;
            let tooltip_text = harness.tooltip();
            let (health_tone, health_word, health_color) = (
                harness.tone(),
                harness.health_word(),
                theme().tone(harness.health.tone()),
            );
            let (text_, allowance, allowance_color, stale) = (
                harness.text(),
                harness.allowance.clone(),
                harness.allowance_color(),
                harness.stale,
            );
            let trigger = div()
                .id("status-harness")
                .min_w_0()
                .max_w(px(620.))
                .flex()
                .items_center()
                .gap(px(5.))
                .overflow_hidden()
                .when_some(press, |el, press| {
                    el.cursor_pointer()
                        .rounded(px(4.))
                        .hover(move |el| el.bg(color(base.panel_3)))
                        .tooltip(tooltip(tooltip_text))
                        .on_click(move |_, window, cx| press(window, cx))
                })
                .child(div().flex_none().child(StatusDot::new(health_tone)))
                .child(
                    div()
                        .flex_none()
                        .text_color(color(base.faint))
                        .child("harness"),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(240.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(color(base.text))
                        .child(text_),
                )
                .when_some(health_word, |el, word| {
                    el.child(
                        div()
                            .flex_none()
                            .text_color(color(health_color))
                            .child(word),
                    )
                })
                .child(div().flex_none().text_color(color(base.faint)).child("·"))
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(320.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(color(allowance_color))
                        .child(allowance),
                )
                .when(stale, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_color(color(base.amber))
                            .child("stale"),
                    )
                });
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .max_w(px(620.))
                .child(trigger)
                .children(usage_popover)
        });

        div()
            .h(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .border_t_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .text_size(text::small())
            .text_color(color(base.faint))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(connection_block)
                    .when_some(harness, |el, harness| el.child(harness))
                    .when_some(note, |el, note| {
                        el.child(
                            div()
                                .min_w_0()
                                .max_w(px(320.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(color(base.dim))
                                .child(note),
                        )
                    }),
            )
            .child(div().flex_none().child(runtimes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segment() -> HarnessSegment {
        HarnessSegment {
            label: "Claude Code".to_owned(),
            model: Some("opus".to_owned()),
            health: HarnessHealth::Healthy,
            detail: "v2.1 · 2 accounts".to_owned(),
            allowance: "Claude Max · 5h 42% · wk 12%".to_owned(),
            allowance_tone: DotTone::Live,
            stale: false,
        }
    }

    #[test]
    fn one_control_names_the_model_and_its_allowance() {
        let segment = segment();
        assert_eq!(segment.text(), "Claude Code · opus");
        assert_eq!(segment.allowance, "Claude Max · 5h 42% · wk 12%");
        assert_eq!(segment.tone(), DotTone::Live);
        assert_eq!(segment.health_word(), None, "healthy needs no word");
        assert!(segment.tooltip().contains("every account"));
    }

    #[test]
    fn health_problems_stay_text_not_only_colour() {
        let mut segment = segment();
        segment.health = HarnessHealth::NeedsAttention;
        assert_eq!(segment.health_word(), Some("needs attention"));
        assert_eq!(segment.tone(), DotTone::Warning);

        segment.health = HarnessHealth::Unavailable;
        assert_eq!(segment.health_word(), Some("unavailable"));
        assert_eq!(segment.tone(), DotTone::Error);
    }

    #[test]
    fn a_stale_reading_is_marked_in_the_line_and_the_tooltip() {
        let mut segment = segment();
        segment.stale = true;
        segment.allowance_tone = DotTone::Warning;
        assert!(segment.tooltip().contains("stale"));
    }

    #[test]
    fn connection_states_have_words_and_tones() {
        assert_eq!(Connection::Live.label(), "live");
        assert_eq!(Connection::Connecting.label(), "connecting");
        assert_eq!(
            Connection::Reconnecting("stream lost".into()).label(),
            "reconnecting"
        );
        assert_eq!(Connection::Offline("no answer".into()).label(), "offline");
    }
}
