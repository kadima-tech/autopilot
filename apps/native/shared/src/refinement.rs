//! The refinement session as its dedicated surface shows it: each note of the
//! session with the draft ticket(s) it produced, read from the session's
//! `planning.refinement` widget in the breakout transcript. The session, note
//! and draft records are the shipped ones; this only arranges them for the
//! note strip and the draft sidebar, and words the requests the sidebar's
//! controls prefill for the project manager.

use crate::chat::{ChatEntry, WidgetKind};
use crate::de::text_at;
use crate::planning::{array, draft_parts, revision_line, REFINEMENT_CLOSED};
use serde_json::Value;

/// One draft ticket of a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefinementDraft {
    pub action_id: String,
    pub title: String,
    /// The draft updates the note's linked ticket instead of creating one.
    pub update: bool,
    pub status: DraftStatus,
    /// (label, text) in reading order, empty parts skipped.
    pub parts: Vec<(&'static str, String)>,
    /// What the discussion did to the draft and why, oldest first.
    pub revisions: Vec<String>,
    pub design_required: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftStatus {
    Pending,
    Approved,
    Rejected,
    Dropped,
    Merged,
    Other,
}

impl DraftStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Approved => "Approved",
            Self::Rejected => "Rejected",
            Self::Dropped => "Dropped",
            Self::Merged => "Merged",
            Self::Other => "Closed",
        }
    }
}

/// How a note stands in the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteState {
    Open,
    Dismissed,
    /// Already linked to a ticket: drafts update it, never duplicate it.
    Promoted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefinementNote {
    pub note_id: String,
    pub title: String,
    pub state: NoteState,
    pub reason: String,
    pub drafts: Vec<RefinementDraft>,
    /// Tickets the note already produced: (title, status).
    pub tickets: Vec<(String, String)>,
}

impl RefinementNote {
    pub fn pending(&self) -> impl Iterator<Item = &RefinementDraft> {
        self.drafts
            .iter()
            .filter(|draft| draft.status == DraftStatus::Pending)
    }

    pub fn pending_count(&self) -> usize {
        self.pending().count()
    }

    /// The note's chip in the strip: where it stands at a glance.
    pub fn badge(&self) -> String {
        match self.state {
            NoteState::Dismissed => "Dismissed".to_owned(),
            NoteState::Promoted if self.pending_count() == 0 => "Promoted".to_owned(),
            _ => match self.pending_count() {
                0 if self.drafts.is_empty() => "No draft".to_owned(),
                0 => "Decided".to_owned(),
                n => format!("{n} pending"),
            },
        }
    }

