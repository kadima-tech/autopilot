//! The command inspector beside a finished ticket's Activity: the run, build
//! and test steps of the work, each with its command, where it runs and what
//! the worker established, and a control that runs it on this machine and
//! shows the live output. A step the worker did not run is marked unverified;
//! a failing step shows its real output and claims nothing.

use crate::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::checks;
use autopilot_shared::verify::{StepLog, StepsReply, VerifyStep};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{code_block, hint_text, mono, Banner, Button, CheckRow, Dialog, EmptyNote};
use gpui::{
    div, prelude::*, px, ClickEvent, Context, FontWeight, IntoElement, Render,
    SharedString, Window,
};
use std::collections::BTreeMap;
use std::time::Duration;

/// How often a running step's output is read.
const POLL: Duration = Duration::from_millis(500);
/// Lines of a step's output kept on screen.
const LOG_LINES: usize = 200;

enum Load {
    Idle,
    Loading,
    Ready(StepsReply),
    Failed(String),
}

pub struct VerifyInspector {
    client: ApiClient,
    workstream_id: String,
    load: Load,
    selected: String,
    logs: BTreeMap<String, StepLog>,
    /// The step whose start request is in flight.
    starting: Option<String>,
    /// The step waiting for the user's confirmation.
    confirming: Option<String>,
    error: Option<String>,
}

impl VerifyInspector {
    pub fn new(client: ApiClient) -> Self {
        Self {
            client,
            workstream_id: String::new(),
            load: Load::Idle,
            selected: String::new(),
            logs: BTreeMap::new(),
            starting: None,
            confirming: None,
            error: None,
        }
    }

    /// Point the inspector at a workstream. The same work keeps its steps and
    /// output; other work starts clean. `refresh` reads the steps again.
    pub fn show(&mut self, workstream_id: &str, refresh: bool, cx: &mut Context<Self>) {
        let changed = self.workstream_id != workstream_id;
        if changed {
            self.workstream_id = workstream_id.to_owned();
            self.load = Load::Idle;
            self.selected.clear();
            self.logs.clear();
            self.starting = None;
            self.confirming = None;
            self.error = None;
        }
        if changed || refresh || matches!(self.load, Load::Idle) {
            self.reload(cx);
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        if matches!(self.load, Load::Loading) {
            return;
        }
        self.load = Load::Loading;
        let id = self.workstream_id.clone();
        let request_id = id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.verify_steps(&request_id),
            move |this, result, _| {
                if this.workstream_id != id {
                    return;
                }
                this.load = match result {
                    Ok(reply) => {
                        if !reply.steps.iter().any(|step| step.id == this.selected) {
                            this.selected = reply
                                .steps
                                .first()
                                .map(|step| step.id.clone())
                                .unwrap_or_default();
                        }
                        Load::Ready(reply)
                    }
                    Err(error) => Load::Failed(error.to_string()),
                };
            },
        );
        cx.notify();
    }

    fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.selected = id.to_owned();
        self.confirming = None;
        cx.notify();
    }

    /// Run a step, after confirming one that is long-running or destructive.
    fn request_run(&mut self, step: &VerifyStep, cx: &mut Context<Self>) {
        if step.confirm.is_some() {
            self.confirming = Some(step.id.clone());
            cx.notify();
        } else {
            self.start(&step.id, cx);
        }
    }

    fn start(&mut self, step_id: &str, cx: &mut Context<Self>) {
        self.confirming = None;
        if self.starting.is_some() || self.workstream_id.is_empty() {
            return;
        }
        self.starting = Some(step_id.to_owned());
        self.error = None;
        let (id, step) = (self.workstream_id.clone(), step_id.to_owned());
        let (request_id, request_step) = (id.clone(), step.clone());
        screen::fetch(
            &self.client,
            cx,
            move |client| client.start_step(&request_id, &request_step),
            move |this, result, cx| {
                if this.workstream_id != id {
                    return;
                }
                this.starting = None;
                match result {
                    Ok(run) => {
                        this.logs.insert(step.clone(), StepLog::started(run));
                        this.poll(step, cx);
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
            },
        );
        cx.notify();
    }

    /// Read a running step's output until it finishes.
    fn poll(&mut self, step_id: String, cx: &mut Context<Self>) {
        let Some(log) = self.logs.get(&step_id) else {
            return;
        };
        let (run_id, run_marker, after) = (log.run.id.clone(), log.run.id.clone(), log.next);
        let (workstream, client) = (self.workstream_id.clone(), self.client.clone());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(POLL).await;
            let result = cx
                .background_executor()
                .spawn(async move { client.step_output(&run_id, after) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.workstream_id != workstream {
                    return;
                }
                let Some(log) = this
                    .logs
                    .get_mut(&step_id)
                    .filter(|log| log.run.id == run_marker)
                else {
                    return;
                };
                match result {
                    Ok(reply) => log.apply(reply),
                    Err(_) => log.lose(),
                }
                let busy = log.run.is_busy();
                if busy {
                    this.poll(step_id, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop(&mut self, step_id: &str, cx: &mut Context<Self>) {
        let Some(log) = self.logs.get_mut(step_id) else {
            return;
        };
        log.run.status = "stopping".to_owned();
        let run_id = log.run.id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.stop_step(&run_id),
            move |this, result, _| {
                if let Err(error) = result {
                    this.error = Some(error.to_string());
                }
            },
        );
        cx.notify();
    }

    fn render_step(
        &self,
        reply: &StepsReply,
        step: &VerifyStep,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let base = theme().base;
        let log = self.logs.get(&step.id);
        let busy = log.is_some_and(|log| log.run.is_busy());
        let unavailable = reply.unavailable.is_some();
        let (run_id, stop_id, confirm_step) = (step.id.clone(), step.id.clone(), step.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(step.name.clone()),
                    )
                    .child(hint_text(format!("{} · {}", step.group, step.source))),
            )
            .child(hint_text("Command"))
            .child(code_block(step.command.clone()))
            .child(hint_text("Runs in"))
            .child(mono(format!("This machine · {}", reply.directory(step))))
            // Where it stands is the step's row above; a local failure also
            // says what it means.
            .when(
                log.is_some_and(|log| matches!(log.run.status.as_str(), "failed" | "error")),
                |el| {
                    el.child(
                        div()
                            .text_size(text::control())
                            .text_color(color(base.red))
                            .child("The application is not confirmed working."),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        Button::new(
                            SharedString::from(format!("verify-run-{}", step.id)),
                            "Run locally",
                        )
                        .primary()
                        .pending(self.starting.as_deref() == Some(step.id.as_str()))
                        .disabled(busy || unavailable || self.starting.is_some())
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.request_run(&confirm_step, cx);
                            },
                        )),
                    )
                    .when(busy, |el| {
                        el.child(
                            Button::new(
                                SharedString::from(format!("verify-stop-{run_id}")),
                                "Stop",
                            )
                            .danger()
                            .disabled(log.is_some_and(|log| log.run.status == "stopping"))
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.stop(&stop_id, cx);
                                },
                            )),
                        )
                    }),
            )
            .children(log.filter(|log| !log.text.is_empty()).map(|log| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(hint_text(format!("Local output · {}", step.name)))
                    .child(
                        div()
                            .id("verify-output")
                            .max_h(px(260.))
                            .overflow_y_scroll()
                            .child(code_block(log.tail(LOG_LINES))),
                    )
            }))
    }
}

