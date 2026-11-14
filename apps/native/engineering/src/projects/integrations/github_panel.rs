//! The GitHub Issues connection (`GithubIntegrationPanel.tsx`,
//! `GithubReconnect.tsx`): its form, the repository picker and the OAuth
//! device-flow reconnect.

use super::{field_row, footer, hint_row, IntegrationsEvent, IntegrationsPanel};
use crate::projects::{panel, prose};
use crate::screen;
use autopilot_shared::projects::github::{self, Step};
use autopilot_shared::projects::github_status;
use autopilot_shared::projects::integrations::{
    github_saved, last_synced, task_delivery, GithubAccount, GithubDraft, GITHUB,
    OAUTH_UNAVAILABLE_HINT,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, mono, Banner, Button, Field, Pill};
use gpui::{div, prelude::*, px, AnyElement, App, ClickEvent, ClipboardItem, Context};

impl IntegrationsPanel {
    pub(super) fn github_draft(&self, cx: &App) -> GithubDraft {
        GithubDraft {
            repository: self.github.repository.clone(),
            assignee_login: self.github.assignee.read(cx).text().to_owned(),
            exclude_labels: self.github.labels.read(cx).text().to_owned(),
            toggles: self.github.toggles,
        }
    }

    /// The connection's credential; a project without a connection uses the
    /// install's shared GitHub account when one is authorized.
    pub(super) fn account(&self) -> GithubAccount {
        match self.github_row() {
            Some(row) => GithubAccount::read(Some(row)),
            None => self.shared_account.clone().unwrap_or_default(),
        }
    }

    /// Once a token is available but no repository is linked, open the picker
    /// and read the account's repositories.
    pub(super) fn pick_repository_once(&mut self, cx: &mut Context<Self>) {
        let g = &self.github;
        if self.account().has_token
            && g.repository.is_empty()
            && !g.loaded
            && !g.loading
        {
            self.load_repositories(cx);
        }
    }

    pub(super) fn load_repositories(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn save_github(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn choose_repository(&mut self, full_name: String, cx: &mut Context<Self>) {
        if !self.account().has_token {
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

    pub(super) fn start_reconnect(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn poll(&mut self, flow_id: String, cx: &mut Context<Self>) {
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

    pub(super) fn cancel_reconnect(&mut self, cx: &mut Context<Self>) {
        self.github.poll = None;
        self.github.reconnect.cancel();
        cx.notify();
    }

    pub(super) fn render_reconnect(
        &self,
        account: &GithubAccount,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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

    pub(super) fn render_picker(&self, cx: &mut Context<Self>) -> AnyElement {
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

    pub(super) fn render_github(&self, cx: &mut Context<Self>) -> AnyElement {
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
