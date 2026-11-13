//! The project Agents tab's shared-tool surface.
//!
//! The library is install-wide; this panel reads it with the project's secret
//! availability and writes the same `/api/tools/*` requests as the web
//! former workbench. The toolbox shows only grants that apply to this project, the
//! library shows every definition, and both keep the definition version the
//! grant pinned.

use super::{empty, panel, prose, WriteStatus};
use crate::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::projects::tools::{self, ToolDefinition, ToolGrant, ToolSecretRef};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{
    hint_text, mono, Button, Checkbox, Dialog, EmptyNote, Field, Select, Tag, TextInput,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, FontWeight,
    SharedString, Subscription, Window,
};

pub struct ToolsPanel {
    client: ApiClient,
    project_id: String,
    project_name: String,
    tools: Vec<ToolDefinition>,
    refs: Vec<ToolSecretRef>,
    loaded: bool,
    busy: Option<String>,
    status: WriteStatus,
    editor: Option<(Entity<ToolEditor>, Subscription)>,
    grant: Option<(Entity<GrantDialog>, Subscription)>,
}

enum ToolEditorEvent {
    Close,
    Saved(String),
}

enum GrantDialogEvent {
    Close,
    Granted(String),
}

impl ToolsPanel {
    pub(super) fn new(
        client: ApiClient,
        project_id: String,
        project_name: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut panel = Self {
            client,
            project_id,
            project_name,
            tools: Vec::new(),
            refs: Vec::new(),
            loaded: false,
            busy: None,
            status: WriteStatus::default(),
            editor: None,
            grant: None,
        };
        panel.load(cx);
        panel
    }

    pub(super) fn project_id(&self) -> &str {
        &self.project_id
    }

