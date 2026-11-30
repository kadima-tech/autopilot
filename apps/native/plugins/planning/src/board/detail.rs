//! The task details page, laid out as the pinned design settles it: back
//! link, title and meta line, the status line with what happens next and the
//! one action that moves the ticket on, what blocks it, then the brief and
//! the phase's one primary result beside a rail of Follow-ups, Linked work
//! and Recent activity. Narrower windows stack the rail below the results.
//! The ticket's own controls (worker, design gate, checks, moves, runs) sit
//! under the results.

use super::{field, read, set_text};
use crate::PlanningScreen;
use autopilot_kit::screen;
use autopilot_shared::design::ProjectTask;
use autopilot_shared::harness::{PickerContext, PickerSpec};
use autopilot_shared::planning::task_worker;
use autopilot_shared::planning::board::{
    can_skip_design, design_skipped_label, reenable_design_payload, skip_design_payload,
    REENABLE_DESIGN_FAILED, SKIP_DESIGN_FAILED,
};
use autopilot_shared::planning::task_detail::{
    brief_text, folded_brief, follow_up_message, rail_beside, task_detail, FollowUpKind, LinkTarget,
    PrimaryAction, TaskDetail,
};
use autopilot_shared::present::{now_seconds, Tone};
use autopilot_shared::images::{gallery_visible, AttachmentRef, GalleryWindow};
use autopilot_ui::harness_picker;
use autopilot_ui::image_viewer::ImageViewer;
use autopilot_ui::images::{self, thumbnail};
use autopilot_ui::markdown::{self, link};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Banner, Button, Dialog, EmptyNote, Field, HarnessPicker, StatusDot};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, KeyDownEvent, SharedString,
};

/// Runs shown before the history folds.
const RUNS_SHOWN: usize = 3;

/// The rail's width beside the results.
const RAIL_WIDTH: f32 = 304.;

/// A block of the page: a rule above it, then its heading.
fn block(label: &'static str) -> gpui::Div {
    let base = theme().base;
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .pt(px(20.))
        .border_t_1()
        .border_color(color(base.line))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.text))
                .child(label),
        )
}

