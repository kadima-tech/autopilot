//! The inspector beside the canvas: Inspect edits the selected frame (its
//! heading or action, or a design frame's elements, position, link and
//! note) and combines picked frames,
//! Patterns switches a frame between the project's styling and a local
//! override, and Agent holds the design agent's chat and its pending change.

use super::model::{InspectorTab, Layer, COMBINE_HINT, DISCOVER, DISCOVER_HINT, SELECT_HINT};
use super::{CanvasScreen, Overlay};
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, EmptyNote, Segmented, Select, Tabs};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Div, Entity, FontWeight, Window};

/// The inspector's width, as the design has it.
pub const WIDTH: f32 = 258.;

pub(super) fn section() -> Div {
    let base = theme().base;
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(13.))
        .border_b_1()
        .border_color(color(base.line))
}

pub(super) fn heading(title: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(text::body())
        .font_weight(FontWeight::SEMIBOLD)
        .child(title.into())
}

pub(super) fn muted(body: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(text::control())
        .line_height(px(18.))
        .text_color(color(theme().base.dim))
        .child(body.into())
}

fn field(label: &'static str, input: &Entity<autopilot_ui::TextInput>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(muted(label))
        .child(input.clone())
}

impl CanvasScreen {
    pub(super) fn render_inspector(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let tabs = Tabs::new("canvas-inspector-tabs")
            .items(InspectorTab::ALL.map(InspectorTab::label))
            .selected(
                InspectorTab::ALL
                    .iter()
                    .position(|tab| *tab == self.tab)
                    .unwrap_or(0),
            )
            .on_select(cx.listener(|this, ix: &usize, window, cx| {
                if let Some(tab) = InspectorTab::ALL.get(*ix) {
                    this.set_tab(*tab, window, cx);
                }
            }));
        let body: AnyElement = match self.tab {
            InspectorTab::Inspect => self.render_inspect(window, cx),
            InspectorTab::Patterns => self.render_patterns(cx),
            InspectorTab::Agent => self.render_agent(window, cx),
        };
        div()
            .w(px(WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(
                div()
                    .px(px(10.))
                    .pt(px(6.))
                    .border_b_1()
                    .border_color(color(base.line))
                    .child(tabs),
            )
            .child(body)
            .into_any_element()
    }

    fn render_inspect(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let scroll = div()
            .id("canvas-inspect")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let combine = self.render_combine(cx);
        let elements = self.render_elements(window, cx);
        let (Some(canvas), Some(frame)) = (self.canvas(), self.selected_frame()) else {
            return scroll
                .child(
                    section()
                        .child(EmptyNote::new(SELECT_HINT).compact())
                        .child(muted(COMBINE_HINT)),
                )
                .children(combine)
                .into_any_element();
        };
        let stamp = canvas
            .room(&frame.room)
            .map(|room| room.stamp.clone())
            .unwrap_or_default();
        let destinations: Vec<(String, String)> = canvas
            .destinations(frame)
            .into_iter()
            .map(|other| (other.id.clone(), format!("{} · {stamp}", other.name)))
            .collect();
        let linked = frame
            .next()
            .and_then(|next| destinations.iter().position(|(id, _)| id == next));
        let layers = [Layer::Heading, Layer::Action];
        let ids: Vec<Option<String>> = std::iter::once(None)
            .chain(destinations.iter().map(|(id, _)| Some(id.clone())))
            .collect();
        let labels = std::iter::once("Unlinked".to_owned())
            .chain(destinations.into_iter().map(|(_, label)| label));
        let designed = !elements.is_empty();
        scroll
            .when(designed, |el| {
                el.child(
                    section().child(
                        div()
                            .flex()
                            .gap(px(5.))
                            .child(heading(frame.name.clone()))
                            .child(muted(format!("· {stamp} · Design"))),
                    ),
                )
            })
            .children(elements)
            .when(!designed, |el| {
                el.child(
                    section()
                        .child(
                            div()
                                .flex()
                                .gap(px(5.))
                                .child(heading(frame.name.clone()))
                                .child(muted(format!("· {stamp}"))),
                        )
                        .child(
                            Segmented::new("canvas-layer")
                                .items(layers.map(Layer::label))
                                .selected(
                                    layers
                                        .iter()
                                        .position(|layer| *layer == self.layer)
                                        .unwrap_or(0),
                                )
                                .on_select(cx.listener(move |this, ix: &usize, window, cx| {
                                    this.set_layer(layers[*ix], window, cx)
                                })),
                        )
                        .child(field("Label", &self.fields.label)),
                )
            })
            .child(
                section()
                    .child(heading("Layout and link"))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(div().w(px(80.)).child(field("X", &self.fields.x)))
                            .child(div().w(px(80.)).child(field("Y", &self.fields.y))),
                    )
                    .child(muted("Action destination"))
                    .child(
                        Select::new("canvas-destination")
                            .options(labels)
                            .selected(Some(linked.map_or(0, |ix| ix + 1)))
                            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                if let Some(to) = ids.get(*ix) {
                                    this.link_selected(to.clone(), cx);
                                }
                            })),
                    ),
            )
            .child(
                section()
                    .child(heading("Annotation"))
                    .child(field("Note on this frame", &self.fields.note)),
            )
            .child(
                section().child(
                    Button::new("canvas-remove-frame", "Remove frame")
                        .danger()
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.remove_selected(cx)),
                        ),
                ),
            )
            .children(combine)
            .into_any_element()
    }

    /// Frames picked with Shift from any rooms, and the new direction they make.
    fn render_combine(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if self.picked.is_empty() {
            return None;
        }
        let names: Vec<String> = self
            .picked
            .iter()
            .filter_map(|id| self.canvas()?.frame(id).map(|frame| frame.name.clone()))
            .collect();
        Some(
            section()
                .child(heading("Combine"))
                .child(muted(names.join(" · ")))
                .child(field("New direction", &self.fields.combine))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(Button::new("canvas-combine", "Combine").primary().on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.combine_picked(cx)),
                        ))
                        .child(
                            Button::new("canvas-combine-clear", "Clear").on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    this.picked.clear();
                                    cx.notify()
                                },
                            )),
                        ),
                ),
        )
    }

    fn render_patterns(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let scroll = div()
            .id("canvas-patterns")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let Some(frame) = self.selected_frame() else {
            return scroll
                .child(section().child(EmptyNote::new(SELECT_HINT).compact()))
                .into_any_element();
        };
        let local = frame.is_local();
        scroll
            .child(
                section()
                    .child(heading("Project patterns"))
                    .child(muted(format!("Primary action · {}", self.project_name)))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                Button::new("canvas-style-project", "Use project default")
                                    .disabled(!local)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.set_style(false, cx)
                                    })),
                            )
                            .child(
                                Button::new("canvas-style-local", "Local override")
                                    .disabled(local)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.set_style(true, cx)
                                    })),
                            ),
                    )
                    .child(muted(if local {
                        "Local override applied to this frame."
                    } else {
                        "Using the project pattern."
                    })),
            )
            .child(
                section()
                    .child(heading("Annotation"))
                    .child(field("Note on this frame", &self.fields.note)),
            )
            .into_any_element()
    }

    fn render_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let page = self.page.clone();
        let pending = page.as_ref().and_then(|page| page.canvas.pending.clone());
        let stale = pending
            .as_ref()
            .zip(page.as_ref())
            .is_some_and(|(pending, page)| pending.base_revision != page.canvas.revision);
        let review = section()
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
                                "canvas-pending-apply",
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
                            Button::new("canvas-pending-dismiss", "Dismiss").on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| this.decide("dismiss", cx),
                            )),
                        )
                    })
                    .child(
                        Button::new("canvas-compare", "Compare").on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.overlay =
                                    Some(if this.canvas().is_some_and(|c| c.pending.is_some()) {
                                        Overlay::Compare
                                    } else {
                                        let last = this
                                            .page
                                            .as_ref()
                                            .and_then(|p| p.history.last())
                                            .map_or(0, |v| v.revision);
                                        for revision in [last.saturating_sub(1), last] {
                                            this.load_version(revision, cx);
                                        }
                                        Overlay::History {
                                            before: last.saturating_sub(1),
                                            after: last,
                                        }
                                    });
                                cx.notify();
                            },
                        )),
                    ),
            );
        let has_app = page
            .as_ref()
            .is_some_and(|page| page.canvas.app_room().is_some());
        let discovery = page
            .as_ref()
            .and_then(|page| page.links.discovery_workstream_id.clone());
        let map = section()
            .child(heading("The app"))
            .child(muted(if has_app {
                "The app room holds the product as it is; accepted directions are added to it."
            } else {
                DISCOVER_HINT
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .when(!has_app, |el| {
                        el.child(
                            Button::new("canvas-agent-discover", DISCOVER)
                                .pending(self.busy)
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.discover(cx)),
                                ),
                        )
                    })
                    .when_some(discovery, |el, id| {
                        el.child(
                            Button::new("canvas-open-discovery", "Open the mapping run").on_click(
                                cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.open_workstream(id.clone(), cx)
                                }),
                            ),
                        )
                    }),
            );
        let chat: AnyElement = match &self.agent {
            Some(agent) => div()
                .flex_1()
                .min_h(px(280.))
                .flex()
                .flex_col()
                .child(agent.chat.clone())
                .into_any_element(),
            None => section()
                .child(heading("Design chat"))
                .child(muted("Ask for directions on a feature; the agent proposes them as rooms on this canvas."))
                .child(
                    Button::new("canvas-start-agent", "Start the design agent")
                        .primary()
                        .pending(self.starting_agent)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.ensure_agent(window, cx))),
                )
                .into_any_element(),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(review)
            .child(map)
            .child(chat)
            .into_any_element()
    }
}
