//! The task details page: one column, in the order the design settles —
//! identity, what waits on you, live state, evidence, actions, then the
//! run history folded away. A single wrapping column reads the same at
//! desktop and narrow widths.

use super::{field, read, set_text};
use crate::PlanningScreen;
use autopilot_kit::screen;
use autopilot_shared::design::ProjectTask;
use autopilot_shared::planning::board::{
    can_skip_design, design_skipped_label, reenable_design_payload, skip_design_payload,
    REENABLE_DESIGN_FAILED, SKIP_DESIGN_FAILED,
};
use autopilot_shared::planning::task_detail::{task_detail, TaskDetail};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, EmptyNote, StatusDot, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, SharedString};

/// Runs shown before the history folds.
const RUNS_SHOWN: usize = 3;

fn section(label: &'static str) -> gpui::Div {
    div().flex().flex_col().gap(px(6.)).child(
        div()
            .text_size(text::small())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(theme().base.faint))
            .child(label.to_uppercase()),
    )
}

impl PlanningScreen {
    pub(super) fn open_task(&mut self, id: String, cx: &mut Context<Self>) {
        self.board.open = Some(id);
        self.board.runs_expanded = false;
        self.board.skip_open = false;
        self.board.skip_error = None;
        set_text(&self.board.skip_reason, "", cx);
        self.reset_discovery();
        cx.notify();
    }

    /// A human skips the open task's design gate. The reason is required; the
    /// server records who skipped and when, and refuses anything but a human.
    fn skip_design(&mut self, id: String, cx: &mut Context<Self>) {
        if self.board.skip_busy {
            return;
        }
        let payload = match skip_design_payload(&id, &read(&self.board.skip_reason, cx)) {
            Ok(payload) => payload,
            Err(error) => {
                self.board.skip_error = Some(error.to_owned());
                cx.notify();
                return;
            }
        };
        self.board.skip_busy = true;
        self.board.skip_error = None;
        cx.notify();
        self.board_command(
            "projectTask.skipDesign",
            payload,
            SKIP_DESIGN_FAILED,
            |this, outcome, _| {
                this.board.skip_busy = false;
                match outcome {
                    Ok(()) => {
                        this.board.skip_open = false;
                        this.board.skip_error = None;
                    }
                    Err(error) => this.board.skip_error = Some(error),
                }
            },
            cx,
        );
    }

    fn reenable_design(&mut self, id: String, cx: &mut Context<Self>) {
        if self.board.skip_busy {
            return;
        }
        self.board.skip_busy = true;
        self.board.skip_error = None;
        cx.notify();
        self.board_command(
            "projectTask.reenableDesign",
            reenable_design_payload(&id),
            REENABLE_DESIGN_FAILED,
            |this, outcome, _| {
                this.board.skip_busy = false;
                this.board.skip_error = outcome.err();
            },
            cx,
        );
    }