impl Render for VerifyInspector {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let head = div()
            .font_weight(FontWeight::SEMIBOLD)
            .child("Verify locally");
        let body =
            match &self.load {
                Load::Idle | Load::Loading => div().child(EmptyNote::new("Loading commands…")),
                Load::Failed(error) => div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(Banner::error(format!(
                        "Could not load the commands: {error}"
                    )))
                    .child(
                        Button::new("verify-retry", "Try again")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.reload(cx))),
                    ),
                Load::Ready(reply) if reply.steps.is_empty() => div().child(EmptyNote::new(
                    "This run received no configured commands and the worker supplied none.",
                )),
                Load::Ready(reply) => {
                    let selected = reply
                        .steps
                        .iter()
                        .find(|step| step.id == self.selected)
                        .or(reply.steps.first());
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .children(reply.unavailable.clone().map(|why| Banner::warning(why)))
                        .child(div().flex().flex_col().gap(px(6.)).children(
                            reply.steps.iter().map(|step| {
                                let id = step.id.clone();
                                let active = selected.is_some_and(|s| s.id == step.id);
                                let run = self.logs.get(&step.id).map(|log| &log.run);
                                let state = checks::step_state(step, run);
                                let row = CheckRow::new(
                                    SharedString::from(format!("verify-step-{}", step.id)),
                                    state,
                                    step.name.clone(),
                                )
                                .detail(format!("{} · {}", step.group, checks::step_detail(step, run)))
                                .selected(active)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.select(&id, cx)
                                }));
                                if !state.retryable() {
                                    return row;
                                }
                                let retry = step.clone();
                                row.action(
                                    Button::new(
                                        SharedString::from(format!("verify-retry-{}", step.id)),
                                        "Retry",
                                    )
                                    .disabled(reply.unavailable.is_some() || self.starting.is_some())
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.select(&retry.id, cx);
                                        this.request_run(&retry, cx);
                                    })),
                                )
                            }),
                        ))
                        .children(selected.map(|step| self.render_step(reply, step, cx)))
                }
            };
        let confirm =
            self.confirming.as_ref().and_then(|id| match &self.load {
                Load::Ready(reply) => reply.steps.iter().find(|step| &step.id == id).map(|step| {
                    let (start_id, reply_dir) = (step.id.clone(), reply.directory(step));
                    Dialog::new("verify-confirm", "Start local attempt?")
                        .width(450.)
                        .on_close(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.confirming = None;
                            cx.notify();
                        }))
                        .child(div().child(step.confirm.clone().unwrap_or_default()))
                        .child(code_block(step.command.clone()))
                        .child(mono(format!("This machine · {reply_dir}")))
                        .footer(Button::new("verify-confirm-cancel", "Cancel").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.confirming = None;
                                cx.notify();
                            }),
                        ))
                        .footer(
                            Button::new("verify-confirm-run", "Run locally")
                                .primary()
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.start(&start_id, cx);
                                })),
                        )
                }),
                _ => None,
            });
        div()
            .id("verify-inspector")
            // Shrinks before the work beside it does, down to a readable width.
            .flex_shrink()
            .w(px(400.))
            .min_w(px(280.))
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(14.))
            .border_l_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(head)
            .child(match &self.load {
                Load::Ready(reply) if !reply.checkout.is_empty() => {
                    hint_text(format!("This machine · {}", reply.checkout))
                }
                _ => hint_text("This machine"),
            })
            .child(body)
            .children(confirm)
            .children(self.error.clone().map(Banner::error))
    }
}
