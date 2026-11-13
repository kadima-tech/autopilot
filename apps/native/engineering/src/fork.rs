//! "Continue in a new workstream": the web's fork dialog in `DetailPane.tsx`,
//! with the harness choice made per harness instance (account). It posts
//! `workstream.forkTranscript`; the host selects the workstream it returns.

use crate::projects::run_command;
use crate::screen;
use autopilot_shared::api::{ApiClient, Harness, Project, Workstream};
use autopilot_shared::projects::fork::{ForkChoice, ForkDraft, FALLBACK_ERROR, NOTE, TITLE};
use autopilot_shared::projects::harness::{normalize_model, refresh_models_payload, HarnessPolicy};
use autopilot_shared::projects::new_task::{
    created_workstream, picker_notes, picker_options, picker_refresh_label, NoteTone, SCRIPTED,
    SCRIPTED_HINT,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Button, Dialog, Field, Select};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, EventEmitter, Window};
use serde_json::json;

pub enum ForkEvent {
    Close,
    /// A model list was re-read; the host reloads the harnesses.
    Refresh,
    Forked(Option<String>),
}

pub struct ForkDialog {
    client: ApiClient,
    workstream: Workstream,
    harnesses: Vec<Harness>,
    policy: HarnessPolicy,
    draft: ForkDraft,
    busy: bool,
    error: Option<String>,
    refreshing: bool,
}

impl EventEmitter<ForkEvent> for ForkDialog {}

impl ForkDialog {
    pub fn new(
        client: ApiClient,
        workstream: Workstream,
        project: Option<&Project>,
        harnesses: Vec<Harness>,
    ) -> Self {
        Self {
            client,
            draft: ForkDraft::new(&workstream),
            policy: project
                .map(|p| HarnessPolicy::read(&p.configuration))
                .unwrap_or_default(),
            workstream,
            harnesses,
            busy: false,
            error: None,
            refreshing: false,
        }
    }

    pub fn set_harnesses(&mut self, harnesses: Vec<Harness>, cx: &mut Context<Self>) {
        self.harnesses = harnesses;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.busy {
            cx.emit(ForkEvent::Close);
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let payload = match self.draft.payload(&self.harnesses, &self.policy) {
            Ok(payload) => payload,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "workstream.forkTranscript",
                    payload,
                    FALLBACK_ERROR,
                ))
            },
            |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(Ok(result)) => {
                        cx.emit(ForkEvent::Forked(created_workstream(result.as_ref())))
                    }
                    Ok(Err(error)) => this.error = Some(error),
                    Err(error) => this.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn refresh_models(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        let payload = self
            .draft
            .harness(&self.harnesses, &self.policy)
            .map_or_else(|| json!({}), refresh_models_payload);
        self.refreshing = true;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "harness.models.refresh",
                    payload,
                    "The model list could not be refreshed.",
                ))
            },
            |this, result, cx| {
                this.refreshing = false;
                match result {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => this.error = Some(error),
                    Err(error) => this.error = Some(error.message()),
                }
                cx.emit(ForkEvent::Refresh);
            },
        );
        cx.notify();
    }

    fn render_model(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let adapter = self.draft.adapter(&self.harnesses, &self.policy);
        if adapter == SCRIPTED {
            return hint_text(SCRIPTED_HINT).into_any_element();
        }
        let harness = self.draft.harness(&self.harnesses, &self.policy);
        let catalog = harness.and_then(|h| h.models.as_ref());
        let options = picker_options(&adapter, catalog, &self.draft.model);
        let value = normalize_model(&self.draft.model, &adapter).unwrap_or_default();
        let selected = options.iter().position(|o| o.value == value);
        let values: Vec<String> = options.iter().map(|o| o.value.clone()).collect();
        let notes = if adapter.is_empty() {
            Vec::new()
        } else {
            picker_notes(&adapter, harness, &self.draft.model)
        };
        let notes = notes.into_iter().map(|(tone, note)| {
            let tint = match tone {
                NoteTone::Error => base.red,
                NoteTone::Warn => base.amber,
                NoteTone::Dim => base.faint,
            };
            div()
                .text_size(text::small())
                .line_height(px(17.))
                .text_color(color(tint))
                .child(note)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(Field::new(
                "Model",
                Select::new("fork-model")
                    .options(options.into_iter().map(|o| o.label))
                    .selected(selected)
                    .disabled(self.busy || adapter.is_empty())
                    .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                        if let Some(value) = values.get(*ix) {
                            this.draft.choose_model(value);
                            cx.notify();
                        }
                    })),
            ))
            .children(notes)
            .when(!adapter.is_empty(), |el| {
                el.child(
                    div().flex().child(
                        Button::new("fork-model-refresh", picker_refresh_label(catalog))
                            .pending(self.refreshing)
                            .pending_label("Checking…")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.refresh_models(cx)),
                            ),
                    ),
                )
            })
            .into_any_element()
    }
}

impl Render for ForkDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let busy = self.busy;
        let blocked = self
            .draft
            .model_blocked(&self.harnesses, &self.policy)
            .is_some();
        let options = self
            .draft
            .options(&self.workstream, &self.harnesses, &self.policy);
        let selected = options.iter().position(|o| o.choice == self.draft.choice);
        let choices: Vec<ForkChoice> = options.iter().map(|o| o.choice.clone()).collect();
        let harness = Field::new(
            "Harness",
            Select::new("fork-harness")
                .options(options.into_iter().map(|o| o.label))
                .selected(selected)
                .disabled(busy)
                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                    if let Some(choice) = choices.get(*ix) {
                        this.draft.choose(choice.clone());
                        this.error = None;
                        cx.notify();
                    }
                })),
        );

        let mut dialog = Dialog::new("fork-dialog", TITLE)
            .child(
                div()
                    .text_size(text::body())
                    .line_height(px(19.))
                    .text_color(color(base.dim))
                    .child(NOTE),
            )
            .child(harness)
            .child(self.render_model(cx))
            .children(self.error.clone().map(|error| {
                div()
                    .text_size(text::small())
                    .text_color(color(base.red))
                    .child(error)
            }));
        if !busy {
            dialog = dialog.on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        }
        dialog
            .footer(
                Button::new("fork-cancel", "Cancel")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("fork-submit", "Continue")
                    .primary()
                    .disabled(blocked)
                    .pending(busy)
                    .pending_label("Opening…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx))),
            )
    }
}
