//! New task on the board: a title, a description and the column the card
//! lands in, posting the same `projectTask.create` the PM's tool uses. It
//! creates a card only; no worker starts. Tab stays inside the dialog, Return
//! in the title (or ⌘Return anywhere) creates, Escape cancels, and a refusal
//! shows in place with what was typed kept.

use autopilot_kit::{screen, WriteStatus};
use autopilot_shared::api::{run_command, ApiClient};
use autopilot_shared::design::{ProjectTask, BOARD_COLUMNS};
use autopilot_shared::planning::board::{
    new_task_payload, NEW_TASK_DESCRIPTION_LABEL, NEW_TASK_DESCRIPTION_PLACEHOLDER,
    NEW_TASK_FAILED, NEW_TASK_HINT, NEW_TASK_TITLE, NEW_TASK_TITLE_PLACEHOLDER,
};
use autopilot_ui::text_input::newline_on_enter;
use autopilot_ui::{hint_text, Button, Dialog, Field, InputEvent, Select, TextInput};
use gpui::{
    div, prelude::*, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, Subscription, Window,
};

pub enum NewTaskEvent {
    Close,
    /// The task was created; `tasks` is the board read after it.
    Created { tasks: Vec<ProjectTask> },
}

pub struct NewTaskDialog {
    client: ApiClient,
    project_id: String,
    status_ix: usize,
    title: Entity<TextInput>,
    description: Entity<TextInput>,
    column: FocusHandle,
    status: WriteStatus,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<NewTaskEvent> for NewTaskDialog {}

impl NewTaskDialog {
    pub fn new(
        client: ApiClient,
        project_id: String,
        column_status: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| TextInput::new(NEW_TASK_TITLE_PLACEHOLDER, cx));
        let description =
            cx.new(|cx| TextInput::new(NEW_TASK_DESCRIPTION_PLACEHOLDER, cx).multiline(6));
        window.focus(&title.focus_handle(cx));
        // Return in the title creates; in the description Return is a
        // newline and only ⌘Return creates.
        let on_title = |this: &mut Self, _, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Submit { .. }) {
                this.submit(cx)
            }
        };
        let on_description = |this: &mut Self, _, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Submit { now: true }) {
                this.submit(cx)
            }
        };
        let inputs = vec![
            cx.subscribe(&title, on_title),
            cx.subscribe(&description, on_description),
        ];
        Self {
            client,
            project_id,
            status_ix: BOARD_COLUMNS
                .iter()
                .position(|c| c.status == column_status)
                .unwrap_or(0),
            title,
            description,
            column: cx.focus_handle().tab_stop(true),
            status: WriteStatus::default(),
            _inputs: inputs,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if !self.status.busy {
            cx.emit(NewTaskEvent::Close);
        }
    }

    /// Escape cancels; Tab and Shift-Tab cycle title, description, column.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.close(cx);
            }
            "tab" => {
                cx.stop_propagation();
                let ring = [
                    self.title.focus_handle(cx),
                    self.description.focus_handle(cx),
                    self.column.clone(),
                ];
                let at = ring.iter().position(|h| h.is_focused(window)).unwrap_or(0);
                let next = if event.keystroke.modifiers.shift {
                    (at + ring.len() - 1) % ring.len()
                } else {
                    (at + 1) % ring.len()
                };
                window.focus(&ring[next]);
            }
            _ => {}
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.status.busy {
            return;
        }
        let status = BOARD_COLUMNS[self.status_ix].status;
        let body = new_task_payload(
            &self.project_id,
            self.title.read(cx).text(),
            self.description.read(cx).text(),
            status,
        );
        let body = match body {
            Ok(body) => body,
            Err(error) => {
                self.status = WriteStatus {
                    error: Some(error.to_owned()),
                    ..Default::default()
                };
                cx.notify();
                return;
            }
        };
        self.status = WriteStatus {
            busy: true,
            ..Default::default()
        };
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let created = run_command(&client, "projectTask.create", body, NEW_TASK_FAILED);
                let tasks = match &created {
                    Ok(_) => client.project_tasks().ok(),
                    Err(_) => None,
                };
                Ok((created, tasks))
            },
            move |this, result, cx| {
                this.status.busy = false;
                match result {
                    Ok((Ok(_), Some(tasks))) => cx.emit(NewTaskEvent::Created { tasks }),
                    // Created, but the re-read failed: the board reloads itself.
                    Ok((Ok(_), None)) => cx.emit(NewTaskEvent::Created { tasks: Vec::new() }),
                    Ok((Err(error), _)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }
}

impl Render for NewTaskDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.status.busy;
        let column = Select::new("board-new-task-column")
            .options(BOARD_COLUMNS.iter().map(|c| c.label))
            .selected(Some(self.status_ix))
            .focus_handle(self.column.clone(), 0)
            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                this.status_ix = *ix;
                cx.notify();
            }));
        let mut dialog = Dialog::new("board-new-task-dialog", NEW_TASK_TITLE)
            .child(Field::new("Title", self.title.clone()))
            .child(Field::new(
                NEW_TASK_DESCRIPTION_LABEL,
                newline_on_enter(&self.description),
            ))
            .child(Field::new("Column", column))
            .child(hint_text(NEW_TASK_HINT))
            .children(self.status.banners());
        if !busy {
            dialog = dialog.on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx)));
        }
        let dialog = dialog
            .footer(
                Button::new("board-new-task-cancel", "Cancel")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close(cx))),
            )
            .footer(
                Button::new("board-new-task-submit", "Create task")
                    .primary()
                    .pending(busy)
                    .pending_label("Creating…")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.submit(cx))),
            );
        div()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.key_down(event, window, cx)
            }))
            .child(dialog)
    }
}