    /// The design gate's one human control: Skip design while it blocks, and
    /// the recorded skip with Re-enable once skipped.
    fn render_design_skip(&self, task: &ProjectTask, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let base = theme().base;
        let busy = self.board.skip_busy;
        let id = task.id.clone();
        let error = self.board.skip_error.clone().map(|error| {
            div()
                .text_size(text::small())
                .text_color(color(base.red))
                .child(error)
        });
        if can_skip_design(task) {
            let open = self.board.skip_open;
            let toggle_id = id.clone();
            return Some(
                section("Design gate")
                    .when(!open, |el| {
                        el.child(
                            div().flex().child(
                                Button::new("task-detail-skip-design", "Skip design…").on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.board.skip_open = true;
                                        cx.notify();
                                    }),
                                ),
                            ),
                        )
                    })
                    .when(open, |el| {
                        el.child(field("Reason (required)", &self.board.skip_reason))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .child(
                                        Button::new("task-detail-skip-design-confirm", "Skip design")
                                            .primary()
                                            .pending(busy)
                                            .pending_label("Skipping…")
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, _, cx| {
                                                    this.skip_design(toggle_id.clone(), cx)
                                                },
                                            )),
                                    )
                                    .child(
                                        Button::new("task-detail-skip-design-cancel", "Cancel")
                                            .disabled(busy)
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, _, cx| {
                                                    this.board.skip_open = false;
                                                    this.board.skip_error = None;
                                                    cx.notify();
                                                },
                                            )),
                                    ),
                            )
                    })
                    .children(error),
            );
        }
        design_skipped_label(task).map(|(title, detail)| {
            section("Design gate")
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color(base.line))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(base.text))
                                .child(title),
                        )
                        .child(div().text_color(color(base.dim)).child(detail)),
                )
                .child(
                    div().flex().child(
                        Button::new("task-detail-reenable-design", "Re-enable design pass")
                            .pending(busy)
                            .pending_label("Re-enabling…")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.reenable_design(id.clone(), cx)
                            })),
                    ),
                )
                .children(error)
        })
    }

    pub(super) fn render_task_detail(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let back = Button::new("task-detail-back", "← Board").on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.board.open = None;
                cx.notify();
            },
        ));
        let Some(task) = self.task(id) else {
            // Gone (moved to another project, deleted) or still loading.
            return screen::tab_body("task-detail")
                .child(div().flex().child(back))
                .child(EmptyNote::new(if self.tasks.loading {
                    "Loading this task…"
                } else {
                    "This task is no longer on the board."
                }))
                .into_any_element();
        };
        let detail = task_detail(task);
        let base = theme().base;
        let tone = |t| color(theme().tone(t));

        let identity = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(base.text))
                    .child(detail.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(StatusDot::new(detail.state.tone().into()))
                            .child(
                                div()
                                    .text_color(tone(detail.state.tone()))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(detail.headline.clone()),
                            ),
                    )
                    .child(Tag::new(detail.kind))
                    .child(Tag::new(detail.source.clone()))
                    .child(Tag::new(match &detail.owner {
                        Some(name) => format!("Owner: {name}"),
                        None => "Unassigned".to_owned(),
                    }))
                    .when(!self.project_name().is_empty(), |el| {
                        el.child(Tag::new(self.project_name()))
                    })
                    .when_some(detail.design.clone(), |el, design| {
                        el.child(Tag::new(design))
                    }),
            );

        let blockers = (!detail.blockers.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(detail.blockers.iter().map(|b| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(tone(b.tone))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tone(b.tone))
                                .child(b.title.clone()),
                        )
                        .child(div().text_color(color(base.dim)).child(b.needed.clone()))
                }))
        });

        let evidence = section("Evidence").children(detail.evidence.iter().map(|line| {
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(96.))
                        .flex_none()
                        .text_color(color(base.dim))
                        .child(line.label),
                )
                .child(match &line.value {
                    Some(value) => div().text_color(tone(line.tone)).child(value.clone()),
                    None => div().text_color(color(base.faint)).child("None recorded"),
                })
        }));

        let design_gate = self.render_design_skip(task, cx);
        let actions = self.render_detail_actions(task, &detail, cx);
        // The newest workstream is the work under review: its checks sit on
        // the ticket so the tests, the app and a screenshot are one click away.
        let checks = task.workstreams.first().map(|ws| {
            self.verify
                .update(cx, |panel, _| panel.show(&ws.id, self.project_record.as_ref()));
            section("Check this work").child(self.verify.clone())
        });

        let hidden = detail.runs.len().saturating_sub(RUNS_SHOWN);
        let shown = if self.board.runs_expanded {
            detail.runs.len()
        } else {
            RUNS_SHOWN
        };
        let runs = section("Runs")
            .when(detail.runs.is_empty(), |el| {
                el.child(div().text_color(color(base.faint)).child("No runs yet."))
            })
            .children(detail.runs.iter().take(shown).map(|run| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(StatusDot::new(run.tone.into()))
                    .child(div().min_w_0().flex_1().child(run.title.clone()))
                    .child(div().text_color(color(base.dim)).child(run.status.clone()))
            }))
            .when(hidden > 0, |el| {
                el.child(
                    div().flex().child(
                        Button::new(
                            "task-detail-runs",
                            if self.board.runs_expanded {
                                "Show fewer runs".to_owned()
                            } else {
                                format!(
                                    "Show {hidden} earlier run{}",
                                    if hidden == 1 { "" } else { "s" }
                                )
                            },
                        )
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.board.runs_expanded = !this.board.runs_expanded;
                                cx.notify();
                            },
                        )),
                    ),
                )
            });

        screen::tab_body("task-detail")
            .gap(px(16.))
            .child(div().flex().child(back))
            .child(identity)
            .children(blockers)
            .children(design_gate)
            .child(
                section("Now")
                    .child(div().text_color(color(base.text)).child(detail.now.clone()))
                    .children(self.render_discovery(task, cx)),
            )
            .child(evidence)
            .children(checks)
            .child(actions)
            .child(runs)
            .into_any_element()
    }

    /// The moves on offer. A move that cannot run says why, in text.
    fn render_detail_actions(
        &self,
        task: &ProjectTask,
        detail: &TaskDetail,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let base = theme().base;
        section("Actions")
            .child(div().flex().flex_wrap().gap(px(6.)).children(
                detail.actions.iter().map(|action| {
                    let mv = autopilot_shared::planning::board::move_status(task, action.direction);
                    let enabled = action.unavailable.is_none();
                    Button::new(
                        SharedString::from(format!("task-detail-{}", action.key)),
                        action.label.clone(),
                    )
                    .disabled(!enabled)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(mv) = mv.clone() {
                            this.move_task(mv, cx);
                        }
                    }))
                }),
            ))
            .children(detail.actions.iter().filter_map(|a| {
                a.unavailable.as_ref().map(|why| {
                    div()
                        .text_size(text::small())
                        .text_color(color(base.faint))
                        .child(format!("{}: {why}", a.label))
                })
            }))
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child("Starting work, merging and approving happen through the project manager and its approval cards in the conversation, never from here."),
            )
    }
}
