//! New task: the web's `NewTaskDialog` (title, objective with images, risk,
//! the harness instance and model picker, project and repository) posting
//! `task.create`.
//! Images come from the file picker, a drop of files on the objective, or a
//! pasted image.

use crate::WriteStatus;
use crate::screen;
use autopilot_shared::api::{run_command, ApiClient, Project};
use autopilot_shared::harness::InstanceChoice;
use autopilot_shared::projects::new_task::{
    allowed_hint, created_workstream, Resolved, Risk, TaskDraft, GATE_HINT, NO_REPOSITORY,
    OBJECTIVE_PLACEHOLDER,
};
use autopilot_ui::attachments::{
    clipboard_images, picker_options, read_files, DraftImages, ATTACH_LABEL,
};
use autopilot_ui::harness_picker::{self, HarnessCatalog};
use autopilot_ui::text_input::{Newline, Paste, Submit};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, Banner, Button, Dialog, Field, HarnessPicker, InputEvent, Select, TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, ExternalPaths,
    Focusable, Subscription, Window,
};
use std::path::PathBuf;

pub enum NewTaskEvent {
    Close,
    /// The request went out and the dialog stepped aside at once; it comes
    /// back with the error if the task could not be created.
    Submitted,
    Created {
        project: String,
        workstream: Option<String>,
    },
}

