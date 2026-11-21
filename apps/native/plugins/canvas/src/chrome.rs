//! The Canvas view's frame: the title row with History, the toolbar (Design
//! and Wireframe, ＋ Frame, Comment, undo and redo, Agent and Play), the
//! canvas beside the inspector, and the status line.

use super::model::{InspectorTab, Representation, NO_PROJECT};
use super::{CanvasScreen, Overlay};
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, EmptyNote, Segmented};
use gpui::{
    div, prelude::*, px, ClickEvent, Context, Focusable, FontWeight, IntoElement, Render, Window,
};

const BAR_H: f32 = 49.;
const FOOTER_H: f32 = 30.;

impl Render for CanvasScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let root = div()
            .size_full()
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
        let header = div()
            .h(px(46.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(15.))
            .bg(color(base.panel))
            .border_b_1()
            .border_color(color(base.line))
            .child(div().text_color(color(base.dim)).child("Canvas"))
            .child(div().text_color(color(base.faint)).child("/"))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.project_name.clone()),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_size(text::control())
                    .text_color(color(base.dim))
                    .child("Design canvas"),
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
            );
        let reprs = [Representation::Design, Representation::Wireframe];
        let toolbar = div()
            .h(px(BAR_H))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(15.))
            .bg(color(0x101114))
            .border_b_1()
            .border_color(color(base.line))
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
                        this.tab = InspectorTab::Inspect;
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
            .child(div().flex_1())
            .child(Button::new("canvas-agent", "Agent").on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.set_tab(InspectorTab::Agent, window, cx),
            )))
            .child(
                Button::new("canvas-play", "▶ Play")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.play(None, cx))),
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
        let main = div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(self.render_board(window, cx))
            .child(self.render_inspector(window, cx));
        let footer = div()
            .h(px(FOOTER_H))
            .flex_none()
            .flex()
            .items_center()
            .px(px(15.))
            .gap(px(10.))
            .bg(color(base.panel))
            .border_t_1()
            .border_color(color(base.line))
            .text_size(text::small())
            .text_color(color(base.dim))
            .child(self.status.clone())
            .child(div().flex_1())
            .child(self.footer_hint());
        let overlay = self.render_overlay(window, cx);
        root.child(header)
            .child(toolbar)
            .children(error)
            .child(main)
            .child(footer)
            .children(overlay)
            .into_any_element()
    }
}
