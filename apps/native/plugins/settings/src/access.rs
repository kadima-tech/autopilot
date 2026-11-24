//! Settings › External access: every environment grant an agent holds, in one
//! sortable table, with approval and revocation on each row. It reads the
//! control plane's grant records and calls the existing approve (the approval
//! resolver) and revoke operations; the wording and ordering live in
//! `autopilot_shared::access_inventory`.

use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_shared::access_inventory::{
    approve_title, arranged, count_line, encrypt_grant_credential, revoke_title, AccessEntry, GrantStatus, SortKey, EMPTY,
    NO_MATCH, NO_VAULT, REVOKE_EFFECT, STORE_CREDENTIAL_NOTE, WRITES_NOTE,
};
use autopilot_shared::actions::Command;
use autopilot_shared::api::ApiClient;
use autopilot_shared::present::now_seconds;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, mono, Banner, Button, Dialog, EmptyNote, Pill, Select, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, FontWeight,
    SharedString, Window,
};

/// What the confirmation dialog is for.
#[derive(Clone)]
enum Confirm {
    Approve(AccessEntry),
    Revoke(AccessEntry),
}

pub struct AccessPanel {
    client: ApiClient,
    entries: Vec<AccessEntry>,
    loading: bool,
    error: Option<String>,
    search: Entity<TextInput>,
    only: Option<GrantStatus>,
    sort: SortKey,
    ascending: bool,
    expanded: Option<String>,
    confirm: Option<Confirm>,
    busy: bool,
    dialog_error: Option<String>,
    note: Option<String>,
    /// Investigation targets and rules, shown below the environment grants.
    investigations: Entity<crate::investigate::InvestigatePanel>,
    /// The issued credential pasted into an open grant's detail, before it is encrypted and stored.
    credential: Entity<TextInput>,
}

impl EventEmitter<ScreenEvent> for AccessPanel {}

