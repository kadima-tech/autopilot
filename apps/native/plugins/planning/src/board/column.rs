//! A board column: its head, count and drop target, and a virtualized card
//! list, so a board with hundreds of tickets only builds the cards in view.

use super::drag::CardDrag;
use super::{icon_button, COLUMN_WIDTH};
use crate::PlanningScreen;
use autopilot_shared::design::{BoardColumn, ProjectTask};
use autopilot_shared::planning::board::{column_drop, column_empty, BoardFilters};
use autopilot_shared::theme::board_column_dot;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{tooltip, Count};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, DragMoveEvent, FontWeight, SharedString,
};
use std::collections::HashMap;
use std::rc::Rc;

/// Keep a scroll container on the axis it actually scrolls.
///
/// GPUI otherwise moves a horizontal-only container sideways from a vertical
/// wheel delta (and a vertical-only one down from a sideways swipe). The board
/// nests the two, so without this a trackpad scroll down a column also slid the
/// whole board sideways. Matching the web, each container now only consumes its
/// own axis; a column's card list only ever scrolls vertically.
pub(super) fn scroll_on_own_axis<E: Styled>(mut element: E) -> E {
    element.style().restrict_scroll_to_axis = Some(true);
    element
}

/// The board's horizontal strip of columns.
pub(super) fn board_columns(columns: Vec<AnyElement>) -> impl Styled + IntoElement {
    scroll_on_own_axis(
        div()
            .id("planning-board-columns")
            .flex_1()
            .min_h_0()
            .w_full()
            .min_w_0()
            .overflow_x_scroll()
            .flex()
            .gap(px(8.))
            .px(px(20.))
            .pb(px(12.))
            .children(columns),
    )
}

impl PlanningScreen {
    pub(super) fn render_column(
        &self,
        column: &autopilot_shared::planning::board::ColumnView,
        positions: &HashMap<&str, usize>,
        filters: &BoardFilters,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let BoardColumn { status, label, .. } = column.column;
        let dragging = cx.has_active_drag() && self.board.dragging.is_some();
        let active = dragging && self.board.drop_status == Some(status);
        let count = column.tasks.len();
        let count_tip = if column.hidden_by_scope > 0 {
            format!(
                "{count} shown after {}; {} hidden by this view",
                filters.scope.label(),
                column.hidden_by_scope
            )
        } else {
            format!("{count} in {label}")
        };
        let indices: Rc<[usize]> = column
            .tasks
            .iter()
            .filter_map(|task| positions.get(task.id.as_str()).copied())
            .collect();
        let cards = self
            .board
            .lists
            .borrow_mut()
            .entry(status)
            .or_default()
            .render(
                column.tasks.iter().map(|task| task.id.as_str()),
                cx.processor(move |this, ix: usize, _, cx| {
                    this.render_column_card(&indices, ix, cx)
                }),
            )
            .flex_1()
            .min_h_0()
            .p(px(8.));
        div()
            .id(SharedString::from(format!("board-column-{status}")))
            .w(px(COLUMN_WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .rounded(px(9.))
            .border_1()
            .border_color(color(if active { base.accent } else { base.line_soft }))
            .bg(color(if active { base.panel_3 } else { base.panel }))
            .on_drag_move::<CardDrag>(cx.listener(
                move |this, event: &DragMoveEvent<CardDrag>, _, cx| {
                    let inside = event.bounds.contains(&event.event.position);
                    this.hover_column(status, inside, cx);
                },
            ))
            .on_drop(cx.listener(move |this, drag: &CardDrag, _, cx| {
                this.move_task(column_drop(&drag.id, status), cx);
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .px(px(10.))
                    .pt(px(9.))
                    .pb(px(8.))
                    .border_b_1()
                    .border_color(color(base.line_soft))
                    .child(
                        div()
                            .flex_none()
                            .size(px(7.))
                            .rounded(px(4.))
                            .bg(color(board_column_dot(status, &theme().base))),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(12.))
                            .child(label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("board-count-{status}")))
                            .tooltip(tooltip(count_tip))
                            .child(Count::new(count)),
                    )
                    .child(div().flex_1())
                    .child(icon_button(
                        SharedString::from(format!("board-new-task-{status}")),
                        "+",
                        format!("New task in {label}"),
                        true,
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.show_new_task(status, window, cx)
                        }),
                    ))
                    .when(column.hidden_by_scope > 0, |el| {
                        el.child(
                            div()
                                .px(px(5.))
                                .rounded(px(999.))
                                .border_1()
                                .border_dashed()
                                .border_color(color(base.line))
                                .text_size(text::badge())
                                .text_color(color(base.faint))
                                .child(format!("+{}", column.hidden_by_scope)),
                        )
                    }),
            )
            .map(|el| {
                if count == 0 {
                    el.child(
                        div().p(px(8.)).child(
                            div()
                                .mx(px(2.))
                                .my(px(4.))
                                .px(px(8.))
                                .py(px(14.))
                                .rounded(px(7.))
                                .border_1()
                                .border_dashed()
                                .border_color(color(base.line_soft))
                                .text_size(px(11.))
                                .text_color(color(base.faint))
                                .flex()
                                .justify_center()
                                .child(column_empty(filters, &column.column)),
                        ),
                    )
                } else {
                    el.child(cards)
                }
            })
            .into_any_element()
    }

    /// One row of a column's virtualized list: the card, with the gap below
    /// it, and only the neighbours its ↑ ↓ buttons step past.
    fn render_column_card(
        &self,
        indices: &[usize],
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(tasks) = self.tasks.value.as_ref() else {
            return div().into_any_element();
        };
        let at = |ix: usize| indices.get(ix).and_then(|&index| tasks.get(index));
        let Some(task) = at(ix) else {
            return div().into_any_element();
        };
        let neighbours: Vec<&ProjectTask> =
            [ix.checked_sub(1).and_then(at), Some(task), at(ix + 1)]
                .into_iter()
                .flatten()
                .collect();
        div()
            .when(ix + 1 < indices.len(), |el| el.pb(px(8.)))
            .child(self.render_card(task, &neighbours, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Overflow, Styled};

    #[test]
    fn board_scroll_containers_stay_on_their_own_axis() {
        let mut board = board_columns(Vec::new());
        let style = board.style();
        assert_eq!(style.overflow.x, Some(Overflow::Scroll));
        assert_eq!(
            style.restrict_scroll_to_axis,
            Some(true),
            "a vertical wheel delta must not slide the horizontal board"
        );

        let mut column = scroll_on_own_axis(div().id("column").overflow_y_scroll());
        let style = column.style();
        assert_eq!(style.overflow.y, Some(Overflow::Scroll));
        assert_eq!(
            style.restrict_scroll_to_axis,
            Some(true),
            "a sideways swipe must not scroll a column vertically"
        );
    }
}