pub struct NewTaskDialog {
    client: ApiClient,
    projects: Vec<Project>,
    catalog: Option<Entity<HarnessCatalog>>,
    draft: TaskDraft,
    title: Entity<TextInput>,
    objective: Entity<TextInput>,
    images: DraftImages,
    status: WriteStatus,
    /// The title being created: the dialog is out of the way, and returns
    /// with its draft intact if the creation fails.
    creating: Option<String>,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<NewTaskEvent> for NewTaskDialog {}

impl NewTaskDialog {
    pub fn new(
        client: ApiClient,
        projects: Vec<Project>,
        focused: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| TextInput::new("Add note normalisation helper", cx));
        let objective = cx.new(|cx| TextInput::new(OBJECTIVE_PLACEHOLDER, cx).multiline(6));
        window.focus(&title.focus_handle(cx));
        let on_submit = |this: &mut Self, _, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Submit { now: true }) {
                this.submit(cx)
            }
        };
        let mut inputs = vec![
            cx.subscribe(&title, on_submit),
            cx.subscribe(&objective, on_submit),
        ];
        let catalog = harness_picker::catalog(cx);
        inputs.extend(
            catalog
                .as_ref()
                .map(|c| cx.observe(c, |_, _, cx| cx.notify())),
        );
        Self {
            draft: TaskDraft::new(&projects, focused.as_deref()),
            client,
            projects,
            catalog,
            title,
            objective,
            images: DraftImages::default(),
            status: WriteStatus::default(),
            creating: None,
            _inputs: inputs,
        }
    }

    pub fn set_data(&mut self, projects: Vec<Project>, cx: &mut Context<Self>) {
        self.projects = projects;
        cx.notify();
    }

    /// The draft's selection and its payload or view, against the catalog.
    fn with_picker<T>(
        &self,
        cx: &gpui::App,
        f: impl FnOnce(&Resolved, &autopilot_shared::harness::PickerContext) -> T,
    ) -> Option<T> {
        let resolved = self.draft.resolve(&self.projects);
        let catalog = self.catalog.as_ref()?.read(cx);
        let ctx = catalog.context(&resolved.policy, &resolved.spec);
        Some(f(&resolved, &ctx))
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.status.busy {
            cx.emit(NewTaskEvent::Close);
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.status.busy || self.creating.is_some() {
            return;
        }
        let resolved = self.draft.resolve(&self.projects);
        if resolved.needs_repository() {
            return;
        }
        let project = resolved.project_id.clone();
        let (title, objective) = (
            self.title.read(cx).text().to_owned(),
            self.objective.read(cx).text().to_owned(),
        );
        let payload = self
            .with_picker(cx, |resolved, ctx| {
                let selection = self.draft.selection(ctx);
                resolved.payload(
                    &title,
                    &objective,
                    self.draft.risk,
                    self.images.items(),
                    &selection,
                    ctx,
                )
            })
            .unwrap_or_else(|| Err("The harness list has not loaded yet.".to_owned()));
        let payload = match payload {
            Ok(payload) => payload,
            Err(error) => {
                self.status = WriteStatus {
                    error: Some(error),
                    ..Default::default()
                };
                cx.notify();
                return;
            }
        };
        self.status = WriteStatus::default();
        self.creating = Some(title.trim().to_owned());
        cx.emit(NewTaskEvent::Submitted);
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "task.create",
                    payload,
                    "Could not create the task.",
                ))
            },
            move |this, result, cx| {
                match result {
                    Ok(Ok(result)) => cx.emit(NewTaskEvent::Created {
                        project,
                        workstream: created_workstream(result.as_ref()),
                    }),
                    Ok(Err(error)) => this.roll_back(error, cx),
                    Err(error) => this.roll_back(error.message(), cx),
                }
            },
        );
        cx.notify();
    }

    /// The creation failed: the dialog returns as the user left it, with
    /// the reason, so nothing typed is lost.
    fn roll_back(&mut self, error: String, cx: &mut Context<Self>) {
        self.creating = None;
        self.status.error = Some(error);
        cx.notify();
    }

    fn pick_images(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(picker_options());
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| this.read_images(paths, cx));
            }
        })
        .detach();
    }

    fn read_images(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { read_files(paths) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.images.add_read(read);
                cx.notify();
            });
        })
        .detach();
    }

    fn paste_images(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let pasted = clipboard_images(cx);
        if pasted.is_empty() {
            return;
        }
        cx.stop_propagation();
        self.images.add(pasted);
        cx.notify();
    }

    /// Enter in the objective is a newline, as in the web's textarea.
    fn objective_enter(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        if self.objective.read(cx).is_composing() {
            return;
        }
        cx.stop_propagation();
        window.dispatch_action(Box::new(Newline), cx);
    }

    fn render_objective(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let entity = cx.entity().downgrade();
        let strip = self.images.strip("attachment-remove", move |ix, _, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.images.remove(ix);
                cx.notify();
            });
        });
        div()
            .id("task-objective")
            .flex()
            .flex_col()
            .gap(px(5.))
            .p(px(4.))
            .m(px(-4.))
            .rounded(px(7.))
            .border_1()
            .border_dashed()
            .border_color(gpui::transparent_black())
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style
                    .border_color(color(base.accent))
                    .bg(color(base.panel_2))
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.read_images(paths.paths().to_vec(), cx)
            }))
            .capture_action(cx.listener(Self::paste_images))
            .capture_action(cx.listener(Self::objective_enter))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child("OBJECTIVE"),
                    )
                    .child(
                        Button::new("task-attach", ATTACH_LABEL).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.pick_images(cx)),
                        ),
                    ),
            )
            .child(self.objective.clone())
            .children(strip)
            .children(self.images.error_line())
            .into_any_element()
    }

    fn render_harness(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let catalog = self.catalog.clone()?;
        let view = self.with_picker(cx, |_, ctx| self.draft.selection(ctx).view(ctx))?;
        let entity = cx.entity().downgrade();
        let model_entity = entity.clone();
        Some(
            HarnessPicker::new("task-harness", view)
                .catalog(&catalog, cx)
                .disabled(self.status.busy)
                .on_instance(move |choice: InstanceChoice, _, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        let picked = this.with_picker(cx, |_, ctx| {
                            let mut selection = this.draft.selection(ctx);
                            selection.choose(choice, ctx);
                            selection
                        });
                        if let Some(selection) = picked {
                            this.draft.set_selection(selection);
                            cx.notify();
                        }
                    });
                })
                .on_model(move |model, _, cx| {
                    let _ = model_entity.update(cx, |this, cx| {
                        let picked = this.with_picker(cx, |_, ctx| {
                            let mut selection = this.draft.selection(ctx);
                            selection.choose_model(&model);
                            selection
                        });
                        if let Some(selection) = picked {
                            this.draft.set_selection(selection);
                            cx.notify();
                        }
                    });
                })
                .into_any_element(),
        )
    }

    fn render_target(&self, resolved: &Resolved, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let mut out = Vec::new();
        if self.projects.len() > 1 {
            let ids: Vec<String> = self.projects.iter().map(|p| p.id.clone()).collect();
            let selected = ids.iter().position(|id| *id == self.draft.project_id);
            out.push(
                Field::new(
                    "Project",
                    Select::new("task-project")
                        .options(self.projects.iter().map(|p| p.name.clone()))
                        .selected(selected)
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            if let Some(id) = ids.get(*ix) {
                                this.draft.set_project(id.clone());
                                cx.notify();
                            }
                        })),
                )
                .into_any_element(),
            );
        }
        match resolved.repositories {
            [] if resolved.needs_repository() => {
                out.push(Banner::error(NO_REPOSITORY).into_any_element())
            }
            [] => {}
            [repo] => out.push(
                Field::new(
                    "Repository",
                    div()
                        .flex()
                        .min_w_0()
                        .items_baseline()
                        .gap(px(8.))
                        .text_size(text::body())
                        .child(repo.name.clone())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(text::small())
                                .text_color(color(base.faint))
                                .child(format!(
                                    "{} · base {}",
                                    repo.remote_url.as_deref().unwrap_or("Local only"),
                                    repo.default_branch
                                )),
                        ),
                )
                .into_any_element(),
            ),
            repos => {
                let ids: Vec<String> = repos.iter().map(|r| r.id.clone()).collect();
                let selected = resolved
                    .repo
                    .and_then(|repo| ids.iter().position(|id| *id == repo.id));
                out.push(
                    Field::new(
                        "Repository",
                        Select::new("task-repository")
                            .options(repos.iter().map(|r| r.name.clone()))
                            .selected(selected)
                            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                if let Some(id) = ids.get(*ix) {
                                    this.draft.repo_id = id.clone();
                                    cx.notify();
                                }
                            })),
                    )
                    .into_any_element(),
                );
            }
        }
        out
    }
}