impl AccessPanel {
    pub fn new(client: ApiClient, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new("Search projects or environments", cx));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        let credential = cx.new(|cx| TextInput::new("Issued credential", cx).secret());
        let investigations = {
            let client = client.clone();
            cx.new(|cx| crate::investigate::InvestigatePanel::new(client, cx))
        };
        let mut panel = Self {
            investigations,
            credential,
            client,
            entries: Vec::new(),
            loading: false,
            error: None,
            search,
            only: None,
            sort: SortKey::Project,
            ascending: true,
            expanded: None,
            confirm: None,
            busy: false,
            dialog_error: None,
            note: None,
        };
        panel.refresh(cx);
        panel
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.investigations.update(cx, |panel, cx| panel.refresh(cx));
        self.loading = true;
        screen::fetch(
            &self.client,
            cx,
            |client| client.access_inventory(),
            |this, result, _| {
                this.loading = false;
                match result {
                    Ok(entries) => {
                        this.entries = entries;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn sort_by(&mut self, key: SortKey, cx: &mut Context<Self>) {
        if self.sort == key {
            self.ascending = !self.ascending;
        } else {
            self.sort = key;
            self.ascending = true;
        }
        cx.notify();
    }

    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        self.expanded = if self.expanded.as_deref() == Some(id) { None } else { Some(id.to_owned()) };
        cx.notify();
    }

    fn open(&mut self, confirm: Confirm, cx: &mut Context<Self>) {
        self.confirm = Some(confirm);
        self.dialog_error = None;
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.busy {
            self.confirm = None;
            cx.notify();
        }
    }

    /// Approve or decline the waiting request, or revoke the grant, then read again.
    fn commit(&mut self, approve: bool, cx: &mut Context<Self>) {
        let Some(confirm) = self.confirm.clone() else { return };
        if self.busy {
            return;
        }
        self.busy = true;
        self.dialog_error = None;
        let (entry, revoke) = match confirm {
            Confirm::Approve(entry) => (entry, false),
            Confirm::Revoke(entry) => (entry, true),
        };
        let label = format!("{} · {}", entry.project_name, entry.environment);
        let id = entry.id.clone();
        let approval = entry.pending_approval_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                if revoke {
                    client.revoke_access_grant(&id)
                } else {
                    let approval = approval.ok_or_else(|| {
                        autopilot_shared::api::ApiError::Decode("This request was already decided.".to_owned())
                    })?;
                    Command::resolve_approval(&approval, approve)
                        .run(&client)
                        .map(|_| ())
                        .map_err(autopilot_shared::api::ApiError::Decode)
                }
            },
            move |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        this.confirm = None;
                        this.note = Some(if revoke {
                            format!("Revoked {label}. It takes effect for the next use.")
                        } else if approve {
                            format!("Approved read access to {label}.")
                        } else {
                            format!("Declined access to {label}.")
                        });
                        this.refresh(cx);
                        // The conversation that asked reflects the decision.
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => {
                        this.dialog_error = Some(error.message());
                        // A request that changed before the decision shows its new state.
                        this.refresh(cx);
                    }
                }
            },
        );
        cx.notify();
    }

    /// Encrypt the pasted credential with this app's vault key and store it on the grant.
    fn store_credential(&mut self, entry: &AccessEntry, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let pasted = self.credential.read(cx).text().to_owned();
        let sealed = autopilot_shared::vault_store::load_vault(autopilot_shared::vault_store::default_store().as_ref())
            .and_then(|state| state.ok_or_else(|| NO_VAULT.to_owned()))
            .and_then(|state| encrypt_grant_credential(&state.vault_key, &pasted));
        let ciphertext = match sealed {
            Ok(ciphertext) => ciphertext,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        self.busy = true;
        self.error = None;
        let id = entry.id.clone();
        let label = format!("{} · {}", entry.project_name, entry.environment);
        screen::fetch(
            &self.client,
            cx,
            move |client| client.store_access_credential(&id, &ciphertext),
            move |this, result, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        this.credential.update(cx, |input, cx| input.clear(cx));
                        this.note = Some(format!("Stored the credential for {label}."));
                        this.refresh(cx);
                        cx.emit(ScreenEvent::Refresh);
                    }
                    Err(error) => this.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }

    fn rows(&self, cx: &gpui::App) -> Vec<AccessEntry> {
        arranged(&self.entries, self.search.read(cx).text(), self.only, self.sort, self.ascending)
    }

    fn header_cell(&self, key: SortKey, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let arrow = if self.sort == key { if self.ascending { " ↑" } else { " ↓" } } else { "" };
        div()
            .id(SharedString::from(format!("access-sort-{}", key.label())))
            .w(px(width))
            .flex_none()
            .cursor_pointer()
            .text_size(text::small())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(base.dim))
            .child(format!("{}{arrow}", key.label()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.sort_by(key, cx)))
            .into_any_element()
    }

    fn cell(width: f32, body: impl IntoElement) -> gpui::Div {
        div().w(px(width)).flex_none().pr(px(8.)).min_w_0().child(body)
    }

    fn row(&self, entry: &AccessEntry, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let open = self.expanded.as_deref() == Some(entry.id.as_str());
        let id = entry.id.clone();
        let mut group = div()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(color(base.line_soft))
            .child(
                div()
                    .flex()
                    .items_start()
                    .px(px(12.))
                    .py(px(10.))
                    .text_size(text::small())
                    .child(Self::cell(120., div().font_weight(FontWeight::SEMIBOLD).child(entry.project_name.clone())))
                    .child(Self::cell(
                        140.,
                        div().child(entry.environment.clone()).child(div().text_color(color(base.faint)).child(mono(entry.identity.clone()))),
                    ))
                    .child(Self::cell(90., Pill::new(entry.status().pill(), entry.status().label())))
                    .child(Self::cell(170., div().child(entry.read_scope.clone())))
                    .child(Self::cell(
                        130.,
                        div().text_color(color(if entry.approved_by.is_some() { base.text } else { base.dim })).child(entry.approval_line(now)),
                    ))
                    .child(Self::cell(90., div().child(entry.last_used_line(now))))
                    .child(
                        Button::new(SharedString::from(format!("access-details-{id}")), if open { "Close" } else { "Details" })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle(&id, cx))),
                    ),
            );
        if open {
            group = group.child(self.detail(entry, now, cx));
        }
        group.into_any_element()
    }

    fn detail(&self, entry: &AccessEntry, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let fact = |label: &str, value: String| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(div().text_size(text::badge()).text_color(color(base.dim)).child(label.to_owned()))
                .child(div().text_size(text::small()).child(value))
        };
        let mut detail = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(12.))
            .bg(color(base.panel_2))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(fact(entry.scope_label(), entry.read_scope.clone()))
                    .child(fact("Read approval", entry.approval_line(now)))
                    .child(fact("Last used", entry.last_used_line(now))),
            );
        if let Some(note) = entry.note(now) {
            detail = detail.child(hint_text(note));
        }
        if let Some(source) = entry.source.clone() {
            detail = detail.child(hint_text(format!("Requested in {source}")));
        }
        detail = detail
            .child(div().text_size(text::small()).text_color(color(base.dim)).font_weight(FontWeight::SEMIBOLD).child(format!("Approved writes ({})", entry.writes.len())))
            .child(hint_text(WRITES_NOTE));
        for write in &entry.writes {
            let who = write.approved_by.clone().unwrap_or_else(|| "Unknown approver".to_owned());
            let when = write.approved_at.as_deref().map(|at| format!(" · {}", autopilot_shared::present::relative_time(at, now))).unwrap_or_default();
            detail = detail.child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_size(text::small()).child(format!("{} → {}", write.operation, write.target)))
                    .child(hint_text(format!("Approved by {who}{when}"))),
            );
        }
        if entry.can_store_credential() {
            let stored = entry.clone();
            detail = detail
                .child(div().text_size(text::small()).text_color(color(base.dim)).font_weight(FontWeight::SEMIBOLD).child(if entry.state == "ready" { "Rotate credential" } else { "Store credential" }))
                .child(hint_text(STORE_CREDENTIAL_NOTE))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(self.credential.clone()))
                        .child(
                            Button::new(SharedString::from(format!("access-credential-{}", entry.id)), "Store credential")
                                .disabled(self.busy)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.store_credential(&stored, cx))),
                        ),
                );
        }
        let id = entry.id.clone();
        let mut actions = div().flex().gap(px(8.));
        if entry.can_review() {
            let entry = entry.clone();
            actions = actions.child(
                Button::new(SharedString::from(format!("access-review-{id}")), "Review request")
                    .primary()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open(Confirm::Approve(entry.clone()), cx))),
            );
        }
        if entry.can_revoke() {
            let entry = entry.clone();
            actions = actions.child(
                Button::new(SharedString::from(format!("access-revoke-{id}")), "Revoke access")
                    .danger()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open(Confirm::Revoke(entry.clone()), cx))),
            );
        }
        detail.child(actions).into_any_element()
    }

    fn table(&self, rows: &[AccessEntry], cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let now = now_seconds();
        let widths = [120., 140., 90., 170., 130., 90.];
        let mut table = div()
            .flex()
            .flex_col()
            .rounded(px(6.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .px(px(12.))
                    .py(px(8.))
                    .bg(color(base.panel_2))
                    .border_b_1()
                    .border_color(color(base.line))
                    .children(SortKey::ALL.iter().zip(widths).map(|(key, width)| self.header_cell(*key, width, cx)))
                    .child(div().text_size(text::small()).font_weight(FontWeight::SEMIBOLD).text_color(color(base.dim)).child("Grant")),
            );
        for entry in rows {
            table = table.child(self.row(entry, now, cx));
        }
        table.into_any_element()
    }

    fn dialog(&self, confirm: &Confirm, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.busy;
        let cancel = Button::new("access-cancel", "Cancel")
            .disabled(busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        let (entry, title) = match confirm {
            Confirm::Approve(entry) => (entry, approve_title(entry)),
            Confirm::Revoke(entry) => (entry, revoke_title(entry)),
        };
        let mut dialog = Dialog::new("access-dialog", title)
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)))
            .child(hint_text(format!("Project: {}", entry.project_name)))
            .child(hint_text(format!("Environment: {} ({})", entry.environment, entry.identity)))
            .child(hint_text(format!("{}: {}", entry.scope_label(), entry.read_scope)));
        let footer = div().flex().gap(px(8.)).child(cancel);
        let footer = match confirm {
            Confirm::Approve(_) => {
                dialog = dialog.child(hint_text("Approving retains read access for this environment. Each write still needs its own approval."));
                footer
                    .child(
                        Button::new("access-decline", "Decline")
                            .danger()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.commit(false, cx))),
                    )
                    .child(
                        Button::new("access-approve", "Approve read access")
                            .primary()
                            .pending(busy)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.commit(true, cx))),
                    )
            }
            Confirm::Revoke(_) => {
                dialog = dialog.child(Banner::warning(REVOKE_EFFECT));
                footer.child(
                    Button::new("access-revoke-confirm", "Revoke access")
                        .danger()
                        .pending(busy)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.commit(false, cx))),
                )
            }
        };
        if let Some(error) = self.dialog_error.clone() {
            dialog = dialog.child(Banner::error(error));
        }
        dialog.footer(footer).into_any_element()
    }
}

