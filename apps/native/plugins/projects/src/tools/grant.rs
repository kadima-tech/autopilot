//! The grant dialog: grant a tool at a pinned version to this project or to a
//! worker role.

use autopilot_kit::screen;
use autopilot_kit::WriteStatus;
use autopilot_shared::api::ApiClient;
use autopilot_shared::projects::tools::{self, ToolDefinition};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{hint_text, Button, Dialog, Field, Select};
use gpui::{div, prelude::*, px, ClickEvent, Context, EventEmitter, Window};

pub(super) enum GrantDialogEvent {
    Close,
    Granted(String),
}

pub(super) struct GrantDialog {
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
    pub(super) fn new(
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