/// A small-caps label over one of the ticket's own controls.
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
        self.prime_worker(&id, cx);
        self.board.open = Some(id);
        self.board.runs_expanded = false;
        self.board.gallery_first = 0;
        self.board.brief_expanded = false;
        self.board.follow_up = None;
        if let Some(open) = self.board.open.clone() {
            self.load_brief(open, cx);
        }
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

    /// Build a picker context from the app-wide catalog and this project's
    /// shipped harness policy. No second catalog or policy is read.
    fn with_worker_ctx<T>(
        &self,
        cx: &gpui::App,
        f: impl FnOnce(&PickerContext) -> T,
    ) -> Option<T> {
        let catalog = harness_picker::catalog(cx)?;
        let catalog = catalog.read(cx);
        let policy = self
            .project_record
            .as_ref()
            .map(|project| project.harness_policy())
            .unwrap_or_default();
        let spec = PickerSpec::task_choice();
        let ctx = PickerContext {
            harnesses: catalog.harnesses(),
            runtimes: catalog.runtimes(),
            policy: &policy,
            spec: &spec,
            now: now_seconds(),
        };
        Some(f(&ctx))
    }

    /// Start the task page's worker draft from the recorded choice.
    fn prime_worker(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(task) = self.task(id).cloned() else {
            self.board.worker = None;
            return;
        };
        self.board.worker = self
            .with_worker_ctx(cx, |ctx| task_worker::selection_for(&task, ctx))
            .map(|selection| (id.to_owned(), selection));
        self.board.worker_error = None;
    }

    fn save_worker(&mut self, id: String, clear: bool, cx: &mut Context<Self>) {
        if self.board.worker_busy {
            return;
        }
        let selection = self
            .board
            .worker
            .as_ref()
            .filter(|(open, _)| *open == id)
            .map(|(_, selection)| selection.clone())
            .unwrap_or_default();
        let payload = if clear {
            Ok(serde_json::json!({ "taskId": id, "adapter": serde_json::Value::Null }))
        } else {
            self.with_worker_ctx(cx, |ctx| task_worker::worker_payload(&id, &selection, ctx))
                .unwrap_or_else(|| Err("The harness list has not loaded yet.".to_owned()))
        };
        let payload = match payload {
            Ok(payload) => payload,
            Err(error) => {
                self.board.worker_error = Some(error);
                cx.notify();
                return;
            }
        };
        self.board.worker_busy = true;
        self.board.worker_error = None;
        cx.notify();
        self.board_command(
            "projectTask.worker",
            payload,
            "Could not save this ticket's worker choice.",
            move |this, outcome, cx| {
                this.board.worker_busy = false;
                match outcome {
                    Ok(()) => {
                        this.board.worker = Some((id.clone(), selection.clone()));
                        this.prime_worker(&id, cx);
                    }
                    Err(error) => this.board.worker_error = Some(error),
                }
            },
            cx,
        );
    }

    fn render_task_worker(&self, task: &ProjectTask, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        if task.kind == "design" {
            return EmptyNote::new("Design tickets run the design loop; a worker harness does not apply.")
                .into_any_element();
        }
        let Some(catalog) = harness_picker::catalog(cx) else {
            return EmptyNote::new("The harness list has not loaded yet.").into_any_element();
        };
        let id = task.id.clone();
        let selection = self
            .board
            .worker
            .as_ref()
            .filter(|(open, _)| *open == id)
            .map(|(_, selection)| selection.clone())
            .or_else(|| {
                self.with_worker_ctx(cx, |ctx| task_worker::selection_for(task, ctx))
            })
            .unwrap_or_default();
        let Some(view) = self.with_worker_ctx(cx, |ctx| selection.view(ctx)) else {
            return EmptyNote::new("The harness list has not loaded yet.").into_any_element();
        };
        let saved = task.worker.as_ref();
        let label = saved
            .map(|worker| worker.label.clone())
            .unwrap_or_else(|| "Project default".to_owned());
        let project = saved
            .map(|worker| worker.project.label.clone())
            .unwrap_or_else(|| "automatic routing".to_owned());
        let blocking = saved.and_then(|worker| worker.blocking.clone());
        let busy = self.board.worker_busy;
        let clear_enabled = saved.is_some_and(|worker| worker.explicit);

        let instance_entity = cx.entity().downgrade();
        let model_entity = cx.entity().downgrade();
        let instance_id = id.clone();
        let model_id = id.clone();
        let save_id = id.clone();
        let clear_id = id;
        let mut out = section("Worker harness")
            .child(div().text_size(text::small()).text_color(color(base.dim)).child(format!(
                "Next run: {label} · project default: {project}. Choosing records the choice; it does not start, approve or retry anything."
            )))
            .child(
                HarnessPicker::new("task-worker", view.clone())
                    .catalog(&catalog, cx)
                    .disabled(busy)
                    .on_instance(move |choice, _, cx| {
                        let _ = instance_entity.update(cx, |this, cx| {
                            let picked = this.with_worker_ctx(cx, |ctx| {
                                let mut selection = this
                                    .board
                                    .worker
                                    .as_ref()
                                    .filter(|(open, _)| *open == instance_id)
                                    .map(|(_, selection)| selection.clone())
                                    .unwrap_or_default();
                                selection.choose(choice.clone(), ctx);
                                selection
                            });
                            if let Some(selection) = picked {
                                this.board.worker = Some((instance_id.clone(), selection));
                                this.board.worker_error = None;
                            }
                            cx.notify();
                        });
                    })
                    .on_model(move |model, _, cx| {
                        let _ = model_entity.update(cx, |this, cx| {
                            let picked = this.with_worker_ctx(cx, |_ctx| {
                                let mut selection = this
                                    .board
                                    .worker
                                    .as_ref()
                                    .filter(|(open, _)| *open == model_id)
                                    .map(|(_, selection)| selection.clone())
                                    .unwrap_or_default();
                                selection.choose_model(&model);
                                selection
                            });
                            if let Some(selection) = picked {
                                this.board.worker = Some((model_id.clone(), selection));
                                this.board.worker_error = None;
                            }
                            cx.notify();
                        });
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        Button::new("task-worker-save", "Save choice")
                            .primary()
                            .disabled(busy || view.blocking.is_some())
                            .pending(busy)
                            .pending_label("Saving…")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.save_worker(save_id.clone(), false, cx)
                            })),
                    )
                    .child(
                        Button::new("task-worker-default", "Use project default")
                            .disabled(busy || !clear_enabled)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.save_worker(clear_id.clone(), true, cx)
                            })),
                    ),
            );
        if let Some(error) = self.board.worker_error.as_ref() {
            out = out.child(Banner::error(error.clone()));
        }
        if let Some(blocking) = blocking.or(view.blocking.clone()) {
            out = out.child(Banner::warning(blocking));
        }
        out.into_any_element()
    }

    /// Read the open ticket's brief; the board's summary leaves it out.
    fn load_brief(&mut self, id: String, cx: &mut Context<Self>) {
        if self.board.brief.key != id {
            self.board.brief = crate::Loaded {
                key: id.clone(),
                ..Default::default()
            };
        }
        self.board.brief.loading = true;
        self.board.brief.error = None;
        let request = id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.project_task_brief(&request),
            move |this, result, cx| {
                if this.board.brief.key != id {
                    return;
                }
                this.board.brief.loading = false;
                match result {
                    Ok(objective) => this.board.brief.value = Some(brief_text(&objective)),
                    Err(error) => this.board.brief.error = Some(error.to_string()),
                }
                cx.notify();
            },
        );
    }

    fn open_follow_up(&mut self, item: String, kind: FollowUpKind, cx: &mut Context<Self>) {
        set_text(&self.board.follow_up_note, &item, cx);
        self.board.follow_up = Some((item, kind));
        self.board.follow_up_error = None;
        cx.notify();
    }

    fn close_follow_up(&mut self, cx: &mut Context<Self>) {
        self.board.follow_up = None;
        self.board.follow_up_error = None;
        cx.notify();
    }

    /// Send the reviewed note to the project manager. Nothing is saved or
    /// scheduled here: the project manager does that in the conversation.
    fn send_follow_up(&mut self, cx: &mut Context<Self>) {
        let Some((item, kind)) = self.board.follow_up.clone() else {
            return;
        };
        let Some(task) = self.board.open.as_deref().and_then(|id| self.task(id)).cloned() else {
            return self.close_follow_up(cx);
        };
        let Some(message) = follow_up_message(kind, &task.title, &read(&self.board.follow_up_note, cx)) else {
            self.board.follow_up_error = Some("Write the note before sending it.".to_owned());
            cx.notify();
            return;
        };
        let Some(chat) = self.chat.as_ref().map(|(_, chat)| chat.clone()) else {
            self.board.follow_up_error =
                Some("Open the project manager's conversation first; the note is sent there.".to_owned());
            cx.notify();
            return;
        };
        chat.update(cx, |chat, cx| chat.send_text(message, cx));
        self.board.follow_ups_sent.push((task.id, item, kind));
        self.close_follow_up(cx);
    }

    /// The follow-up review sheet, rendered last in the screen so it covers it.
    pub(crate) fn render_follow_up_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (item, kind) = self.board.follow_up.clone()?;
        let base = theme().base;
        let ticket = self
            .board
            .open
            .as_deref()
            .and_then(|id| self.task(id))
            .map(|task| task.title.clone())
            .unwrap_or_default();
        let hint = match kind {
            FollowUpKind::Save => "The project manager records it in project memory; it appears under Memory once saved.",
            FollowUpKind::Plan => "The project manager drafts the ticket for your review; nothing is scheduled until you agree.",
        };
        let project = self.project_name();
        let dialog = Dialog::new("task-follow-up-sheet", kind.title())
            .when(!project.is_empty(), |el| el.child(hint_text(project)))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(base.text))
                    .child(kind.heading()),
            )
            .child(div().text_color(color(base.text)).child(item))
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(format!("Source: {ticket} · Implementation handoff")),
            )
            .child(Field::new("Note", self.board.follow_up_note.clone()).hint(hint))
            .children(self.board.follow_up_error.clone().map(Banner::error))
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close_follow_up(cx)))
            .footer(
                Button::new("task-follow-up-cancel", "Cancel")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_follow_up(cx))),
            )
            .footer(
                Button::new("task-follow-up-send", kind.submit())
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send_follow_up(cx))),
            );
        Some(
            div()
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.close_follow_up(cx);
                    }
                }))
                .child(dialog)
                .into_any_element(),
        )
    }

    /// Open a linked reference on its owning surface.
    fn open_link(&mut self, target: LinkTarget, cx: &mut Context<Self>) {
        match target {
            LinkTarget::Task(id) if self.task(&id).is_some() => self.open_task(id, cx),
            LinkTarget::Task(id) => self.links.open_task(&id, cx),
            LinkTarget::Workstream(id) => self.links.open_workstream(&id, cx),
        }
    }

    /// A link that calls back into this screen.
    fn screen_link(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let weak = cx.entity().downgrade();
        link(id, label, move |_, cx| {
            let _ = weak.update(cx, |this, cx| on_click(this, cx));
        })
    }

    pub(super) fn render_task_detail(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let back = self.screen_link("task-detail-back", "← Board", cx, |this, cx| {
            this.board.open = None;
            cx.notify();
        });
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

        let mut meta = detail.meta.clone();
        if !self.project_name().is_empty() {
            meta.insert(0, self.project_name().to_owned());
        }
        let identity = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(24.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(color(base.text))
                    .child(detail.title.clone()),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(meta.join(" · ")),
            );

        let primary = detail.primary.clone().map(|action| match action {
            PrimaryAction::Open { label, url } => link("task-detail-primary", format!("{label} ↗"), move |_, cx| {
                cx.open_url(&url)
            }),
            PrimaryAction::SaveFollowUp => {
                let item = detail.follow_ups.first().cloned().unwrap_or_default();
                self.screen_link("task-detail-primary", "Save to project memory →", cx, move |this, cx| {
                    this.open_follow_up(item.clone(), FollowUpKind::Save, cx)
                })
            }
        });
        let status = div()
            .flex()
            .flex_wrap()
            .items_start()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(StatusDot::new(detail.state.tone().into()))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color(base.text))
                                    .child(detail.status_line.clone()),
                            ),
                    )
                    .children(detail.next.clone().map(|next| {
                        div().text_size(text::small()).text_color(color(base.dim)).child(next)
                    }))
                    .children(detail.note.clone().map(|note| {
                        div().text_size(text::small()).text_color(color(base.dim)).child(note)
                    })),
            )
            .children(primary);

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

        let main = div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .min_w_0()
            .flex_1()
            .child(self.render_brief(&task.id, cx))
            .child(self.render_result(task, &detail, cx))
            .child(self.render_ticket_controls(task, &detail, cx));
        let rail = div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .children(self.render_detail_rail(task, &detail, cx));
        let body = if rail_beside(self.board.viewport_width) {
            div()
                .flex()
                .items_start()
                .gap(px(48.))
                .child(main)
                .child(rail.w(px(RAIL_WIDTH)).flex_none())
        } else {
            div().flex().flex_col().gap(px(28.)).child(main).child(rail)
        };

        screen::tab_body("task-detail")
            .gap(px(20.))
            .px(px(28.))
            .child(div().flex().child(back))
            .child(identity)
            .child(status)
            .children(blockers)
            .child(body)
            .into_any_element()
    }

    /// The brief, as the ticket's own text; a long one folds at a paragraph.
    fn render_brief(&self, task_id: &str, cx: &mut Context<Self>) -> gpui::Div {
        let base = theme().base;
        let brief = &self.board.brief;
        let current = brief.key == task_id;
        let out = block("The brief");
        match brief.value.as_ref().filter(|_| current) {
            Some(Some(text)) => {
                let (shown, folded) = if self.board.brief_expanded {
                    (text.as_str(), false)
                } else {
                    folded_brief(text)
                };
                let expanded = self.board.brief_expanded;
                let cut = folded || expanded;
                out.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .children(markdown::render(shown, "task-detail-brief", &self.links)),
                )
                .when(cut, |el| {
                    el.child(div().flex().child(self.screen_link(
                        "task-detail-brief-toggle",
                        if expanded { "Show less" } else { "Show full brief" },
                        cx,
                        |this, cx| {
                            this.board.brief_expanded = !this.board.brief_expanded;
                            cx.notify();
                        },
                    )))
                })
            }
            Some(None) => out.child(
                div()
                    .text_color(color(base.faint))
                    .child("No brief was written for this ticket."),
            ),
            None => match brief.error.clone().filter(|_| current) {
                Some(error) => {
                    let id = task_id.to_owned();
                    out.child(Banner::error(format!("Could not read the brief: {error}")))
                        .child(div().flex().child(self.screen_link(
                            "task-detail-brief-retry",
                            "Retry",
                            cx,
                            move |this, cx| this.load_brief(id.clone(), cx),
                        )))
                }
                None => out.child(div().text_color(color(base.faint)).child("Loading the brief…")),
            },
        }
    }

    /// The one primary result for the ticket's phase, with an investigation
    /// or discovery panel where the ticket has one.
    fn render_result(&self, task: &ProjectTask, detail: &TaskDetail, cx: &mut Context<Self>) -> gpui::Div {
        let base = theme().base;
        let tone = |t| color(theme().tone(t));
        let result = &detail.result;
        let pull_request = result.pull_request.as_ref().map(|pr| {
            let label = pr.label.clone();
            let line = match pr.url.clone().filter(|u| u.starts_with("https://") || u.starts_with("http://")) {
                Some(url) => link("task-detail-result-pr", format!("{label} ↗"), move |_, cx| cx.open_url(&url)),
                None => div().text_color(color(base.dim)).child(label).into_any_element(),
            };
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
                .child(line)
                .child(div().text_color(tone(pr.checks_tone)).child(pr.checks.clone()))
        });
        block(result.kind.title())
            .children(result.summary.clone().map(|summary| {
                div().text_size(px(15.)).text_color(color(base.text)).child(summary)
            }))
            .children(result.status.clone().map(|(status, t)| {
                div().text_size(text::small()).text_color(tone(t)).child(status)
            }))
            .children(result.empty.map(|empty| div().text_color(color(base.faint)).child(empty)))
            .children(self.render_gallery(&result.screenshots, cx))
            .children(result.visual_note.clone().map(|(note, t)| {
                div().text_size(text::small()).text_color(tone(t)).child(note)
            }))
            .children(pull_request)
            .children(result.changes.clone().map(|(changes, t)| {
                div().text_size(text::small()).text_color(tone(t)).child(changes)
            }))
            .children(super::investigation::render_investigation(task))
            .children(self.render_discovery(task, cx))
    }

    /// The ticket's own controls, which the design leaves to existing
    /// surfaces: its worker, design gate, checks, moves and run history.
    fn render_ticket_controls(&self, task: &ProjectTask, detail: &TaskDetail, cx: &mut Context<Self>) -> gpui::Div {
        let base = theme().base;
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
                    .when_some(run.harness.clone(), |el, harness| {
                        el.child(div().text_color(color(base.dim)).child(harness))
                    })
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
                                format!("Show {hidden} earlier run{}", if hidden == 1 { "" } else { "s" })
                            },
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.board.runs_expanded = !this.board.runs_expanded;
                            cx.notify();
                        })),
                    ),
                )
            });
        block("Work on this ticket")
            .gap(px(18.))
            .children((task.kind == "feature").then(|| self.render_task_worker(task, cx)))
            .children(self.render_design_skip(task, cx))
            .children(checks)
            .child(self.render_detail_actions(task, detail, cx))
            .child(runs)
    }

    /// The rail, in the design's order: Follow-ups, Linked work, Recent
    /// activity. Each says plainly when it has nothing yet.
    fn render_detail_rail(&self, task: &ProjectTask, detail: &TaskDetail, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let base = theme().base;
        let tone = |t| color(theme().tone(t));
        let faint = |label: &'static str| div().text_color(color(base.faint)).child(label);
        let small = |label: String| div().text_size(text::small()).text_color(color(base.dim)).child(label);

        let mut follow_ups = block("Follow-ups");
        if detail.follow_ups.is_empty() {
            follow_ups = follow_ups.child(faint("None left by the engineer."));
        }
        for (index, item) in detail.follow_ups.iter().enumerate() {
            let sent: Vec<FollowUpKind> = self
                .board
                .follow_ups_sent
                .iter()
                .filter(|(id, sent, _)| *id == task.id && sent == item)
                .map(|(_, _, kind)| *kind)
                .collect();
            let mut entry = div().flex().flex_col().gap(px(6.)).child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color(base.text))
                    .child(item.clone()),
            );
            for kind in [FollowUpKind::Save, FollowUpKind::Plan] {
                entry = if sent.contains(&kind) {
                    entry.child(div().text_size(text::small()).text_color(tone(Tone::Green)).child(kind.sent()))
                } else {
                    let item = item.clone();
                    entry.child(div().flex().child(self.screen_link(
                        SharedString::from(format!("task-detail-follow-up-{index}-{kind:?}")),
                        format!("{} →", kind.title()),
                        cx,
                        move |this, cx| this.open_follow_up(item.clone(), kind, cx),
                    )))
                };
            }
            follow_ups = follow_ups.child(entry);
        }
        follow_ups = follow_ups
            .when(!detail.follow_ups.is_empty(), |el| {
                el.child(small(
                    "Recommendations, not blockers. Review the note before it is sent.".to_owned(),
                ))
            })
            .when(detail.memory_link, |el| {
                el.child(div().flex().child(self.screen_link(
                    "task-detail-memory",
                    "Open saved project memory ↗",
                    cx,
                    |this, cx| this.set_tab(crate::PlanningTab::Memory, cx),
                )))
            });

        let open_link = |id: String, title: String, target: Option<LinkTarget>, cx: &mut Context<Self>| match target {
            Some(target) => self.screen_link(SharedString::from(id), format!("{title} ↗"), cx, move |this, cx| {
                this.open_link(target.clone(), cx)
            }),
            None => div().text_color(color(base.text)).child(title).into_any_element(),
        };
        let mut linked = block("Linked work");
        let (designs, streams): (Vec<_>, Vec<_>) = detail.linked.iter().enumerate().partition(|(_, w)| !w.is_workstream);
        if designs.is_empty() && streams.is_empty() {
            linked = linked.child(faint("No design or workstreams yet."));
        }
        for (index, work) in designs {
            linked = linked.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(small("Design".to_owned()))
                    .child(open_link(format!("task-detail-linked-{index}"), work.title.clone(), work.open.clone(), cx))
                    .child(div().text_size(text::small()).text_color(tone(work.tone)).child(work.status.clone())),
            );
        }
        if !streams.is_empty() {
            linked = linked.child(small(format!("Workstreams · {}", streams.len())));
        }
        for (index, work) in streams {
            let mut entry = div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .pt(px(10.))
                .border_t_1()
                .border_color(color(base.line))
                .child(open_link(format!("task-detail-linked-{index}"), work.title.clone(), work.open.clone(), cx))
                .child(div().text_size(text::small()).text_color(tone(work.tone)).child(work.status.clone()));
            entry = match &work.pull_request {
                Some(pr) => {
                    let label = pr.label.clone();
                    let line = match pr.url.clone().filter(|u| u.starts_with("https://") || u.starts_with("http://")) {
                        Some(url) => link(
                            SharedString::from(format!("task-detail-pr-{index}")),
                            format!("{label} ↗"),
                            move |_, cx| cx.open_url(&url),
                        ),
                        None => div().text_color(color(base.dim)).child(label).into_any_element(),
                    };
                    entry
                        .child(div().flex().child(line))
                        .child(div().text_size(text::small()).text_color(tone(pr.checks_tone)).child(pr.checks.clone()))
                }
                None => entry.child(small("No PR yet · Checks unavailable".to_owned())),
            };
            linked = linked.child(entry);
        }

        let mut activity = block("Recent activity");
        if detail.activity.is_empty() {
            activity = activity.child(faint("Nothing has happened on this ticket yet."));
        }
        activity = activity.children(detail.activity.iter().map(|line| {
            div()
                .flex()
                .gap(px(10.))
                .text_size(text::small())
                .child(div().w(px(84.)).flex_none().text_color(color(base.dim)).child(line.age.clone()))
                .child(div().min_w_0().flex_1().text_color(color(base.text)).child(line.text.clone()))
        }));

        vec![follow_ups, linked, activity]
    }

    /// The result's screenshots as a row of previews, as many as the width
    /// holds, with Earlier/More and the range. Nothing attached means no
    /// gallery at all; one image hides the controls.
    fn render_gallery(&self, shots: &[AttachmentRef], cx: &mut Context<Self>) -> Option<gpui::Div> {
        if shots.is_empty() {
            return None;
        }
        let base = theme().base;
        let visible = gallery_visible(self.board.viewport_width);
        let window = GalleryWindow::new(self.board.gallery_first, shots.len(), visible);
        let step = |cx: &mut Context<Self>, forward: bool, id: &'static str, label: &'static str, enabled: bool| {
            let first = if forward {
                window.start + 1
            } else {
                window.start.saturating_sub(1)
            };
            let el = div().id(id).min_h(px(32.)).flex().items_center().child(label);
            if enabled {
                el.cursor_pointer()
                    .text_color(color(base.accent))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.board.gallery_first = first;
                        cx.notify();
                    }))
            } else {
                el.text_color(color(base.faint))
            }
        };
        let previews = (window.start..window.end).map(|ix| {
            let picture = images::attachment(&shots[ix].id, cx);
            let (all, weak) = (shots.to_vec(), cx.entity().downgrade());
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(thumbnail(
                    SharedString::from(format!("task-detail-shot-{ix}")),
                    &picture,
                    280.,
                    180.,
                    move |_: &ClickEvent, _, cx| {
                        let _ = weak.update(cx, |this, cx| this.open_viewer(all.clone(), ix, cx));
                    },
                ))
                .child(
                    div()
                        .max_w(px(280.))
                        .text_size(text::small())
                        .text_color(color(base.text))
                        .child(shots[ix].title().to_owned()),
                )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(div().flex().items_start().gap(px(16.)).overflow_hidden().children(previews))
                .when(window.scrolls(), |el| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(step(cx, false, "task-detail-shots-prev", "← Earlier screenshots", window.can_previous()))
                            .child(div().text_size(text::small()).text_color(color(base.dim)).child(window.range()))
                            .child(step(cx, true, "task-detail-shots-next", "More screenshots →", window.can_next())),
                    )
                }),
        )
    }

    fn open_viewer(
        &mut self,
        images: Vec<autopilot_shared::images::AttachmentRef>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if index < images.len() {
            self.board.viewer = Some((images, index));
            self.board.focus_viewer = true;
            cx.notify();
        }
    }

    fn close_viewer(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        self.board.viewer = None;
        if let Some(back) = self.board.return_focus.take() {
            window.focus(&back);
        }
        cx.notify();
    }

    /// The full-size viewer, rendered last; focus moves in on open and back
    /// where it was on close, and the gallery keeps its scroll position.
    pub(crate) fn render_viewer(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<ImageViewer> {
        let (images, index) = self.board.viewer.clone()?;
        if std::mem::take(&mut self.board.focus_viewer)
            && !self.board.viewer_focus.is_focused(window)
        {
            self.board.return_focus = window.focused(cx);
            window.focus(&self.board.viewer_focus);
        }
        let weak = cx.entity().downgrade();
        let (close, show) = (weak.clone(), weak);
        Some(ImageViewer::new(
            images,
            index,
            self.board.viewer_focus.clone(),
            move |window, cx| {
                let _ = close.update(cx, |this, cx| this.close_viewer(window, cx));
            },
            move |index, _, cx| {
                let _ = show.update(cx, |this, cx| {
                    if let Some((_, shown)) = this.board.viewer.as_mut() {
                        *shown = index;
                        cx.notify();
                    }
                });
            },
        ))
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
