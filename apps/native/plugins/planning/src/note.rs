//! The Notes tab, laid out like a notes app. All controls sit at the top:
//! the actions (refine or archive the ticked notes, new note), search and
//! the status filter. Below a separator, the list (a checkbox per note for
//! multi-select) and the clicked note in one field that fills the pane, its
//! title the heading on the first line. Edits save on their own shortly
//! after typing stops, guarded by the revision the note was read at; a new
//! note is created once it has some text.

use super::tabs::note;
use super::{Busy, Loaded, PlanningScreen};
use autopilot_kit::screen::{self, section_head};
use autopilot_shared::planning::{
    note_bulk, note_editor_text, note_listing, split_note_text, NoteFilter, NoteListing,
    ProjectNote, ProjectNoteBody,
};
use autopilot_shared::present::{now_seconds, relative_time};
use autopilot_ui::choice::ChoiceBuilder;
use autopilot_ui::text_input::newline_on_enter;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, Checkbox, Segmented, Tag};
use gpui::prelude::*;
use gpui::{div, px, AnyElement, ClickEvent, Context, Focusable, FontWeight, SharedString, Window};
use std::time::Duration;

/// The list pane's width; the open note takes the rest.
const LIST_WIDTH: f32 = 340.;
/// How long typing has to pause before an edit is saved.
const SAVE_AFTER: Duration = Duration::from_millis(600);

impl PlanningScreen {
    /// Read the note's whole body and show it in the editor pane.
    pub(super) fn open_note(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.note_open.key == id && !self.note_draft {
            return;
        }
        // An edit still waiting for its pause is saved before the pane moves on.
        self.save_note(cx);
        self.note_draft = false;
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
        self.save_note(cx);
        self.note_open = Loaded::default();
        self.note_sent = Default::default();
        self.note_draft = true;
        self.note_error = None;
        self.note_editor
            .update(cx, |input, cx| input.set_text("", cx));
        window.focus(&self.note_editor.focus_handle(cx));
        cx.notify();
    }

    fn close_note(&mut self, cx: &mut Context<Self>) {
        self.note_open = Loaded::default();
        self.note_sent = Default::default();
        self.note_draft = false;
        self.note_error = None;
        cx.notify();
    }

