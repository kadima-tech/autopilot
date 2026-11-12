//! The project page's Agents tab (`McpAccessPanel.tsx`): external MCP
//! clients, the four scopes each has on this project, token creation and
//! rotation (the secret shown once, kept only in memory), revocation, and
//! the recent call log, through the web's `/api/mcp/*` requests.

use super::{columns, empty, panel, prose, ProjectsScreen, WriteStatus};
use crate::screen;
use autopilot_shared::api::{ApiClient, Project};
use autopilot_shared::present::{now_seconds, relative_time, Tone};
use autopilot_shared::projects::mcp::{self, McpCall, McpClient, Minted};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, mono, Button, Checkbox, DotTone, EmptyNote, InputEvent, StatusDot, Tag, TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, ClipboardItem, Context, Entity, FontWeight,
    SharedString, Subscription, Window,
};

pub struct AgentsPanel {
    client: ApiClient,
    project_id: String,
    project_name: String,
    clients: Vec<McpClient>,
    calls: Vec<McpCall>,
    loaded: bool,
    name: Entity<TextInput>,
    minted: Option<Minted>,
    /// Which action is in flight: `create`, `scopes:<id>`, `grant:<id>`, …
    busy: Option<String>,
    status: WriteStatus,
    _inputs: Vec<Subscription>,
}

