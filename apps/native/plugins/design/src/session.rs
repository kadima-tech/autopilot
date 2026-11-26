//! The session strip above the Design screen's tab body, and the dialog that
//! changes the next iteration's breadth. The strip is persistent across tabs:
//! it shows the funnel stage, the requested/produced counts, what carried
//! forward and whether a prototype is actually clickable.

use super::DesignScreen;
use autopilot_kit::cards::hint;
use autopilot_kit::screen;
use autopilot_chat::Outcome;
use autopilot_shared::api::{run_command, ApiClient, ApiResult};
use autopilot_shared::design::{
    carried_forward_label, count_label, count_payload, prototype_payload, prototype_state_label, with_selected_harness,
    prototype_tone, selection_payload, session_stage_label, DesignOption, DesignReview, DesignTab,
};
use autopilot_shared::present::{plural, Tone};
use autopilot_shared::projects::new_design::count_choices;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Button, Dialog, Field, Pill, Select, Tag};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, EventEmitter, SharedString, Window,
};

/// Count choices, matching the contract's 1..8 range.
const COUNTS: [i64; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

pub(super) enum NextRequestEvent {
    Close,
    Apply(i64),
}

/// The next-request dialog. It edits only unstarted work: the copy says so and
/// the parent refuses it while a run is in flight or the review is handed off.
pub(super) struct NextRequestDialog {
    requested: i64,
    produced: i64,
    iteration: i64,
    count: i64,
}

impl EventEmitter<NextRequestEvent> for NextRequestDialog {}

impl NextRequestDialog {
    pub(super) fn new(review: &DesignReview) -> Self {
        let session = review.session();
        Self {
            requested: session.requested_count.max(1),
            produced: session.produced_count,
            iteration: session.iteration,
            count: session.requested_count.max(1),
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(NextRequestEvent::Close);
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        cx.emit(NextRequestEvent::Apply(self.count));
    }
}

impl Render for NextRequestDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = COUNTS.iter().position(|count| *count == self.count);
        let options: Vec<SharedString> = count_choices().into_iter().map(Into::into).collect();
        let counts = COUNTS;
        let select = Select::new("next-request-count")
            .options(options)
            .selected(selected)
            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(count) = counts.get(*ix) {
                    this.count = *count;
                    cx.notify();
                }
            }));
        let iteration = if self.iteration > 0 {
            format!(
                "Iteration {} produced {} direction{}.",
                self.iteration,
                self.produced,
                plural(self.produced)
            )
        } else {
            "No directions have been produced yet.".to_owned()
        };
        Dialog::new("next-request-dialog", "Next design iteration")
            .width(520.)
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)))
            .child(hint_text(
                "This changes how many directions the next Directions run asks for. Earlier sets, their keep/discard decisions and any approved artifact are unchanged.",
            ))
            .child(hint_text(iteration))
            .child(hint_text(format!(
                "Currently requested: {} · produced by the latest set: {}",
                self.requested, self.produced
            )))
            .child(Field::new("Directions to produce", select))
            .child(hint_text(
                "The produced count can be lower when the honest answer is narrower; the session shows both numbers instead of hiding the difference.",
            ))
            .footer(
                Button::new("next-request-cancel", "Cancel")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("next-request-apply", format!("Ask for {}", self.count))
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.apply(cx))),
            )
    }
}

