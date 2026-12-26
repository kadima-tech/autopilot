use autopilot_chat::api_source::RequestKeys;
use autopilot_shared::api::idempotency_key;
use autopilot_shared::live_work::MAX_UPDATE_TEXT;
use autopilot_ui::{hint_text, Banner, Button, Dialog, Field, InputEvent, TextInput};
use gpui::{prelude::*, ClickEvent, Context, Entity, EventEmitter, Focusable, Window};

pub const UPDATE_PM: &str = "Update PM";
const EMPTY: &str = "Write what the project manager should know.";

pub enum UpdatePmEvent {
    Send { text: String, request_key: String, close: bool },
    Cancel,
}

/// Asks what to tell the project manager. Whoever opened it sends it and says how that went.
pub struct UpdatePm {
    text: Entity<TextInput>,
    hint: &'static str,
    /// The label of the second way to send it, which also ends the conversation.
    closes: Option<&'static str>,
    keys: RequestKeys,
    /// Which of the two is being sent.
    sending: Option<bool>,
    error: Option<String>,
}

impl EventEmitter<UpdatePmEvent> for UpdatePm {}

impl UpdatePm {
    pub fn new(hint: &'static str, closes: Option<&'static str>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| TextInput::new("What is done, what is next, what do you need?", cx).multiline(10).min_rows(4).max_len(MAX_UPDATE_TEXT));
        cx.subscribe(&text, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Submit { .. } => this.send(false, cx),
        })
        .detach();
        window.focus(&text.read(cx).focus_handle(cx));
        Self { text, hint, closes, keys: RequestKeys::default(), sending: None, error: None }
    }

    pub fn failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.sending = None;
        self.error = Some(error);
        cx.notify();
    }

    fn send(&mut self, close: bool, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        let text = self.text.read(cx).text().trim().to_owned();
        if text.is_empty() {
            return self.failed(EMPTY.to_owned(), cx);
        }
        self.sending = Some(close);
        self.error = None;
        let request_key = self.keys.for_draft(&text, &[], idempotency_key);
        cx.emit(UpdatePmEvent::Send { text, request_key, close });
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.sending.is_none() {
            cx.emit(UpdatePmEvent::Cancel);
        }
    }

    fn send_button(&self, id: &'static str, label: &'static str, close: bool, cx: &mut Context<Self>) -> Button {
        Button::new(id, label)
            .pending(self.sending == Some(close))
            .pending_label("Sending…")
            .disabled(self.sending.is_some_and(|sending| sending != close))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.send(close, cx)))
    }
}

impl Render for UpdatePm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut dialog = Dialog::new("update-pm", UPDATE_PM)
            .width(520.)
            .child(hint_text(self.hint))
            .child(Field::new("Update", self.text.clone()))
            .children(self.error.clone().map(Banner::error));
        if self.sending.is_none() {
            dialog = dialog.on_close(cx.listener(|this, _: &ClickEvent, _, cx| this.cancel(cx)));
        }
        let closing = self.closes.map(|label| self.send_button("update-pm-close", label, true, cx));
        closing.into_iter().fold(dialog, Dialog::footer).footer(self.send_button("update-pm-send", "Send update", false, cx).primary())
    }
}
