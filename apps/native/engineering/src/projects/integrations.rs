//! The Integrations tab: the Linear and GitHub Issues connections
//! (`LinearIntegrationPanel.tsx`, `GithubIntegrationPanel.tsx`,
//! `GithubReconnect.tsx`), the forge providers and the repository links.
//!
//! The connection forms live in [`IntegrationsPanel`], one entity per open
//! project. The screen drops it when the project or the tab changes, which
//! drops the device-flow poll with it, as the web's unmount does.

mod github_panel;
mod linear_panel;

use super::{columns, empty, panel, prose, ProjectsScreen, WriteStatus};
use crate::screen::{self, ScreenEvent};
use autopilot_shared::api::{run_command, ApiClient, Project, ProjectIntegration};
use autopilot_shared::projects::github::{self, Reconnect, Repository};
use autopilot_shared::projects::integrations::{
    delete_payload, linear_key_placeholder, oauth_available_flag, remove_question, sync_note,
    sync_payload, GithubAccount, GithubDraft, LinearDraft, SyncToggles, GITHUB, LINEAR,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Banner, Button, Checkbox, Tag, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FontWeight,
    SharedString, Subscription, Task, Window,
};
use serde_json::Value;

pub enum IntegrationsEvent {
    /// A connection changed; the host re-reads the snapshot.
    Refresh,
}

struct LinearForm {
    team: Entity<TextInput>,
    assignee: Entity<TextInput>,
    key: Entity<TextInput>,
    toggles: SyncToggles,
    status: WriteStatus,
    confirm_remove: bool,
}

struct GithubForm {
    repository: String,
    assignee: Entity<TextInput>,
    labels: Entity<TextInput>,
    toggles: SyncToggles,
    status: WriteStatus,
    confirm_remove: bool,
    repositories: Vec<Repository>,
    query: Entity<TextInput>,
    picker_open: bool,
    loading: bool,
    loaded: bool,
    truncated: bool,
    reconnect: Reconnect,
    copied: bool,
    poll: Option<Task<()>>,
}

pub struct IntegrationsPanel {
    client: ApiClient,
    project: Project,
    /// The connection ids the forms were read from.
    linear_id: Option<String>,
    github_id: Option<String>,
    linear: LinearForm,
    github: GithubForm,
    oauth_available: Option<bool>,
    /// The install's GitHub account, for a project with no connection yet.
    shared_account: Option<GithubAccount>,
    _query: Subscription,
}

impl EventEmitter<IntegrationsEvent> for IntegrationsPanel {}

fn input(placeholder: &str, value: &str, cx: &mut Context<IntegrationsPanel>) -> Entity<TextInput> {
    let (placeholder, value) = (placeholder.to_owned(), value.to_owned());
    cx.new(|cx| {
        let mut input = TextInput::new(placeholder, cx);
        input.set_text(value, cx);
        input
    })
}

fn set_input(input: &Entity<TextInput>, value: &str, cx: &mut App) {
    let value = value.to_owned();
    input.update(cx, |input, cx| input.set_text(value, cx));
}

impl IntegrationsPanel {
    pub fn new(client: ApiClient, project: Project, cx: &mut Context<Self>) -> Self {
        let linear_row = project.integration(LINEAR);
        let github_row = project.integration(GITHUB);
        let l = LinearDraft::read(linear_row);
        let g = GithubDraft::read(github_row);
        let key_placeholder = linear_key_placeholder(linear_row);
        let linear = LinearForm {
            team: input("00000000-0000-0000-0000-000000000000", &l.team_id, cx),
            assignee: input(
                "Optional — defaults to the API token owner",
                &l.assignee_id,
                cx,
            ),
            key: cx.new(|cx| TextInput::new(key_placeholder, cx).secret()),
            toggles: l.toggles,
            status: WriteStatus::default(),
            confirm_remove: false,
        };
        let query = cx.new(|cx| TextInput::new("Search repositories…", cx));
        let observe = cx.observe(&query, |_, _, cx| cx.notify());
        let github = GithubForm {
            repository: g.repository.clone(),
            assignee: input(
                "Optional — defaults to the connected account",
                &g.assignee_login,
                cx,
            ),
            labels: input("wontfix, duplicate", &g.exclude_labels, cx),
            toggles: g.toggles,
            status: WriteStatus::default(),
            confirm_remove: false,
            repositories: Vec::new(),
            query,
            picker_open: false,
            loading: false,
            loaded: false,
            truncated: false,
            reconnect: Reconnect::default(),
            copied: false,
            poll: None,
        };
        let mut panel = Self {
            client,
            linear_id: linear_row.map(|i| i.id.clone()),
            github_id: github_row.map(|i| i.id.clone()),
            oauth_available: oauth_available_flag(github_row),
            shared_account: None,
            project,
            linear,
            github,
            _query: observe,
        };
        screen::fetch(
            &panel.client,
            cx,
            |client| Ok(github::oauth_status(&client)),
            |this: &mut Self, result, cx| {
                let status = result.unwrap_or_default();
                this.oauth_available = Some(status.available);
                this.shared_account = status.account;
                // An account authorized in another project lists repositories
                // here without a new authorization.
                this.pick_repository_once(cx);
                cx.notify();
            },
        );
        panel.pick_repository_once(cx);
        panel
    }