impl Render for NewTaskDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(title) = &self.creating {
            return div()
                .absolute()
                .bottom(px(16.))
                .right(px(16.))
                .child(Banner::neutral(creating_note(title)))
                .into_any_element();
        }
        let busy = self.status.busy;
        let resolved = self.draft.resolve(&self.projects);
        let blocked = self
            .with_picker(cx, |_, ctx| self.draft.selection(ctx).blocking_error(ctx))
            .flatten()
            .is_some();
        let needs_repository = resolved.needs_repository();
        let harnesses = self
            .catalog
            .as_ref()
            .map(|c| c.read(cx).harnesses().to_vec())
            .unwrap_or_default();

        let risk_ix = Risk::ALL.iter().position(|r| *r == self.draft.risk);
        let risk = Field::new(
            "Risk",
            Select::new("task-risk")
                .options(Risk::ALL.iter().map(|r| r.label()))
                .selected(risk_ix)
                .on_select(cx.listener(|this, ix: &usize, _, cx| {
                    if let Some(risk) = Risk::ALL.get(*ix) {
                        this.draft.risk = *risk;
                        cx.notify();
                    }
                })),
        );

        let mut dialog = Dialog::new("new-task-dialog", "New task")
            .child(Field::new("Title", self.title.clone()))
            .child(self.render_objective(cx))
            .child(risk)
            .children(self.render_harness(cx))
            .children(allowed_hint(&harnesses, &resolved.policy).map(hint_text))
            .children(self.render_target(&resolved, cx))
            .child(hint_text(GATE_HINT))
            .children(self.status.banners());
        if !busy {
            dialog = dialog.on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        }
        dialog
            .footer(
                Button::new("new-task-cancel", "Cancel")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("new-task-submit", "Create task")
                    .primary()
                    .disabled(blocked || needs_repository)
                    .pending(busy)
                    .pending_label("Creating…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx))),
            )
            .into_any_element()
    }
}

/// What shows while a submitted task is being created.
fn creating_note(title: &str) -> String {
    if title.is_empty() {
        "Creating task…".to_owned()
    } else {
        format!("Creating “{title}”…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_names_the_task_being_created() {
        assert_eq!(creating_note("Fix login"), "Creating “Fix login”…");
        assert_eq!(creating_note(""), "Creating task…");
    }
}
