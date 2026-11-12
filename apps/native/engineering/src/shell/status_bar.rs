//! The status bar, in the web's order: connection, event cursor, then
//! runtimes online, visible workstreams, a key hint and "Report bug".

use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{mono, DotTone, Keycap, StatusDot};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};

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
}

impl RenderOnce for StatusBar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let (tone, label) = self.connection.dot();
        let count = self.workstreams;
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
