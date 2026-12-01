//! The pending tray: messages sent while a turn runs, between the transcript
//! and the composer. Each row says whether it queues or steers and what is
//! happening to it, and can be edited, switched, removed or retried until
//! delivery starts. The wording and payloads live in
//! `autopilot_shared::chat::pending`; this only renders them.

use crate::write::WriteState;
use autopilot_shared::chat::{PendingAction, PendingMessage};
use autopilot_shared::present::short;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Pill, TextInput};
use gpui::{div, prelude::*, px, AnyElement, App, ClickEvent, Entity, SharedString, Window};
use std::rc::Rc;

type Act = Rc<dyn Fn(PendingAction, &mut Window, &mut App)>;
type Edit = Rc<dyn Fn(Option<&PendingMessage>, &mut Window, &mut App)>;
type Save = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// The message being edited and the field it is edited in.
pub struct Editing {
    pub id: String,
    pub input: Entity<TextInput>,
}

#[derive(IntoElement)]
pub struct PendingTray {
    messages: Vec<PendingMessage>,
    held: Option<String>,
    busy: bool,
    pending_key: Option<String>,
    editing: Option<Editing>,
    on_act: Act,
    on_edit: Edit,
    on_save: Save,
}

impl PendingTray {
    pub fn new(
        messages: Vec<PendingMessage>,
        held: Option<String>,
        write: &WriteState,
        editing: Option<Editing>,
        on_act: Act,
        on_edit: Edit,
        on_save: Save,
    ) -> Self {
        let pending_key = messages
            .iter()
            .flat_map(|message| {
                [
                    PendingAction::Edit {
                        id: message.id.clone(),
                        text: String::new(),
                    },
                    PendingAction::SetMode {
                        id: message.id.clone(),
                        mode: message.mode.other(),
                    },
                    PendingAction::Remove {
                        id: message.id.clone(),
                    },
                    PendingAction::Deliver {
                        id: Some(message.id.clone()),
                    },
                ]
            })
            .chain([PendingAction::Deliver { id: None }])
            .map(|action| action.key())
            .find(|key| write.is_pending(key));
        Self {
            messages,
            held,
            busy: write.busy(),
            pending_key,
            editing,
            on_act,
            on_edit,
            on_save,
        }
    }

    fn row(&self, ix: usize, message: &PendingMessage) -> AnyElement {
        let base = theme().base;
        let id = message.id.clone();
        let editing = self.editing.as_ref().filter(|editing| editing.id == id);
        let pending =
            |action: &PendingAction| self.pending_key.as_deref() == Some(action.key().as_str());
        let disabled = self.busy || !message.editable();

        let body: AnyElement = match editing {
            Some(editing) => div()
                .rounded(px(6.))
                .border_1()
                .border_color(color(base.accent))
                .bg(color(base.panel_2))
                .px(px(8.))
                .py(px(4.))
                .child(editing.input.clone())
                .into_any_element(),
            None => div()
                .text_color(color(base.text))
                .child(short(&message.text, 280))
                .into_any_element(),
        };

        let mut actions: Vec<AnyElement> = Vec::new();
        if editing.is_some() {
            let (cancel, save) = (self.on_edit.clone(), self.on_save.clone());
            let save_id = id.clone();
            actions.push(
                Button::new(SharedString::from(format!("pending-cancel-{ix}")), "Discard changes")
                    .disabled(self.busy)
                    .on_click(move |_: &ClickEvent, window, cx| cancel(None, window, cx))
                    .into_any_element(),
            );
            let edit = PendingAction::Edit {
                id: id.clone(),
                text: String::new(),
            };
            actions.push(
                Button::new(SharedString::from(format!("pending-save-{ix}")), "Save")
                    .primary()
                    .pending(pending(&edit))
                    .pending_label("Saving…")
                    .disabled(disabled)
                    .on_click(move |_: &ClickEvent, window, cx| save(&save_id, window, cx))
                    .into_any_element(),
            );
        } else {
            if message.failed() {
                let retry = PendingAction::Deliver {
                    id: Some(id.clone()),
                };
                let act = self.on_act.clone();
                let action = retry.clone();
                actions.push(
                    Button::new(SharedString::from(format!("pending-retry-{ix}")), "Retry")
                        .primary()
                        .pending(pending(&retry))
                        .pending_label("Retrying…")
                        .disabled(disabled)
                        .on_click(move |_: &ClickEvent, window, cx| act(action.clone(), window, cx))
                        .into_any_element(),
                );
            }
            let switch = PendingAction::SetMode {
                id: id.clone(),
                mode: message.mode.other(),
            };
            let act = self.on_act.clone();
            let action = switch.clone();
            actions.push(
                Button::new(
                    SharedString::from(format!("pending-mode-{ix}")),
                    message.mode.switch_label(),
                )
                .pending(pending(&switch))
                .disabled(disabled)
                .on_click(move |_: &ClickEvent, window, cx| act(action.clone(), window, cx))
                .into_any_element(),
            );
            let edit = self.on_edit.clone();
            let shown = message.clone();
            actions.push(
                Button::new(SharedString::from(format!("pending-edit-{ix}")), "Edit")
                    .disabled(disabled)
                    .on_click(move |_: &ClickEvent, window, cx| edit(Some(&shown), window, cx))
                    .into_any_element(),
            );
            let remove = PendingAction::Remove { id: id.clone() };
            let act = self.on_act.clone();
            let action = remove.clone();
            actions.push(
                Button::new(SharedString::from(format!("pending-remove-{ix}")), "Cancel")
                    .danger()
                    .pending(pending(&remove))
                    .pending_label("Cancelling…")
                    .disabled(disabled)
                    .on_click(move |_: &ClickEvent, window, cx| act(action.clone(), window, cx))
                    .into_any_element(),
            );
        }

        div()
            .id(SharedString::from(format!("pending-{ix}")))
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(10.))
            .py(px(7.))
            .rounded(theme().radius())
            .border_1()
            .border_color(color(if message.failed() {
                base.red
            } else {
                base.line
            }))
            .bg(color(base.panel_2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(Pill::new(message.pill_status(), message.mode.label()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(text::small())
                            .text_color(color(if message.failed() { base.red } else { base.dim }))
                            .child(message.status_line()),
                    ),
            )
            .child(body)
            .when_some(message.attachment_line(), |el, line| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.dim))
                        .child(line),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(6.))
                    .children(actions),
            )
            .into_any_element()
    }
}

impl RenderOnce for PendingTray {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let base = theme().base;
        let rows: Vec<AnyElement> = self
            .messages
            .iter()
            .enumerate()
            .map(|(ix, message)| self.row(ix, message))
            .collect();
        let blocked = self.messages.first().is_some_and(PendingMessage::failed);
        let deliver = PendingAction::Deliver { id: None };
        let deliver_button = (self.held.is_some() && !blocked).then(|| {
            let act = self.on_act.clone();
            let action = deliver.clone();
            Button::new("pending-deliver", "Deliver now")
                .primary()
                .pending(self.pending_key.as_deref() == Some(deliver.key().as_str()))
                .pending_label("Delivering…")
                .disabled(self.busy)
                .on_click(move |_: &ClickEvent, window, cx| act(action.clone(), window, cx))
        });
        div()
            .id("chat-pending")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(20.))
            .pb(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(text::small())
                    .child(
                        div()
                            .text_color(color(base.dim))
                            .child(format!("Not yet delivered · {}", self.messages.len())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(color(base.amber))
                            .children(self.held.clone()),
                    )
                    .children(deliver_button),
            )
            .children(rows)
    }
}
