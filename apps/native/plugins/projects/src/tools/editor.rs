//! The tool editor dialog: create a shared tool or save a new version of one
//! (name, key, permission, description, parameters, secret reference), and
//! optionally move its grants to the new version.

use autopilot_kit::WriteStatus;
use autopilot_kit::screen;
use autopilot_shared::api::ApiClient;
use autopilot_shared::projects::tools::{self, ToolDefinition, ToolSecretRef};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Checkbox, Dialog, Field, Select, TextInput};
use gpui::{div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, Subscription, Window};

pub(super) enum ToolEditorEvent {
    Close,
    Saved(String),
}

pub(super) enum EditorSave {
    Created(ToolDefinition),
    Updated {
        result: tools::UpdateResult,
        moved: usize,
    },
}

pub(super) struct ToolEditor {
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
    pub(super) fn new(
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
