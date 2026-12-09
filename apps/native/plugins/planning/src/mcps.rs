//! The MCPs tab: the project's own MCP servers with their state, an add form,
//! and a drawer for one server's per-agent access and credentials. Writes are
//! the `project.mcp.*` commands, the same configuration the PM's `save_mcp`
//! applies. A credential is never typed here: asking for one opens the
//! protected reply in the PM conversation, and this tab only shows whether it
//! is stored. An OAuth server signs in through the browser: the tab opens
//! the authorization page and the server keeps the tokens.

use super::tabs::note;
use super::{Loaded, PlanningScreen};
use autopilot_kit::cards::{card, hint, row, title};
use autopilot_kit::screen::{self, section_head, tab_body};
use autopilot_shared::mcp_oauth_relay::{client_id_hint, SIGN_IN_NOTE};
use autopilot_shared::planning::{list_should_reload, PlanningTab};
use autopilot_shared::project_mcps::{
    access_line, access_payload, toggled, McpForm, ProjectMcp, ProjectMcps,
};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, Checkbox, Count, Field, Pill, Segmented, TextInput};
use autopilot_ui::choice::ChoiceBuilder;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, ClickEvent, Context, Entity, FontWeight, SharedString, Window};

/// The width of the access drawer.
const DRAWER_WIDTH: f32 = 340.;

/// What the MCPs tab holds besides the loaded list.
pub(super) struct McpTab {
    pub(super) list: Loaded<ProjectMcps>,
    /// One read in flight; a reload asked for meanwhile (a save's hint) runs after it.
    read: screen::Coalesced,
    query: Entity<TextInput>,
    /// 0 is "All", 1 is "Needs attention".
    filter: usize,
    /// The server whose drawer is open.
    open: Option<String>,
    /// The agents ticked in the drawer, until saved.
    draft: Vec<String>,
    /// The server `draft` was taken from, so a drawer restored on launch fills it once.
    draft_for: Option<String>,
    adding: bool,
    http: bool,
    oauth: bool,
    name: Entity<TextInput>,
    description: Entity<TextInput>,
    command: Entity<TextInput>,
    url: Entity<TextInput>,
    credentials: Entity<TextInput>,
    client_id: Entity<TextInput>,
    /// A removal waits for a second click.
    confirm_remove: bool,
    busy: bool,
    error: Option<String>,
}

impl McpTab {
    pub(super) fn new(cx: &mut Context<PlanningScreen>) -> Self {
        let query = cx.new(|cx| TextInput::new("Search MCPs…", cx));
        cx.observe(&query, |_, _, cx| cx.notify()).detach();
        Self {
            list: Loaded::default(),
            read: screen::Coalesced::default(),
            query,
            filter: 0,
            open: None,
            draft: Vec::new(),
            draft_for: None,
            adding: false,
            http: false,
            oauth: false,
            name: cx.new(|cx| TextInput::new("Name, e.g. GitHub", cx)),
            description: cx.new(|cx| TextInput::new("What it is for (optional)", cx)),
            command: cx.new(|cx| TextInput::new("Command, e.g. npx -y @modelcontextprotocol/server-github", cx)),
            url: cx.new(|cx| TextInput::new("https://example.com/mcp", cx)),
            credentials: cx.new(|cx| {
                TextInput::new("Credential variables, e.g. GITHUB_TOKEN=Token (optional)", cx)
            }),
            client_id: cx.new(|cx| TextInput::new("Client ID (only if the server has no dynamic registration)", cx)),
            confirm_remove: false,
            busy: false,
            error: None,
        }
    }

    pub(super) fn reset(&mut self) {
        // A drawer restored from the state file survives the first project it
        // is opened for; one for a project that was loaded closes.
        if !self.list.key.is_empty() {
            self.open = None;
        }
        self.list = Loaded::default();
        self.adding = false;
        self.confirm_remove = false;
        self.error = None;
    }