    pub(super) fn set_project_name(&mut self, name: String) {
        self.project_name = name;
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let project_id = self.project_id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(tools::load(&client, &project_id)),
            |this, result, _| match result {
                Ok(Ok(state)) => {
                    this.tools = state.tools;
                    this.refs = state.refs;
                    this.loaded = true;
                }
                Ok(Err(error)) => this.status.error = Some(error),
                Err(error) => this.status.error = Some(tools::request_error(&error)),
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
                    Err(error) => this.status.error = Some(tools::request_error(&error)),
                }
            },
        );
        cx.notify();
    }

    fn revoke(&mut self, tool: &ToolDefinition, grant: &ToolGrant, cx: &mut Context<Self>) {
        let (tool_id, grant_id) = (tool.id.clone(), grant.id.clone());
        let note = tools::revoked_note(&tool.name, &tools::scope_label(grant, &self.project_id));
        self.perform(
            format!("revoke:{}", grant.id),
            move |api| tools::revoke(api, &tool_id, &grant_id),
            move |this, _, _| this.status.note = Some(note),
            cx,
        );
    }

    fn move_grant(&mut self, tool: &ToolDefinition, grant: &ToolGrant, cx: &mut Context<Self>) {
        let (tool_id, scope_kind, scope_id) = (
            tool.id.clone(),
            grant.scope_kind.clone(),
            grant.scope_id.clone(),
        );
        let version = tool.current_version;
        let note = tools::moved_note(
            &tool.name,
            &tools::scope_label(grant, &self.project_id),
            version,
        );
        self.perform(
            format!("move:{}", grant.id),
            move |api| tools::set_grant(api, &tool_id, &scope_kind, &scope_id, Some(version)),
            move |this, _, _| this.status.note = Some(note),
            cx,
        );
    }

    fn open_editor(&mut self, tool: Option<ToolDefinition>, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| ToolEditor::new(self.client.clone(), tool, self.refs.clone(), cx));
        let subscription = cx.subscribe(
            &editor,
            |this, _, event: &ToolEditorEvent, cx| match event {
                ToolEditorEvent::Close => {
                    this.editor = None;
                    cx.notify();
                }
                ToolEditorEvent::Saved(note) => {
                    this.editor = None;
                    this.status = WriteStatus {
                        note: Some(note.clone()),
                        ..Default::default()
                    };
                    this.load(cx);
                }
            },
        );
        self.editor = Some((editor, subscription));
        cx.notify();
    }

    fn open_grant(&mut self, tool_id: Option<String>, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| {
            GrantDialog::new(
                self.client.clone(),
                self.tools.clone(),
                self.project_id.clone(),
                self.project_name.clone(),
                tool_id,
                cx,
            )
        });
        let subscription = cx.subscribe(
            &dialog,
            |this, _, event: &GrantDialogEvent, cx| match event {
                GrantDialogEvent::Close => {
                    this.grant = None;
                    cx.notify();
                }
                GrantDialogEvent::Granted(note) => {
                    this.grant = None;
                    this.status = WriteStatus {
                        note: Some(note.clone()),
                        ..Default::default()
                    };
                    this.load(cx);
                }
            },
        );
        self.grant = Some((dialog, subscription));
        cx.notify();
    }

    fn toolbox_row(&self, tool: &ToolDefinition, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let grants: Vec<&ToolGrant> = tool.visible_grants(&self.project_id).collect();
        let mut chips = Vec::new();
        for grant in grants {
            let label = tools::scope_label(grant, &self.project_id);
            let (move_tool, move_grant_clone) = (tool.clone(), grant.clone());
            let (revoke_tool, revoke_grant_clone) = (tool.clone(), grant.clone());
            chips.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(7.))
                    .py(px(3.))
                    .rounded(px(999.))
                    .border_1()
                    .border_color(color(base.line))
                    .bg(color(base.panel_2))
                    .text_size(px(10.5))
                    .text_color(color(base.dim))
                    .child(format!("{label} · v{}", grant.version))
                    .when(grant.version < tool.current_version, |el| {
                        el.child(
                            Button::new(
                                SharedString::from(format!("tool-move-{}-{}", tool.id, grant.id)),
                                format!("Use v{}", tool.current_version),
                            )
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.move_grant(&move_tool, &move_grant_clone, cx)
                                },
                            )),
                        )
                    })
                    .child(
                        Button::new(
                            SharedString::from(format!("tool-revoke-{}-{}", tool.id, grant.id)),
                            "Revoke",
                        )
                        .danger()
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.revoke(&revoke_tool, &revoke_grant_clone, cx)
                            },
                        )),
                    ),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .px(px(10.))
            .py(px(9.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.line_soft))
            .bg(color(base.panel_2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .text_size(text::heading())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tool.name.clone()),
                    )
                    .child(Tag::new(tool.key.clone()))
                    .child(Tag::new(format!("v{}", tool.current_version)))
                    .when(!tool.executable, |el| el.child(Tag::new("management only"))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .flex_wrap()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(mono(tool.permission.clone()))
                    .child("·")
                    .child(tools::parameters_summary(&tool.parameters)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .flex_wrap()
                    .children(chips),
            )
            .into_any_element()
    }

    fn library_card(&self, tool: &ToolDefinition, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let count = tool.grant_count();
        let live = tool.live_grants().count();
        let mut versions = Vec::new();
        for version in &tool.versions {
            versions.push(
                div()
                    .text_size(px(10.5))
                    .text_color(color(base.faint))
                    .child(format!(
                        "v{}{}",
                        version.version,
                        if version.version == tool.current_version {
                            " current"
                        } else {
                            ""
                        }
                    )),
            );
        }
        let secret = tool
            .secret_ref
            .as_ref()
            .map(|reference| {
                format!(
                    "{reference} {}",
                    if tool.secret_available {
                        "(available)"
                    } else {
                        "(missing for this project)"
                    }
                )
            })
            .unwrap_or_else(|| "none".to_owned());
        let edit_tool = tool.clone();
        let grant_tool = tool.id.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(color(base.line_soft))
            .bg(color(base.panel_2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(text::heading())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tool.name.clone()),
                    )
                    .child(Tag::new(tool.key.clone()))
                    .child(Tag::new(format!("v{}", tool.current_version)))
                    .child(Tag::new(format!(
                        "{count} grant{}",
                        if count == 1 { "" } else { "s" }
                    ))),
            )
            .child(prose(if tool.description.is_empty() {
                "No description yet.".to_owned()
            } else {
                tool.description.clone()
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .flex_wrap()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(mono(tool.permission.clone()))
                    .child("·")
                    .child(tools::parameters_summary(&tool.parameters)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .flex_wrap()
                    .text_size(px(10.5))
                    .text_color(color(base.faint))
                    .child("Versions:")
                    .children(versions),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(10.5))
                    .text_color(color(base.faint))
                    .child("Secret:")
                    .child(
                        div()
                            .text_color(color(
                                if tool.secret_ref.is_some() && !tool.secret_available {
                                    base.faint
                                } else {
                                    base.dim
                                },
                            ))
                            .child(secret),
                    ),
            )
            .when(live > 0, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .flex_wrap()
                        .children(tool.visible_grants(&self.project_id).map(|grant| {
                            div()
                                .px(px(7.))
                                .py(px(2.))
                                .rounded(px(999.))
                                .border_1()
                                .border_color(color(base.line))
                                .text_size(px(10.5))
                                .text_color(color(base.dim))
                                .child(format!(
                                    "{} · v{}",
                                    tools::scope_label(grant, &self.project_id),
                                    grant.version
                                ))
                        })),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(
                            SharedString::from(format!("tool-grant-{}", tool.id)),
                            "Grant tool",
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.open_grant(Some(grant_tool.clone()), cx)
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("tool-edit-{}", tool.id)),
                            "Edit definition",
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.open_editor(Some(edit_tool.clone()), cx)
                            },
                        )),
                    ),
            )
            .into_any_element()
    }
}

