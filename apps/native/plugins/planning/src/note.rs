//! One note opened in full: its whole body in a field that can be selected,
//! copied and edited, saved back with the revision it was opened at.

use super::tabs::note;
use super::{Loaded, PlanningScreen};
use autopilot_kit::cards::{card, hint, row};
use autopilot_kit::screen::{self, section_head, tab_body};
use autopilot_ui::{Banner, Button, Tag};
use gpui::prelude::*;
use gpui::{div, px, AnyElement, ClickEvent, Context};

impl PlanningScreen {
    /// Read the note's whole body and show it in the editor.
    pub(super) fn open_note(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        self.note_open = Loaded {
            key: id.clone(),
            loading: true,
            ..Default::default()
        };
        self.note_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.project_note(&project, &id),
            move |this, result, cx| this.apply_note(result.map_err(|e| e.message()), cx),
        );
        cx.notify();
    }

    pub(super) fn close_note(&mut self, cx: &mut Context<Self>) {
        self.note_open = Loaded::default();
        self.note_error = None;
        cx.notify();
    }

    fn apply_note(
        &mut self,
        result: Result<autopilot_shared::planning::ProjectNoteBody, String>,
        cx: &mut Context<Self>,
    ) {
        self.note_open.loading = false;
        self.note_busy = false;
        match result {
            Ok(opened) if opened.id == self.note_open.key => {
                self.note_title
                    .update(cx, |input, cx| input.set_text(opened.title.clone(), cx));
                self.note_body
                    .update(cx, |input, cx| input.set_text(opened.body.clone(), cx));
                self.note_open.value = Some(opened);
                self.note_open.error = None;
            }
            Ok(_) => {}
            Err(error) => self.note_open.error = Some(error),
        }
        cx.notify();
    }

    pub(super) fn save_note(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(opened)) = (self.project.clone(), self.note_open.value.clone())
        else {
            return;
        };
        if self.note_busy {
            return;
        }
        let title = self.note_title.read(cx).text().to_owned();
        let body = self.note_body.read(cx).text().to_owned();
        self.note_busy = true;
        self.note_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                client.update_project_note(&project, &opened.id, &title, &body, opened.revision)?;
                client.project_note(&project, &opened.id)
            },
            move |this, result, cx| {
                if let Err(error) = &result {
                    this.note_error = Some(error.message());
                } else {
                    this.notes.loading = false;
                    this.load_notes(cx);
                }
                this.apply_note(result.map_err(|e| e.message()), cx);
            },
        );
        cx.notify();
    }

    pub(super) fn render_note_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = tab_body("planning-note").child(
            row()
                .child(
                    Button::new("note-back", "← Notes").on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| this.close_note(cx),
                    )),
                )
                .child(section_head("Note", None))
                .when_some(self.note_open.value.as_ref(), |el, opened| {
                    el.child(Tag::new(opened.status.clone()))
                })
                .child(div().flex_1())
                .child(
                    Button::new("note-save", "Save")
                        .primary()
                        .pending(self.note_busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_note(cx))),
                ),
        );
        if let Some(error) = self.note_error.as_ref().or(self.note_open.error.as_ref()) {
            body = body.child(Banner::error(format!("Note: {error}")));
        }
        if self.note_open.value.is_none() {
            return body
                .child(note(if self.note_open.loading {
                    "Loading note…"
                } else {
                    "This note could not be opened."
                }))
                .into_any_element();
        }
        body.child(
            card()
                .flex_none()
                .gap(px(8.))
                .child(self.note_title.clone())
                .child(self.note_body.clone())
                .child(hint(
                    "Select and copy text here, or edit it and save. A save from a stale copy is refused.",
                )),
        )
        .into_any_element()
    }
}
