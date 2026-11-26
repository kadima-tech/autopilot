//! Tickets selected on the board as references for the composer beneath it:
//! the list above the composer, and the context the next message carries.

use super::icon_button;
use crate::PlanningScreen;
use autopilot_shared::design::ProjectTask;
use autopilot_shared::planning::board::{ticket_reference_context, ticket_reference_label};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Button;
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString};

impl PlanningScreen {
    pub(in crate::board) fn set_selecting(&mut self, on: bool, cx: &mut Context<Self>) {
        self.board.selecting = on;
        cx.notify();
    }

    pub(in crate::board) fn toggle_reference(&mut self, id: String, cx: &mut Context<Self>) {
        match self.board.selected.iter().position(|s| *s == id) {
            Some(at) => {
                self.board.selected.remove(at);
            }
            None => self.board.selected.push(id),
        }
        self.sync_references(cx);
    }

    pub(crate) fn clear_references(&mut self, cx: &mut Context<Self>) {
        self.board.selected.clear();
        self.sync_references(cx);
    }

    /// The selected tickets that are still on the board, in pick order.
    fn referenced(&self) -> Vec<&ProjectTask> {
        self.board
            .selected
            .iter()
            .filter_map(|id| self.task(id))
            .collect()
    }

    /// Drop selections that left the board and give the composer the context
    /// for the rest. Only the Board tab shows the list, so only it sends it.
    pub(crate) fn sync_references(&mut self, cx: &mut Context<Self>) {
        if let Some(tasks) = &self.tasks.value {
            self.board
                .selected
                .retain(|id| tasks.iter().any(|t| t.id == *id));
        }
        let context = if self.tab == crate::PlanningTab::Board {
            ticket_reference_context(&self.referenced())
        } else {
            None
        };
        if let Some((_, chat)) = &self.chat {
            chat.update(cx, |chat, _| chat.set_context(context));
        }
        cx.notify();
    }

    /// The strip under the board header while tickets are selected: how many,
    /// and a way to drop the selection. Nothing when none are selected.
    pub(super) fn render_selection_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.referenced().len();
        if count == 0 {
            return div().into_any_element();
        }
        let base = theme().base;
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .mx(px(20.))
            .mb(px(8.))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.line_soft))
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.text))
                    .child(if count == 1 {
                        "1 ticket selected".to_owned()
                    } else {
                        format!("{count} tickets selected")
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child("References stay with your draft"),
            )
            .child(Button::new("board-clear-selection", "Clear selection").on_click(
                cx.listener(|this, _: &ClickEvent, _, cx| this.clear_references(cx)),
            ))
            .into_any_element()
    }

    /// The reference list above the composer; nothing until tickets are
    /// being selected or are selected.
    pub(super) fn render_references(
        &self,
        _tasks: &[ProjectTask],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let referenced = self.referenced();
        if !self.board.selecting && referenced.is_empty() {
            return div().into_any_element();
        }
        let base = theme().base;
        let rows = referenced.iter().map(|task| {
            let id = task.id.clone();
            div()
                .flex()
                .items_start()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(text::small())
                        .text_color(color(base.text))
                        .child(ticket_reference_label(task)),
                )
                .child(icon_button(
                    SharedString::from(format!("board-unreference-{id}")),
                    "×",
                    "Remove this reference".into(),
                    true,
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_reference(id.clone(), cx)
                    }),
                ))
        });
        div()
            .flex_none()
            .max_h(px(160.))
            .overflow_hidden()
            .mx(px(20.))
            .mb(px(8.))
            .px(px(10.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.line_soft))
            .bg(color(base.panel_2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(text::small())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.dim))
                            .child("Ticket references"),
                    )
                    .child(div().flex_1().text_size(text::small()).text_color(color(base.faint)).child(
                        match referenced.len() {
                            0 => "References stay with your draft".to_owned(),
                            1 => "1 ticket selected".to_owned(),
                            n => format!("{n} tickets selected"),
                        },
                    ))
                    .when(!referenced.is_empty(), |el| {
                        el.child(Button::new("board-clear-references", "Clear all").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.clear_references(cx)),
                        ))
                    }),
            )
            .when(referenced.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child("Select tickets on the board to attach them here."),
                )
            })
            .children(rows)
            .into_any_element()
    }
}
