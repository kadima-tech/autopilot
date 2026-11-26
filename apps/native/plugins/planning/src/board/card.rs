//! A board card: its move buttons, owner chip and ignore toggle, and the
//! inline owner editor.

use super::drag::CardDrag;
use super::{field, icon_button, read, set_text};
use crate::PlanningScreen;
use autopilot_kit::cards::hint;
use autopilot_shared::design::{column_status, ProjectTask, TaskAssignee};
use autopilot_shared::planning::board::{
    assign_payload, assignee_initials, assignee_title, blocked_label, design_skipped_label, ignorable, ignore_payload,
    move_status, move_status_title, step, tracker_label, BoardViewer, DropPosition, TaskMove,
};
use autopilot_shared::planning::discovery::card_cue;
use autopilot_shared::present::workstream_tone;
use autopilot_ui::images::{self, thumbnail};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{tooltip, Button, StatusDot, Tag};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, DragMoveEvent, FontWeight, SharedString,
};

/// The card's screenshot box: the column's inner width, a readable height.
const CARD_SHOT_W: f32 = 216.;
const CARD_SHOT_H: f32 = 140.;

impl PlanningScreen {
    pub(super) fn toggle_ignored(&mut self, id: String, ignored: bool, cx: &mut Context<Self>) {
        self.board_command(
            "projectTask.ignore",
            ignore_payload(&id, ignored),
            "Could not change whether this ticket is ignored.",
            |this, outcome, _| this.board.error = outcome.err(),
            cx,
        );
    }

    pub(super) fn open_owner(&mut self, id: String, cx: &mut Context<Self>) {
        if self
            .board
            .owner
            .as_ref()
            .is_some_and(|(open, _)| *open == id)
        {
            self.board.owner = None;
            cx.notify();
            return;
        }
        let assignee = self
            .task(&id)
            .and_then(|t| t.assignee.clone())
            .unwrap_or_default();
        set_text(&self.board.owner_name, &assignee.name, cx);
        set_text(
            &self.board.owner_email,
            assignee.email.as_deref().unwrap_or(""),
            cx,
        );
        set_text(
            &self.board.owner_id,
            assignee.id.as_deref().unwrap_or(""),
            cx,
        );
        self.board.owner = Some((id, false));
        self.board.owner_error = None;
        cx.notify();
    }

    pub(super) fn assign(&mut self, assignee: Option<TaskAssignee>, cx: &mut Context<Self>) {
        let Some((id, _)) = self.board.owner.clone() else {
            return;
        };
        if self.board.owner_busy {
            return;
        }
        self.board.owner_busy = true;
        self.board.owner_error = None;
        cx.notify();
        self.board_command(
            "projectTask.assign",
            assign_payload(&id, assignee.as_ref()),
            "Could not update the owner.",
            |this, outcome, _| {
                this.board.owner_busy = false;
                match outcome {
                    Ok(()) => this.board.owner = None,
                    Err(error) => this.board.owner_error = Some(error),
                }
            },
            cx,
        );
    }

    pub(super) fn save_owner(&mut self, cx: &mut Context<Self>) {
        if !self.board.owner.as_ref().is_some_and(|(_, form)| *form) {
            return;
        }
        match BoardViewer::new(
            &read(&self.board.owner_name, cx),
            &read(&self.board.owner_email, cx),
            &read(&self.board.owner_id, cx),
        ) {
            Some(owner) => self.assign(Some(owner.assignee()), cx),
            None => {
                self.board.owner_error =
                    Some("An owner needs a name. Use Unassign to clear it.".into());
                cx.notify();
            }
        }
    }

