//! The refinement session's own surface: the session's notes along the top,
//! the conversation in the middle and, beside it, the selected note with
//! every draft ticket it produced. It arranges the shipped session, note and
//! draft records and decides through the chat's own approval path; the
//! controls that change a draft put the request in the composer for the
//! project manager, so nothing is created or changed until the user sends it
//! and approves the draft.

use super::{Chat, PlanningScreen};
use autopilot_chat::{decide_key, ChatSource};
use autopilot_kit::cards::{self, card, hint, row, title};
use autopilot_shared::planning::{PlanningTarget, APPLY, DISMISS};
use autopilot_shared::refinement::{
    short_id, DraftRequest, DraftStatus, NoteState, RefinementDraft, RefinementNote,
    RefinementSession,
};
use autopilot_ui::theme::{color, theme};
use autopilot_shared::panel_sizes::{panels, Edge};
use autopilot_ui::{Button, Resizable, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, SharedString, Window};

impl PlanningScreen {
    /// The refinement session the open breakout holds, when it is one.
    pub(super) fn refinement_session(&self, cx: &gpui::App) -> Option<(RefinementSession, Chat)> {
        let (conversation, chat) = self.chat.as_ref()?;
        if !conversation.is_breakout() {
            return None;
        }
        let source = chat.read(cx).source().read(cx);
        let session = autopilot_shared::refinement::refinement_session(&source.view().entries)?;
        Some((session, chat.clone()))
    }