impl Render for AccessPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        let filter_ix = self.only.map_or(0, |only| GrantStatus::ALL.iter().position(|s| *s == only).map_or(0, |ix| ix + 1));
        let body: AnyElement = if let Some(error) = self.error.clone().filter(|_| self.entries.is_empty()) {
            Banner::error(format!("Could not load external access: {error}"))
                .action(Button::new("access-retry", "Retry").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))))
                .into_any_element()
        } else if self.loading && self.entries.is_empty() {
            EmptyNote::new("Reading external access…").into_any_element()
        } else if self.entries.is_empty() {
            EmptyNote::new(EMPTY).into_any_element()
        } else if rows.is_empty() {
            EmptyNote::new(NO_MATCH).into_any_element()
        } else {
            self.table(&rows, cx)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().w(px(280.)).child(self.search.clone()))
                    .child(
                        Select::new("access-state-filter")
                            .compact()
                            .options(GrantStatus::filter_options())
                            .selected(Some(filter_ix))
                            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                                this.only = ix.checked_sub(1).and_then(|ix| GrantStatus::ALL.get(ix).copied());
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(div().text_size(text::small()).text_color(color(theme().base.dim)).child(count_line(rows.len(), self.entries.len())))
                    .child(Button::new("access-refresh", "Refresh").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx)))),
            )
            .children(self.note.clone().map(Banner::neutral))
            .children(self.error.clone().filter(|_| !self.entries.is_empty()).map(Banner::error))
            .child(body)
            .child(self.investigations.clone())
            .children(self.confirm.clone().map(|confirm| self.dialog(&confirm, cx)))
    }
}
