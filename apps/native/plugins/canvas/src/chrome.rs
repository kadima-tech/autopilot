//! The Canvas view's frame: one bar with the tabs (Agent and Canvas), on the
//! Canvas tab its controls (Design and Wireframe, ＋ Frame, Comment, undo and
//! redo, Play), and the project and History; under it the open tab. The
//! Canvas tab is the canvas over the agent's composer, beside the inspector.
//! An open design ticket replaces all of it with its isolated canvas
//! (`ticket`), which keeps the same tabs for its sub-agent.

use super::model::{CanvasTab, InspectorTab, Representation, NO_PROJECT};
use super::{CanvasScreen, Overlay};
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, EmptyNote, Segmented, Select, Tabs};
use gpui::{
    div, prelude::*, px, ClickEvent, Context, Focusable, FontWeight, IntoElement, Render, Window,
};

const BAR_H: f32 = 46.;

impl CanvasScreen {
    /// The dropdown choosing which of the project's applications the canvas
    /// shows; absent while the project has none.
    fn render_application_select(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.applications.is_empty() || self.ticket.is_some() {
            return None;
        }
        let ids: Vec<String> = self.applications.iter().map(|app| app.id.clone()).collect();
        let selected = self
            .application
            .as_ref()
            .and_then(|id| ids.iter().position(|other| other == id));
        Some(
            Select::new("canvas-application")
                .compact()
                .tooltip_text("Application")
                .options(self.applications.iter().map(|app| app.name.clone()))
                .selected(selected)
                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                    if let Some(id) = ids.get(*ix) {
                        this.select_application(id.clone(), cx);
                    }
                })),
        )
    }
}

impl Render for CanvasScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        // The host stacks its top bar, this view and its status bar in a
        // column: the view takes what is left between them and may shrink
        // below its content, so the composer and the status bar stay inside
        // the window however small it gets.
        let root = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(color(base.bg))
            .text_color(color(base.text));
        if self.project.is_none() {
            return root
                .items_center()
                .justify_center()
                .child(EmptyNote::new(NO_PROJECT))
                .into_any_element();
        }
        let history_len = self.page.as_ref().map_or(0, |page| page.history.len());
        let tabs = self.render_tabs(cx);
        let canvas_tab = self.tab == CanvasTab::Canvas;
        let header = div()
            .h(px(BAR_H))
            .flex_none()
            .flex()
            .items_end()
            .gap(px(10.))
            .px(px(15.))
            .bg(color(base.panel))
            .border_b_1()
            .border_color(color(base.line))
            .child(tabs)
            .when(canvas_tab, |el| el.child(self.render_controls(cx)))
            .child(div().flex_1())
            .child(
                div()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .children(self.render_tickets_chip())
                    .children(self.render_application_select(cx))
                    .child(
                        div()
                            .text_size(text::control())
                            .text_color(color(base.dim))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.project_name.clone()),
                    )
                    .child(
                        Button::new("canvas-history", "History")
                            .disabled(history_len == 0)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                let history = this
                                    .page
                                    .as_ref()
                                    .map(|page| page.history.clone())
                                    .unwrap_or_default();
                                let after = history.last().map_or(0, |version| version.revision);
                                let before = history
                                    .iter()
                                    .rev()
                                    .nth(1)
                                    .map_or(after, |version| version.revision);
                                this.load_version(before, cx);
                                this.load_version(after, cx);
                                this.overlay = Some(Overlay::History { before, after });
                                cx.notify();
                            })),
                    ),
            );
        let error = self.error.clone().map(|error| {
            div()
                .px(px(15.))
                .py(px(6.))
                .child(Banner::error(error).action(
                    Button::new("canvas-error-dismiss", "Dismiss").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.error = None;
                            cx.notify();
                        },
                    )),
                ))
        });
        // A design ticket's isolated canvas stands in for the application canvas.
        if self.ticket.is_some() {
            return root
                .child(self.render_isolated(error, window, cx))
                .into_any_element();
        }
        let main = if canvas_tab {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .child(self.render_board(window, cx)),
                        )
                        .child(self.render_dock(cx)),
                )
                .child(self.render_inspector(window, cx))
                .into_any_element()
        } else {
            self.render_agent_tab(cx)
        };
        let overlay = self.render_overlay(window, cx);
        root.child(header)
            .children(error)
            .child(main)
            .children(overlay)
            .into_any_element()
    }
}

impl CanvasScreen {
    /// The Agent and Canvas tabs: the application canvas's, and an open
    /// design ticket's, where Agent is its sub-agent's conversation.
    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> Tabs {
        Tabs::new("canvas-tabs")
            .items(CanvasTab::ALL.map(CanvasTab::label))
            .selected(
                CanvasTab::ALL
                    .iter()
                    .position(|tab| *tab == self.tab)
                    .unwrap_or(0),
            )
            .on_select(cx.listener(|this, ix: &usize, window, cx| {
                if let Some(tab) = CanvasTab::ALL.get(*ix) {
                    this.set_tab(*tab, window, cx);
                }
            }))
    }

    /// The Canvas tab's controls, in the bar beside the tabs.
    fn render_controls(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let reprs = [Representation::Design, Representation::Wireframe];
        div()
            .h_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(div().text_color(color(base.faint)).child("|"))
            .child(
                Segmented::new("canvas-repr")
                    .items(["Design", "Wireframe"])
                    .selected(
                        reprs
                            .iter()
                            .position(|repr| *repr == self.repr)
                            .unwrap_or(0),
                    )
                    .on_select(
                        cx.listener(move |this, ix: &usize, _, cx| this.set_repr(reprs[*ix], cx)),
                    ),
            )
            .child(div().text_color(color(base.faint)).child("|"))
            .child(
                Button::new("canvas-add-frame", "＋ Frame")
                    .pending(self.busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.add_frame(cx))),
            )
            .child(
                Button::new("canvas-comment", "Comment").on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.inspector = InspectorTab::Inspect;
                        this.fields.note.read(cx).focus_handle(cx).focus(window);
                        cx.notify();
                    },
                )),
            )
            .child(
                Button::new("canvas-undo", "↶")
                    .tooltip_text("Undo (⌘Z)")
                    .disabled(self.undo.is_empty() || self.busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.undo(cx))),
            )
            .child(
                Button::new("canvas-redo", "↷")
                    .tooltip_text("Redo (⌘⇧Z)")
                    .disabled(self.redo.is_empty() || self.busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.redo(cx))),
            )
            .child(
                Button::new("canvas-play", "▶ Play")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.play(None, cx))),
            )
    }
}
