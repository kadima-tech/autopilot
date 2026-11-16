//! Create a project, or manage an existing one: name, description, stage
//! and its repositories (add, remove, assign from another project), with the
//! web's `ProjectDialog` commands and wording.

use super::WriteStatus;
use autopilot_kit::screen;
use autopilot_shared::api::{run_command, ApiClient, Project};
use autopilot_shared::present::plural;
use autopilot_shared::projects::form::{
    add_repository_payload, assign_note, assign_repository_payload, assignable, assignable_label,
    removable, remove_repository_payload, ProjectForm, RepoDraft,
};
use autopilot_shared::projects::{repository_meta, repository_sub, Stage};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, section_title, Button, Count, Dialog, EmptyNote, Field, InputEvent, Select,
    TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, EventEmitter, Focusable,
    Subscription, Window,
};
use serde_json::Value;

pub enum DialogEvent {
    Close,
    /// A repository or the project changed; the host re-reads the snapshot.
    Changed,
    Created(String),
}

/// The three fields of a repository.
struct RepoInputs {
    name: Entity<TextInput>,
    branch: Entity<TextInput>,
    remote: Entity<TextInput>,
}

impl RepoInputs {
    fn new(cx: &mut Context<ProjectDialog>) -> Self {
        let name = cx.new(|cx| TextInput::new("Optional — derived from the remote", cx));
        let branch = cx.new(|cx| {
            let mut input = TextInput::new("main", cx);
            input.set_text("main", cx);
            input
        });
        let remote = cx
            .new(|cx| TextInput::new("git@github.com:acme/checkout.git or /path/to/checkout", cx));
        Self {
            name,
            branch,
            remote,
        }
    }

    fn draft(&self, cx: &App) -> RepoDraft {
        RepoDraft {
            name: self.name.read(cx).text().to_owned(),
            remote_url: self.remote.read(cx).text().to_owned(),
            default_branch: self.branch.read(cx).text().to_owned(),
        }
    }

    fn reset(&self, cx: &mut App) {
        self.name.update(cx, |i, cx| i.clear(cx));
        self.remote.update(cx, |i, cx| i.clear(cx));
        self.branch.update(cx, |i, cx| i.set_text("main", cx));
    }

    fn render(&self, prefix: &'static str) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(div().flex_1().child(Field::new("Name", self.name.clone())))
                    .child(
                        div()
                            .flex_1()
                            .child(Field::new("Default branch", self.branch.clone())),
                    ),
            )
            .child(Field::new(
                "Remote URL or local checkout",
                self.remote.clone(),
            ))
            .id(prefix)
            .into_any_element()
    }
}

pub struct ProjectDialog {
    client: ApiClient,
    projects: Vec<Project>,
    managing: Option<String>,
    name: Entity<TextInput>,
    description: Entity<TextInput>,
    stage: Stage,
    repo: RepoInputs,
    assign: Option<String>,
    status: WriteStatus,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<DialogEvent> for ProjectDialog {}

impl ProjectDialog {
    pub fn new(
        client: ApiClient,
        projects: Vec<Project>,
        managing: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let existing = managing
            .as_ref()
            .and_then(|id| projects.iter().find(|p| &p.id == id));
        let form = existing.map(ProjectForm::editing).unwrap_or_default();
        let name = cx.new(|cx| {
            let mut input = TextInput::new("Checkout", cx);
            input.set_text(form.name.clone(), cx);
            input
        });
        let description = cx.new(|cx| {
            let mut input = TextInput::new(
                "What this project is for, and what its repositories have in common.",
                cx,
            )
            .multiline(4);
            input.set_text(form.description.clone(), cx);
            input
        });
        window.focus(&name.focus_handle(cx));
        let submit = cx.subscribe(&name, |this, _, _: &InputEvent, cx| this.submit(cx));
        Self {
            client,
            projects,
            managing,
            name,
            description,
            stage: form.stage,
            repo: RepoInputs::new(cx),
            assign: None,
            status: WriteStatus::default(),
            _inputs: vec![submit],
        }
    }

    pub fn set_projects(&mut self, projects: Vec<Project>, cx: &mut Context<Self>) {
        self.projects = projects;
        cx.notify();
    }

    fn managed(&self) -> Option<&Project> {
        let id = self.managing.as_ref()?;
        self.projects.iter().find(|p| &p.id == id)
    }

