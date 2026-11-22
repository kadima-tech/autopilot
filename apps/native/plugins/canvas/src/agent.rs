//! The design agent's surfaces: the Agent tab holds its whole conversation
//! beside its pending change and the first mapping pass, and the canvas
//! has a button in its bottom-left corner that opens just the composer
//! over the canvas for a quick adjustment. Both send to one conversation.

use super::inspector::{heading, muted, section, WIDTH};
use super::model::{DISCOVER, DISCOVER_HINT, QUICK_ASK, QUICK_ASK_HINT, QUICK_BODY, QUICK_TITLE};
use super::{CanvasScreen, Overlay};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Div, FontWeight, MouseButton};

/// The quick composer's width over the canvas.
const QUICK_W: f32 = 380.;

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
            .w(px(WIDTH))
            .flex_none()
            .h_full()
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
            .child(side)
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

    /// The bottom-left corner of the canvas: the button, and the composer
    /// above it while it is open.
    pub(super) fn render_quick(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let button = Button::new(
            "canvas-quick",
            if self.quick { "✕ Close" } else { QUICK_ASK },
        )
        .tooltip_text(QUICK_ASK_HINT)
        .when(!self.quick, |button| button.accent())
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.toggle_quick(window, cx)));
        let panel = self.quick.then(|| {
            let composer: AnyElement = match &self.agent {
                Some(agent) => agent.quick.clone().into_any_element(),
                None => div()
                    .p(px(13.))
                    .child(self.start_button("canvas-quick-start", cx))
                    .into_any_element(),
            };
            let pending = self.canvas().is_some_and(|canvas| canvas.pending.is_some());
            div()
                .w(px(QUICK_W))
                .flex()
                .flex_col()
                .rounded(px(10.))
                .border_1()
                .border_color(color(base.line))
                .bg(color(base.panel))
                .shadow_lg()
                .overflow_hidden()
                .child(
                    div()
                        .px(px(13.))
                        .pt(px(11.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(text::body())
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(QUICK_TITLE),
                        )
                        .child(muted(QUICK_BODY)),
                )
                .when(pending, |el| {
                    el.child(self.render_review("canvas-quick-pending", false, cx))
                })
                .child(composer)
        });
        div()
            .absolute()
            .left(px(12.))
            .bottom(px(13.))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(8.))
            // A click here never starts a pan on the canvas underneath.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(panel)
            .child(button)
            .into_any_element()
    }
}
