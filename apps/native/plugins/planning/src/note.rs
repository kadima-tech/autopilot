//! The Notes tab, laid out like a notes app: the list on the left (search,
//! status filter, a checkbox per note for multi-select) and the note that is
//! clicked open on the right, editable in place and saved back with the
//! revision it was opened at. New notes start as a draft in the same pane.

use super::tabs::note;
use super::{Busy, Loaded, PlanningScreen};
use autopilot_kit::cards::{self, hint};
use autopilot_kit::screen::{self, section_head};
use autopilot_shared::planning::{
    note_bulk, note_delete_label, note_listing, note_status_label, NoteFilter, ProjectNote,
    ProjectNoteBody,
};
use autopilot_shared::present::{now_seconds, relative_time};
use autopilot_ui::choice::ChoiceBuilder;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, Checkbox, Count, Segmented, Tag};
use gpui::prelude::*;
use gpui::{div, px, AnyElement, ClickEvent, Context, Focusable, FontWeight, SharedString, Window};

/// The list pane's width; the open note takes the rest.
const LIST_WIDTH: f32 = 340.;

impl PlanningScreen {
    /// Read the note's whole body and show it in the editor pane.
    pub(super) fn open_note(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.note_open.key == id && !self.note_draft {
            return;
        }
        self.note_draft = false;
        self.notes_confirm = None;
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

    /// Start a new note in the editor pane; it exists once it is saved.
    fn new_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.note_open = Loaded::default();
        self.note_draft = true;
        self.note_error = None;
        self.notes_confirm = None;
        self.note_title
            .update(cx, |input, cx| input.set_text("", cx));
        self.note_body
            .update(cx, |input, cx| input.set_text("", cx));
        window.focus(&self.note_title.focus_handle(cx));
        cx.notify();
    }

    fn close_note(&mut self, cx: &mut Context<Self>) {
        self.note_open = Loaded::default();
        self.note_draft = false;
        self.note_error = None;
        cx.notify();
    }

    fn apply_note(&mut self, result: Result<ProjectNoteBody, String>, cx: &mut Context<Self>) {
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

    /// Read the list again now, even if a read is already counted as running.
    fn reload_notes(&mut self, cx: &mut Context<Self>) {
        self.notes.loading = false;
        self.load_notes(cx);
    }

    /// Save the open note, or create the draft and open what was created.
    fn save_note(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.note_busy {
            return;
        }
        let title = self.note_title.read(cx).text().to_owned();
        let body = self.note_body.read(cx).text().to_owned();
        let opened = self.note_open.value.clone();
        if opened.is_none() && !self.note_draft {
            return;
        }
        self.note_busy = true;
        self.note_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| {
                let id = match &opened {
                    Some(opened) => {
                        client.update_project_note(
                            &project,
                            &opened.id,
                            &title,
                            &body,
                            opened.revision,
                        )?;
                        opened.id.clone()
                    }
                    None => client.create_project_note(&project, &title, &body)?,
                };
                client.project_note(&project, &id)
            },
            move |this, result, cx| {
                match &result {
                    Err(error) => this.note_error = Some(error.message()),
                    Ok(saved) => {
                        this.note_draft = false;
                        this.note_open.key = saved.id.clone();
                        this.reload_notes(cx);
                    }
                }
                this.apply_note(result.map_err(|e| e.message()), cx);
            },
        );
        cx.notify();
    }

    fn toggle_note_selected(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        if on {
            self.notes_selected.insert(id);
        } else {
            self.notes_selected.remove(&id);
        }
        self.notes_confirm = None;
        cx.notify();
    }