impl Render for ToolsPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbox = tools::toolbox(&self.tools, &self.project_id);
        let stale: usize = self
            .tools
            .iter()
            .map(|tool| tools::stale_grants(tool, &self.project_id))
            .sum();
        let mut box_panel = panel(
            "Project toolbox",
            Some(toolbox.len()),
            vec![
                hint_text("Role grants follow the role; project grants apply here").into_any_element(),
                Button::new("tool-add", "Add tool")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_grant(None, cx)
                    }))
                    .into_any_element(),
            ],
        )
        .child(prose("Agents only see the tools granted here. A role grant follows that role into every project; a project grant applies to every agent in this project. Revoking takes effect on the next use."))
        .children(self.status.banners());

        box_panel = if !self.loaded {
            box_panel.child(EmptyNote::new("Reading the shared tool library…").compact())
        } else if toolbox.is_empty() {
            box_panel.child(empty(
                "No tools are granted yet. Add one from the shared library — it stays unassigned until you do.",
            ))
        } else {
            box_panel.child(
                div().flex().flex_col().gap(px(6.)).children(
                    toolbox
                        .iter()
                        .map(|tool| self.toolbox_row(tool, cx))
                        .collect::<Vec<_>>(),
                ),
            )
        };
        if stale > 0 {
            box_panel = box_panel.child(hint_text(format!(
                "{stale} grant{} still {} an older definition. Moving a grant is explicit; a running worker keeps the version it started with.",
                if stale == 1 { "" } else { "s" },
                if stale == 1 { "uses" } else { "use" }
            )));
        }

        let mut library = panel(
            "Shared tool library",
            Some(self.tools.len()),
            vec![Button::new("tool-new", "New tool")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_editor(None, cx)))
                .into_any_element()],
        )
        .child(prose("Defined once for every project. Editing appends an immutable version; existing grants stay on the version they pinned until you move them."));
        library = if !self.loaded {
            library.child(EmptyNote::new("Reading the shared tool library…").compact())
        } else {
            library.child(
                div().flex().flex_col().gap(px(6.)).children(
                    self.tools
                        .iter()
                        .map(|tool| self.library_card(tool, cx))
                        .collect::<Vec<_>>(),
                ),
            )
        };

        let available = self.refs.iter().filter(|entry| entry.available).count();
        let secrets = panel(
            "Secret references",
            Some(available),
            Vec::new(),
        )
        .child(prose("Credentials stay in the existing secret store. A tool definition names one of these references; its value is never stored in a definition, shown in this panel, or written to a log."))
        .child(
            div().flex().flex_col().gap(px(4.)).children(self.refs.iter().map(|entry| {
                let base = theme().base;
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .flex_wrap()
                    .px(px(7.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .bg(color(base.panel_2))
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(mono(entry.reference.clone()))
                    .child(div().text_color(color(base.faint)).child(entry.label.clone()))
                    .child(
                        div()
                            .text_color(color(if entry.available { base.green } else { base.faint }))
                            .child(if entry.available {
                                "available"
                            } else {
                                "not configured"
                            }),
                    )
            })),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(box_panel)
            .child(library)
            .child(secrets)
    }
}

impl ToolsPanel {
    /// The dialogs are rendered by the Agents tab after both panels, so a
    /// dropdown inside one is not painted under the MCP panel.
    pub(super) fn dialogs(&self) -> AnyElement {
        div()
            .children(self.editor.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(self.grant.as_ref().map(|(dialog, _)| dialog.clone()))
            .into_any_element()
    }
}

/* -------------------------------------------------------------------- */
/* Definition editor                                                     */
/* -------------------------------------------------------------------- */

enum EditorSave {
    Created(ToolDefinition),
    Updated {
        result: tools::UpdateResult,
        moved: usize,
    },
}

struct ToolEditor {
    client: ApiClient,
    tool: Option<ToolDefinition>,
    refs: Vec<ToolSecretRef>,
    name: Entity<TextInput>,
    key: Entity<TextInput>,
    permission: Entity<TextInput>,
    description: Entity<TextInput>,
    parameters: Entity<TextInput>,
    secret_ix: Option<usize>,
    move_grants: bool,
    status: WriteStatus,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<ToolEditorEvent> for ToolEditor {}

impl ToolEditor {
    fn new(
        client: ApiClient,
        tool: Option<ToolDefinition>,
        refs: Vec<ToolSecretRef>,
        cx: &mut Context<Self>,
    ) -> Self {
        let editing = tool.as_ref();
        let name = cx.new(|cx| {
            let mut input = TextInput::new("Tool name", cx);
            if let Some(tool) = editing {
                input.set_text(tool.name.clone(), cx);
            }
            input
        });
        let key = cx.new(|cx| {
            let mut input = TextInput::new("team.tool", cx);
            if let Some(tool) = editing {
                input.set_text(tool.key.clone(), cx);
            }
            input
        });
        let permission = cx.new(|cx| {
            let mut input = TextInput::new("change_request:write", cx);
            if let Some(tool) = editing {
                input.set_text(tool.permission.clone(), cx);
            }
            input
        });
        let description = cx.new(|cx| {
            let mut input =
                TextInput::new("What the tool does and when to use it.", cx).multiline(4);
            if let Some(tool) = editing {
                input.set_text(tool.description.clone(), cx);
            }
            input
        });
        let parameters = cx.new(|cx| {
            let mut input = TextInput::new("[]", cx).multiline(8);
            if let Some(tool) = editing {
                if let Ok(text) = serde_json::to_string_pretty(&tool.parameters) {
                    input.set_text(text, cx);
                }
            }
            input
        });
        let secret_ix = editing
            .and_then(|tool| tool.secret_ref.as_ref())
            .and_then(|reference| refs.iter().position(|entry| &entry.reference == reference));
        let _inputs = vec![cx.observe(&name, |_, _, cx| cx.notify())];
        Self {
            client,
            tool,
            refs,
            name,
            key,
            permission,
            description,
            parameters,
            secret_ix,
            move_grants: false,
            status: WriteStatus::default(),
            _inputs,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.status.busy {
            cx.emit(ToolEditorEvent::Close);
        }
    }

    fn secret_ref(&self) -> Option<String> {
        self.secret_ix
            .and_then(|ix| self.refs.get(ix))
            .map(|entry| entry.reference.clone())
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.status.busy {
            return;
        }
        let name = self.name.read(cx).text().to_owned();
        let permission = self.permission.read(cx).text().to_owned();
        let description = self.description.read(cx).text().to_owned();
        let parameters = self.parameters.read(cx).text().to_owned();
        let secret = self.secret_ref();
        let payload = match self.tool.as_ref() {
            Some(_) => tools::update_payload(
                &name,
                &permission,
                &description,
                &parameters,
                secret.as_deref(),
            ),
            None => tools::definition_payload(
                self.key.read(cx).text(),
                &name,
                &permission,
                &description,
                &parameters,
                secret.as_deref(),
            ),
        };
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
        let tool = self.tool.clone();
        let move_grants = self.move_grants;
        self.status = WriteStatus {
            busy: true,
            ..Default::default()
        };
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                if let Some(tool) = tool {
                    let result = match tools::update(&client, &tool.id, payload) {
                        Ok(result) => result,
                        Err(error) => return Ok(Err(error)),
                    };
                    let mut moved = 0;
                    if move_grants {
                        for grant in tool.live_grants() {
                            if let Err(error) = tools::set_grant(
                                &client,
                                &tool.id,
                                &grant.scope_kind,
                                &grant.scope_id,
                                Some(result.current_version),
                            ) {
                                return Ok(Err(error));
                            }
                            moved += 1;
                        }
                    }
                    Ok(Ok(EditorSave::Updated { result, moved }))
                } else {
                    Ok(tools::create(&client, payload).map(EditorSave::Created))
                }
            },
            move |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(EditorSave::Created(tool))) => {
                        cx.emit(ToolEditorEvent::Saved(tools::created_note(&tool.name)))
                    }
                    Ok(Ok(EditorSave::Updated { result, moved })) => {
                        let note = if moved > 0 {
                            format!(
                                "Saved {} as v{} and moved {moved} grant(s).",
                                result.tool.name, result.current_version
                            )
                        } else {
                            tools::saved_note(
                                &result.tool.name,
                                result.current_version,
                                result.affected_grants,
                            )
                        };
                        cx.emit(ToolEditorEvent::Saved(note));
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(tools::request_error(&error)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for ToolEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self.tool.is_some();
        let title = self
            .tool
            .as_ref()
            .map(|tool| format!("Edit {}", tool.name))
            .unwrap_or_else(|| "New tool".to_owned());
        let busy = self.status.busy;
        let can_save = !busy
            && !self.name.read(cx).text().trim().is_empty()
            && !self.permission.read(cx).text().trim().is_empty();
        let secret_options: Vec<String> = std::iter::once("No secret".to_owned())
            .chain(self.refs.iter().map(|entry| {
                format!(
                    "{} — {} {}",
                    entry.reference,
                    entry.label,
                    if entry.available {
                        ""
                    } else {
                        "(not configured)"
                    }
                )
            }))
            .collect();
        let secret_selected = self.secret_ix.map(|ix| ix + 1).unwrap_or(0);
        let name = self.name.clone();
        let permission = self.permission.clone();
        let description = self.description.clone();
        let parameters = self.parameters.clone();
        let key = self.key.clone();
        let tool_key = self.tool.as_ref().map(|tool| tool.key.clone());
        let current = self.tool.as_ref().map(|tool| tool.current_version);
        let live = self
            .tool
            .as_ref()
            .map(|tool| tool.live_grants().count())
            .unwrap_or(0);

        let mut body = vec![
            div()
                .flex()
                .gap(px(12.))
                .child(div().flex_1().child(Field::new("Name", name)))
                .child(div().flex_1().child(if let Some(key) = tool_key {
                    Field::new("Key", div().px(px(10.)).py(px(6.)).child(key))
                } else {
                    Field::new("Key", key)
                }))
                .into_any_element(),
            Field::new("Required permission", permission).into_any_element(),
            Field::new("Description", description).into_any_element(),
            Field::new("Secret reference", Select::new("tool-editor-secret")
                .options(secret_options)
                .selected(Some(secret_selected))
                .on_select(cx.listener(|this, ix: &usize, _, cx| {
                    this.secret_ix = if *ix == 0 { None } else { Some(*ix - 1) };
                    cx.notify();
                })))
            .hint("The definition stores only this reference. Read the value from the existing secret store at use time; never paste a value here.")
            .into_any_element(),
            Field::new("Parameters (JSON)", parameters)
                .hint("An array of { name, type, description, required, secret? } entries. Marking a parameter secret requires a secret reference.")
                .into_any_element(),
        ];
        if editing {
            body.push(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(color(theme().base.line))
                    .text_size(text::small())
                    .text_color(color(theme().base.dim))
                    .child(format!(
                        "Saving creates v{}. {live} live grant(s) currently use pinned versions.",
                        current.unwrap_or(1) + 1
                    ))
                    .into_any_element(),
            );
            body.push(
                Checkbox::new(
                    "tool-editor-move",
                    "Move those grants to the new version now",
                )
                .checked(self.move_grants)
                .on_toggle(cx.listener(|this, checked: &bool, _, cx| {
                    this.move_grants = *checked;
                    cx.notify();
                }))
                .into_any_element(),
            );
        }

        Dialog::new("tool-editor", title)
            .width(680.)
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(body)
                    .children(self.status.banners()),
            )
            .footer(
                Button::new("tool-editor-cancel", "Cancel")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            )
            .footer(
                Button::new(
                    "tool-editor-save",
                    if editing {
                        "Save as new version"
                    } else {
                        "Create tool"
                    },
                )
                .primary()
                .disabled(!can_save)
                .pending(busy)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))),
            )
    }
}