impl AgentsPanel {
    fn new(client: ApiClient, project: &Project, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextInput::new("Client name, e.g. Claude Code on my laptop", cx));
        let observe = cx.observe(&name, |_, _, cx| cx.notify());
        let submit = cx.subscribe(&name, |this, _, _: &InputEvent, cx| this.create(cx));
        let mut panel = Self {
            client,
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            clients: Vec::new(),
            calls: Vec::new(),
            loaded: false,
            name,
            minted: None,
            busy: None,
            status: WriteStatus::default(),
            _inputs: vec![observe, submit],
        };
        panel.load(cx);
        panel
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let project_id = self.project_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(mcp::load(&client, &project_id)),
            |this, result, _| match result {
                Ok(Ok(state)) => {
                    this.clients = state.clients;
                    if let Some(calls) = state.calls {
                        this.calls = calls;
                    }
                    this.loaded = true;
                }
                Ok(Err(error)) => this.status.error = Some(error),
                Err(error) => this.status.error = Some(mcp::request_error(&error)),
            },
        );
    }

    /// One action: pending under `key`, then the refusal, or `done` and a reload.
    fn perform<T: Send + 'static>(
        &mut self,
        key: String,
        request: impl FnOnce(&ApiClient) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(key);
        self.status = WriteStatus::default();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(request(&client)),
            move |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(Ok(value)) => {
                        done(this, value, cx);
                        this.load(cx);
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(mcp::request_error(&error)),
                }
            },
        );
        cx.notify();
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let payload = match mcp::create_payload(self.name.read(cx).text(), &self.project_id) {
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
        self.perform(
            "create".to_owned(),
            move |client| mcp::create(client, payload),
            |this, minted, cx| {
                this.minted = Some(minted);
                this.status.note = Some(mcp::CREATED_NOTE.to_owned());
                this.name.update(cx, |input, cx| input.clear(cx));
            },
            cx,
        );
    }

    fn save_scopes(&mut self, client: &McpClient, scopes: Vec<String>, cx: &mut Context<Self>) {
        let (id, project_id) = (client.id.clone(), self.project_id.clone());
        let note = mcp::scopes_note(&client.name, &self.project_name);
        self.perform(
            format!("scopes:{}", client.id),
            move |api| mcp::set_grant(api, &id, &project_id, scopes),
            move |this, _, _| this.status.note = Some(note),
            cx,
        );
    }

    fn revoke_grant(&mut self, client: &McpClient, cx: &mut Context<Self>) {
        let (id, project_id) = (client.id.clone(), self.project_id.clone());
        let note = mcp::revoke_grant_note(&client.name, &self.project_name);
        self.perform(
            format!("grant:{}", client.id),
            move |api| mcp::revoke_grant(api, &id, &project_id),
            move |this, _, _| this.status.note = Some(note),
            cx,
        );
    }

    fn revoke_client(&mut self, client: &McpClient, cx: &mut Context<Self>) {
        let id = client.id.clone();
        let note = mcp::revoke_client_note(&client.name);
        self.perform(
            format!("client:{}", client.id),
            move |api| mcp::revoke_client(api, &id),
            {
                let id = client.id.clone();
                move |this, _, _| {
                    if this.minted.as_ref().is_some_and(|m| m.client_id == id) {
                        this.minted = None;
                    }
                    this.status.note = Some(note);
                }
            },
            cx,
        );
    }

    fn rotate_client(&mut self, client: &McpClient, cx: &mut Context<Self>) {
        let id = client.id.clone();
        self.perform(
            format!("rotate:{}", client.id),
            move |api| mcp::rotate_client(api, &id),
            |this, minted, _| {
                this.minted = Some(minted);
                this.status.note = Some(mcp::ROTATED_NOTE.to_owned());
            },
            cx,
        );
    }

    fn copy_token(&mut self, cx: &mut Context<Self>) {
        if let Some(minted) = &self.minted {
            cx.write_to_clipboard(ClipboardItem::new_string(minted.token.clone()));
            self.status = WriteStatus {
                note: Some(mcp::COPIED_NOTE.to_owned()),
                ..Default::default()
            };
            cx.notify();
        }
    }

    fn client_card(&self, client: &McpClient, now: i64, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let granted = mcp::grant_for(client, &self.project_id).is_some();
        let scopes = mcp::scopes_for(client, &self.project_id);
        let row_busy = self.busy.as_deref() == Some(&format!("scopes:{}", client.id))
            || self.busy.as_deref() == Some(&format!("grant:{}", client.id));
        let id = |name: &str| SharedString::from(format!("mcp-{name}-{}", client.id));

        let toggles = mcp::SCOPES.iter().map(|(scope, label)| {
            let (owned, current, target) = (client.clone(), scopes.clone(), *scope);
            Checkbox::new(id(scope), *label)
                .checked(scopes.iter().any(|s| s == scope))
                .disabled(row_busy)
                .on_toggle(cx.listener(move |this, checked: &bool, _, cx| {
                    let next = mcp::toggle_scope(&current, target, *checked);
                    this.save_scopes(&owned, next, cx)
                }))
        });

        let (grant_client, rotate, revoke) = (client.clone(), client.clone(), client.clone());
        let grant_button = if granted {
            Button::new(id("revoke-grant"), "Revoke project access")
                .danger()
                .disabled(row_busy)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.revoke_grant(&grant_client, cx)
                }))
        } else {
            Button::new(id("grant"), "Grant to this project")
                .disabled(row_busy)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.save_scopes(&grant_client, mcp::default_scopes(), cx)
                }))
        };

        div()
            .flex_1()
            .min_w(px(280.))
            .flex()
            .flex_col()
            .gap(px(7.))
            .px(px(10.))
            .py(px(9.))
            .rounded(px(7.))
            .border_1()
            .border_color(color(if granted {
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
                    .child(div().min_w_0().truncate().child(client.name.clone()))
                    .child(Tag::new(if granted { "granted" } else { "no access" })),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(color(base.faint))
                    .child(mcp::client_sub(client, now)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(12.))
                    .gap_y(px(5.))
                    .text_size(text::control())
                    .children(toggles),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(grant_button)
                    .child(div().flex_1())
                    .child(
                        Button::new(id("rotate"), "Rotate token")
                            .disabled(row_busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.rotate_client(&rotate, cx)
                            })),
                    )
                    .child(
                        Button::new(id("revoke"), "Revoke client")
                            .danger()
                            .disabled(row_busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.revoke_client(&revoke, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn minted_box(&self, minted: &Minted, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(10.))
            .py(px(9.))
            .rounded(px(7.))
            .border_1()
            .border_color(color(base.accent_dim))
            .bg(color(base.panel_2))
            .child(
                div()
                    .text_size(text::control())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Copy this token now"),
            )
            .child(hint_text(
                "This is the only time Autopilot will show it. Put it in the client's secret store, never in a note, prompt or tool description.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(color(base.line))
                            .bg(color(base.bg))
                            .overflow_hidden()
                            .child(mono(minted.token.clone())),
                    )
                    .child(
                        Button::new("mcp-token-copy", "Copy")
                            .primary()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.copy_token(cx)
                            })),
                    )
                    .child(Button::new("mcp-token-done", "Done").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.minted = None;
                            cx.notify();
                        },
                    ))),
            )
            .into_any_element()
    }
}

fn log_row(id: String, tone: Tone, title: String, meta: Vec<String>) -> AnyElement {
    let base = theme().base;
    div()
        .id(SharedString::from(id))
        .flex()
        .items_center()
        .gap(px(7.))
        .px(px(7.))
        .py(px(6.))
        .rounded(px(6.))
        .text_size(text::control())
        .text_color(color(base.dim))
        .child(StatusDot::new(match tone {
            Tone::Green => DotTone::Live,
            Tone::Amber => DotTone::Warning,
            _ => DotTone::Error,
        }))
        .child(div().flex_1().min_w_0().truncate().child(title))
        .children(meta.into_iter().map(|m| {
            div()
                .text_size(px(10.))
                .text_color(color(base.faint))
                .child(m)
        }))
        .into_any_element()
}