    /// The two-step delete: the first click asks, the second deletes `ids`.
    fn delete_notes(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if ids.is_empty() || self.notes_deleting {
            return;
        }
        if self.notes_confirm.as_ref() != Some(&ids) {
            self.notes_confirm = Some(ids);
            cx.notify();
            return;
        }
        self.notes_confirm = None;
        self.notes_deleting = true;
        self.write_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.delete_project_notes(&project, &ids).map(|_| ids),
            |this, result, cx| {
                this.notes_deleting = false;
                match result {
                    Ok(ids) => {
                        for id in &ids {
                            this.notes_selected.remove(id);
                        }
                        if ids.contains(&this.note_open.key) {
                            this.close_note(cx);
                        }
                        this.reload_notes(cx);
                    }
                    Err(error) => this.write_error = Some(format!("Notes: {}", error.message())),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    fn delete_button(&self, id: &str, ids: Vec<String>, cx: &mut Context<Self>) -> Button {
        let confirming = self.notes_confirm.as_ref() == Some(&ids);
        Button::new(
            SharedString::from(id.to_owned()),
            note_delete_label(ids.len(), confirming),
        )
        .danger()
        .pending(self.notes_deleting)
        .on_click(
            cx.listener(move |this, _: &ClickEvent, _, cx| this.delete_notes(ids.clone(), cx)),
        )
    }

    pub(super) fn render_notes(&self, cx: &mut Context<Self>) -> AnyElement {
        let refining = self.busy == Some(Busy::Refinement);
        let notes: &[ProjectNote] = self.notes.value.as_deref().unwrap_or(&[]);
        let bulk = note_bulk(notes, &self.notes_selected);
        let selected = bulk.delete.len();
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(section_head("Notes", None))
            .child(Tag::new("Rough notes"))
            .when_some(self.notes.value.as_ref(), |el, notes| {
                el.child(Count::new(notes.iter().filter(|n| n.is_open()).count()))
            })
            .child(hint("Capture an idea before it becomes a ticket."))
            .child(div().flex_1())
            .when_some(bulk.refine_label.clone(), |el, label| {
                let ids = bulk.refine.clone();
                el.child(
                    Button::new("notes-refine-all", label)
                        .pending(refining)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.start_refinement(ids.clone(), cx)
                        })),
                )
            })
            .when(selected > 0, |el| {
                el.child(self.delete_button("notes-delete-selected", bulk.delete.clone(), cx))
                    .child(
                        Button::new("notes-clear-selection", "Clear selection").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.notes_selected.clear();
                                this.notes_confirm = None;
                                cx.notify();
                            }),
                        ),
                    )
            })
            .child(Button::new("notes-new", "New note").primary().on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.new_note(window, cx)),
            ));
        let body = div()
            .id("planning-notes")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(20.))
            .py(px(14.))
            .child(head);
        let Some(notes) = &self.notes.value else {
            return body
                .child(note(match &self.notes.error {
                    Some(error) => format!("Could not load notes: {error}"),
                    None => "Loading notes…".to_owned(),
                }))
                .into_any_element();
        };
        body.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap(px(14.))
                .child(self.render_note_list(notes, cx))
                .child(self.render_note_pane(cx)),
        )
        .into_any_element()
    }

    fn render_note_list(&self, notes: &[ProjectNote], cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let query = self.notes_query.read(cx).text().to_owned();
        let listing = note_listing(notes, self.notes_filter, &query);
        let filters = NoteFilter::ALL
            .iter()
            .zip(listing.counts)
            .map(|(filter, count)| format!("{} {count}", filter.label()));
        let now = now_seconds();
        let empty = listing.notes.is_empty().then_some(listing.empty);
        let rows = listing.notes.into_iter().map(|n| {
            let open = !self.note_draft && self.note_open.key == n.id;
            let checked = self.notes_selected.contains(&n.id);
            let (open_id, check_id) = (n.id.clone(), n.id.clone());
            let excerpt = n.excerpt.trim().to_owned();
            div()
                .id(SharedString::from(format!("note-row-{}", n.id)))
                .flex()
                .items_start()
                .gap(px(10.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(open, |el| el.bg(color(base.panel_3)))
                .when(!open, |el| el.hover(move |el| el.bg(color(base.panel_2))))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_note(open_id.clone(), cx)
                }))
                .child(
                    div().pt(px(2.)).child(
                        Checkbox::new(SharedString::from(format!("note-check-{}", n.id)), "")
                            .checked(checked)
                            .on_toggle(cx.listener(move |this, on: &bool, _, cx| {
                                cx.stop_propagation();
                                this.toggle_note_selected(check_id.clone(), *on, cx)
                            })),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(color(base.text))
                                        .child(n.heading()),
                                )
                                .when(n.status != "raw", |el| {
                                    el.child(Tag::new(n.status_label().to_owned()))
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .text_size(text::small())
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(color(base.dim))
                                        .child(relative_time(&n.updated_at, now)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(color(base.faint))
                                        .child(excerpt),
                                ),
                        ),
                )
        });
        div()
            .w(px(LIST_WIDTH))
            .flex_none()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().flex().child(self.notes_query.clone()))
            .child(
                Segmented::new("notes-filter")
                    .items(filters)
                    .selected(self.notes_filter.index())
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.notes_filter = NoteFilter::from_index(*ix);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("notes-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .pt(px(4.))
                    .border_t_1()
                    .border_color(color(base.line))
                    .children(empty.map(note))
                    .children(rows),
            )
            .into_any_element()
    }

    /// The right-hand pane: the open note, the draft, or a prompt to pick one.
    fn render_note_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let pane = div()
            .id("notes-detail")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.))
            .pl(px(14.))
            .border_l_1()
            .border_color(color(base.line));
        let opened = self.note_open.value.as_ref();
        if !self.note_draft && opened.is_none() {
            return pane
                .child(note(if self.note_open.loading {
                    "Loading note…"
                } else if self.note_open.error.is_some() {
                    "This note could not be opened."
                } else {
                    "Select a note to read and edit it, or start a new one."
                }))
                .into_any_element();
        }
        let refining = self.busy == Some(Busy::Refinement);
        let now = now_seconds();
        let mut toolbar = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(match opened {
                Some(opened) => div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(Tag::new(note_status_label(&opened.status).to_owned()))
                    .when_some(self.note_listed(&opened.id), |el, listed| {
                        el.child(hint(format!(
                            "Edited {}",
                            relative_time(&listed.updated_at, now)
                        )))
                    })
                    .into_any_element(),
                None => hint("New note").into_any_element(),
            })
            .child(div().flex_1());
        if let Some(opened) = opened {
            let id = opened.id.clone();
            let refinable = self.note_listed(&id).is_some_and(|n| n.is_refinable());
            toolbar = toolbar
                .when(refinable, |el| {
                    let ids = vec![id.clone()];
                    el.child(
                        Button::new("note-refine", "Refine")
                            .pending(refining)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.start_refinement(ids.clone(), cx)
                            })),
                    )
                })
                .child(self.delete_button("note-delete", vec![id], cx));
        } else {
            toolbar = toolbar.child(
                Button::new("note-cancel", "Cancel")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_note(cx))),
            );
        }
        toolbar = toolbar.child(
            Button::new(
                "note-save",
                if opened.is_some() {
                    "Save"
                } else {
                    "Create note"
                },
            )
            .primary()
            .pending(self.note_busy)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_note(cx))),
        );
        pane.child(toolbar)
            .when_some(
                self.note_error.as_ref().or(self.note_open.error.as_ref()),
                |el, error| el.child(Banner::error(format!("Note: {error}"))),
            )
            .child(div().flex().child(self.note_title.clone()))
            .child(div().flex().child(self.note_body.clone()))
            .child(cards::dim(if opened.is_some() {
                "Edit and save. A save from a copy someone else changed meanwhile is refused."
            } else {
                "Leave the title empty and one is made from the first line."
            }))
            .into_any_element()
    }

    fn note_listed(&self, id: &str) -> Option<&ProjectNote> {
        self.notes.value.as_ref()?.iter().find(|n| n.id == id)
    }
}