    pub(super) fn render_card(
        &self,
        task: &ProjectTask,
        column: &[&ProjectTask],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let id = task.id.clone();
        let status = column_status(&task.status);
        let group = SharedString::from(format!("board-card-{id}"));
        let drag_active = cx.has_active_drag();
        let dragging = drag_active && self.board.dragging.as_deref() == Some(id.as_str());
        let insertion = self
            .board
            .drop_target
            .as_ref()
            .filter(|(target, _, _)| drag_active && *target == id && !dragging)
            .map(|(_, _, position)| *position);
        let blocked = blocked_label(task);
        let skipped = design_skipped_label(task);
        let cue = card_cue(task);
        let review_id = id.clone();
        let can_ignore = ignorable(task);
        let ignored = can_ignore && task.ignored;
        let owner_open = self
            .board
            .owner
            .as_ref()
            .filter(|(open, _)| *open == id)
            .map(|(_, form)| *form);

        let move_button = |key: &'static str,
                           glyph: &'static str,
                           title_: String,
                           mv: Option<TaskMove>,
                           cx: &mut Context<Self>| {
            let enabled = mv.is_some();
            icon_button(
                SharedString::from(format!("board-{key}-{id}")),
                glyph,
                title_,
                enabled,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(mv) = mv.clone() {
                        this.move_task(mv, cx);
                    }
                }),
            )
        };
        let controls = div()
            .flex()
            .flex_none()
            .opacity(0.)
            .group_hover(group.clone(), |s| s.opacity(1.))
            .child(move_button(
                "left",
                "←",
                move_status_title(task, -1),
                move_status(task, -1),
                cx,
            ))
            .child(move_button(
                "up",
                "↑",
                "Raise priority".into(),
                step(column, &id, -1),
                cx,
            ))
            .child(move_button(
                "down",
                "↓",
                "Lower priority".into(),
                step(column, &id, 1),
                cx,
            ))
            .child(move_button(
                "right",
                "→",
                move_status_title(task, 1),
                move_status(task, 1),
                cx,
            ));

        let line = |top: bool| {
            div()
                .absolute()
                .left(px(4.))
                .right(px(4.))
                .h(px(2.))
                .rounded(px(2.))
                .bg(color(base.accent))
                .when(top, |el| el.top(px(-6.)))
                .when(!top, |el| el.bottom(px(-6.)))
        };

        let owner_id = id.clone();
        let open_id = id.clone();
        let owner_chip: AnyElement = match &task.assignee {
            Some(assignee) => div()
                .id(SharedString::from(format!("board-assignee-{id}")))
                .flex()
                .items_center()
                .gap(px(4.))
                .min_w_0()
                .max_w(px(100.))
                .text_size(px(10.5))
                .text_color(color(base.dim))
                .cursor_pointer()
                .tooltip(tooltip(assignee_title(assignee)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_owner(owner_id.clone(), cx)
                }))
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(color(base.accent_dim))
                        .text_color(color(base.text))
                        .text_size(px(7.5))
                        .font_weight(FontWeight::BOLD)
                        .child(assignee_initials(&assignee.name)),
                )
                .child(div().min_w_0().truncate().child(assignee.name.clone()))
                .into_any_element(),
            None => div()
                .id(SharedString::from(format!("board-assign-{id}")))
                .text_size(px(10.))
                .text_color(color(base.faint))
                .cursor_pointer()
                .when(owner_open.is_none(), |el| {
                    el.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.))
                })
                .hover(|s| s.text_color(color(base.text)))
                .tooltip(tooltip("Assign an owner"))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_owner(owner_id.clone(), cx)
                }))
                .child("+ Owner")
                .into_any_element(),
        };

        let ignore_id = id.clone();
        let meta =
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .text_size(text::small())
                .when(task.kind == "design", |el| el.child(Tag::new("Design")))
                .child(Tag::new(task.source_label()))
                .when(can_ignore, |el| {
                    el.child(
                    div()
                        .id(SharedString::from(format!("board-ignore-{id}")))
                        .px(px(5.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(color(base.line_soft))
                        .text_size(px(10.))
                        .text_color(color(base.faint))
                        .cursor_pointer()
                        .hover(|s| s.text_color(color(base.text)).border_color(color(base.line)))
                        .tooltip(tooltip(if task.ignored {
                            "Bring this external ticket back to the default board"
                        } else {
                            "Hide this external ticket by default without cancelling or changing it"
                        }))
                        .on_click(cx.listener({
                            let ignored = task.ignored;
                            move |this, _: &ClickEvent, _, cx| {
                                this.toggle_ignored(ignore_id.clone(), !ignored, cx)
                            }
                        }))
                        .child(if task.ignored { "Restore" } else { "Ignore" }),
                )
                })
                .child(owner_chip)
                .when(task.sync.as_ref().is_some_and(|s| s.pending), |el| {
                    el.child(
                        div()
                            .text_size(px(9.5))
                            .text_color(color(base.amber))
                            .child("↻ sync"),
                    )
                })
                .child(
                    div()
                        .text_color(color(base.faint))
                        .child(task.progress_label()),
                );

        let chips = task.workstreams.iter().take(3).map(|ws| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .rounded(px(10.))
                .bg(color(base.panel_3))
                .text_size(text::badge())
                .text_color(color(base.dim))
                .child(StatusDot::new(workstream_tone(&ws.status).into()))
                .child(ws.status.replace('_', " "))
        });
        let more = task.workstreams.len().saturating_sub(3);

        let drag = CardDrag {
            id: id.clone(),
            title: task.title.clone(),
            column: autopilot_shared::design::BOARD_COLUMNS
                .iter()
                .find(|c| c.status == status)
                .map(|c| c.label)
                .unwrap_or(""),
        };
        let screen_entity = cx.entity().downgrade();
        let focused = self.board.focused.as_deref() == Some(id.as_str());
        let selected = self.board.selected.contains(&id);
        let selecting = self.board.selecting;
        let (move_id, drop_id, can_drop_id) = (id.clone(), id.clone(), id.clone());

        div()
            .id(SharedString::from(format!("board-card-{id}")))
            .group(group)
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(7.))
            .px(px(10.))
            .pt(px(9.))
            .pb(px(8.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(if focused || selected {
                base.accent
            } else {
                base.line
            }))
            .when(selected, |el| el.bg(color(base.accent_dim)))
            .when(blocked.is_some() || ignored, |el| el.border_dashed())
            .bg(color(base.panel_2))
            .cursor_grab()
            .hover(|s| s.border_color(color(0x343943)))
            .when(blocked.is_some(), |el| el.opacity(0.5))
            .when(ignored && blocked.is_none(), |el| el.opacity(0.68))
            .when(dragging, |el| el.opacity(0.4))
            .on_drag(drag, move |drag, _, _, cx| {
                let id = drag.id.clone();
                let _ = screen_entity.update(cx, |this, cx| {
                    this.board.dragging = Some(id);
                    this.board.drop_target = None;
                    cx.notify();
                });
                cx.new(|_| drag.clone())
            })
            .on_drag_move::<CardDrag>(cx.listener(
                move |this, event: &DragMoveEvent<CardDrag>, _, cx| {
                    if !event.bounds.contains(&event.event.position) {
                        return;
                    }
                    if event.drag(cx).id == move_id {
                        return;
                    }
                    let position = DropPosition::of(
                        f32::from(event.event.position.y),
                        f32::from(event.bounds.origin.y),
                        f32::from(event.bounds.size.height),
                    );
                    this.hover_card(&move_id, status, position, cx);
                },
            ))
            .can_drop(move |value, _, _| {
                value
                    .downcast_ref::<CardDrag>()
                    .is_some_and(|drag| drag.id != can_drop_id)
            })
            .on_drop(cx.listener(move |this, drag: &CardDrag, _, cx| {
                this.drop_on_card(&drag.id.clone(), &drop_id, cx);
            }))
            .when(insertion == Some(DropPosition::Before), |el| {
                el.child(line(true))
            })
            .when(insertion == Some(DropPosition::After), |el| {
                el.child(line(false))
            })
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .child(
                        div()
                            .id(SharedString::from(format!("board-open-{id}")))
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .tooltip(tooltip(if selecting {
                                "Select or deselect this ticket"
                            } else {
                                "Open the task details (⌘-click to reference it)"
                            }))
                            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                if selecting || event.modifiers().secondary() {
                                    this.toggle_reference(open_id.clone(), cx)
                                } else {
                                    this.open_task(open_id.clone(), cx)
                                }
                            }))
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(base.text))
                            .child(task.title.clone()),
                    )
                    .child(controls),
            )
            .when(selected, |el| {
                el.child(
                    div()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(base.accent))
                        .child("✓ Selected"),
                )
            })
            .when_some(blocked, |el, (label, detail)| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_dashed()
                        .border_color(color(base.amber))
                        .text_size(px(10.))
                        .text_color(color(base.amber))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                        .child(div().text_color(color(base.dim)).child(detail)),
                )
            })
            .when_some(cue, |el, cue| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(4.))
                        .text_size(px(10.5))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(if cue.needs_you {
                                    base.amber
                                } else {
                                    base.dim
                                }))
                                .child(cue.label.clone()),
                        )
                        .when(cue.needs_you, |el| {
                            el.child(
                                Button::new(
                                    SharedString::from(format!("board-review-discovery-{review_id}")),
                                    "Review discovery",
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.open_task(review_id.clone(), cx)
                                })),
                            )
                        }),
                )
            })
            .when_some(skipped, |el, (label, detail)| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_dashed()
                        .border_color(color(base.line))
                        .text_size(px(10.))
                        .text_color(color(base.dim))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                        .child(div().child(detail)),
                )
            })
            .when(ignored, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_dashed()
                        .border_color(color(base.line))
                        .text_size(px(10.))
                        .text_color(color(base.dim))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(base.text))
                                .child("Ignored"),
                        )
                        .child(tracker_label(task)),
                )
            })
            .children(self.render_visuals(task, cx))
            .child(meta)
            .when_some(owner_open, |el, form| {
                el.child(self.render_owner(task, form, cx))
            })
            .when(task.progress.total > 0, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .children(chips)
                        .when(more > 0, |el| el.child(hint(format!("+{more}")))),
                )
            })
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(
                        if task.progress.needs_action > 0 && task.stats.files_changed == 0 {
                            base.amber
                        } else {
                            base.faint
                        },
                    ))
                    .child(task.stats_label()),
            )
            .into_any_element()
    }

    /// The latest run's visual result on the card: its first screenshot at a
    /// readable size, opening the planning chat's viewer on all of them, or
    /// the warning that a visual change came without one.
    fn render_visuals(&self, task: &ProjectTask, cx: &mut Context<Self>) -> Option<AnyElement> {
        let visuals = task.result_visuals();
        if visuals.is_quiet() {
            return None;
        }
        let shown = visuals.images.len().min(1);
        let chat = self.chat.as_ref().map(|(_, chat)| chat.downgrade());
        let thumb = visuals.images.first().map(|image| {
            let picture = images::attachment(&image.id, cx);
            let all = visuals.images.clone();
            thumbnail(
                SharedString::from(format!("board-shot-{}", task.id)),
                &picture,
                CARD_SHOT_W,
                CARD_SHOT_H,
                move |_: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(chat) = chat.as_ref() {
                        let _ = chat.update(cx, |chat, cx| chat.open_images(all.clone(), 0, cx));
                    }
                },
            )
            .when(!image.caption.is_empty(), |el| {
                el.tooltip(tooltip(image.caption.clone()))
            })
        });
        let note = visuals.note(shown).map(|(tone, line)| {
            div()
                .text_size(text::small())
                .text_color(color(theme().tone(tone)))
                .child(line)
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(thumb)
                .children(note)
                .into_any_element(),
        )
    }

    /// The task page's owner editor (`TaskAssigneeEditor`), inline on the card.
    pub(super) fn render_owner(
        &self,
        task: &ProjectTask,
        form: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let busy = self.board.owner_busy;
        let viewer = self.board.filters.viewer.clone();
        let current: AnyElement = match &task.assignee {
            Some(assignee) => div()
                .text_color(color(base.text))
                .child(match &assignee.email {
                    Some(email) => format!("{} · {email}", assignee.name),
                    None => assignee.name.clone(),
                })
                .into_any_element(),
            None => div()
                .text_color(color(base.faint))
                .child("Unassigned")
                .into_any_element(),
        };
        let me = viewer.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(color(base.line_soft))
            .bg(color(base.bg))
            .text_size(text::small())
            .child(current)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .child(
                        div()
                            .id("board-owner-me-tip")
                            .tooltip(tooltip(match &viewer {
                                Some(viewer) => format!("Assign this ticket to {}", viewer.name),
                                None => "Set who you are on the planning board first".to_owned(),
                            }))
                            .child(
                                Button::new("board-owner-me", "Assign to me")
                                    .disabled(viewer.is_none() || busy)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if let Some(me) = &me {
                                            this.assign(Some(me.assignee()), cx);
                                        }
                                    })),
                            ),
                    )
                    .when(task.assignee.is_some(), |el| {
                        el.child(
                            Button::new("board-owner-unassign", "Unassign")
                                .disabled(busy)
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.assign(None, cx)
                                    }),
                                ),
                        )
                    })
                    .child(
                        Button::new(
                            "board-owner-change",
                            if form { "Cancel" } else { "Change owner" },
                        )
                        .disabled(busy)
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                if let Some((_, form)) = this.board.owner.as_mut() {
                                    *form = !*form;
                                }
                                cx.notify();
                            },
                        )),
                    ),
            )
            .when(viewer.is_none(), |el| {
                el.child(hint(
                    "Set who you are in the board's view bar to use Assign to me.",
                ))
            })
            .when(form, |el| {
                el.child(field("Owner name", &self.board.owner_name))
                    .child(field("Owner email", &self.board.owner_email))
                    .child(field("Tracker user id", &self.board.owner_id))
                    .child(
                        div()
                            .flex()
                            .gap(px(5.))
                            .child(
                                Button::new("board-owner-save", "Save owner")
                                    .primary()
                                    .pending(busy)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.save_owner(cx)
                                    })),
                            )
                            .child(
                                Button::new("board-owner-clear", "Clear owner")
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        for input in [
                                            this.board.owner_name.clone(),
                                            this.board.owner_email.clone(),
                                            this.board.owner_id.clone(),
                                        ] {
                                            input.update(cx, |input, cx| input.clear(cx));
                                        }
                                        this.assign(None, cx)
                                    })),
                            ),
                    )
            })
            .when_some(self.board.owner_error.clone(), |el, error| {
                el.child(div().text_color(color(base.red)).child(error))
            })
            .into_any_element()
    }
}
