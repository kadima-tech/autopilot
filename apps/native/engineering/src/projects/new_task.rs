//! New task: the web's `NewTaskDialog` (title, objective with images, risk,
//! harness, model, account, project and repository) posting `task.create`.
//! Images come from the file picker, a drop of files on the objective, or a
//! pasted image.

use super::{run_command, WriteStatus};
use crate::screen;
use autopilot_shared::api::{ApiClient, Harness, Project};
use autopilot_shared::attachments::{admit, format_size, Attachment, Candidate};
use autopilot_shared::projects::harness::{refresh_models_payload, ModelOption};
use autopilot_shared::projects::new_task::{
    allowed_hint, created_workstream, NoteTone, Resolved, Risk, TaskDraft, AUTO, AUTO_HINT,
    GATE_HINT, NO_REPOSITORY, OBJECTIVE_PLACEHOLDER, SCRIPTED, SCRIPTED_HINT,
};
use autopilot_ui::text_input::{Newline, Paste, Submit};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Banner, Button, Dialog, Field, InputEvent, Select, TextInput};
use gpui::{
    div, img, prelude::*, px, AnyElement, ClickEvent, ClipboardEntry, Context, Entity,
    EventEmitter, ExternalPaths, Focusable, Image, ImageFormat, ObjectFit, PathPromptOptions,
    Subscription, Window,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

pub enum NewTaskEvent {
    Close,
    /// A model list was re-read; the host reloads the harnesses.
    Refresh,
    Created {
        project: String,
        workstream: Option<String>,
    },
}

pub struct NewTaskDialog {
    client: ApiClient,
    projects: Vec<Project>,
    harnesses: Vec<Harness>,
    draft: TaskDraft,
    title: Entity<TextInput>,
    objective: Entity<TextInput>,
    images: Vec<Attachment>,
    previews: Vec<Option<Arc<Image>>>,
    image_error: Option<String>,
    status: WriteStatus,
    refreshing: bool,
    refresh_error: Option<String>,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<NewTaskEvent> for NewTaskDialog {}

impl NewTaskDialog {
    pub fn new(
        client: ApiClient,
        projects: Vec<Project>,
        harnesses: Vec<Harness>,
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
        let inputs = vec![
            cx.subscribe(&title, on_submit),
            cx.subscribe(&objective, on_submit),
        ];
        Self {
            draft: TaskDraft::new(&projects, &harnesses, focused.as_deref()),
            client,
            projects,
            harnesses,
            title,
            objective,
            images: Vec::new(),
            previews: Vec::new(),
            image_error: None,
            status: WriteStatus::default(),
            refreshing: false,
            refresh_error: None,
            _inputs: inputs,
        }
    }

    pub fn set_data(
        &mut self,
        projects: Vec<Project>,
        harnesses: Vec<Harness>,
        cx: &mut Context<Self>,
    ) {
        self.projects = projects;
        self.harnesses = harnesses;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.status.busy {
            cx.emit(NewTaskEvent::Close);
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.status.busy {
            return;
        }
        let resolved = self.draft.resolve(&self.projects, &self.harnesses);
        if resolved.needs_repository() {
            return;
        }
        let payload = resolved.payload(
            self.title.read(cx).text(),
            self.objective.read(cx).text(),
            self.draft.risk,
            &self.images,
        );
        let project = resolved.project_id.clone();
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
        self.status.start();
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
                this.status.busy = false;
                match result {
                    Ok(Ok(result)) => cx.emit(NewTaskEvent::Created {
                        project,
                        workstream: created_workstream(result.as_ref()),
                    }),
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn refresh_models(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        let resolved = self.draft.resolve(&self.projects, &self.harnesses);
        let payload = resolved
            .harness_view
            .map_or_else(|| json!({}), refresh_models_payload);
        self.refreshing = true;
        self.refresh_error = None;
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
                    Ok(Err(error)) => this.refresh_error = Some(error),
                    Err(error) => this.refresh_error = Some(error.message()),
                }
                cx.emit(NewTaskEvent::Refresh);
            },
        );
        cx.notify();
    }

    fn pick_images(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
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
                .spawn(async move {
                    paths
                        .iter()
                        .map(|path| {
                            std::fs::read(path)
                                .map(|bytes| Candidate::from_file(path, bytes))
                                .map_err(|_| {
                                    let name = path.file_name().unwrap_or_default();
                                    format!("Could not read {}", name.to_string_lossy())
                                })
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let mut candidates = Vec::new();
                let mut failed = None;
                for outcome in read {
                    match outcome {
                        Ok(candidate) => candidates.push(candidate),
                        Err(error) => failed = Some(error),
                    }
                }
                this.add_images(candidates, cx);
                if failed.is_some() {
                    this.image_error = failed;
                }
            });
        })
        .detach();
    }

    fn add_images(&mut self, candidates: Vec<Candidate>, cx: &mut Context<Self>) {
        let (added, error) = admit(&self.images, candidates);
        if let Some(error) = error {
            self.image_error = error;
        }
        for image in added {
            let preview = ImageFormat::from_mime_type(&image.mime_type)
                .map(|format| Arc::new(Image::from_bytes(format, image.bytes.clone())));
            self.previews.push(preview);
            self.images.push(image);
        }
        cx.notify();
    }

    fn paste_images(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let pasted: Vec<Candidate> = item
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(Candidate {
                    name: "pasted-image".to_owned(),
                    mime_type: image.format.mime_type().to_owned(),
                    bytes: image.bytes.clone(),
                }),
                _ => None,
            })
            .collect();
        if pasted.is_empty() {
            return;
        }
        cx.stop_propagation();
        self.add_images(pasted, cx);
    }

    /// Enter in the objective is a newline, as in the web's textarea.
    fn objective_enter(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        if self.objective.read(cx).is_composing() {
            return;
        }
        cx.stop_propagation();
        window.dispatch_action(Box::new(Newline), cx);
    }

    fn remove_image(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.images.len() {
            self.images.remove(ix);
            self.previews.remove(ix);
            self.image_error = None;
            cx.notify();
        }
    }

    fn render_objective(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let strip = self.images.iter().enumerate().map(|(ix, image)| {
            let thumb = div()
                .flex_none()
                .size(px(34.))
                .rounded(px(4.))
                .overflow_hidden()
                .bg(color(base.bg))
                .children(
                    self.previews[ix]
                        .clone()
                        .map(|preview| img(preview).size(px(34.)).object_fit(ObjectFit::Cover)),
                );
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .pl(px(4.))
                .pr(px(6.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(color(base.line))
                .bg(color(base.panel_2))
                .child(thumb)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .max_w(px(150.))
                        .child(
                            div()
                                .truncate()
                                .text_size(text::small())
                                .child(image.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(color(base.faint))
                                .child(format_size(image.size())),
                        ),
                )
                .child(
                    div()
                        .id(("attachment-remove", ix))
                        .px(px(4.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(color(base.faint))
                        .hover(move |el| el.bg(color(base.panel_3)).text_color(color(base.text)))
                        .on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.remove_image(ix, cx)
                            }),
                        )
                        .child("×"),
                )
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
                        Button::new("task-attach", "Attach image").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.pick_images(cx)),
                        ),
                    ),
            )
            .child(self.objective.clone())
            .when(!self.images.is_empty(), |el| {
                el.child(div().flex().flex_wrap().gap(px(6.)).children(strip))
            })
            .children(self.image_error.clone().map(|error| {
                div()
                    .text_size(text::small())
                    .text_color(color(base.red))
                    .child(error)
            }))
            .into_any_element()
    }

    fn render_model(&self, resolved: &Resolved, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        if resolved.harness == AUTO {
            return hint_text(AUTO_HINT).into_any_element();
        }
        if resolved.harness == SCRIPTED {
            return hint_text(SCRIPTED_HINT).into_any_element();
        }
        let options = resolved.model_options();
        let value = resolved.model_value();
        let selected = options.iter().position(|o| o.value == value);
        let values: Vec<String> = options.iter().map(|o| o.value.clone()).collect();
        let notes = resolved.model_notes().into_iter().map(|(tone, note)| {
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
                Select::new("task-model-choice")
                    .options(options.into_iter().map(|o: ModelOption| o.label))
                    .selected(selected)
                    .disabled(self.status.busy)
                    .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                        if let Some(value) = values.get(*ix) {
                            let resolved = this.draft.resolve(&this.projects, &this.harnesses);
                            this.draft.choose_model(&resolved, value);
                            cx.notify();
                        }
                    })),
            ))
            .children(notes)
            .children(self.refresh_error.clone().map(|error| {
                div()
                    .text_size(text::small())
                    .text_color(color(base.red))
                    .child(error)
            }))
            .child(
                div().flex().child(
                    Button::new("task-model-refresh", resolved.refresh_label())
                        .pending(self.refreshing)
                        .pending_label("Checking…")
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.refresh_models(cx)),
                        ),
                ),
            )
            .into_any_element()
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
                                this.draft.project_id = id.clone();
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
        let busy = self.status.busy;
        let resolved = self.draft.resolve(&self.projects, &self.harnesses);
        let blocked = resolved.model_blocked().is_some();
        let needs_repository = resolved.needs_repository();

        let risk_ix = Risk::ALL.iter().position(|r| *r == self.draft.risk);
        let harness_values: Vec<String> =
            resolved.options.iter().map(|o| o.value.clone()).collect();
        let harness_ix = harness_values.iter().position(|v| *v == resolved.harness);
        let choices = div()
            .flex()
            .gap(px(12.))
            .child(
                div().flex_1().min_w_0().child(Field::new(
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
                )),
            )
            .child(
                div().flex_1().min_w_0().child(Field::new(
                    "Harness",
                    Select::new("task-harness")
                        .options(resolved.options.iter().map(|o| o.label.clone()))
                        .selected(harness_ix)
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            if let Some(value) = harness_values.get(*ix) {
                                this.draft.harness = value.clone();
                                cx.notify();
                            }
                        })),
                )),
            );

        let profile = {
            let options = resolved.profile_options();
            (!options.is_empty()).then(|| {
                let values: Vec<String> = options.iter().map(|o| o.value.clone()).collect();
                let selected = values.iter().position(|v| *v == resolved.profile);
                let mut field = Field::new(
                    "Harness config",
                    Select::new("task-profile")
                        .options(options.into_iter().map(|o| o.label))
                        .selected(selected)
                        .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                            if let Some(value) = values.get(*ix) {
                                let resolved = this.draft.resolve(&this.projects, &this.harnesses);
                                this.draft.choose_profile(&resolved, value);
                                cx.notify();
                            }
                        })),
                );
                if let Some(hint) = resolved.profile_hint() {
                    field = field.hint(hint);
                }
                field
            })
        };

        let mut dialog = Dialog::new("new-task-dialog", "New task")
            .child(Field::new("Title", self.title.clone()))
            .child(self.render_objective(cx))
            .child(choices)
            .child(self.render_model(&resolved, cx))
            .children(allowed_hint(&self.harnesses, &resolved.policy).map(hint_text))
            .children(profile)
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
    }
}