/* -------------------------------------------------------------------- */
/* Grant picker                                                          */
/* -------------------------------------------------------------------- */

struct GrantDialog {
    client: ApiClient,
    tools: Vec<ToolDefinition>,
    project_id: String,
    project_name: String,
    tool_ix: usize,
    scope_ix: usize,
    role_ix: usize,
    version_ix: usize,
    status: WriteStatus,
}

impl EventEmitter<GrantDialogEvent> for GrantDialog {}

impl GrantDialog {
    fn new(
        client: ApiClient,
        tools: Vec<ToolDefinition>,
        project_id: String,
        project_name: String,
        initial_tool: Option<String>,
        _cx: &mut Context<Self>,
    ) -> Self {
        let tool_ix = initial_tool
            .and_then(|id| tools.iter().position(|tool| tool.id == id))
            .unwrap_or(0);
        let version_ix = tools
            .get(tool_ix)
            .and_then(|tool| {
                tool.versions
                    .iter()
                    .position(|version| version.version == tool.current_version)
            })
            .unwrap_or(0);
        Self {
            client,
            tools,
            project_id,
            project_name,
            tool_ix,
            scope_ix: 0,
            role_ix: 2,
            version_ix,
            status: WriteStatus::default(),
        }
    }

    fn selected(&self) -> Option<&ToolDefinition> {
        self.tools.get(self.tool_ix)
    }

