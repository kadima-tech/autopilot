//! The project Agents tab's shared-tool surface.
//!
//! The library is install-wide; this panel reads it with the project's secret
//! availability and writes the same `/api/tools/*` requests as the web
//! former workbench. The toolbox shows only grants that apply to this project, the
//! library shows every definition, and both keep the definition version the
//! grant pinned.

mod editor;
mod grant;

use super::{empty, panel, prose, WriteStatus};
use autopilot_kit::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::present::plural;
use autopilot_shared::projects::tools::{self, ToolDefinition, ToolGrant, ToolSecretRef};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, mono, Button, EmptyNote, Tag};
use editor::{ToolEditor, ToolEditorEvent};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, FontWeight, SharedString,
    Subscription, Window,
};
use grant::{GrantDialog, GrantDialogEvent};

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
                    .child(Tag::new(format!("{count} grant{}", plural(count)))),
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
                plural(stale),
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

/* -------------------------------------------------------------------- */
/* Grant picker                                                          */
/* -------------------------------------------------------------------- */