    fn apply_note(&mut self, result: Result<ProjectNoteBody, String>, cx: &mut Context<Self>) {
        self.note_open.loading = false;
        match result {
            Ok(opened) if opened.id == self.note_open.key => {
                self.note_sent = (opened.title.clone(), opened.body.clone());
                let text = note_editor_text(&opened.title, &opened.body);
                self.note_editor
                    .update(cx, |input, cx| input.set_text(text, cx));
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

    /// The editor's title (its first line) and body as typed.
    fn note_fields(&self, cx: &Context<Self>) -> (String, String) {
        split_note_text(self.note_editor.read(cx).text())
    }

    /// A field changed: save once typing pauses. Opening a note fills the
    /// fields too; that is not an edit, as nothing differs from what is saved.
    pub(super) fn note_edited(&mut self, cx: &mut Context<Self>) {
        let editing = self.note_draft || self.note_open.value.is_some();
        if !editing || self.note_fields(cx) == self.note_sent {
            return;
        }
        self.note_edits += 1;
        let edit = self.note_edits;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            let _ = this.update(cx, |this, cx| {
                if this.note_edits == edit {
                    this.save_note(cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Persist what differs from the last save: update the open note, or
    /// create the draft once it has text. One save runs at a time; whatever
    /// was typed meanwhile is saved when it answers.
    fn save_note(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let (title, body) = self.note_fields(cx);
        if self.note_busy || (title.clone(), body.clone()) == self.note_sent {
            return;
        }
        let opened = self.note_open.value.clone();
        match &opened {
            None if !self.note_draft => return,
            None if title.trim().is_empty() && body.trim().is_empty() => return,
            _ => {}
        }
        self.note_busy = true;
        self.note_error = None;
        let sent = (title.clone(), body.clone());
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
                this.note_busy = false;
                match result {
                    Err(error) => this.note_error = Some(error.message()),
                    Ok(saved) => {
                        // The fields keep what is typed; only the revision and
                        // the record behind them move on.
                        let created = this.note_draft && this.note_open.value.is_none();
                        if created || this.note_open.key == saved.id {
                            this.note_draft = false;
                            this.note_open.key = saved.id.clone();
                            this.note_open.value = Some(saved);
                            this.note_sent = sent;
                            this.save_note(cx);
                        }
                        this.reload_notes(cx);
                    }
                }
                cx.notify();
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
        cx.notify();
    }

    /// Archive `ids`. Archiving is undone by restoring, so it asks nothing.
    fn archive_notes(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if ids.is_empty() || self.notes_archiving {
            return;
        }
        self.notes_archiving = true;
        self.write_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.archive_project_notes(&project, &ids).map(|_| ids),
            |this, result, cx| {
                this.notes_archiving = false;
                match result {
                    Ok(ids) => {
                        for id in &ids {
                            this.notes_selected.remove(id);
                        }
                        if ids.contains(&this.note_open.key) {
                            this.close_note(cx);
                        }
                    }
                    Err(error) => this.write_error = Some(format!("Notes: {}", error.message())),
                }
                // Part of a batch may have been archived before a refusal.
                this.reload_notes(cx);
                cx.notify();
            },
        );
        cx.notify();
    }

    pub(super) fn render_notes(&self, cx: &mut Context<Self>) -> AnyElement {
        let refining = self.busy == Some(Busy::Refinement);
        let notes: &[ProjectNote] = self.notes.value.as_deref().unwrap_or(&[]);
        let bulk = note_bulk(notes, &self.notes_selected);
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(section_head("Notes", None))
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
            .when_some(bulk.archive_label.clone(), |el, label| {
                let ids = bulk.archive.clone();
                el.child(
                    Button::new("notes-archive-selected", label)
                        .pending(self.notes_archiving)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.archive_notes(ids.clone(), cx)
                        })),
                )
            })
            .when(bulk.selected > 0, |el| {
                el.child(
                    Button::new("notes-clear-selection", "Clear selection").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.notes_selected.clear();
                            cx.notify();
                        }),
                    ),
                )
            })
            .child(Button::new("notes-new", "New note").primary().on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.new_note(window, cx)),
            ));
        let query = self.notes_query.read(cx).text().to_owned();
        let listing = note_listing(notes, self.notes_filter, &query);
        let filters = NoteFilter::ALL
            .iter()
            .zip(listing.counts)
            .map(|(filter, count)| format!("{} {count}", filter.label()));
        let find = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .child(self.notes_query.clone()),
            )
            .child(
                Segmented::new("notes-filter")
                    .items(filters)
                    .selected(self.notes_filter.index())
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.notes_filter = NoteFilter::from_index(*ix);
                        cx.notify();
                    })),
            );
        let body = div()
            .id("planning-notes")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(20.))
            .py(px(14.))
            .child(head)
            .child(find);
        if self.notes.value.is_none() {
            return body
                .child(note(match &self.notes.error {
                    Some(error) => format!("Could not load notes: {error}"),
                    None => "Loading notes…".to_owned(),
                }))
                .into_any_element();
        }
        // The separator between the controls above and the notes below.
        body.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap(px(14.))
                .pt(px(10.))
                .border_t_1()
                .border_color(color(theme().base.line))
                .child(self.render_note_list(listing, cx))
                .child(self.render_note_pane()),
        )
        .into_any_element()
    }

    fn render_note_list(&self, listing: NoteListing, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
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
            .child(
                div()
                    .id("notes-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(empty.map(note))
                    .children(rows),
            )
            .into_any_element()
    }

    /// The right-hand pane: the open note, the draft, or a prompt to pick one.
    /// It holds only the note: edits save themselves, and refine and archive
    /// act on the ticked notes from the controls above.
    fn render_note_pane(&self) -> AnyElement {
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
        pane.when_some(
            self.note_error.as_ref().or(self.note_open.error.as_ref()),
            |el, error| el.child(Banner::error(format!("Note: {error}"))),
        )
        .child(
            newline_on_enter(&self.note_editor)
                .flex_1()
                .text_size(px(14.)),
        )
        .into_any_element()
    }

    fn note_listed(&self, id: &str) -> Option<&ProjectNote> {
        self.notes.value.as_ref()?.iter().find(|n| n.id == id)
    }
}
