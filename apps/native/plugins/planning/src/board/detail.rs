//! The task details page: one column, in the order the design settles —
//! identity, what waits on you, live state, evidence, actions, then the
//! run history folded away. A single wrapping column reads the same at
//! desktop and narrow widths.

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
use autopilot_shared::planning::task_detail::{task_detail, TaskDetail};
use autopilot_shared::present::now_seconds;
use autopilot_shared::images::{gallery_visible, GalleryWindow};
use autopilot_ui::harness_picker;
use autopilot_ui::image_viewer::ImageViewer;
use autopilot_ui::images::{self, thumbnail};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, EmptyNote, HarnessPicker, StatusDot, Tag};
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
        self.prime_worker(&id, cx);
        self.board.open = Some(id);
        self.board.runs_expanded = false;
        self.board.gallery_first = 0;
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

        let gallery = self.render_gallery(&detail, cx);
        let rail = self.render_detail_rail(&detail, cx);

        screen::tab_body("task-detail")
            .gap(px(16.))
            .child(div().flex().child(back))
            .child(identity)
            .children(detail.next.clone().map(|next| {
                div().text_color(color(base.dim)).child(next)
            }))
            .children((task.kind == "feature").then(|| self.render_task_worker(task, cx)))
            .children(blockers)
            .children(design_gate)
            .child(
                section("Now")
                    .child(div().text_color(color(base.text)).child(detail.now.clone()))
                    .children(super::investigation::render_investigation(task))
                    .children(self.render_discovery(task, cx)),
            )
            .child(evidence)
            .children(gallery)
            .children(checks)
            .child(actions)
            .child(runs)
            .children(rail)
            .into_any_element()
    }

    /// The rail the design settles: Follow-ups, Linked work, Recent activity.
    /// A section with nothing to say is left out rather than shown empty.
    fn render_detail_rail(&self, detail: &TaskDetail, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let base = theme().base;
        let tone = |t| color(theme().tone(t));
        let mut rail = Vec::new();

        if !detail.follow_ups.is_empty() {
            rail.push(
                section("Follow-ups")
                    .children(detail.follow_ups.iter().map(|item| {
                        div().text_color(color(base.text)).child(format!("• {item}"))
                    }))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child("Recommendations from the engineer, not blockers. Ask the project manager to plan one."),
                    ),
            );
        }

        if !detail.linked.is_empty() {
            rail.push(
                section("Linked work").children(detail.linked.iter().enumerate().map(
                    |(index, work)| {
                        let mut entry = div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(StatusDot::new(work.tone.into()))
                                    .child(div().min_w_0().flex_1().child(work.title.clone()))
                                    .child(div().text_color(color(base.dim)).child(work.status.clone())),
                            );
                        match (&work.pull_request, work.is_workstream) {
                            (Some(pr), _) => {
                                let link = pr.url.clone().filter(|u| u.starts_with("https://") || u.starts_with("http://"));
                                let label = if link.is_some() { format!("{} ↗", pr.label) } else { pr.label.clone() };
                                let line = div()
                                    .id(SharedString::from(format!("task-detail-pr-{index}")))
                                    .pl(px(14.))
                                    .text_color(color(base.accent))
                                    .child(label);
                                entry = entry.child(match link {
                                    Some(url) => line.cursor_pointer().on_click(cx.listener(
                                        move |_, _: &ClickEvent, _, cx| cx.open_url(&url),
                                    )),
                                    None => line,
                                });
                                entry = entry.child(
                                    div().pl(px(14.)).text_color(tone(pr.checks_tone)).child(pr.checks.clone()),
                                );
                            }
                            (None, true) => {
                                entry = entry.child(
                                    div().pl(px(14.)).text_color(color(base.faint)).child("No PR yet · Checks unavailable"),
                                );
                            }
                            (None, false) => {}
                        }
                        entry
                    },
                )),
            );
        }

        if !detail.activity.is_empty() {
            rail.push(section("Recent activity").children(detail.activity.iter().map(|line| {
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().w(px(96.)).flex_none().text_color(color(base.dim)).child(line.age.clone()))
                    .child(div().min_w_0().flex_1().child(line.text.clone()))
            })));
        }
        if detail.memory_link {
            rail.push(
                section("Memory").child(
                    div()
                        .id("task-detail-memory")
                        .text_color(color(base.accent))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.set_tab(crate::PlanningTab::Memory, cx)
                        }))
                        .child("Open saved project memory ↗"),
                ),
            );
        }
        rail
    }

    /// The result's screenshots as a row of previews, as many as the width
    /// holds, with a range and previous/next. Nothing attached means no
    /// gallery at all; one image hides the controls.
    fn render_gallery(&self, detail: &TaskDetail, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let shots = &detail.screenshots;
        if shots.is_empty() {
            return None;
        }
        let base = theme().base;
        let visible = gallery_visible(self.board.viewport_width);
        let window = GalleryWindow::new(self.board.gallery_first, shots.len(), visible);
        let step = |cx: &mut Context<Self>, forward: bool, id: &'static str, glyph: &'static str, enabled: bool| {
            let first = if forward {
                window.start + 1
            } else {
                window.start.saturating_sub(1)
            };
            let el = div()
                .id(id)
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .border_1()
                .border_color(color(base.line))
                .child(glyph);
            if enabled {
                el.cursor_pointer()
                    .text_color(color(base.text))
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
            let (all, weak) = (shots.clone(), cx.entity().downgrade());
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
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
                        .text_color(color(base.dim))
                        .child(shots[ix].title().to_owned()),
                )
        });
        Some(
            section("Screenshots")
                .child(div().flex().items_start().gap(px(8.)).children(previews))
                .when(window.scrolls(), |el| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(step(cx, false, "task-detail-shots-prev", "←", window.can_previous()))
                            .child(div().text_color(color(base.dim)).child(window.range()))
                            .child(step(cx, true, "task-detail-shots-next", "→", window.can_next())),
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