    pub fn project_id(&self) -> &str {
        &self.project.id
    }

    /// A fresh snapshot of the same project. The forms are re-read only when a
    /// connection appears, disappears or is replaced, so a background sync
    /// never wipes what the user is typing.
    pub fn set_project(&mut self, project: Project, cx: &mut Context<Self>) {
        self.project = project;
        let linear_id = self.linear_row().map(|i| i.id.clone());
        if linear_id != self.linear_id {
            self.linear_id = linear_id;
            let draft = LinearDraft::read(self.linear_row());
            let placeholder = linear_key_placeholder(self.linear_row());
            set_input(&self.linear.team, &draft.team_id, cx);
            set_input(&self.linear.assignee, &draft.assignee_id, cx);
            self.linear.key.update(cx, |input, cx| {
                input.set_placeholder(placeholder);
                input.clear(cx);
            });
            self.linear.toggles = draft.toggles;
            self.linear.confirm_remove = false;
        }
        let github_id = self.github_row().map(|i| i.id.clone());
        if github_id != self.github_id {
            self.github_id = github_id;
            let draft = GithubDraft::read(self.github_row());
            self.github.repository = draft.repository.clone();
            set_input(&self.github.assignee, &draft.assignee_login, cx);
            set_input(&self.github.labels, &draft.exclude_labels, cx);
            self.github.query.update(cx, |input, cx| input.clear(cx));
            self.github.toggles = draft.toggles;
            self.github.repositories.clear();
            self.github.picker_open = false;
            self.github.loaded = false;
            self.github.truncated = false;
            self.github.confirm_remove = false;
            if let Some(flag) = oauth_available_flag(self.github_row()) {
                self.oauth_available = Some(flag);
            }
        }
        self.pick_repository_once(cx);
    }

    fn linear_row(&self) -> Option<&ProjectIntegration> {
        self.project.integration(LINEAR)
    }

    fn github_row(&self) -> Option<&ProjectIntegration> {
        self.project.integration(GITHUB)
    }

    fn open_url(&self, url: String, cx: &mut App) {
        cx.open_url(&url);
    }

