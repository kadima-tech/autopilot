//! The design agent's surfaces: the Agent tab holds its whole conversation
//! beside its pending change and the first mapping pass, and the Canvas tab
//! docks the same conversation's composer under the canvas, so the composer
//! stays at the bottom whichever tab is open. An open design ticket docks its
//! sub-agent's composer in the same strip (`dock`).

use super::inspector::{heading, muted, section};
use super::model::{DISCOVER, DISCOVER_HINT};
use super::{CanvasScreen, Overlay};
use autopilot_ui::theme::{color, theme};
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_ui::{Banner, Button, Resizable};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Div};

impl CanvasScreen {
    /// The Agent tab: the conversation, with the pending change and the
    /// app's mapping in a column beside it.
    pub(super) fn render_agent_tab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let chat: AnyElement = match &self.agent {
            Some(agent) => div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .child(agent.chat.clone())
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(420.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(heading("Design chat"))
                        .child(muted(
                            "Ask for directions on a feature; the agent proposes them as rooms on the canvas.",
                        ))
                        .child(
                            div().child(self.start_button("canvas-start-agent", cx)),
                        ),
                )
                .into_any_element(),
        };
        let has_app = self
            .canvas()
            .is_some_and(|canvas| canvas.app_room().is_some());
        let map = section()
            .child(heading("The app"))
            .child(muted(if has_app {
                "The app room holds the product as it is; accepted directions are added to it."
            } else {
                DISCOVER_HINT
            }))
            .when(!has_app, |el| {
                el.child(
                    div().child(
                        Button::new("canvas-agent-discover", DISCOVER)
                            .pending(self.starting_agent)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.discover(window, cx)
                            })),
                    ),
                )
            });
        let side = div()
            .id("canvas-agent-side")
            .size_full()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(self.render_review("canvas-pending", true, cx))
            .child(map);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(chat)
            .child(Resizable::new(panels::CANVAS_AGENT, Edge::Left, side))
            .into_any_element()
    }

    /// Starts the design agent's conversation; it shows as pending while it starts.
    fn start_button(&self, id: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new(id, "Start the design agent")
            .primary()
            .pending(self.starting_agent)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.ensure_agent(cx)))
    }

    /// The agent's pending change, to apply, refresh or dismiss, and the
    /// comparison; `compare` adds the Compare button when nothing is pending.
    fn render_review(&mut self, key: &'static str, compare: bool, cx: &mut Context<Self>) -> Div {
        if self.draft().is_some() {
            return self.render_draft(key, cx);
        }
        let pending = self.canvas().and_then(|canvas| canvas.pending.clone());
        let stale = pending
            .as_ref()
            .zip(self.canvas())
            .is_some_and(|(pending, canvas)| pending.base_revision != canvas.revision);
        let id = |suffix: &str| gpui::SharedString::from(format!("{key}-{suffix}"));
        section()
            .child(heading("Agent change"))
            .child(match &pending {
                Some(_) if stale => Banner::error(super::model::STALE).into_any_element(),
                Some(pending) => muted(format!("Agent · {}", pending.summary)).into_any_element(),
                None => muted("No pending change.").into_any_element(),
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .when(pending.is_some(), |el| {
                        el.child(
                            Button::new(
                                id("apply"),
                                if stale {
                                    "Refresh review"
                                } else {
                                    "Apply change"
                                },
                            )
                            .primary()
                            .pending(self.busy)
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.decide(if stale { "refresh" } else { "accept" }, cx)
                                },
                            )),
                        )
                        .child(
                            Button::new(id("dismiss"), "Dismiss").on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| this.decide("dismiss", cx),
                            )),
                        )
                    })
                    .when(compare || pending.is_some(), |el| {
                        el.child(
                            Button::new(id("compare"), "Compare").on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.compare(cx)),
                            ),
                        )
                    }),
            )
    }

    /// Compare the pending change, or else the last two versions.
    fn compare(&mut self, cx: &mut Context<Self>) {
        self.overlay = Some(if self.canvas().is_some_and(|c| c.pending.is_some()) {
            Overlay::Compare
        } else {
            let last = self
                .page
                .as_ref()
                .and_then(|p| p.history.last())
                .map_or(0, |v| v.revision);
            for revision in [last.saturating_sub(1), last] {
                self.load_version(revision, cx);
            }
            Overlay::History {
                before: last.saturating_sub(1),
                after: last,
            }
        });
        cx.notify();
    }

    /// Under the canvas: the agent's pending change while there is one, and
    /// the composer, which the Agent tab shows at the bottom of its
    /// conversation in the same place.
    pub(super) fn render_dock(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let composer: AnyElement = match &self.agent {
            Some(agent) => agent.chat.clone().into_any_element(),
            None => div()
                .p(px(13.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(self.start_button("canvas-dock-start", cx))
                .child(muted("Ask the design agent for changes; it edits this canvas."))
                .into_any_element(),
        };
        let pending = self.canvas().is_some_and(|canvas| canvas.pending.is_some());
        dock()
            .when(pending, |el| el.child(self.render_review("canvas-dock-pending", false, cx)))
            .child(composer)
            .into_any_element()
    }
}

/// The strip under a canvas that holds a design agent's composer: the
/// application canvas's agent, or an open design ticket's sub-agent.
pub(super) fn dock() -> Div {
    let base = theme().base;
    div()
        .flex_none()
        .flex()
        .flex_col()
        .bg(color(base.panel))
        .border_t_1()
        .border_color(color(base.line))
}

impl CanvasScreen {
}
