//! The GitHub plugin's client half: the GitHub Issues connection panel in a
//! project's Integrations tab, with its repository picker and the OAuth
//! device-flow reconnect.
//!
//! The panel is one entity per open project. The view that shows it drops it
//! when the project or the tab changes, which drops the device-flow poll
//! with it.

use autopilot_kit::panel::{panel, prose};
use autopilot_kit::screen;
use autopilot_kit::tracker_panel::{
    self, confirm_remove, field_row, follow_project, footer, hint_row, remove_button, row,
    sync_button, sync_toggles, ToggleText, TrackerPanel, Wording,
};
use autopilot_kit::WriteStatus;
use autopilot_plugin::{Host, Plugin, Registrar, View, ViewContext};
use autopilot_shared::api::{ApiClient, Project};
use autopilot_shared::projects::github::{self, Reconnect, Repository, Step};
use autopilot_shared::projects::github_status;
use autopilot_shared::projects::integrations::{
    github_saved, last_synced, oauth_available_flag, remove_question, task_delivery,
    GithubAccount, GithubDraft, SyncToggles, GITHUB, OAUTH_UNAVAILABLE_HINT,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, mono, Banner, Button, Field, Pill, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, AppContext, ClickEvent, ClipboardItem,
    Context, Entity, Subscription, Task, Window,
};

pub const PLUGIN: &str = "autopilot.github";

pub struct GithubPlugin;

impl Plugin for GithubPlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.panel("connection", |context, subject, _, cx| {
            let project = tracker_panel::project(&context, &subject, cx);
            Box::new(Panel(cx.new(|cx| GithubPanel::new(&context, project, cx))))
        });
    }
}

struct Panel(Entity<GithubPanel>);

impl View for Panel {
    fn element(&self) -> AnyView {
        self.0.clone().into()
    }
}

struct GithubPanel {
    client: ApiClient,
    host: Host,
    project: Project,
    /// The connection the form was read from.
    read_from: Option<String>,
    repository: String,
    assignee: Entity<TextInput>,
    labels: Entity<TextInput>,
    toggles: SyncToggles,
    status: WriteStatus,
    confirming: bool,
    repositories: Vec<Repository>,
    query: Entity<TextInput>,
    picker_open: bool,
    loading: bool,
    loaded: bool,
    truncated: bool,
    reconnect: Reconnect,
    copied: bool,
    poll: Option<Task<()>>,
    oauth_available: Option<bool>,
    /// The install's GitHub account, for a project with no connection yet.
    shared_account: Option<GithubAccount>,
    _query: Subscription,
    _project: Subscription,
}

impl TrackerPanel for GithubPanel {
    fn provider(&self) -> &str {
        GITHUB
    }
    fn client(&self) -> &ApiClient {
        &self.client
    }
    fn host(&self) -> &Host {
        &self.host
    }
    fn project(&self) -> &Project {
        &self.project
    }
    fn status(&mut self) -> &mut WriteStatus {
        &mut self.status
    }
    fn confirming(&mut self) -> &mut bool {
        &mut self.confirming
    }
    // GitHub's sync records a rejected credential on the connection.
    fn refresh_after_failed_sync(&self) -> bool {
        true
    }
}

fn wording() -> Wording {
    Wording {
        sync_failed: "Could not sync with GitHub Issues.".into(),
        synced: "GitHub Issues sync complete.".into(),
        remove_failed: "Could not remove the GitHub Issues connection.".into(),
        removed: "GitHub Issues connection removed.".into(),
        remove_question: remove_question(GITHUB).into(),
    }
}