    /// Run one `/api/commands` write for a form and apply its outcome.
    fn write(
        &mut self,
        provider: &'static str,
        kind: &'static str,
        payload: Value,
        fallback: &'static str,
        done: impl FnOnce(&mut Self, Option<Value>, &mut Context<Self>) -> String + 'static,
        cx: &mut Context<Self>,
    ) {
        self.form_status(provider).start();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(run_command(&client, kind, payload, fallback)),
            move |this: &mut Self, result, cx| {
                let outcome = result.map_err(|e| e.message()).and_then(|r| r);
                // GitHub's sync records a rejected credential, so it refreshes either way.
                let refresh = outcome.is_ok() || (provider == GITHUB && kind.ends_with(".sync"));
                match outcome {
                    Ok(result) => {
                        let note = done(this, result, cx);
                        let status = this.form_status(provider);
                        status.busy = false;
                        status.note = Some(note);
                    }
                    Err(error) => {
                        let status = this.form_status(provider);
                        status.busy = false;
                        status.error = Some(error);
                    }
                }
                if refresh {
                    cx.emit(IntegrationsEvent::Refresh);
                }
            },
        );
        cx.notify();
    }

    fn form_status(&mut self, provider: &str) -> &mut WriteStatus {
        if provider == LINEAR {
            &mut self.linear.status
        } else {
            &mut self.github.status
        }
    }

    /* Linear ----------------------------------------------------------- */

    fn sync(&mut self, provider: &'static str, cx: &mut Context<Self>) {
        let row = if provider == LINEAR {
            self.linear_row()
        } else {
            self.github_row()
        };
        let payload = sync_payload(&self.project.id, row);
        let (fallback, complete) = if provider == LINEAR {
            ("Could not sync with Linear.", "Linear sync complete.")
        } else {
            (
                "Could not sync with GitHub Issues.",
                "GitHub Issues sync complete.",
            )
        };
        self.write(
            provider,
            "project.integration.sync",
            payload,
            fallback,
            move |_, result, _| sync_note(result.as_ref(), complete),
            cx,
        );
    }

    fn remove(&mut self, provider: &'static str, cx: &mut Context<Self>) {
        let row = if provider == LINEAR {
            self.linear_row()
        } else {
            self.github_row()
        };
        let Some(row) = row else { return };
        let payload = delete_payload(&self.project.id, row);
        let (fallback, note) = if provider == LINEAR {
            (
                "Could not remove the Linear connection.",
                "Linear connection removed.",
            )
        } else {
            (
                "Could not remove the GitHub Issues connection.",
                "GitHub Issues connection removed.",
            )
        };
        self.set_confirm(provider, false);
        self.write(
            provider,
            "project.integration.delete",
            payload,
            fallback,
            move |_, _, _| note.to_owned(),
            cx,
        );
    }

    fn set_confirm(&mut self, provider: &str, on: bool) {
        if provider == LINEAR {
            self.linear.confirm_remove = on;
        } else {
            self.github.confirm_remove = on;
        }
    }

    /* GitHub ----------------------------------------------------------- */
}

/* -------------------------------------------------------------------- */
/* Rendering                                                             */
/* -------------------------------------------------------------------- */

fn hint_row(text_: impl Into<SharedString>) -> AnyElement {
    hint_text(text_).into_any_element()
}

/// `.filter-toggle`: a checkbox with its hint under the label.
fn toggle(
    id: &'static str,
    label: &'static str,
    hint: &'static str,
    checked: bool,
    disabled: bool,
    on_toggle: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            Checkbox::new(id, label)
                .checked(checked)
                .disabled(disabled)
                .on_toggle(on_toggle),
        )
        .child(div().pl(px(19.)).child(hint_text(hint)))
        .into_any_element()
}

fn field_row(left: impl IntoElement, right: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .gap(px(12.))
        .child(div().flex_1().min_w_0().child(left))
        .child(div().flex_1().min_w_0().child(right))
}

fn footer(left: Vec<AnyElement>, right: Vec<AnyElement>) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .pt(px(4.))
        .children(left)
        .child(div().flex_1())
        .children(right)
}

impl IntegrationsPanel {
    fn toggles(
        &self,
        provider: &'static str,
        toggles: SyncToggles,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let set = |edit: fn(&mut SyncToggles, bool)| {
            cx.listener(move |this: &mut Self, on: &bool, _, cx| {
                let toggles = if provider == LINEAR {
                    &mut this.linear.toggles
                } else {
                    &mut this.github.toggles
                };
                edit(toggles, *on);
                cx.notify();
            })
        };
        let linear = provider == LINEAR;
        let ids = if linear {
            ["linear-import", "linear-export", "linear-autostart"]
        } else {
            ["github-import", "github-export", "github-autostart"]
        };
        let import = toggle(
            ids[0],
            if linear {
                "Import Linear issues"
            } else {
                "Import GitHub issues"
            },
            if linear {
                "Every issue in the team is imported, across all pages."
            } else {
                "New issues are imported across all pages, up to the polling cap."
            },
            toggles.import_issues,
            disabled,
            set(|t, on| t.import_issues = on),
        );
        let export = toggle(
            ids[1],
            if linear {
                "Create Linear issues for local tasks"
            } else {
                "Create GitHub issues for local tasks"
            },
            "Local cards without a ticket are exported on the next sync.",
            toggles.export_tasks,
            disabled,
            set(|t, on| t.export_tasks = on),
        );
        let start = toggle(
            ids[2],
            "Start an agent on In Progress",
            if linear {
                "Only a move in this planner starts work, after claiming the ticket."
            } else {
                "Only a move in this planner starts work, after claiming the issue."
            },
            toggles.auto_start,
            disabled,
            set(|t, on| t.auto_start = on),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(import)
            .child(export)
            .child(start)
            .into_any_element()
    }

    /// The web's `window.confirm` before removing, as an inline question.
    fn confirm_remove(&self, provider: &'static str, cx: &mut Context<Self>) -> AnyElement {
        Banner::warning(remove_question(provider))
            .action(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        Button::new(
                            SharedString::from(format!("{provider}-remove-yes")),
                            "Remove",
                        )
                        .danger()
                        .on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.remove(provider, cx)
                            }),
                        ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("{provider}-remove-no")), "Keep")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.set_confirm(provider, false);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn remove_button(
        &self,
        provider: &'static str,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Button::new(
            SharedString::from(format!("{provider}-remove")),
            "Remove connection",
        )
        .danger()
        .disabled(busy)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.set_confirm(provider, true);
            cx.notify();
        }))
        .into_any_element()
    }

    fn sync_button(
        &self,
        provider: &'static str,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        Button::new(SharedString::from(format!("{provider}-sync")), "↻ Sync now")
            .pending(busy)
            .pending_label("Working…")
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.sync(provider, cx)))
            .into_any_element()
    }
}