    /// Session header, note strip, then the conversation beside the drafts.
    pub(super) fn render_refinement(
        &self,
        session: RefinementSession,
        chat: Chat,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = theme().base;
        let selected = self.refined_note.min(session.notes.len().saturating_sub(1));
        let strip = div()
            .id("refinement-notes")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(20.))
            .py(px(9.))
            .border_b_1()
            .border_color(color(base.line))
            .overflow_x_scroll()
            .child(hint("Notes"))
            .children(session.notes.iter().enumerate().map(|(ix, note)| {
                let button = Button::new(
                    SharedString::from(format!("refinement-note-{ix}")),
                    format!("{} · {}", note.title, note.badge()),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.refined_note = ix;
                    cx.notify();
                }));
                if ix == selected {
                    button.primary()
                } else {
                    button
                }
            }));
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(20.))
            .py(px(10.))
            .border_b_1()
            .border_color(color(base.line))
            .child(title("Refine notes"))
            .child(hint(session.subtitle()))
            .child(div().flex_1())
            .child(hint("Nothing is created until you approve a draft."));
        let aside = match session.notes.get(selected) {
            Some(note) => self.render_note_drafts(&session, note, &chat, cx),
            None => div()
                .p(px(16.))
                .child(cards::dim(
                    "No notes in this session. Choose notes in Planning and select Refine.",
                ))
                .into_any_element(),
        };
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(head)
            .child(strip)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(chat),
                    )
                    .child(
                        Resizable::new(
                            panels::PLANNING_REFINEMENT,
                            Edge::Left,
                            div()
                                .id("refinement-aside")
                                .size_full()
                                .min_h_0()
                                .overflow_y_scroll()
                                .bg(color(base.panel))
                                .border_l_1()
                                .border_color(color(base.line))
                                .child(aside),
                        )
                        .default_fraction(0.32),
                    ),
            )
            .into_any_element()
    }

    /// The source note, its drafts and what can be done with them.
    fn render_note_drafts(
        &self,
        session: &RefinementSession,
        note: &RefinementNote,
        chat: &Chat,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let live = !session.completed && note.state != NoteState::Dismissed;
        let excerpt = self
            .notes
            .value
            .iter()
            .flatten()
            .find(|n| n.id == note.note_id)
            .map(|n| n.excerpt.trim().to_owned())
            .unwrap_or_default();
        let mut source = card()
            .flex_none()
            .child(
                row()
                    .child(hint(short_id(&note.note_id)))
                    .child(Tag::new(note.badge())),
            )
            .child(title(note.title.clone()))
            .when(!excerpt.is_empty(), |el| el.child(cards::dim(excerpt)))
            .children(note.tickets.iter().map(|(name, status)| {
                hint(format!(
                    "Linked ticket · {name} · {}",
                    status.replace('_', " ")
                ))
            }))
            .when(note.state == NoteState::Dismissed, |el| {
                el.child(hint(format!(
                    "Dismissed: {}. No ticket was created; the note is recoverable in Notes.",
                    if note.reason.is_empty() {
                        "no reason recorded"
                    } else {
                        &note.reason
                    }
                )))
            });
        if live && note.state == NoteState::Open {
            source = source.child(self.request_button(
                "refinement-dismiss",
                "Dismiss note",
                DraftRequest::Dismiss,
                note,
                chat,
                false,
                cx,
            ));
        }
        let drafts = note
            .drafts
            .iter()
            .filter(|draft| {
                note.state != NoteState::Dismissed || draft.status != DraftStatus::Pending
            })
            .map(|draft| self.render_draft(session, note, draft, live, chat, cx));
        div()
            .flex()
            .flex_col()
            .gap(px(9.))
            .p(px(12.))
            .child(title("Note & drafts"))
            .child(source)
            .children(drafts)
            .when(note.drafts.is_empty(), |el| {
                el.child(cards::dim(note.empty_text()))
            })
            .when(live && note.can_record(), |el| {
                el.child(self.request_button(
                    "refinement-record",
                    if note.state == NoteState::Promoted {
                        "Draft ticket update"
                    } else {
                        "Record draft"
                    },
                    DraftRequest::Record,
                    note,
                    chat,
                    note.drafts.is_empty(),
                    cx,
                ))
            })
            .into_any_element()
    }

    fn render_draft(
        &self,
        session: &RefinementSession,
        note: &RefinementNote,
        draft: &RefinementDraft,
        live: bool,
        chat: &Chat,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pending = live && draft.status == DraftStatus::Pending;
        let id = short_id(&draft.action_id);
        let target = PlanningTarget::Refinement {
            session_id: session.id.clone(),
            action_id: Some(draft.action_id.clone()),
        }
        .key();
        let other = note
            .pending()
            .find(|other| other.action_id != draft.action_id);
        let mut buttons: Vec<AnyElement> = Vec::new();
        if pending {
            buttons.push(self.decision_button(
                &target,
                APPLY,
                if draft.update {
                    "Approve update"
                } else {
                    "Approve draft"
                },
                true,
                chat,
                cx,
            ));
            buttons.push(self.request_button(
                format!("refinement-edit-{id}"),
                "Edit requirements",
                DraftRequest::Revise(draft),
                note,
                chat,
                false,
                cx,
            ));
            if !draft.update {
                buttons.push(self.request_button(
                    format!("refinement-split-{id}"),
                    "Split",
                    DraftRequest::Split(draft),
                    note,
                    chat,
                    false,
                    cx,
                ));
                if let Some(into) = other {
                    buttons.push(self.request_button(
                        format!("refinement-merge-{id}"),
                        "Merge",
                        DraftRequest::Merge { draft, into },
                        note,
                        chat,
                        false,
                        cx,
                    ));
                }
            }
            buttons.push(self.request_button(
                format!("refinement-drop-{id}"),
                "Drop",
                DraftRequest::Drop(draft),
                note,
                chat,
                false,
                cx,
            ));
            buttons.push(self.decision_button(&target, DISMISS, "Reject", false, chat, cx));
        }
        card()
            .flex_none()
            .child(
                row()
                    .child(hint(format!("{} / {id}", short_id(&note.note_id))))
                    .child(Tag::new(draft.status.label()))
                    .when(draft.update, |el| {
                        el.child(Tag::new("Updates linked ticket"))
                    })
                    .when(!draft.update && draft.design_required, |el| {
                        el.child(Tag::new("Design required"))
                    }),
            )
            .child(title(draft.title.clone()))
            .children(draft.parts.iter().map(|(label, body)| {
                div()
                    .flex()
                    .flex_col()
                    .child(hint(*label))
                    .child(cards::dim(body.clone()))
            }))
            .children(draft.revisions.iter().map(|line| hint(line.clone())))
            .when(!buttons.is_empty(), |el| el.child(cards::buttons(buttons)))
            .into_any_element()
    }

    /// Approve or reject one draft through the chat's own decision path.
    fn decision_button(
        &self,
        target: &str,
        decision: &'static str,
        label: &'static str,
        primary: bool,
        chat: &Chat,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = decide_key(target, decision);
        let write = chat.read(cx).write();
        let (pending, busy) = (write.is_pending(&key), write.busy());
        let (chat, target) = (chat.clone(), target.to_owned());
        let button = Button::new(SharedString::from(format!("{key}:{label}")), label)
            .pending(pending)
            .disabled(busy)
            .on_click(move |_: &ClickEvent, _: &mut Window, cx| {
                chat.update(cx, |chat, cx| chat.decide(&target, decision, cx))
            });
        if primary { button.primary() } else { button }.into_any_element()
    }

    /// A control that puts its request for the project manager in the
    /// composer; sending it is the user's act.
    #[allow(clippy::too_many_arguments)]
    fn request_button(
        &self,
        id: impl Into<SharedString>,
        label: &'static str,
        request: DraftRequest,
        note: &RefinementNote,
        chat: &Chat,
        primary: bool,
        _: &mut Context<Self>,
    ) -> AnyElement {
        let (chat, text) = (chat.clone(), request.text(note));
        let button = Button::new(id.into(), label).on_click(
            move |_: &ClickEvent, window: &mut Window, cx| {
                chat.update(cx, |chat, cx| chat.set_draft(text.clone(), window, cx))
            },
        );
        if primary { button.primary() } else { button }.into_any_element()
    }
}