    /// What the empty drafts area says when the note has none.
    pub fn empty_text(&self) -> &'static str {
        match self.state {
            NoteState::Dismissed => "This note is closed.",
            NoteState::Promoted => "This note is linked to a ticket. Draft an update to it.",
            NoteState::Open => "No draft recorded for this note.",
        }
    }

    /// A draft can be recorded while the note is live and has none waiting
    /// (a promoted note offers an update, an open one a draft).
    pub fn can_record(&self) -> bool {
        self.state != NoteState::Dismissed
            && !(self.state == NoteState::Promoted && self.pending_count() > 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefinementSession {
    pub id: String,
    pub completed: bool,
    pub notes: Vec<RefinementNote>,
}

impl RefinementSession {
    pub fn pending_count(&self) -> usize {
        self.notes
            .iter()
            .filter(|note| note.state != NoteState::Dismissed)
            .map(RefinementNote::pending_count)
            .sum()
    }

    /// "4 notes · 2 pending drafts".
    pub fn subtitle(&self) -> String {
        if self.completed {
            return REFINEMENT_CLOSED.to_owned();
        }
        let notes = self.notes.len();
        let pending = self.pending_count();
        format!(
            "{notes} note{} · {pending} pending draft{}",
            if notes == 1 { "" } else { "s" },
            if pending == 1 { "" } else { "s" },
        )
    }
}

/// The working refinement session the transcript carries, if it does: the
/// newest `planning.refinement` card a breakout holds.
pub fn refinement_session(entries: &[ChatEntry]) -> Option<RefinementSession> {
    let widget = entries
        .iter()
        .rev()
        .filter_map(|entry| entry.widget.as_ref())
        .find(|widget| widget.kind == WidgetKind::PlanningRefinement)?;
    if !widget.flag("workingSession") {
        return None;
    }
    let session = &widget.data["session"];
    let actions = array(&widget.data, "actions");
    Some(RefinementSession {
        id: text_at(session, "id"),
        completed: text_at(session, "status") == "completed",
        notes: array(session, "notes")
            .iter()
            .map(|note| note_of(note, actions))
            .collect(),
    })
}

fn note_of(note: &Value, actions: &[Value]) -> RefinementNote {
    let state = match text_at(note, "state").as_str() {
        "dismissed" => NoteState::Dismissed,
        "promoted" => NoteState::Promoted,
        _ if !array(note, "producedTickets").is_empty() => NoteState::Promoted,
        _ => NoteState::Open,
    };
    RefinementNote {
        note_id: text_at(note, "noteId"),
        title: match text_at(note, "title") {
            title if title.trim().is_empty() => "Untitled note".to_owned(),
            title => title,
        },
        state,
        reason: text_at(note, "reason"),
        drafts: array(note, "proposals")
            .iter()
            .map(|proposal| draft_of(proposal, actions))
            .collect(),
        tickets: array(note, "producedTickets")
            .iter()
            .map(|ticket| (text_at(ticket, "title"), text_at(ticket, "status")))
            .collect(),
    }
}

fn draft_of(proposal: &Value, actions: &[Value]) -> RefinementDraft {
    let action_id = text_at(proposal, "actionId");
    let action = actions.iter().find(|a| text_at(a, "id") == action_id);
    let revisions = array(proposal, "revisions");
    let last = revisions.last().map(|r| text_at(r, "kind"));
    let status = match (text_at(proposal, "status").as_str(), last.as_deref()) {
        ("pending", _) => DraftStatus::Pending,
        ("applied" | "approved", _) => DraftStatus::Approved,
        (_, Some("merged")) => DraftStatus::Merged,
        (_, Some("dropped")) => DraftStatus::Dropped,
        ("rejected" | "dismissed", _) => DraftStatus::Rejected,
        _ => DraftStatus::Other,
    };
    RefinementDraft {
        title: text_at(proposal, "title"),
        update: text_at(proposal, "intent") == "update",
        status,
        parts: action.map(draft_parts).unwrap_or_default(),
        revisions: revisions.iter().map(revision_line).collect(),
        design_required: action
            .is_some_and(|a| text_at(&a["action"], "designDecision") == "required"),
        action_id,
    }
}

/// The tail of a record id, enough to tell two apart on a card
/// (`pnote_3580a4c83a` → `3580a4`).
pub fn short_id(id: &str) -> String {
    let tail = id.rsplit('_').next().unwrap_or(id);
    tail.chars().take(6).collect()
}

/// What a sidebar control asks the project manager to do. The words are
/// put in the composer for the user to finish and send; nothing is sent or
/// created by pressing the control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftRequest<'a> {
    Record,
    Revise(&'a RefinementDraft),
    Split(&'a RefinementDraft),
    Merge {
        draft: &'a RefinementDraft,
        into: &'a RefinementDraft,
    },
    Drop(&'a RefinementDraft),
    Dismiss,
}

impl DraftRequest<'_> {
    pub fn text(self, note: &RefinementNote) -> String {
        let n = &note.title;
        match self {
            Self::Record if note.state == NoteState::Promoted => {
                format!("Draft an update to the ticket linked to the note \"{n}\": ")
            }
            Self::Record => format!("Record a draft ticket for the note \"{n}\": "),
            Self::Revise(d) => format!(
                "Revise the draft \"{}\" for the note \"{n}\". Change: \nReason: ",
                d.title
            ),
            Self::Split(d) => format!(
                "Split the draft \"{}\" for the note \"{n}\" into two drafts. New draft: \nReason: ",
                d.title
            ),
            Self::Merge { draft, into } => format!(
                "Merge the draft \"{}\" into \"{}\" for the note \"{n}\", keeping both sets of requirements. Reason: ",
                draft.title, into.title
            ),
            Self::Drop(d) => format!(
                "Drop the draft \"{}\" for the note \"{n}\". Reason: ",
                d.title
            ),
            Self::Dismiss => format!("Dismiss the note \"{n}\" from this session. Reason: "),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatEntryKind, ChatWidgetData};
    use serde_json::json;

    fn entry(working: bool, notes: Value, actions: Value) -> ChatEntry {
        ChatEntry {
            kind: ChatEntryKind::Widget,
            widget: Some(ChatWidgetData {
                kind: WidgetKind::PlanningRefinement,
                data: json!({
                    "workingSession": working,
                    "session": { "id": "s1", "status": "open", "notes": notes },
                    "actions": actions,
                }),
            }),
            ..Default::default()
        }
    }

    fn sample() -> RefinementSession {
        let notes = json!([
            { "noteId": "n1", "title": "Import", "state": "proposed", "proposals": [
                { "actionId": "a1", "title": "Retry", "intent": "create", "status": "pending", "revisions": [] },
                { "actionId": "a2", "title": "Details", "intent": "create", "status": "dismissed",
                  "revisions": [{ "kind": "dropped", "reason": "out of scope", "fields": [] }] },
            ]},
            { "noteId": "n2", "title": "", "state": "proposed", "proposals": [] },
            { "noteId": "n3", "title": "Expiry", "state": "promoted", "proposals": [] },
            { "noteId": "n4", "title": "Legacy", "state": "dismissed", "reason": "retired", "proposals": [
                { "actionId": "a3", "title": "x", "status": "pending", "revisions": [] }] },
        ]);
        let actions = json!([{ "id": "a1", "action": {
            "kind": "refine_note", "outcome": "Keep the file", "designDecision": "required" } }]);
        refinement_session(&[entry(true, notes, actions)]).unwrap()
    }

    #[test]
    fn a_session_lists_each_note_with_its_drafts() {
        let session = sample();
        assert_eq!(session.notes.len(), 4);
        let first = &session.notes[0];
        assert_eq!(first.drafts.len(), 2);
        assert_eq!(first.drafts[0].status, DraftStatus::Pending);
        assert!(first.drafts[0].design_required);
        assert_eq!(
            first.drafts[0].parts[0],
            ("Outcome", "Keep the file".into())
        );
        assert_eq!(first.drafts[1].status, DraftStatus::Dropped);
        assert_eq!(first.drafts[1].revisions, vec!["Dropped — out of scope"]);
    }

    #[test]
    fn notes_say_where_they_stand() {
        let session = sample();
        let badges: Vec<_> = session.notes.iter().map(RefinementNote::badge).collect();
        assert_eq!(badges, ["1 pending", "No draft", "Promoted", "Dismissed"]);
        assert_eq!(session.notes[1].title, "Untitled note");
        assert!(session.notes[2].can_record());
        assert!(!session.notes[3].can_record());
        // A dismissed note's leftovers are not counted as pending work.
        assert_eq!(session.pending_count(), 1);
        assert_eq!(session.subtitle(), "4 notes · 1 pending draft");
    }

    #[test]
    fn only_a_working_session_gets_the_dedicated_surface() {
        assert!(refinement_session(&[entry(false, json!([]), json!([]))]).is_none());
        assert!(refinement_session(&[]).is_none());
    }

    #[test]
    fn ids_are_shortened_for_cards() {
        assert_eq!(short_id("pnote_3580a4c83a"), "3580a4");
        assert_eq!(short_id("abc"), "abc");
    }

    #[test]
    fn requests_name_the_note_and_the_draft() {
        let session = sample();
        let note = &session.notes[0];
        let (a, b) = (&note.drafts[0], &note.drafts[1]);
        assert!(DraftRequest::Record
            .text(&session.notes[2])
            .contains("update"));
        assert!(DraftRequest::Revise(a).text(note).contains("\"Retry\""));
        let merge = DraftRequest::Merge { draft: a, into: b }.text(note);
        assert!(merge.contains("\"Retry\" into \"Details\""));
        assert!(DraftRequest::Drop(a).text(note).ends_with("Reason: "));
    }
}
