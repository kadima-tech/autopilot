//! "Continue in a new workstream": the web's fork dialog in `DetailPane.tsx`,
//! choosing a harness instance (account) and model with the shared picker.
//! It posts `workstream.forkTranscript`; the host selects the workstream it
//! returns.

use crate::projects::run_command;
use crate::screen;
use autopilot_shared::api::{ApiClient, Project, Workstream};
use autopilot_shared::harness::{HarnessPolicy, InstanceChoice, PickerContext};
use autopilot_shared::projects::fork::{ForkDraft, FALLBACK_ERROR, NOTE, TITLE};
use autopilot_shared::projects::new_task::created_workstream;
use autopilot_ui::harness_picker::{self, HarnessCatalog};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Dialog, HarnessPicker};
use gpui::{
    div, prelude::*, px, App, ClickEvent, Context, Entity, EventEmitter, Subscription, Window,
};

pub enum ForkEvent {
    Close,
    Forked(Option<String>),
}

pub struct ForkDialog {
    client: ApiClient,
    workstream: Workstream,
    catalog: Option<Entity<HarnessCatalog>>,
    policy: HarnessPolicy,
    draft: ForkDraft,
    busy: bool,
    error: Option<String>,
    _catalog: Option<Subscription>,
}

impl EventEmitter<ForkEvent> for ForkDialog {}

impl ForkDialog {
    pub fn new(
        client: ApiClient,
        workstream: Workstream,
        project: Option<&Project>,
        cx: &mut Context<Self>,
    ) -> Self {
        let catalog = harness_picker::catalog(cx);
        Self {
            client,
            draft: ForkDraft::new(&workstream),
            policy: project
                .map(|p| HarnessPolicy::read(&p.configuration))
                .unwrap_or_default(),
            workstream,
            _catalog: catalog
                .as_ref()
                .map(|c| cx.observe(c, |_, _, cx| cx.notify())),
            catalog,
            busy: false,
            error: None,
        }
    }

    fn with_context<T>(&self, cx: &App, f: impl FnOnce(&PickerContext) -> T) -> Option<T> {
        let catalog = self.catalog.as_ref()?.read(cx);
        let spec = self.draft.spec(&self.workstream, catalog.harnesses());
        Some(f(&catalog.context(&self.policy, &spec)))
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
        let payload = self
            .with_context(cx, |ctx| self.draft.payload(ctx))
            .unwrap_or_else(|| Err("The harness list has not loaded yet.".to_owned()));
        let payload = match payload {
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
}

impl Render for ForkDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let busy = self.busy;
        let view = self.with_context(cx, |ctx| self.draft.selection.view(ctx));
        let blocked = view.as_ref().is_some_and(|v| v.blocking.is_some());
        let picker = view.zip(self.catalog.clone()).map(|(view, catalog)| {
            let (instance, model) = (cx.entity().downgrade(), cx.entity().downgrade());
            HarnessPicker::new("fork-harness", view)
                .catalog(&catalog, cx)
                .disabled(busy)
                .on_instance(move |choice: InstanceChoice, _, cx| {
                    let _ = instance.update(cx, |this, cx| {
                        let mut selection = this.draft.selection.clone();
                        if this
                            .with_context(cx, |ctx| selection.choose(choice, ctx))
                            .is_some()
                        {
                            this.draft.selection = selection;
                            this.error = None;
                            cx.notify();
                        }
                    });
                })
                .on_model(move |value, _, cx| {
                    let _ = model.update(cx, |this, cx| {
                        this.draft.selection.choose_model(&value);
                        cx.notify();
                    });
                })
        });

        let mut dialog = Dialog::new("fork-dialog", TITLE)
            .child(
                div()
                    .text_size(text::body())
                    .line_height(px(19.))
                    .text_color(color(base.dim))
                    .child(NOTE),
            )
            .children(picker)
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
