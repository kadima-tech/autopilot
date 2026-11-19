//! The write-only Jev key field with Save and Remove, as a project's routing
//! panel and Settings › Harness defaults both show it. The owner says where
//! the key is written and reads the new state when one was.

use crate::screen;
use crate::WriteStatus;
use autopilot_shared::api::ApiClient;
use autopilot_shared::jev_key::{Notes, FIELD_LABEL};
use autopilot_ui::{Button, Field, TextInput};
use gpui::{div, prelude::*, px, ClickEvent, Context, Entity, EventEmitter, SharedString, Subscription, Window};
use std::sync::Arc;
use zeroize::Zeroize;

/// Writes the key, or revokes it with `None`.
type Write = Arc<dyn Fn(&ApiClient, Option<&str>) -> Result<(), String> + Send + Sync>;

/// A key was saved or removed.
#[derive(Debug, Clone, Copy)]
pub struct JevKeyChanged;

pub struct JevKeyField {
    client: ApiClient,
    input: Entity<TextInput>,
    status: WriteStatus,
    write: Write,
    notes: Notes,
    hint: SharedString,
    removable: bool,
    _input: Subscription,
}

impl EventEmitter<JevKeyChanged> for JevKeyField {}

impl JevKeyField {
    pub fn new(
        client: ApiClient,
        notes: Notes,
        hint: impl Into<SharedString>,
        write: impl Fn(&ApiClient, Option<&str>) -> Result<(), String> + Send + Sync + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new(FIELD_LABEL, cx).secret());
        let _input = cx.observe(&input, |_, _, cx| cx.notify());
        Self {
            client,
            input,
            status: WriteStatus::default(),
            write: Arc::new(write),
            notes,
            hint: hint.into(),
            removable: false,
            _input,
        }
    }

    /// Whether there is a key this field wrote, which Remove can revoke.
    pub fn set_removable(&mut self, removable: bool, cx: &mut Context<Self>) {
        if self.removable != removable {
            self.removable = removable;
            cx.notify();
        }
    }

    fn save(&mut self, clear: bool, cx: &mut Context<Self>) {
        let mut key = self.input.read(cx).text().trim().to_owned();
        if (!clear && key.is_empty()) || self.status.busy {
            return;
        }
        self.status.start();
        let done = if clear { self.notes.removed } else { self.notes.saved };
        let write = self.write.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let written = write(&client, (!clear).then_some(key.as_str()));
                key.zeroize();
                Ok(written)
            },
            move |this: &mut Self, result, cx| {
                this.status.busy = false;
                match result {
                    Ok(Ok(())) => {
                        this.status.note = Some(done.to_owned());
                        this.input.update(cx, |input, cx| input.clear(cx));
                        cx.emit(JevKeyChanged);
                    }
                    Ok(Err(error)) => this.status.error = Some(error),
                    Err(error) => this.status.error = Some(error.message()),
                }
            },
        );
        cx.notify();
    }
}

impl Render for JevKeyField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(Field::new(FIELD_LABEL, self.input.clone()).hint(self.hint.clone()))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::new("jev-key-save", "Save key")
                            .primary()
                            .pending(self.status.busy)
                            .disabled(self.input.read(cx).text().trim().is_empty())
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(false, cx))),
                    )
                    .child(
                        Button::new("jev-key-remove", "Remove key")
                            .disabled(!self.removable || self.status.busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(true, cx))),
                    ),
            )
            .children(self.status.banners())
    }
}
