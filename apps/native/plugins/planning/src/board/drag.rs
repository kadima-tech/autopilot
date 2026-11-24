//! Moving cards: the drag payload and preview, the drop targets, and the
//! `projectTask.reorder` write that shows at once and restores on refusal.

use super::{PendingMove, COLUMN_WIDTH};
use crate::PlanningScreen;
use autopilot_kit::screen;
use autopilot_shared::api::command_outcome;
use autopilot_shared::planning::board::{
    apply_move, card_drop, move_error, move_outcome, move_starting, reorder_payload, DropPosition,
    TaskMove, MOVE_REFUSED,
};
use autopilot_ui::theme::{color, text, theme};
use gpui::{div, prelude::*, px, Context, FontWeight, Window};

/// What a dragged card carries, and the preview under the pointer.
#[derive(Debug, Clone)]
pub struct CardDrag {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) column: &'static str,
}

impl Render for CardDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .w(px(COLUMN_WIDTH - 16.))
            .flex()
            .flex_col()
            .gap(px(3.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.accent))
            .bg(color(base.panel_3))
            .opacity(0.92)
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(base.text))
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .text_size(text::badge())
                    .text_color(color(base.faint))
                    .child(format!("From {}", self.column)),
            )
    }
}

impl PlanningScreen {
    /// Move a card: show it at once, post the full destination order, and
    /// drop just this move if the server refuses. Reads that land meanwhile
    /// replay pending moves, so neither they nor a refusal undo other changes.
    pub(super) fn move_task(&mut self, mv: TaskMove, cx: &mut Context<Self>) {
        self.board.end_drag();
        let Some(current) = self.tasks.value.clone() else {
            return;
        };
        let Some((next, ordered)) = apply_move(&current, &mv) else {
            return;
        };
        let Some((from, design)) = self
            .task(&mv.task_id)
            .map(|t| (t.status.clone(), t.kind == "design"))
        else {
            return;
        };
        let id = self.board.next_move_id();
        self.board.moves.push(PendingMove {
            id,
            mv: mv.clone(),
            settled: None,
        });
        self.tasks.value = Some(next);
        self.board.error = None;
        // A start can take a tracker claim or two; say so until it answers.
        self.board.notice = move_starting(&from, &mv, design);
        let payload = reorder_payload(&mv, &ordered);
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.command("projectTask.reorder", payload),
            move |this, result, cx| {
                let failed = result.is_err();
                match command_outcome(result, MOVE_REFUSED) {
                    Ok(result) => {
                        let started = this.board.reads_started;
                        if let Some(m) = this.board.moves.iter_mut().find(|m| m.id == id) {
                            m.settled = Some(started);
                        }
                        this.board.notice = move_outcome(result.as_ref(), design);
                    }
                    Err(error) => {
                        this.tasks.value = Some(this.board.refuse(id));
                        this.board.error = Some(move_error(&error, failed));
                    }
                }
                this.load_tasks(cx);
            },
        );
    }

    pub(super) fn drop_on_card(&mut self, moving: &str, target: &str, cx: &mut Context<Self>) {
        let position = match &self.board.drop_target {
            Some((id, _, position)) if id == target => *position,
            _ => DropPosition::After,
        };
        let mv = self.tasks.value.as_ref().and_then(|tasks| {
            let target = tasks.iter().find(|t| t.id == target)?;
            card_drop(tasks, moving, target, position)
        });
        match mv {
            Some(mv) => self.move_task(mv, cx),
            None => {
                self.board.end_drag();
                cx.notify();
            }
        }
    }

    pub(super) fn hover_card(
        &mut self,
        id: &str,
        status: &'static str,
        position: DropPosition,
        cx: &mut Context<Self>,
    ) {
        let target = Some((id.to_owned(), status, position));
        if self.board.drop_target != target || self.board.drop_status != Some(status) {
            self.board.drop_target = target;
            self.board.drop_status = Some(status);
            cx.notify();
        }
    }

    pub(super) fn hover_column(
        &mut self,
        status: &'static str,
        inside: bool,
        cx: &mut Context<Self>,
    ) {
        let before = (self.board.drop_status, self.board.drop_target.clone());
        if inside {
            self.board.drop_status = Some(status);
            if self
                .board
                .drop_target
                .as_ref()
                .is_some_and(|(_, s, _)| *s != status)
            {
                self.board.drop_target = None;
            }
        } else if self.board.drop_status == Some(status) {
            self.board.drop_status = None;
            if self
                .board
                .drop_target
                .as_ref()
                .is_some_and(|(_, s, _)| *s == status)
            {
                self.board.drop_target = None;
            }
        }
        if before != (self.board.drop_status, self.board.drop_target.clone()) {
            cx.notify();
        }
    }
}