    fn selected_version(&self) -> Option<i64> {
        let tool = self.selected()?;
        tool.versions
            .get(self.version_ix)
            .map(|version| version.version)
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.status.busy {
            cx.emit(GrantDialogEvent::Close);
        }
    }

    fn scope_kind(&self) -> &'static str {
        if self.scope_ix == 1 {
            tools::SCOPE_PROJECT
        } else {
            tools::SCOPE_ROLE
        }
    }

    fn scope_id(&self) -> String {
        if self.scope_kind() == tools::SCOPE_PROJECT {
            self.project_id.clone()
        } else {
            tools::ROLES
                .get(self.role_ix)
                .map(|(key, _)| (*key).to_owned())
                .unwrap_or_else(|| "engineering".to_owned())
        }
    }

    fn scope_label(&self) -> String {
        if self.scope_kind() == tools::SCOPE_PROJECT {
            "This project".to_owned()
        } else {
            tools::ROLES
                .get(self.role_ix)
                .map(|(_, label)| (*label).to_owned())
                .unwrap_or_else(|| "Engineering worker".to_owned())
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if self.status.busy {
            return;
        }
        let Some(tool) = self.selected().cloned() else {
            self.status.error = Some("Choose a tool to grant.".to_owned());
            cx.notify();
            return;
        };
        let Some(version) = self.selected_version() else {
            self.status.error = Some("Choose a version to pin.".to_owned());
            cx.notify();
            return;
        };
        let scope_kind = self.scope_kind().to_owned();
        let scope_id = self.scope_id();
        let scope = self.scope_label();
        let name = tool.name.clone();
        let client = self.client.clone();
        self.status = WriteStatus {
            busy: true,
            ..Default::default()
        };
        screen::fetch(
            &client,
            cx,
            move |client| {
                Ok(tools::set_grant(
                    &client,
                    &tool.id,
                    &scope_kind,
                    &scope_id,
                    Some(version),
                ))
            },
            move |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(grant)) => {
                        let note = format!("{name} granted to {scope} at v{}.", grant.version);
                        cx.emit(GrantDialogEvent::Granted(note));
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(tools::request_error(&error)),
                }
                cx.notify();
            },
        );
        cx.notify();
    }
}