fn input(placeholder: &str, value: &str, cx: &mut Context<GithubPanel>) -> Entity<TextInput> {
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

impl GithubPanel {
    /// `project` is absent only when the panel is asked for a project the
    /// workspace no longer has; the form is then empty and inert.
    fn new(context: &ViewContext, project: Option<Project>, cx: &mut Context<Self>) -> Self {
        let project = project.unwrap_or_default();
        let existing = project.integration(GITHUB);
        let draft = GithubDraft::read(existing);
        let query = cx.new(|cx| TextInput::new("Search repositories…", cx));
        let observe = cx.observe(&query, |_, _, cx| cx.notify());
        let mut panel = Self {
            client: context.client.clone(),
            host: context.host.clone(),
            read_from: existing.map(|i| i.id.clone()),
            repository: draft.repository.clone(),
            assignee: input(
                "Optional — defaults to the connected account",
                &draft.assignee_login,
                cx,
            ),
            labels: input("wontfix, duplicate", &draft.exclude_labels, cx),
            toggles: draft.toggles,
            status: WriteStatus::default(),
            confirming: false,
            repositories: Vec::new(),
            query,
            picker_open: false,
            loading: false,
            loaded: false,
            truncated: false,
            reconnect: Reconnect::default(),
            copied: false,
            poll: None,
            oauth_available: oauth_available_flag(existing),
            shared_account: None,
            _query: observe,
            _project: follow_project(context, cx, Self::set_project),
            project,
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

    /// A fresh snapshot of the same project. The form is re-read only when
    /// the connection appears, disappears or is replaced, so a background
    /// sync never wipes what the user is typing.
    fn set_project(&mut self, project: Project, cx: &mut Context<Self>) {
        self.project = project;
        let current = row(self).map(|i| i.id.clone());
        if current != self.read_from {
            self.read_from = current;
            let draft = GithubDraft::read(row(self));
            self.repository = draft.repository.clone();
            set_input(&self.assignee, &draft.assignee_login, cx);
            set_input(&self.labels, &draft.exclude_labels, cx);
            self.query.update(cx, |input, cx| input.clear(cx));
            self.toggles = draft.toggles;
            self.repositories.clear();
            self.picker_open = false;
            self.loaded = false;
            self.truncated = false;
            self.confirming = false;
            if let Some(flag) = oauth_available_flag(row(self)) {
                self.oauth_available = Some(flag);
            }
        }
        self.pick_repository_once(cx);
    }
}

impl GithubPanel {
    fn github_draft(&self, cx: &App) -> GithubDraft {
        GithubDraft {
            repository: self.repository.clone(),
            assignee_login: self.assignee.read(cx).text().to_owned(),
            exclude_labels: self.labels.read(cx).text().to_owned(),
            toggles: self.toggles,
        }
    }

    /// The connection's credential; a project without a connection uses the
    /// install's shared GitHub account when one is authorized.
    fn account(&self) -> GithubAccount {
        match row(self) {
            Some(row) => GithubAccount::read(Some(row)),
            None => self.shared_account.clone().unwrap_or_default(),
        }
    }

    /// Once a token is available but no repository is linked, open the picker
    /// and read the account's repositories.
    fn pick_repository_once(&mut self, cx: &mut Context<Self>) {
        if self.account().has_token && self.repository.is_empty() && !self.loaded && !self.loading {
            self.load_repositories(cx);
        }
    }

    fn load_repositories(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.status.error = None;
        let project_id = self.project.id.clone();
        let integration = row(self).map(|i| i.id.clone());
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
            |this: &mut Self, result, _| {
                this.loading = false;
                match result.map_err(|e| e.message()).and_then(|r| r) {
                    Ok(list) => {
                        this.repositories = list.repositories;
                        this.truncated = list.truncated;
                        this.loaded = true;
                        this.picker_open = true;
                    }
                    Err(error) => {
                        this.status.error = Some(error);
                        // A rejected credential is recorded by the server.
                        this.host.refresh();
                    }
                }
            },
        );
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let draft = self.github_draft(cx);
        if let Err(error) = draft.check_repository(self.account().has_token) {
            self.status.error = Some(error.to_owned());
            cx.notify();
            return;
        }
        let existing = row(self).is_some();
        let payload = draft.save_payload(&self.project.id, row(self), None);
        tracker_panel::write(
            self,
            "project.integration.save",
            payload,
            "Could not save the GitHub Issues connection.",
            move |_, _, _| github_saved(existing).to_owned(),
            cx,
        );
    }

    fn choose_repository(&mut self, full_name: String, cx: &mut Context<Self>) {
        if !self.account().has_token {
            self.status.error = Some("Connect GitHub before choosing a repository.".into());
            cx.notify();
            return;
        }
        let draft = self.github_draft(cx);
        self.repository = full_name.clone();
        self.picker_open = false;
        self.query.update(cx, |input, cx| input.clear(cx));
        let payload = draft.save_payload(&self.project.id, row(self), Some(&full_name));
        tracker_panel::write(
            self,
            "project.integration.save",
            payload,
            "Could not link that GitHub repository.",
            move |_, _, _| format!("Linked {full_name}."),
            cx,
        );
    }

    fn start_reconnect(&mut self, cx: &mut Context<Self>) {
        self.poll = None;
        self.copied = false;
        self.reconnect.begin();
        let project_id = self.project.id.clone();
        let integration = row(self).map(|i| i.id.clone());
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
                if this.reconnect.started(result) {
                    if let Some(flow) = this.reconnect.flow.clone() {
                        cx.open_url(&flow.verification_uri);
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
        self.poll = Some(cx.spawn(async move |this, cx| loop {
            let (c, p, f) = (client.clone(), project_id.clone(), flow_id.clone());
            let answer = cx
                .background_executor()
                .spawn(async move { github::poll(&c, &p, &f) })
                .await;
            let step = this.update(cx, |this, cx| {
                let step = this.reconnect.polled(&flow_id, answer);
                if let Step::Connected { reconnected } = &step {
                    this.status.error = None;
                    this.status.note = Some(reconnected.clone());
                    this.host.refresh();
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
        self.poll = None;
        self.reconnect.cancel();
        cx.notify();
    }

    fn render_reconnect(
        &self,
        account: &GithubAccount,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let state = &self.reconnect;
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
                                    if self.copied {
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
                                        this.copied = true;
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
                                    move |_, _: &ClickEvent, _, cx| {
                                        cx.open_url(&url)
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
                        .disabled(unavailable || self.status.busy)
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
        let g = self;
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
                                this.picker_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let wording = wording();
        let base = theme().base;
        let existing = row(self);
        let account = self.account();
        let busy = self.status.busy;
        let (pill, label) = github_status(&self.project);
        let delivery = task_delivery(Some(GITHUB), &self.project.integrations);
        let repository = self.repository.clone();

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
                .disabled(busy || self.loading)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if this.loaded {
                        this.picker_open = true;
                        cx.notify();
                    } else {
                        this.load_repositories(cx);
                    }
                })),
            );
        }

        let mut left = Vec::new();
        let mut right = Vec::new();
        if existing.is_some() {
            left.push(remove_button(self, busy, cx));
        }
        if existing.is_some_and(|r| r.configured) {
            right.push(sync_button(self, &wording, busy, cx));
        }
        right.push(
            Button::new(
                "github-save",
                if existing.is_some() {
                    "Save connection"
                } else {
                    "Save settings"
                },
            )
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx)))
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
        let missing_scopes = account
            .missing_scopes_message()
            .filter(|_| !account.needs_reauth)
            .map(|message| Banner::warning(message).into_any_element());
        let picker = self.picker_open.then(|| self.render_picker(cx));
        let confirm = confirm_remove(self, self.confirming, &wording, cx);
        let toggles = sync_toggles(
            self,
            ToggleText {
                import: "Import GitHub issues",
                import_hint: "New issues are imported across all pages, up to the polling cap.",
                export: "Create GitHub issues for local tasks",
                start_hint: "Only a move in this planner starts work, after claiming the issue.",
            },
            self.toggles,
            busy,
            |this| &mut this.toggles,
            cx,
        );

        panel("GitHub Issues", None, vec![Pill::new(pill, label).into_any_element()])
            .child(prose("Two-way issue sync for one repository: issues appear on this project's board, and edits here push title, body, open/closed state and assignment back. Pull requests and excluded labels are skipped. Moving a card to In Progress claims the issue and starts an agent; a change made on GitHub updates the card but never starts one."))
            .child(hint_row(delivery.line()))
            .children(reauth)
            .children(missing_scopes)
            .child(field_row(
                Field::new("Repository", repo_line).hint(account.repository_hint()),
                Field::new("Claim as (login)", self.assignee.clone()),
            ))
            .children(picker)
            .child(Field::new("GitHub account", account_field))
            .child(
                Field::new("Excluded labels", self.labels.clone())
                    .hint("Comma-separated. Issues carrying any of these labels are not imported."),
            )
            .child(toggles)
            .children(existing.and_then(last_synced).map(hint_row))
            .children(
                existing.and_then(|r| r.status.message.clone())
                    .filter(|_| !account.needs_reauth)
                    .map(|m| Banner::error(m).into_any_element()),
            )
            .children(confirm)
            .children(self.status.banners())
            .child(footer(left, right))
            .into_any_element()
    }
}

impl Render for GithubPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_panel(cx)
    }
}
