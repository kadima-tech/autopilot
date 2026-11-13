//! A board column: its head, count and drop target, and the scroll
//! containers that keep to their own axis.

use super::drag::CardDrag;
use super::COLUMN_WIDTH;
use crate::planning::PlanningScreen;
use autopilot_shared::design::BoardColumn;
use autopilot_shared::planning::board::{column_drop, column_empty, BoardFilters};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{tooltip, Count};
use gpui::{div, prelude::*, px, AnyElement, Context, DragMoveEvent, FontWeight, SharedString};

/// Keep a scroll container on the axis it actually scrolls.
///
/// GPUI otherwise moves a horizontal-only container sideways from a vertical
/// wheel delta (and a vertical-only one down from a sideways swipe). The board
/// nests the two, so without this a trackpad scroll down a column also slid the
/// whole board sideways. Matching the web, each container now only consumes its
/// own axis.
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

/// `.board-column-dot.<status>`.
pub(super) fn column_dot(status: &str) -> u32 {
    let base = theme().base;
    match status {
        "backlog" => 0x71828c,
        "planned" => 0x7f8fb8,
        "in_progress" => base.accent,
        "in_review" => base.violet,
        "done" => base.green,
        _ => base.faint,
    }
}

impl PlanningScreen {
    pub(super) fn render_column(
        &self,
        column: &autopilot_shared::planning::board::ColumnView,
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
        let cards: Vec<AnyElement> = column
            .tasks
            .iter()
            .map(|task| self.render_card(task, &column.tasks, cx))
            .collect();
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
                            .bg(color(column_dot(status))),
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
            .child(scroll_on_own_axis(
                div()
                    .id(SharedString::from(format!("board-body-{status}")))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(8.))
                    .when(count == 0, |el| {
                        el.child(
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
                        )
                    })
                    .children(cards),
            ))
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