impl Render for GrantDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tool = self.selected();
        let tool_options: Vec<String> = self
            .tools
            .iter()
            .map(|tool| format!("{} — {} (v{})", tool.name, tool.key, tool.current_version))
            .collect();
        let versions: Vec<String> = tool
            .map(|tool| {
                tool.versions
                    .iter()
                    .map(|version| {
                        format!(
                            "v{}{}",
                            version.version,
                            if version.version == tool.current_version {
                                " (current)"
                            } else {
                                ""
                            }
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let roles: Vec<String> = tools::ROLES
            .iter()
            .map(|(_, label)| (*label).to_owned())
            .collect();
        let busy = self.status.busy;
        let executable = tool.map(|tool| tool.executable).unwrap_or(true);
        let scope_options = vec!["Agent role".to_owned(), "This project".to_owned()];

        let mut body = vec![Field::new(
            "Tool",
            Select::new("tool-grant-tool")
                .options(tool_options)
                .selected(Some(self.tool_ix))
                .on_select(cx.listener(|this, ix: &usize, _, cx| {
                    this.tool_ix = *ix;
                    this.version_ix = this
                        .selected()
                        .and_then(|tool| {
                            tool.versions
                                .iter()
                                .position(|version| version.version == tool.current_version)
                        })
                        .unwrap_or(0);
                    cx.notify();
                })),
        )
        .into_any_element()];
        if !executable {
            body.push(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(color(theme().base.line))
                    .text_size(text::small())
                    .text_color(color(theme().base.dim))
                    .child("This key has no runtime handler yet. The grant is recorded for the agent toolbox and will become callable when a runtime ships that handler.")
                    .into_any_element(),
            );
        }
        body.push(
            Field::new(
                "Scope",
                Select::new("tool-grant-scope")
                    .options(scope_options)
                    .selected(Some(self.scope_ix))
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.scope_ix = *ix;
                        cx.notify();
                    })),
            )
            .into_any_element(),
        );
        if self.scope_ix == 0 {
            body.push(
                Field::new(
                    "Agent role",
                    Select::new("tool-grant-role")
                        .options(roles)
                        .selected(Some(self.role_ix))
                        .on_select(cx.listener(|this, ix: &usize, _, cx| {
                            this.role_ix = *ix;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            );
        } else {
            body.push(
                hint_text(format!(
                    "Applies to every agent working in {}. Project grants win over a role grant for the same tool.",
                    self.project_name
                ))
                .into_any_element(),
            );
        }
        body.push(
            Field::new(
                "Version",
                Select::new("tool-grant-version")
                    .options(versions)
                    .selected(Some(self.version_ix))
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.version_ix = *ix;
                        cx.notify();
                    })),
            )
            .hint("A grant pins this version. Editing the tool later does not move it.")
            .into_any_element(),
        );

        Dialog::new("tool-grant", "Grant a tool")
            .width(640.)
            .on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(body)
                    .children(self.status.banners()),
            )
            .footer(
                Button::new("tool-grant-cancel", "Cancel")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("tool-grant-save", "Grant tool")
                    .primary()
                    .disabled(tool.is_none() || busy)
                    .pending(busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))),
            )
    }
}
