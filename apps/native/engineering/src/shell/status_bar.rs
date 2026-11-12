//! The status bar, in the web's order: connection, event cursor, the active
//! harness and its usage, then runtimes online, visible workstreams, a key
//! hint and "Report bug". Harness status and usage are live controls: each
//! opens the same inspector, and settings stay one action from there.

use autopilot_shared::usage::HarnessHealth;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{mono, DotTone, Keycap, StatusDot, tooltip};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};
use std::rc::Rc;

/// A status-bar control's press handler.
pub type OnPress = Rc<dyn Fn(&mut Window, &mut App)>;

/// The active harness as the bar shows it: name, model and health word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessSegment {
    pub label: String,
    pub model: Option<String>,
    pub health: HarnessHealth,
    pub detail: String,
}

impl HarnessSegment {
    fn tone(&self) -> DotTone {
        match self.health {
            HarnessHealth::Healthy => DotTone::Live,
            HarnessHealth::NeedsAttention => DotTone::Warning,
            HarnessHealth::Unavailable => DotTone::Error,
        }
    }

    fn text(&self) -> String {
        let mut text_ = self.label.clone();
        if let Some(model) = &self.model {
            text_.push_str(&format!(" · {model}"));
        }
        text_
    }
}

/// The compact usage summary, plus how fresh and how complete it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSegment {
    pub label: String,
    pub tone: DotTone,
    pub stale: bool,
    pub unavailable: bool,
}

impl UsageSegment {
    pub fn loading() -> Self {
        Self {
            label: "usage: loading…".to_owned(),
            tone: DotTone::Idle,
            stale: false,
            unavailable: false,
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            label: format!("usage unavailable — {}", reason.into()),
            tone: DotTone::Error,
            stale: false,
            unavailable: true,
        }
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
    pub cursor: i64,
    pub runtimes: String,
    pub workstreams: usize,
    pub origin: SharedString,
    pub note: Option<SharedString>,
    pub report: Option<AnyElement>,
    pub harness: Option<HarnessSegment>,
    pub usage: UsageSegment,
    pub on_harness: Option<OnPress>,
    pub on_usage: Option<OnPress>,
}

impl RenderOnce for StatusBar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let (tone, label) = self.connection.dot();
        let count = self.workstreams;
        let harness = self.harness.map(|harness| {
            let press = self.on_harness.clone();
            let detail = harness.detail.clone();
            let (tone, word, word_color) = match harness.health {
                HarnessHealth::Healthy => (harness.tone(), harness.health.label(), base.green),
                HarnessHealth::NeedsAttention => (harness.tone(), harness.health.label(), base.amber),
                HarnessHealth::Unavailable => (harness.tone(), harness.health.label(), base.red),
            };
            let text_ = harness.text();
            div()
                .id("status-harness")
                .flex_none()
                .min_w_0()
                .max_w(px(360.))
                .flex()
                .items_center()
                .gap(px(5.))
                .overflow_hidden()
                .when_some(press, |el, press| {
                    el.cursor_pointer()
                        .rounded(px(4.))
                        .hover(move |el| el.bg(color(base.panel_3)))
                        .tooltip(tooltip(detail.clone()))
                        .on_click(move |_, window, cx| press(window, cx))
                })
                .child(div().flex_none().child(StatusDot::new(tone)))
                .child(
                    div()
                        .flex_none()
                        .text_color(color(base.faint))
                        .child("harness"),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(color(base.text))
                        .child(text_),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(color(word_color))
                        .child(word),
                )
        });
        let usage = {
            let press = self.on_usage.clone();
            let segment = self.usage;
            let mut line = segment.label.clone();
            if segment.stale {
                line.push_str(" · stale");
            }
            let segment_color = match segment.tone {
                DotTone::Live => base.green,
                DotTone::Warning => base.amber,
                DotTone::Error => base.red,
                DotTone::Idle | DotTone::Accent => base.dim,
            };
            div()
                .id("status-usage")
                .flex_none()
                .min_w_0()
                .max_w(px(420.))
                .flex()
                .items_center()
                .gap(px(5.))
                .overflow_hidden()
                .when_some(press, |el, press| {
                    el.cursor_pointer()
                        .rounded(px(4.))
                        .hover(move |el| el.bg(color(base.panel_3)))
                        .tooltip(tooltip("Open harness and usage detail"))
                        .on_click(move |_, window, cx| press(window, cx))
                })
                .child(div().flex_none().child(StatusDot::new(segment.tone)))
                .child(
                    div()
                        .flex_none()
                        .text_color(color(base.faint))
                        .child("usage"),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(color(segment_color))
                        .child(line),
                )
                .when(segment.unavailable, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_color(color(base.accent))
                            .child("retry"),
                    )
                })
        };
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
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(StatusDot::new(tone))
                    .child(label),
            )
            .child(format!("cursor {}", self.cursor))
            .when_some(harness, |el, harness| el.child(harness))
            .child(usage)
            .when_some(
                self.connection.problem().map(str::to_owned),
                |el, problem| {
                    el.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(color(base.amber))
                            .child(problem),
                    )
                },
            )
            .when_some(self.note, |el, note| {
                el.child(div().text_color(color(base.dim)).child(note))
            })
            .child(div().flex_1())
            .child(self.runtimes)
            .child(format!(
                "{count} workstream{}",
                if count == 1 { "" } else { "s" }
            ))
            .child(Keycap::new("⌘O"))
            .child(mono(self.origin))
            .children(self.report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_harness_segment_names_the_model_and_health_separately() {
        let segment = HarnessSegment {
            label: "Claude Code".to_owned(),
            model: Some("opus".to_owned()),
            health: HarnessHealth::Healthy,
            detail: "v2.1".to_owned(),
        };
        assert_eq!(segment.text(), "Claude Code · opus");
        assert_eq!(segment.tone(), DotTone::Live);
    }

    #[test]
    fn health_states_have_distinct_tones() {
        let tone = |health| {
            HarnessSegment {
                label: String::new(),
                model: None,
                health,
                detail: String::new(),
            }
            .tone()
        };
        assert_eq!(tone(HarnessHealth::Healthy), DotTone::Live);
        assert_eq!(tone(HarnessHealth::NeedsAttention), DotTone::Warning);
        assert_eq!(tone(HarnessHealth::Unavailable), DotTone::Error);
    }

    #[test]
    fn an_unavailable_usage_segment_says_so_and_offers_retry() {
        let segment = UsageSegment::unavailable("control plane unreachable");
        assert!(segment.unavailable);
        assert_eq!(
            segment.label,
            "usage unavailable — control plane unreachable"
        );
        assert_eq!(segment.tone, DotTone::Error);
        assert_eq!(UsageSegment::loading().tone, DotTone::Idle);
    }
}