    fn form(&self, cx: &App) -> ProjectForm {
        ProjectForm {
            name: self.name.read(cx).text().to_owned(),
            description: self.description.read(cx).text().to_owned(),
            stage: self.stage,
            first_repo: self.repo.draft(cx),
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.status.busy {
            cx.emit(DialogEvent::Close);
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.status.busy {
            return;
        }
        let form = self.form(cx);
        match self.managing.clone() {
            Some(id) => match form.update_payload(&id) {
                Ok(payload) => self.send(
                    "project.update",
                    payload,
                    "Could not save the project.",
                    |_, _, _| Some("Project saved.".to_owned()),
                    cx,
                ),
                Err(error) => self.refuse(error, cx),
            },
            None => match form.create_payload() {
                Ok(payload) => self.create(payload, cx),
                Err(error) => self.refuse(error, cx),
            },
        }
    }

    fn refuse(&mut self, error: String, cx: &mut Context<Self>) {
        self.status = WriteStatus {
            error: Some(error),
            ..Default::default()
        };
        cx.notify();
    }

    fn create(&mut self, payload: Value, cx: &mut Context<Self>) {
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(run_command(
                    &client,
                    "project.create",
                    payload,
                    "Could not create the project.",
                ))
            },
            |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(result)) => {
                        let id = result
                            .as_ref()
                            .and_then(|r| r.get("projectId"))
                            .and_then(Value::as_str)
                            .map(str::to_owned);
                        match id {
                            Some(id) => cx.emit(DialogEvent::Created(id)),
                            None => cx.emit(DialogEvent::Close),
                        }
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    /// One managing write: pending, then the server's refusal or `note`.
    fn send(
        &mut self,
        kind: &'static str,
        payload: Value,
        fallback: &'static str,
        note: impl FnOnce(&mut Self, Option<&Value>, &mut Context<Self>) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.status.start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(run_command(&client, kind, payload, fallback)),
            move |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(result)) => {
                        this.status.note = note(this, result.as_ref(), cx);
                        cx.emit(DialogEvent::Changed);
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn add_repository(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.managing.clone() else {
            return;
        };
        match add_repository_payload(&id, &self.repo.draft(cx)) {
            Ok(payload) => self.send(
                "project.addRepository",
                payload,
                "Could not add the repository.",
                |this, _, cx| {
                    this.repo.reset(cx);
                    Some("Repository added.".to_owned())
                },
                cx,
            ),
            Err(error) => self.refuse(error, cx),
        }
    }

    fn render_manage(&self, project: &Project, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let base = theme().base;
        let busy = self.status.busy;
        let repositories = &project.repositories;
        let active: i64 = repositories.iter().map(|r| r.active_workstreams).sum();
        let tasks = project.task_count.unwrap_or(0).max(0) as usize;
        let stat = |value: String, label: String| {
            div()
                .flex()
                .gap(px(4.))
                .child(div().text_color(color(base.text)).child(value))
                .child(label)
        };
        let mut out = vec![div()
            .flex()
            .gap(px(14.))
            .text_size(text::small())
            .text_color(color(base.faint))
            .child(stat(
                repositories.len().to_string(),
                if repositories.len() == 1 {
                    "repository"
                } else {
                    "repositories"
                }
                .to_owned(),
            ))
            .child(stat(
                tasks.to_string(),
                format!("planning task{}", plural(tasks)),
            ))
            .child(stat(
                active.to_string(),
                format!("active workstream{}", plural(active as usize)),
            ))
            .into_any_element()];

        out.push(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(section_title("Repositories"))
                .child(div().pt(px(6.)).child(Count::new(repositories.len())))
                .into_any_element(),
        );
        if repositories.is_empty() {
            out.push(
                EmptyNote::new(
                    "No repositories yet. A project needs at least one before it can run a task.",
                )
                .compact()
                .into_any_element(),
            );
        }
        for (ix, repo) in repositories.iter().enumerate() {
            let (project_id, repo_id) = (project.id.clone(), repo.id.clone());
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .px(px(9.))
                    .py(px(7.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(color(base.line_soft))
                    .bg(color(base.panel_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_size(text::heading()).child(repo.name.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(text::small())
                                    .text_color(color(base.dim))
                                    .child(repository_sub(repo)),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(color(base.faint))
                                    .child(repository_meta(repo, false)),
                            ),
                    )
                    .child(
                        Button::new(("repo-remove", ix), "Remove")
                            .disabled(busy || !removable(repo))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.send(
                                    "project.removeRepository",
                                    remove_repository_payload(&project_id, &repo_id),
                                    "Could not remove the repository.",
                                    |_, _, _| Some("Repository removed.".to_owned()),
                                    cx,
                                )
                            })),
                    )
                    .into_any_element(),
            );
        }

        out.push(section_title("Assign an existing repository").into_any_element());
        let options = assignable(&self.projects, &project.id);
        if options.is_empty() {
            out.push(
                EmptyNote::new("Every repository already belongs to this project. Add a new checkout below instead.")
                    .compact()
                    .into_any_element(),
            );
        } else {
            let labels: Vec<String> = options
                .iter()
                .map(|(repo, owner)| assignable_label(repo, owner))
                .collect();
            let ids: Vec<(String, String, String)> = options
                .iter()
                .map(|(repo, owner)| (repo.id.clone(), repo.name.clone(), owner.name.clone()))
                .collect();
            let selected = self
                .assign
                .as_ref()
                .and_then(|id| ids.iter().position(|(repo, _, _)| repo == id));
            let pick = ids.clone();
            let chosen = selected.and_then(|ix| ids.get(ix).cloned());
            let project_id = project.id.clone();
            out.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div().flex_1().min_w_0().child(
                            Select::new("repo-assign")
                                .options(labels)
                                .selected(selected)
                                .placeholder("Choose a repository from another project…")
                                .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                                    this.assign = pick.get(*ix).map(|(id, _, _)| id.clone());
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(
                        Button::new("repo-assign-go", "Assign")
                            .disabled(busy || chosen.is_none())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                let Some((repo_id, repo_name, owner)) = chosen.clone() else {
                                    return;
                                };
                                this.send(
                                    "project.assignRepository",
                                    assign_repository_payload(&project_id, &repo_id),
                                    "Could not assign the repository.",
                                    move |this, result, _| {
                                        this.assign = None;
                                        Some(assign_note(&repo_name, &owner, result))
                                    },
                                    cx,
                                )
                            })),
                    )
                    .into_any_element(),
            );
            out.push(hint_text("The repository's workstreams move with it. Planning links that only exist in the old project are cleared, and an imported project is removed once the move leaves it empty.").into_any_element());
        }