impl Render for IntegrationsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.render_linear(cx))
            .child(self.render_github(cx))
    }
}

/* -------------------------------------------------------------------- */
/* The tab                                                               */
/* -------------------------------------------------------------------- */

impl ProjectsScreen {
    /// The connection forms for `project`, created on first show.
    fn integrations_panel(
        &mut self,
        project: &Project,
        cx: &mut Context<Self>,
    ) -> Entity<IntegrationsPanel> {
        if let Some((panel, _)) = &self.integrations {
            if panel.read(cx).project_id() == project.id {
                let panel = panel.clone();
                let project = project.clone();
                panel.update(cx, |panel, cx| panel.set_project(project, cx));
                return panel;
            }
        }
        let (client, project) = (self.client.clone(), project.clone());
        let panel = cx.new(|cx| IntegrationsPanel::new(client, project, cx));
        let subscription =
            cx.subscribe(&panel, |_, _, event: &IntegrationsEvent, cx| match event {
                IntegrationsEvent::Refresh => cx.emit(ScreenEvent::Refresh),
            });
        self.integrations = Some((panel.clone(), subscription));
        panel
    }

    pub(super) fn integrations_tab(
        &mut self,
        project: &Project,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let connections = self.integrations_panel(project, cx);

        let mut forges = panel("Forge integrations", Some(self.providers.len()), Vec::new());
        forges =
            if self.providers.is_empty() {
                forges.child(empty("No provider status has been read yet."))
            } else {
                forges.child(div().flex().flex_wrap().gap(px(8.)).children(
                    self.providers.iter().map(|p| {
                        div()
                            .w(px(220.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .px(px(10.))
                            .py(px(9.))
                            .rounded(px(7.))
                            .border_1()
                            .border_color(color(if p.available {
                                base.accent_dim
                            } else {
                                base.line_soft
                            }))
                            .bg(color(base.panel_2))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .text_size(text::control())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if p.label.is_empty() {
                                        p.id.clone()
                                    } else {
                                        p.label.clone()
                                    })
                                    .child(Tag::new(if p.available {
                                        "connected"
                                    } else {
                                        "unavailable"
                                    })),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(color(base.dim))
                                    .child(p.detail.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(color(base.faint))
                                    .child(format!(
                                        "{} · {}",
                                        if p.capabilities.push {
                                            "push"
                                        } else {
                                            "no push"
                                        },
                                        if p.capabilities.change_requests {
                                            "change requests"
                                        } else {
                                            "no change requests"
                                        }
                                    )),
                            )
                    }),
                ))
            };

        let mut links = panel("Repository links", None, Vec::new());
        links = if project.repositories.is_empty() {
            links.child(prose(
                "Add a repository before linking a forge integration.",
            ))
        } else {
            links.child(div().flex().flex_col().gap(px(4.)).children(
                project.repositories.iter().map(|repo| {
                    div()
                        .flex()
                        .justify_between()
                        .text_size(text::control())
                        .child(repo.name.clone())
                        .child(
                            div()
                                .text_color(color(if repo.has_remote {
                                    base.green
                                } else {
                                    base.faint
                                }))
                                .child(if repo.has_remote {
                                    repo.provider.clone()
                                } else {
                                    "local".to_owned()
                                }),
                        )
                }),
            ))
        };

        columns(
            vec![connections.into_any_element(), forges.into_any_element()],
            vec![links.into_any_element()],
        )
        .into_any_element()
    }
}