    fn form(&self, cx: &gpui::App) -> McpForm {
        McpForm {
            name: self.name.read(cx).text().to_owned(),
            description: self.description.read(cx).text().to_owned(),
            http: self.http,
            oauth: self.oauth,
            client_id: self.client_id.read(cx).text().to_owned(),
            command: self.command.read(cx).text().to_owned(),
            url: self.url.read(cx).text().to_owned(),
            credentials: self.credentials.read(cx).text().to_owned(),
        }
    }

    fn open_server(&self) -> Option<&ProjectMcp> {
        let id = self.open.as_deref()?;
        self.list.value.as_ref()?.server(id)
    }
}

impl PlanningScreen {
    /// The drawer open at launch, as the state file remembered it.
    pub fn with_open_mcp(mut self, id: Option<String>) -> Self {
        self.mcps.open = id;
        self
    }

    pub fn open_mcp_id(&self) -> Option<&str> {
        self.mcps.open.as_deref()
    }

    /// Whether to read the list again: always on opening the tab, and on a
    /// change hint while the tab shows or a list for this project is held.
    pub(super) fn mcps_should_reload(&self, hint: bool) -> bool {
        list_should_reload(
            self.tab == PlanningTab::Mcps,
            self.project.is_some(),
            self.project.as_deref() == Some(self.mcps.list.key.as_str())
                && self.mcps.list.value.is_some(),
            hint,
        )
    }

