//! The Integrations tab: the Linear and GitHub Issues connections
//! (`LinearIntegrationPanel.tsx`, `GithubIntegrationPanel.tsx`,
//! `GithubReconnect.tsx`), the forge providers and the repository links.
//!
//! The connection forms live in [`IntegrationsPanel`], one entity per open
//! project. The screen drops it when the project or the tab changes, which
//! drops the device-flow poll with it, as the web's unmount does.

use super::{columns, empty, panel, prose, run_command, ProjectsScreen, WriteStatus};
use crate::screen::{self, ScreenEvent};
use autopilot_shared::api::{ApiClient, Project, ProjectIntegration};
use autopilot_shared::projects::github::{self, Reconnect, Repository, Step};
use autopilot_shared::projects::integrations::{
    delete_payload, github_saved, last_synced, linear_key_placeholder, linear_saved,
    oauth_available_flag, remove_question, sync_note, sync_payload, task_delivery, GithubAccount,
    GithubDraft, LinearDraft, SyncToggles, GITHUB, LINEAR, OAUTH_UNAVAILABLE_HINT,
};
use autopilot_shared::projects::{github_status, linear_status};
use autopilot_shared::surface::SurfaceToShell;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, mono, Banner, Button, Checkbox, Field, Pill, Tag, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter,
    FontWeight, SharedString, Subscription, Task, Window,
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
    hosted: bool,
    project: Project,
    /// The connection ids the forms were read from.
    linear_id: Option<String>,
    github_id: Option<String>,
    linear: LinearForm,
    github: GithubForm,
    oauth_available: Option<bool>,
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
    pub fn new(client: ApiClient, hosted: bool, project: Project, cx: &mut Context<Self>) -> Self {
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
            hosted,
            linear_id: linear_row.map(|i| i.id.clone()),
            github_id: github_row.map(|i| i.id.clone()),
            oauth_available: oauth_available_flag(github_row),
            project,
            linear,
            github,
            _query: observe,
        };
        screen::fetch(
            &panel.client,
            cx,
            |client| Ok(github::oauth_available(&client)),
            |this: &mut Self, result, _| this.oauth_available = Some(result.unwrap_or(false)),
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
        if self.hosted {
            crate::ipc::send(&SurfaceToShell::OpenExternal { url });
        } else {
            cx.open_url(&url);
        }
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

    fn save_linear(&mut self, cx: &mut Context<Self>) {
        let mut draft = LinearDraft::read(None);
        draft.team_id = self.linear.team.read(cx).text().to_owned();
        draft.assignee_id = self.linear.assignee.read(cx).text().to_owned();
        draft.api_key = self.linear.key.read(cx).text().to_owned();
        draft.toggles = self.linear.toggles;
        let existing = self.linear_row().is_some();
        match draft.save_payload(&self.project.id, self.linear_row()) {
            Err(error) => {
                self.linear.status.error = Some(error);
                cx.notify();
            }
            Ok(payload) => self.write(
                LINEAR,
                "project.integration.save",
                payload,
                "Could not save the Linear connection.",
                move |this, _, cx| {
                    this.linear.key.update(cx, |input, cx| input.clear(cx));
                    linear_saved(existing).to_owned()
                },
                cx,
            ),
        }
    }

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

    fn github_draft(&self, cx: &App) -> GithubDraft {
        GithubDraft {
            repository: self.github.repository.clone(),
            assignee_login: self.github.assignee.read(cx).text().to_owned(),
            exclude_labels: self.github.labels.read(cx).text().to_owned(),
            toggles: self.github.toggles,
        }
    }

    fn account(&self) -> GithubAccount {
        GithubAccount::read(self.github_row())
    }

    /// Once authorization stores a token but no repository is linked, open
    /// the picker and read the account's repositories.
    fn pick_repository_once(&mut self, cx: &mut Context<Self>) {
        let g = &self.github;
        if self.github_row().is_some()
            && self.account().has_token
            && g.repository.is_empty()
            && !g.loaded
            && !g.loading
        {
            self.load_repositories(cx);
        }
    }

    fn load_repositories(&mut self, cx: &mut Context<Self>) {
        self.github.loading = true;
        self.github.status.error = None;
        let project_id = self.project.id.clone();
        let integration = self.github_row().map(|i| i.id.clone());
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(github::repositories(
                    &client,
                    &project_id,
                    integration.as_deref(),
                ))
            },
            |this: &mut Self, result, cx| {
                this.github.loading = false;
                match result.map_err(|e| e.message()).and_then(|r| r) {
                    Ok(list) => {
                        this.github.repositories = list.repositories;
                        this.github.truncated = list.truncated;
                        this.github.loaded = true;
                        this.github.picker_open = true;
                    }
                    Err(error) => {
                        this.github.status.error = Some(error);
                        // A rejected credential is recorded by the server.
                        cx.emit(IntegrationsEvent::Refresh);
                    }
                }
            },
        );
        cx.notify();
    }

    fn save_github(&mut self, cx: &mut Context<Self>) {
        let draft = self.github_draft(cx);
        if let Err(error) = draft.check_repository(self.account().has_token) {
            self.github.status.error = Some(error.to_owned());
            cx.notify();
            return;
        }
        let existing = self.github_row().is_some();
        let payload = draft.save_payload(&self.project.id, self.github_row(), None);
        self.write(
            GITHUB,
            "project.integration.save",
            payload,
            "Could not save the GitHub Issues connection.",
            move |_, _, _| github_saved(existing).to_owned(),
            cx,
        );
    }

    fn choose_repository(&mut self, full_name: String, cx: &mut Context<Self>) {
        if self.github_row().is_none() {
            self.github.status.error = Some("Connect GitHub before choosing a repository.".into());
            cx.notify();
            return;
        }
        let draft = self.github_draft(cx);
        self.github.repository = full_name.clone();
        self.github.picker_open = false;
        self.github.query.update(cx, |input, cx| input.clear(cx));
        let payload = draft.save_payload(&self.project.id, self.github_row(), Some(&full_name));
        self.write(
            GITHUB,
            "project.integration.save",
            payload,
            "Could not link that GitHub repository.",
            move |_, _, _| format!("Linked {full_name}."),
            cx,
        );
    }

    fn start_reconnect(&mut self, cx: &mut Context<Self>) {
        self.github.poll = None;
        self.github.copied = false;
        self.github.reconnect.begin();
        let project_id = self.project.id.clone();
        let integration = self.github_row().map(|i| i.id.clone());
        let config = self.github_draft(cx).config(None);
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                Ok(github::start(
                    &client,
                    &project_id,
                    integration.as_deref(),
                    config,
                ))
            },
            |this: &mut Self, result, cx| {
                let result = result.map_err(|e| e.message()).and_then(|r| r);
                if this.github.reconnect.started(result) {
                    if let Some(flow) = this.github.reconnect.flow.clone() {
                        this.open_url(flow.verification_uri.clone(), cx);
                        this.poll(flow.flow_id, cx);
                    }
                }
            },
        );
        cx.notify();
    }

    /// Poll at once (GitHub often has the approval by the time the browser
    /// returns), then at the interval the server asks for.
    fn poll(&mut self, flow_id: String, cx: &mut Context<Self>) {
        let (client, project_id) = (self.client.clone(), self.project.id.clone());
        self.github.poll = Some(cx.spawn(async move |this, cx| loop {
            let (c, p, f) = (client.clone(), project_id.clone(), flow_id.clone());
            let answer = cx
                .background_executor()
                .spawn(async move { github::poll(&c, &p, &f) })
                .await;
            let step = this.update(cx, |this, cx| {
                let step = this.github.reconnect.polled(&flow_id, answer);
                if let Step::Connected { reconnected } = &step {
                    this.github.status.error = None;
                    this.github.status.note = Some(reconnected.clone());
                    cx.emit(IntegrationsEvent::Refresh);
                }
                cx.notify();
                step
            });
            match step {
                Ok(Step::Wait(delay)) => cx.background_executor().timer(delay).await,
                _ => break,
            }
        }));
    }

    fn cancel_reconnect(&mut self, cx: &mut Context<Self>) {
        self.github.poll = None;
        self.github.reconnect.cancel();
        cx.notify();
    }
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

    fn render_linear(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = self.linear_row();
        let busy = self.linear.status.busy;
        let (pill, label) = linear_status(&self.project);
        let delivery = task_delivery(Some(LINEAR), &self.project.integrations);
        let mut left = Vec::new();
        let mut right = Vec::new();
        if row.is_some() {
            left.push(self.remove_button(LINEAR, busy, cx));
            right.push(self.sync_button(LINEAR, busy, cx));
        }
        right.push(
            Button::new(
                "linear-save",
                if row.is_some() {
                    "Save connection"
                } else {
                    "Connect Linear"
                },
            )
            .primary()
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_linear(cx)))
            .into_any_element(),
        );
        let confirm = self
            .linear
            .confirm_remove
            .then(|| self.confirm_remove(LINEAR, cx));
        let toggles = self.toggles(LINEAR, self.linear.toggles, busy, cx);
        panel("Linear", None, vec![Pill::new(pill, label).into_any_element()])
            .child(prose("Two-way ticket sync: Linear issues appear on this project's board, and edits here push back. Moving a card to In Progress in our planner claims the ticket and starts an agent; a status change made in Linear updates the card but never starts one."))
            .child(hint_row(delivery.line()))
            .child(field_row(
                Field::new("Linear team UUID", self.linear.team.clone())
                    .hint("The team's id from Linear settings, not its short key (for example ENG)."),
                Field::new("Claim as (user id)", self.linear.assignee.clone()),
            ))
            .child(Field::new("Linear API key", self.linear.key.clone()))
            .child(toggles)
            .children(row.and_then(last_synced).map(hint_row))
            .children(
                row.and_then(|r| r.status.message.clone())
                    .map(|m| Banner::error(m).into_any_element()),
            )
            .children(confirm)
            .children(self.linear.status.banners())
            .child(footer(left, right))
            .into_any_element()
    }

    fn render_reconnect(&self, account: &GithubAccount, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let state = &self.github.reconnect;
        let unavailable = self.oauth_available == Some(false);
        let body = match &state.flow {
            Some(flow) => {
                let (code, url) = (flow.user_code.clone(), flow.verification_uri.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(theme().radius())
                    .border_1()
                    .border_color(color(base.line))
                    .bg(color(base.panel))
                    .text_size(text::control())
                    .text_color(color(base.dim))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child("Enter this code on GitHub:")
                            .child(
                                div()
                                    .text_color(color(base.text))
                                    .child(mono(flow.user_code.clone())),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                Button::new(
                                    "github-copy-code",
                                    if self.github.copied {
                                        "Copied"
                                    } else {
                                        "Copy code"
                                    },
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            code.clone(),
                                        ));
                                        this.github.copied = true;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                Button::new(
                                    "github-open-device",
                                    "Open GitHub device authorization ↗",
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.open_url(url.clone(), cx)
                                    },
                                )),
                            )
                            .child(Button::new("github-reconnect-cancel", "Cancel").on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.cancel_reconnect(cx)
                                }),
                            )),
                    )
                    .child(hint_text(
                        "Waiting for approval… this page checks automatically.",
                    ))
                    .into_any_element()
            }
            None => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    Button::new("github-reconnect", account.reconnect_label())
                        .primary()
                        .disabled(unavailable || self.github.status.busy)
                        .pending(state.starting)
                        .pending_label("Starting…")
                        .on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.start_reconnect(cx)),
                        ),
                )
                .when(unavailable, |el| {
                    el.child(hint_text(OAUTH_UNAVAILABLE_HINT))
                })
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(body)
            .children(state.note.clone().map(hint_row))
            .children(state.failure().map(|f| Banner::error(f).into_any_element()))
            .into_any_element()
    }

    fn render_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let g = &self.github;
        let query = g.query.read(cx).text().to_owned();
        let matches = github::filter_repositories(&g.repositories, &query);
        let list: AnyElement = if g.loading {
            hint_row("Loading repositories from GitHub…")
        } else if matches.is_empty() {
            hint_row(if g.loaded {
                "No repositories match that search."
            } else {
                "No repositories were returned for this account."
            })
        } else {
            let rows: Vec<AnyElement> = matches
                .into_iter()
                .enumerate()
                .map(|(ix, repo)| {
                    let selected = repo.full_name == g.repository;
                    let name = repo.full_name.clone();
                    let mut meta = vec![if repo.private { "Private" } else { "Public" }.to_owned()];
                    meta.extend(repo.default_branch.clone());
                    div()
                        .id(("github-repository", ix))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(color(if selected {
                            base.accent_dim
                        } else {
                            base.line_soft
                        }))
                        .bg(color(base.panel_2))
                        .when(!g.status.busy, |el| {
                            el.cursor_pointer()
                                .hover(move |el| el.bg(color(base.panel_3)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.choose_repository(name.clone(), cx)
                                }))
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(mono(repo.full_name.clone())),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(color(base.faint))
                                        .child(meta.join(" · ")),
                                ),
                        )
                        .children(repo.description.clone().map(|d| {
                            div()
                                .truncate()
                                .text_size(text::small())
                                .text_color(color(base.dim))
                                .child(d)
                        }))
                        .into_any_element()
                })
                .collect();
            div()
                .id("github-repository-list")
                .max_h(px(260.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(rows)
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(7.))
            .border_1()
            .border_color(color(base.line_soft))
            .bg(color(base.bg))
            .child(g.query.clone())
            .child(list)
            .when(g.truncated, |el| {
                el.child(hint_text(
                    "Showing the first 1,000 repositories; refine the search to narrow the list.",
                ))
            })
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        Button::new("github-repositories-refresh", "Refresh")
                            .disabled(g.loading)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.load_repositories(cx)
                            })),
                    )
                    .child(
                        Button::new("github-repositories-cancel", "Cancel")
                            .disabled(g.loading)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.github.picker_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_github(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let row = self.github_row();
        let account = self.account();
        let busy = self.github.status.busy;
        let (pill, label) = github_status(&self.project);
        let delivery = task_delivery(Some(GITHUB), &self.project.integrations);
        let repository = self.github.repository.clone();

        let mut repo_line = div().flex().items_center().gap(px(8.)).child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(text::control())
                .map(|el| {
                    if repository.is_empty() {
                        el.text_color(color(base.faint))
                            .child(account.repository_placeholder())
                    } else {
                        el.child(mono(repository.clone()))
                    }
                }),
        );
        if account.has_token {
            repo_line = repo_line.child(
                Button::new(
                    "github-choose-repository",
                    if repository.is_empty() {
                        "Choose repository"
                    } else {
                        "Change"
                    },
                )
                .disabled(busy || self.github.loading)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if this.github.loaded {
                        this.github.picker_open = true;
                        cx.notify();
                    } else {
                        this.load_repositories(cx);
                    }
                })),
            );
        }

        let mut left = Vec::new();
        let mut right = Vec::new();
        if row.is_some() {
            left.push(self.remove_button(GITHUB, busy, cx));
        }
        if row.is_some_and(|r| r.configured) {
            right.push(self.sync_button(GITHUB, busy, cx));
        }
        right.push(
            Button::new(
                "github-save",
                if row.is_some() {
                    "Save connection"
                } else {
                    "Save settings"
                },
            )
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_github(cx)))
            .into_any_element(),
        );

        let account_field = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(hint_text(account.summary()))
            .child(if account.needs_reauth {
                hint_row("Reauthorize with the reconnect action above to restore the saved credential and resume sync.")
            } else {
                self.render_reconnect(&account, cx)
            });
        let reauth = account.needs_reauth.then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(Banner::error(format!(
                    "GitHub needs reauthorization. {}",
                    account.reauth_message()
                )))
                .child(self.render_reconnect(&account, cx))
        });
        let picker = self.github.picker_open.then(|| self.render_picker(cx));
        let confirm = self
            .github
            .confirm_remove
            .then(|| self.confirm_remove(GITHUB, cx));
        let toggles = self.toggles(GITHUB, self.github.toggles, busy, cx);

        panel("GitHub Issues", None, vec![Pill::new(pill, label).into_any_element()])
            .child(prose("Two-way issue sync for one repository: issues appear on this project's board, and edits here push title, body, open/closed state and assignment back. Pull requests and excluded labels are skipped. Moving a card to In Progress claims the issue and starts an agent; a change made on GitHub updates the card but never starts one."))
            .child(hint_row(delivery.line()))
            .children(reauth)
            .child(field_row(
                Field::new("Repository", repo_line).hint(account.repository_hint()),
                Field::new("Claim as (login)", self.github.assignee.clone()),
            ))
            .children(picker)
            .child(Field::new("GitHub account", account_field))
            .child(
                Field::new("Excluded labels", self.github.labels.clone())
                    .hint("Comma-separated. Issues carrying any of these labels are not imported."),
            )
            .child(toggles)
            .children(row.and_then(last_synced).map(hint_row))
            .children(
                row.and_then(|r| r.status.message.clone())
                    .filter(|_| !account.needs_reauth)
                    .map(|m| Banner::error(m).into_any_element()),
            )
            .children(confirm)
            .children(self.github.status.banners())
            .child(footer(left, right))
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
        let (client, hosted, project) = (self.client.clone(), self.hosted, project.clone());
        let panel = cx.new(|cx| IntegrationsPanel::new(client, hosted, project, cx));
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