        out.push(section_title("Add repository").into_any_element());
        out.push(self.repo.render("repo-add"));
        out.push(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().flex_1().child(hint_text("The mirror is cloned now, so an unreachable remote (or missing local path) fails here instead of on the first task.")))
                .child(
                    Button::new("repo-add-go", "+ Add repository")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.add_repository(cx)
                        })),
                )
                .into_any_element(),
        );
        out
    }
}

impl Render for ProjectDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.status.busy;
        let managed = self.managed().cloned();
        let title = match (&self.managing, &managed) {
            (Some(_), Some(p)) => format!("Project settings · {}", p.name),
            (Some(_), None) => "Project settings".to_owned(),
            (None, _) => "New project".to_owned(),
        };
        let stage_ix = Stage::ALL.iter().position(|s| *s == self.stage);
        let mut dialog = Dialog::new("project-dialog", title)
            .wide()
            .children(self.status.banners())
            .child(Field::new("Name", self.name.clone()))
            .child(Field::new("Description", self.description.clone()))
            .child(
                Field::new(
                    "Stage",
                    Select::new("project-stage")
                        .options(Stage::ALL.iter().map(|s| s.label()))
                        .selected(stage_ix)
                        .on_select(cx.listener(|this, ix: &usize, _, cx| {
                            if let Some(stage) = Stage::ALL.get(*ix) {
                                this.stage = *stage;
                                cx.notify();
                            }
                        })),
                )
                .hint("Stage describes the project itself; planning tasks and workstreams keep their own execution state."),
            );
        if !busy {
            dialog = dialog.on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        }
        dialog = match &managed {
            Some(project) => dialog.children(self.render_manage(project, cx)),
            None => dialog
                .child(section_title("First repository"))
                .child(hint_text(
                    "Optional — you can add repositories later from the project settings.",
                ))
                .child(self.repo.render("repo-first")),
        };
        let editing = self.managing.is_some();
        dialog
            .footer(
                Button::new(
                    "project-dialog-cancel",
                    if editing { "Close" } else { "Cancel" },
                )
                .disabled(busy)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            )
            .footer(
                Button::new(
                    "project-dialog-submit",
                    if editing {
                        "Save project"
                    } else {
                        "Create project"
                    },
                )
                .primary()
                .pending(busy)
                .pending_label(if editing { "Saving…" } else { "Creating…" })
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx))),
            )
    }
}