    pub(super) fn load_mcps(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.mcps.list.key != project {
            self.mcps.list = Loaded {
                key: project.clone(),
                ..Default::default()
            };
        }
        // A read already in flight may predate the write; queue one after it.
        if !self.mcps.read.start() {
            return;
        }
        self.mcps.list.loading = true;
        let request = project.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.project_mcps(&request),
            move |this, result, cx| {
                this.mcps.list.loading = false;
                let again = this.mcps.read.finish();
                // An answer for a project no longer selected is dropped; the
                // queued read is for the one that is.
                let current = this.mcps.list.key == project;
                match result {
                    _ if !current => {}
                    Ok(view) => {
                        // A drawer for a server that is gone closes.
                        if this
                            .mcps
                            .open
                            .as_deref()
                            .is_some_and(|id| view.server(id).is_none())
                        {
                            this.mcps.open = None;
                        }
                        if let Some(server) = this.mcps.open.as_deref().and_then(|id| view.server(id)) {
                            if this.mcps.draft_for.as_deref() != Some(server.id.as_str()) {
                                this.mcps.draft = server.access.clone();
                                this.mcps.draft_for = Some(server.id.clone());
                            }
                        }
                        this.mcps.list.value = Some(view);
                        this.mcps.list.error = None;
                    }
                    Err(error) => this.mcps.list.error = Some(error.to_string()),
                }
                if again {
                    this.load_mcps(cx);
                }
            },
        );
    }

    fn open_mcp(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(server) = self.mcps.list.value.as_ref().and_then(|view| view.server(id)) else {
            return;
        };
        self.mcps.draft = server.access.clone();
        self.mcps.draft_for = Some(id.to_owned());
        self.mcps.open = Some(id.to_owned());
        self.mcps.confirm_remove = false;
        self.mcps.error = None;
        cx.notify();
    }

    /// "Ask the PM to add one": the Conversation tab with the request started.
    fn ask_pm_for_mcp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(PlanningTab::Conversation, cx);
        if let Some((_, chat)) = &self.chat {
            chat.update(cx, |chat, cx| {
                chat.set_draft(
                    "Add an MCP server to this project: ".to_owned(),
                    window,
                    cx,
                )
            });
        }
    }

    /// Save the new server, then ask for each credential it lacks through the
    /// protected reply in the PM conversation.
    fn add_mcp(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.mcps.busy {
            return;
        }
        let payload = match self.mcps.form(cx).payload(&project) {
            Ok(payload) => payload,
            Err(problem) => {
                self.mcps.error = Some(problem);
                return;
            }
        };
        self.mcps.busy = true;
        self.mcps.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let saved = client.save_project_mcp(payload)?;
                let mut asked = 0;
                let mut sign_in = None;
                if let Some(mcp) = &saved.mcp {
                    for credential in mcp.credentials.iter().filter(|c| !c.stored) {
                        client.request_mcp_credential(&project, &mcp.id, &credential.env_var)?;
                        asked += 1;
                    }
                    // An OAuth server goes straight to its sign-in; a refusal
                    // there leaves the server saved, showing why in its drawer.
                    if mcp.is_oauth() {
                        sign_in = Some(client.start_mcp_oauth(&project, &mcp.id));
                    }
                }
                Ok((saved, asked, sign_in))
            },
            |this, result, cx| {
                this.mcps.busy = false;
                match result {
                    Ok((saved, asked, sign_in)) => {
                        // A refused sign-in says why in the tab; no browser opens.
                        match sign_in {
                            Some(Ok(url)) => cx.open_url(&url),
                            Some(Err(error)) => this.mcps.error = Some(error.message()),
                            None => {}
                        }
                        this.mcps.adding = false;
                        for input in [
                            &this.mcps.name,
                            &this.mcps.description,
                            &this.mcps.command,
                            &this.mcps.url,
                            &this.mcps.credentials,
                            &this.mcps.client_id,
                        ] {
                            input.update(cx, |input, cx| input.set_text("", cx));
                        }
                        this.load_mcps(cx);
                        if let Some(mcp) = saved.mcp {
                            this.mcps.open = Some(mcp.id.clone());
                            this.mcps.draft_for = Some(mcp.id);
                            this.mcps.draft = mcp.access;
                        }
                        // The protected prompt lives in the PM conversation.
                        if asked > 0 && this.chat.is_some() {
                            this.set_tab(PlanningTab::Conversation, cx);
                        }
                    }
                    Err(error) => this.mcps.error = Some(error.message()),
                }
            },
        );
    }

    fn save_mcp_access(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(server)) = (self.project.clone(), self.mcps.open_server().cloned())
        else {
            return;
        };
        if self.mcps.busy {
            return;
        }
        let payload = access_payload(&project, &server, &self.mcps.draft);
        self.mcps.busy = true;
        self.mcps.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.save_project_mcp(payload),
            |this, result, cx| {
                this.mcps.busy = false;
                match result {
                    Ok(_) => this.load_mcps(cx),
                    Err(error) => this.mcps.error = Some(error.message()),
                }
            },
        );
    }

    /// Replace or enter one credential: the protected reply, in the PM conversation.
    fn ask_mcp_credential(&mut self, env_var: String, cx: &mut Context<Self>) {
        let (Some(project), Some(server)) = (self.project.clone(), self.mcps.open_server().cloned())
        else {
            return;
        };
        if self.mcps.busy {
            return;
        }
        self.mcps.busy = true;
        self.mcps.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.request_mcp_credential(&project, &server.id, &env_var),
            |this, result, cx| {
                this.mcps.busy = false;
                match result {
                    Ok(()) => this.set_tab(PlanningTab::Conversation, cx),
                    Err(error) => this.mcps.error = Some(error.message()),
                }
            },
        );
    }

    /// Open the server's sign-in page in the browser. The tab refreshes when
    /// the browser comes back, since the callback announces the change.
    fn sign_in_mcp(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(server)) = (self.project.clone(), self.mcps.open_server().cloned())
        else {
            return;
        };
        if self.mcps.busy {
            return;
        }
        self.mcps.busy = true;
        self.mcps.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.start_mcp_oauth(&project, &server.id),
            |this, result, cx| {
                this.mcps.busy = false;
                match result {
                    Ok(url) => cx.open_url(&url),
                    Err(error) => {
                        this.mcps.error = Some(error.message());
                        this.load_mcps(cx);
                    }
                }
            },
        );
    }

    /// Forget the server's tokens; it then waits for a new sign-in.
    fn disconnect_mcp(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(server)) = (self.project.clone(), self.mcps.open_server().cloned())
        else {
            return;
        };
        if self.mcps.busy {
            return;
        }
        self.mcps.busy = true;
        self.mcps.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.disconnect_mcp_oauth(&project, &server.id),
            |this, result, cx| {
                this.mcps.busy = false;
                match result {
                    Ok(()) => this.load_mcps(cx),
                    Err(error) => this.mcps.error = Some(error.message()),
                }
            },
        );
    }

    fn remove_mcp(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(server)) = (self.project.clone(), self.mcps.open_server().cloned())
        else {
            return;
        };
        if !self.mcps.confirm_remove {
            self.mcps.confirm_remove = true;
            cx.notify();
            return;
        }
        if self.mcps.busy {
            return;
        }
        self.mcps.busy = true;
        self.mcps.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.remove_project_mcp(&project, &server.id),
            |this, result, cx| {
                this.mcps.busy = false;
                this.mcps.confirm_remove = false;
                match result {
                    Ok(()) => {
                        this.mcps.open = None;
                        this.load_mcps(cx);
                    }
                    Err(error) => this.mcps.error = Some(error.message()),
                }
            },
        );
    }

    pub(super) fn render_mcps(&self, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.mcps;
        let mut body = tab_body("planning-mcps")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_head("Project MCPs", None))
                    .when_some(tab.list.value.as_ref(), |el, view| {
                        el.child(Count::new(view.servers.len()))
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("mcp-ask-pm", "Ask the PM to add one").on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| this.ask_pm_for_mcp(window, cx),
                        )),
                    )
                    .child(Button::new("mcp-add", "Add MCP").primary().on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.mcps.adding = !this.mcps.adding;
                            this.mcps.error = None;
                            cx.notify();
                        },
                    ))),
            )
            .child(hint(
                "MCP servers this project’s agents can call. Credentials are kept in the credential store and are never shown after entry. Agents only see the servers they are granted.",
            ));

        if let Some(error) = &tab.list.error {
            body = body.child(Banner::error(format!("Could not load the MCPs: {error}")));
        }
        if tab.adding {
            body = body.child(self.render_mcp_form(cx));
        }
        let Some(view) = &tab.list.value else {
            return self.mcp_layout(
                body.child(note("Loading the project’s MCPs…")).into_any_element(),
                cx,
            );
        };

        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(tab.query.clone()))
                .child(
                    Segmented::new("mcp-filter")
                        .items(["All", "Needs attention"])
                        .selected(tab.filter)
                        .on_select(cx.listener(|this, ix: &usize, _, cx| {
                            this.mcps.filter = *ix;
                            cx.notify();
                        })),
                ),
        );

        let query = tab.query.read(cx).text().to_owned();
        let shown = view.shown(&query, tab.filter == 1);
        if shown.is_empty() {
            body = body.child(note(if view.servers.is_empty() {
                "No MCP servers yet. Add one here, or ask the PM to."
            } else {
                "No MCP matches."
            }));
        } else {
            body = body.child(self.render_mcp_table(&shown, view, cx));
        }
        self.mcp_layout(body.into_any_element(), cx)
    }

    /// The list and, when a server is open, its drawer beside it.
    fn mcp_layout(&self, list: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let drawer = self
            .mcps
            .open_server()
            .zip(self.mcps.list.value.as_ref())
            .map(|(server, view)| self.render_mcp_drawer(server, view, cx));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(div().flex_1().min_w_0().flex().flex_col().child(list))
            .when_some(drawer, |el, drawer| {
                el.child(
                    div()
                        .w(px(DRAWER_WIDTH))
                        .flex_none()
                        .border_l_1()
                        .border_color(color(base.line))
                        .bg(color(base.panel))
                        .child(drawer),
                )
            })
            .into_any_element()
    }

    fn render_mcp_form(&self, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.mcps;
        card()
            .flex_none()
            .child(title("Add an MCP server"))
            .child(Field::new("Name", tab.name.clone()))
            .child(Field::new("Description", tab.description.clone()))
            .child(
                Segmented::new("mcp-transport")
                    .items(["Command (stdio)", "URL (HTTP)"])
                    .selected(usize::from(tab.http))
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.mcps.http = *ix == 1;
                        cx.notify();
                    })),
            )
            .child(if tab.http {
                Field::new("URL", tab.url.clone())
            } else {
                Field::new("Command", tab.command.clone())
            })
            .when(tab.http, |el| {
                el.child(
                    Segmented::new("mcp-auth")
                        .items(["Token or none", "OAuth sign-in"])
                        .selected(usize::from(tab.oauth))
                        .on_select(cx.listener(|this, ix: &usize, _, cx| {
                            this.mcps.oauth = *ix == 1;
                            cx.notify();
                        })),
                )
            })
            .child(if tab.http && tab.oauth {
                Field::new("Client ID", tab.client_id.clone()).hint(client_id_hint())
            } else {
                Field::new("Credentials", tab.credentials.clone()).hint(
                    "Only the variable names. After saving, each value is requested through the protected reply in the PM conversation.",
                )
            })
            .when_some(tab.error.clone(), |el, error| el.child(Banner::error(error)))
            .child(
                row()
                    .child(
                        Button::new("mcp-form-save", "Add MCP")
                            .primary()
                            .pending(tab.busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.add_mcp(cx))),
                    )
                    .child(Button::new("mcp-form-cancel", "Cancel").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.mcps.adding = false;
                            this.mcps.error = None;
                            cx.notify();
                        },
                    ))),
            )
            .into_any_element()
    }

    fn render_mcp_table(
        &self,
        shown: &[&ProjectMcp],
        view: &ProjectMcps,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let head = |label: &'static str, width: Option<f32>| {
            let cell = div()
                .text_size(text::small())
                .text_color(color(base.faint))
                .child(label);
            match width {
                Some(width) => cell.w(px(width)).flex_none(),
                None => cell.flex_1().min_w_0(),
            }
        };
        let rows = shown.iter().map(|server| {
            let id = server.id.clone();
            let open = self.mcps.open.as_deref() == Some(server.id.as_str());
            div()
                .id(SharedString::from(format!("mcp-row-{id}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(16.))
                .py(px(10.))
                .border_t_1()
                .border_color(color(base.line_soft))
                .cursor_pointer()
                .when(open, |el| el.bg(color(base.panel_3)))
                .hover(move |el| el.bg(color(base.panel_2)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open_mcp(&id, cx)))
                .child(
                    div()
                        .w(px(200.))
                        .flex_none()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color(base.text))
                                .child(server.name.clone()),
                        )
                        .when(!server.description.is_empty(), |el| {
                            el.child(
                                div()
                                    .truncate()
                                    .text_size(text::small())
                                    .text_color(color(base.faint))
                                    .child(server.description.clone()),
                            )
                        }),
                )
                .child(
                    div()
                        .w(px(150.))
                        .flex_none()
                        .child(Pill::new(server.status_pill(), server.status_label())),
                )
                .child(
                    div()
                        .w(px(180.))
                        .flex_none()
                        .truncate()
                        .text_size(text::control())
                        .text_color(color(base.dim))
                        .child(
                            server
                                .problem()
                                .filter(|_| server.status == "unavailable")
                                .unwrap_or_else(|| server.credentials_line()),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(text::control())
                        .text_color(color(base.text))
                        .child(access_line(&server.access, &view.agents)),
                )
                .child(div().flex_none().text_color(color(base.faint)).child("›"))
                .into_any_element()
        });
        div()
            .flex_none()
            .rounded(theme().radius())
            .border_1()
            .border_color(color(base.line))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(8.))
                    .child(head("Name", Some(200.)))
                    .child(head("Status", Some(150.)))
                    .child(head("Credentials", Some(180.)))
                    .child(head("Agent access", None))
                    .child(div().w(px(8.)).flex_none()),
            )
            .children(rows)
            .into_any_element()
    }

    fn render_mcp_drawer(
        &self,
        server: &ProjectMcp,
        view: &ProjectMcps,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let tab = &self.mcps;
        let changed = {
            let mut saved = server.access.clone();
            let mut draft = tab.draft.clone();
            saved.sort();
            draft.sort();
            saved != draft
        };
        let sign_in = server.is_oauth().then(|| self.render_mcp_sign_in(server, cx));
        let agents = view.agents.clone();
        let toggles = view.agents.iter().map(|agent| {
            let key = agent.key.clone();
            let all = agents.clone();
            let label = if agent.key == agent.label {
                agent.label.clone()
            } else {
                format!("{} · {}", agent.label, agent.key)
            };
            Checkbox::new(SharedString::from(format!("mcp-agent-{key}")), label)
                .checked(tab.draft.contains(&key))
                .on_toggle(cx.listener(move |this, on: &bool, _, cx| {
                    this.mcps.draft = toggled(&this.mcps.draft, &key, *on, &all);
                    cx.notify();
                }))
                .into_any_element()
        });
        let credentials = server.credentials.iter().map(|credential| {
            let env_var = credential.env_var.clone();
            row()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(text::control())
                        .text_color(color(base.dim))
                        .child(if credential.stored {
                            format!("{} · ••••••••  stored", credential.label)
                        } else {
                            format!("{} · needed", credential.label)
                        }),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("mcp-credential-{env_var}")),
                        if credential.stored { "Replace…" } else { "Enter…" },
                    )
                    .pending(tab.busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.ask_mcp_credential(env_var.clone(), cx)
                    })),
                )
                .into_any_element()
        });
        div()
            .id("mcp-drawer")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(16.))
            .py(px(14.))
            .child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(title(server.name.clone()))
                            .when(!server.description.is_empty(), |el| {
                                el.child(hint(server.description.clone()))
                            }),
                    )
                    .child(Pill::new(server.status_pill(), server.status_label()))
                    .child(Button::new("mcp-close", "✕").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.mcps.open = None;
                            cx.notify();
                        },
                    ))),
            )
            .when_some(server.problem(), |el, problem| el.child(hint(problem)))
            .child(section_head("Agent access", None))
            .child(hint(format!(
                "Choose which agents started in this project can use {}.",
                server.name
            )))
            .child(div().flex().flex_col().gap(px(8.)).children(toggles))
            .map(|el| {
                if let Some(sign_in) = sign_in {
                    el.child(sign_in)
                } else {
                    el.child(section_head("Credentials", None))
                        .children(credentials)
                        .when(server.credentials.is_empty(), |el| {
                            el.child(hint("This server needs no credentials."))
                        })
                        .child(hint(
                            "Replacing opens the protected credential prompt. The value is never shown here or in chat.",
                        ))
                }
            })
            .child(hint(
                "Changes follow this project’s autonomy rules: under “Ask first” they wait for your approval.",
            ))
            .when_some(tab.error.clone(), |el, error| el.child(Banner::error(error)))
            .child(
                row()
                    .child(
                        Button::new(
                            "mcp-remove",
                            if tab.confirm_remove { "Confirm remove" } else { "Remove MCP" },
                        )
                        .danger()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.remove_mcp(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("mcp-save-access", "Save access")
                            .primary()
                            .disabled(!changed)
                            .pending(tab.busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.save_mcp_access(cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// An OAuth server's sign-in: its state and the buttons that change it.
    fn render_mcp_sign_in(&self, server: &ProjectMcp, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.mcps;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_head("Sign-in", None))
            .child(hint(server.sign_in_line()))
            .child(
                row()
                    .child(
                        Button::new("mcp-sign-in", server.sign_in_label())
                            .when(!server.signed_in(), |button| button.primary())
                            .pending(tab.busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.sign_in_mcp(cx))),
                    )
                    .when(server.signed_in(), |el| {
                        el.child(
                            Button::new("mcp-disconnect", "Disconnect")
                                .pending(tab.busy)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.disconnect_mcp(cx)
                                })),
                        )
                    }),
            )
            .child(hint(SIGN_IN_NOTE))
            .into_any_element()
    }
}