impl Render for AgentsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = now_seconds();
        let (active, revoked) = mcp::split_clients(&self.clients);
        let blank = self.name.read(cx).text().trim().is_empty();

        let mut clients = panel(
            "External MCP clients",
            Some(mcp::granted_count(&self.clients, &self.project_id)),
            vec![hint_text("Scoped to this project · revocable").into_any_element()],
        )
        .child(prose("External agents authenticate with a bearer token and only see the projects and scopes you grant. They read the same project and ticket state as the PM, file notes under their own name, and propose work through the project's existing autonomy — nothing here gives raw database access or a new start path."))
        .children(self.status.banners())
        .children(self.minted.clone().map(|minted| self.minted_box(&minted, cx)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().flex_1().min_w_0().child(self.name.clone()))
                .child(
                    Button::new("mcp-create", "Create client")
                        .primary()
                        .disabled(self.busy.is_some() || blank)
                        .pending(self.busy.as_deref() == Some("create"))
                        .pending_label("Creating…")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create(cx))),
                ),
        )
        .child(hint_text("Create a separate client for each agent or machine. A client's token is independent of every other client's, so one can be revoked without disturbing the rest."));
        clients = if !self.loaded {
            clients.child(EmptyNote::new("Loading MCP clients…").compact())
        } else if active.is_empty() {
            clients.child(empty(
                "No external client yet. Create one above to connect an MCP-compatible agent.",
            ))
        } else {
            let cards: Vec<AnyElement> = active
                .iter()
                .map(|client| self.client_card(client, now, cx))
                .collect();
            clients.child(div().flex().flex_wrap().gap(px(8.)).children(cards))
        };

        let mut activity = panel(
            "Recent MCP activity",
            Some(self.calls.len()),
            vec![hint_text("Every call is recorded with the client name").into_any_element()],
        );
        activity = if self.calls.is_empty() {
            activity.child(empty("No MCP call has been made for this project yet."))
        } else {
            activity.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(self.calls.iter().map(|call| {
                        log_row(
                            format!("mcp-call-{}", call.id),
                            mcp::call_tone(&call.outcome),
                            call.tool.clone(),
                            vec![
                                call.client_name.clone(),
                                call.outcome.clone(),
                                relative_time(&call.created_at, now),
                            ],
                        )
                    })),
            )
        };

        let mut wide = vec![clients.into_any_element(), activity.into_any_element()];
        if !revoked.is_empty() {
            wide.push(
                panel("Revoked clients", Some(revoked.len()), Vec::new())
                    .child(prose("These clients no longer authenticate. Their names stay visible so past audit rows remain readable."))
                    .child(div().flex().flex_col().gap(px(2.)).children(revoked.iter().map(|client| {
                        log_row(
                            format!("mcp-revoked-{}", client.id),
                            Tone::Red,
                            client.name.clone(),
                            vec![
                                format!("token {}…", client.token_prefix),
                                format!(
                                    "revoked {}",
                                    client
                                        .revoked_at
                                        .as_deref()
                                        .map(|at| relative_time(at, now))
                                        .unwrap_or_default()
                                ),
                            ],
                        )
                    })))
                    .into_any_element(),
            );
        }
        columns(wide, Vec::new())
    }
}

impl ProjectsScreen {
    /// The Agents tab: shared tools above the external MCP clients. Both are
    /// kept while this project's tab stays open.
    pub(super) fn agents_tab(&mut self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let current = self
            .tools
            .as_ref()
            .filter(|panel| panel.read(cx).project_id() == project.id)
            .cloned();
        let tools = current.unwrap_or_else(|| {
            let client = self.client.clone();
            let panel = cx.new(|cx| {
                crate::projects::tools::ToolsPanel::new(
                    client,
                    project.id.clone(),
                    project.name.clone(),
                    cx,
                )
            });
            self.tools = Some(panel.clone());
            panel
        });
        if tools.read(cx).project_id() == project.id {
            // The project name is only shown in the grant dialog; keep it fresh
            // when the snapshot renames the project.
            let name = project.name.clone();
            tools.update(cx, |panel, _| panel.set_project_name(name));
        }

        let current = self
            .agents
            .as_ref()
            .filter(|panel| panel.read(cx).project_id == project.id)
            .cloned();
        let panel = current.unwrap_or_else(|| {
            let client = self.client.clone();
            let panel = cx.new(|cx| AgentsPanel::new(client, project, cx));
            self.agents = Some(panel.clone());
            panel
        });
        if panel.read(cx).project_name != project.name {
            let name = project.name.clone();
            panel.update(cx, |panel, _| panel.project_name = name);
        }
        let dialogs = tools.read(cx).dialogs();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(tools.into_any_element())
            .child(panel.into_any_element())
            .child(dialogs)
            .into_any_element()
    }
}