impl DesignScreen {
    /// The persistent session strip: stage rail, counts, carry-forward and the
    /// prototype's honest state. It sits above the one tab body on every tab.
    pub(super) fn render_session(
        &self,
        review: Option<&DesignReview>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(review) = review else {
            return div()
                .flex_none()
                .px(px(20.))
                .py(px(8.))
                .border_b_1()
                .border_color(color(theme().base.line_soft))
                .child(hint("Loading the design session…"))
                .into_any_element();
        };
        let base = theme().base;
        let session = review.session();
        let stages = ["explore", "select", "prototype"];
        let current = stages
            .iter()
            .position(|stage| *stage == session.stage)
            .unwrap_or(0);
        let rail: Vec<AnyElement> = stages
            .iter()
            .enumerate()
            .flat_map(|(ix, stage)| {
                let status = if ix < current {
                    "done"
                } else if ix == current {
                    "accent"
                } else {
                    "idle"
                };
                let mut parts =
                    vec![Pill::new(status, session_stage_label(stage)).into_any_element()];
                if ix + 1 < stages.len() {
                    parts.push(
                        div()
                            .text_color(color(base.faint))
                            .child("›")
                            .into_any_element(),
                    );
                }
                parts
            })
            .collect();
        let prototype = review.prototype();
        let prototype_label = prototype_state_label(&prototype.state);
        let prototype_status = match prototype_tone(&prototype.state) {
            Tone::Green => "done",
            Tone::Red => "failed",
            Tone::Amber => "needs_action",
            _ => "idle",
        };
        let can_count = review.can_change_count();
        let change = cx.listener(|this, _: &ClickEvent, window, cx| this.show_request(window, cx));
        let open_spec =
            cx.listener(|this, _: &ClickEvent, _, cx| this.set_tab(DesignTab::Spec, cx));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(20.))
            .py(px(8.))
            .border_b_1()
            .border_color(color(base.line_soft))
            .bg(color(base.panel))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .children(rail)
                    .child(div().flex_1())
                    .child(
                        Button::new("session-change-count", "Change count")
                            .disabled(!can_count)
                            .on_click(change),
                    )
                    .child(
                        Button::new("session-open-prototype", "Open prototype")
                            .disabled(prototype.state != "available")
                            .on_click(open_spec),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(Tag::new(count_label(review)))
                    .child(Pill::new(prototype_status, prototype_label))
                    .when_some(
                        prototype
                            .direction_name
                            .clone()
                            .or(prototype.direction_id.clone()),
                        |el, direction| {
                            el.child(hint(format!(
                                "for {direction}{}{}",
                                prototype
                                    .iteration
                                    .map(|iteration| format!(" · iteration {iteration}"))
                                    .unwrap_or_default(),
                                if prototype.clickable {
                                    " · clickable"
                                } else {
                                    ""
                                }
                            )))
                        },
                    )
                    .child(div().flex_1())
                    .child(hint(carried_forward_label(review))),
            )
            .when_some(prototype.reason.clone(), |el, reason| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(if prototype.state == "broken" {
                            base.red
                        } else {
                            base.dim
                        }))
                        .child(reason),
                )
            })
            .into_any_element()
    }

    pub(super) fn show_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.request.is_some() {
            return;
        }
        let Some(review) = self.open.as_ref().and_then(|open| open.review.clone()) else {
            return;
        };
        if !review.can_change_count() {
            self.pick_error = Some(
                "The requested count can change only while no stage is running and before handoff."
                    .to_owned(),
            );
            cx.notify();
            return;
        }
        let _ = window;
        let dialog = cx.new(|_| NextRequestDialog::new(&review));
        let subscription = cx.subscribe(&dialog, |this, _, event: &NextRequestEvent, cx| {
            match event {
                NextRequestEvent::Close => this.request = None,
                NextRequestEvent::Apply(count) => {
                    this.request = None;
                    this.apply_count(*count, cx);
                }
            }
            cx.notify();
        });
        self.request = Some((dialog, subscription));
        cx.notify();
    }

    fn apply_count(&mut self, count: i64, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let payload = count_payload(&open.id, count);
        let source = open.chat.read(cx).source().clone();
        self.pick_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client: ApiClient| Ok(command(&client, "design.count.set", payload)),
            move |this, result: ApiResult<Outcome>, cx| {
                source.update(cx, |source, cx| source.refresh(cx));
                this.load(cx);
                if let Err(error) = flatten(result) {
                    this.pick_error = Some(error);
                }
            },
        );
    }

    /// Keep or discard one direction. The decision is separate from Choose: it
    /// records what carries forward and never approves an artifact.
    pub(super) fn select_direction(
        &mut self,
        option: &DesignOption,
        decision: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        if self.selection_pending.is_some() || !open.review.as_ref().is_some_and(|r| r.can_select())
        {
            return;
        }
        let payload = selection_payload(&open.id, &option.id, decision);
        let source = open.chat.read(cx).source().clone();
        self.selection_pending = Some(option.id.clone());
        self.pick_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client: ApiClient| Ok(command(&client, "design.direction.decide", payload)),
            move |this, result: ApiResult<Outcome>, cx| {
                this.selection_pending = None;
                source.update(cx, |source, cx| source.refresh(cx));
                this.load(cx);
                if let Err(error) = flatten(result) {
                    this.pick_error = Some(error);
                }
            },
        );
    }

    /// Build a clickable prototype for a kept direction. G2 is recorded if it
    /// is still pending; G3 and handoff remain the reviewer's decision.
    pub(super) fn build_prototype(&mut self, option: &DesignOption, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        if self.picking.is_some() {
            return;
        }
        let harness = match open.chat.read(cx).selected_harness(cx) {
            Ok(harness) => harness,
            Err(message) => {
                self.pick_error = Some(message);
                cx.notify();
                return;
            }
        };
        let payload = with_selected_harness(prototype_payload(&open.id, &option.id), &harness);
        let source = open.chat.read(cx).source().clone();
        self.picking = Some(option.id.clone());
        self.pick_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client: ApiClient| Ok(command(&client, "design.prototype.run", payload)),
            move |this, result: ApiResult<Outcome>, cx| {
                this.picking = None;
                source.update(cx, |source, cx| source.refresh(cx));
                this.load(cx);
                match flatten(result) {
                    Ok(()) => this.set_tab(DesignTab::Spec, cx),
                    Err(error) => this.pick_error = Some(error),
                }
            },
        );
    }
}

/// The command helper shared by the session actions.
fn command(client: &ApiClient, kind: &str, payload: serde_json::Value) -> Outcome {
    run_command(
        client,
        kind,
        payload,
        "The design session could not be updated.",
    )
    .map(|_| None)
}

fn flatten(result: ApiResult<Outcome>) -> Result<(), String> {
    match result {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(error),
        Err(error) => Err(error.message()),
    }
}
