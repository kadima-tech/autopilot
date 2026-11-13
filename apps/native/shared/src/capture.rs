//! A rough note from anywhere (`CaptureWorkspace.tsx`, `CapturePrompt.tsx`,
//! `CaptureResolve.tsx`, `CaptureNotice.tsx` and `lib/noteCapture.ts`): the
//! `NoteCaptureView` contract, the `note.capture*` commands, the list from
//! `GET /api/note-captures`, and the prompt, toast and resolve wording.

use crate::api::{run_command, ApiClient, ApiResult};
use crate::de;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};

/// `MAX_PROJECT_NOTE_BODY`, in UTF-16 code units like the web's `maxLength`.
pub const MAX_BODY: usize = 30_000;
/// The web store keeps the newest 30 captures.
pub const KEEP: usize = 30;
/// How long the filed toast stays up.
pub const NOTICE_SECS: u64 = 12;

pub const TITLE: &str = "Capture a note";
pub const PLACEHOLDER: &str = "What's on your mind?";
pub const HINT: &str = "Return captures · Shift+Return adds a line · #project routes explicitly";
pub const TRIGGER_TITLE: &str = "Capture a note from any screen (⌘⇧M)";
pub const RESOLVE_TITLE: &str = "Where should this note go?";
pub const RESOLVE_HINT: &str =
    "Autopilot saved the note but couldn't choose a project. Picking one files it.";
pub const RESOLVE_EMPTY: &str = "Every captured note now has a destination.";
pub const CHOOSE_PLACEHOLDER: &str = "Choose a project…";
pub const CHOOSE_FIRST: &str = "Choose a project first.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Pending,
    Filed,
    NeedsProject,
    Failed,
}

impl Status {
    /// The server reads anything else as `pending`.
    pub fn parse(value: &str) -> Self {
        match value {
            "filed" => Self::Filed,
            "needs_project" => Self::NeedsProject,
            "failed" => Self::Failed,
            _ => Self::Pending,
        }
    }

    /// `NOTE_CAPTURE_STATUS_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Routing…",
            Self::Filed => "Filed",
            Self::NeedsProject => "Needs a project",
            Self::Failed => "Failed",
        }
    }

    pub fn unresolved(self) -> bool {
        matches!(self, Self::NeedsProject | Self::Failed)
    }
}

fn status<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Status, D::Error> {
    Ok(Status::parse(&de::string(deserializer)?))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Basis {
    Shorthand,
    #[default]
    Content,
    Manual,
}

fn basis<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Basis, D::Error> {
    Ok(match de::string(deserializer)?.as_str() {
        "shorthand" => Basis::Shorthand,
        "manual" => Basis::Manual,
        _ => Basis::Content,
    })
}

/// `NoteRoutingInfo`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Routing {
    #[serde(deserialize_with = "basis")]
    pub basis: Basis,
    #[serde(deserialize_with = "de::float")]
    pub confidence: f64,
    #[serde(deserialize_with = "de::opt_string")]
    pub shorthand: Option<String>,
}

/// `NoteRouteCandidate`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Candidate {
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_name: String,
    #[serde(deserialize_with = "de::float")]
    pub score: f64,
    #[serde(deserialize_with = "de::string")]
    pub reason: String,
}

/// `NoteCaptureView`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NoteCapture {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub body: String,
    #[serde(deserialize_with = "de::string")]
    pub excerpt: String,
    #[serde(deserialize_with = "status")]
    pub status: Status,
    #[serde(deserialize_with = "de::opt_string")]
    pub project_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub project_name: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub project_note_id: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub routing: Option<Routing>,
    #[serde(deserialize_with = "de::vec")]
    pub candidates: Vec<Candidate>,
    #[serde(deserialize_with = "de::opt_string")]
    pub reason: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub error: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub filed_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub acknowledged_at: Option<String>,
}

impl NoteCapture {
    /// A row the server would reject (no id) is dropped, not shown.
    pub fn from_value(value: &Value) -> Option<Self> {
        let capture: Self = serde_json::from_value(value.clone()).ok()?;
        (!capture.id.is_empty()).then_some(capture)
    }

    /// The resolve card's first line and the toast's body.
    pub fn heading(&self) -> String {
        let title = self.title.trim();
        if !title.is_empty() {
            title.to_owned()
        } else if !self.excerpt.is_empty() {
            self.excerpt.clone()
        } else {
            "Rough note".to_owned()
        }
    }

    /// The card's reason line: the error, else the router's reason.
    pub fn problem(&self) -> Option<&str> {
        self.error.as_deref().or(self.reason.as_deref())
    }

    /// `captureDestination`: never invents a project when none is known.
    pub fn destination(&self) -> String {
        match self.status {
            Status::Filed => match &self.project_name {
                Some(name) => format!("Filed to {name}"),
                None => "Filed".to_owned(),
            },
            Status::NeedsProject => "Needs a project".to_owned(),
            Status::Failed => "Not filed".to_owned(),
            Status::Pending => "Routing…".to_owned(),
        }
    }

    /// `captureRoutingLabel`: one line of routing provenance.
    pub fn routing_label(&self) -> Option<String> {
        let routing = self.routing.as_ref()?;
        if let (Basis::Shorthand, Some(token)) = (routing.basis, &routing.shorthand) {
            return Some(if self.status.unresolved() {
                format!("#{token} did not resolve to one project")
            } else {
                format!("Routed by #{token}")
            });
        }
        if routing.basis == Basis::Manual {
            return Some("Filed by you".to_owned());
        }
        Some(if routing.confidence > 0.0 {
            format!(
                "Inferred from note content · {}% confidence",
                (routing.confidence * 100.0).round() as i64
            )
        } else {
            "Inferred from note content".to_owned()
        })
    }

    /// Where "Open note" goes: the project's Notes.
    pub fn note_target(&self) -> Option<(&str, &str)> {
        Some((
            self.project_id.as_deref()?,
            self.project_note_id.as_deref()?,
        ))
    }
}

/// `CaptureNotice`: the transient toast for a filed note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub action_label: &'static str,
}

/// Filing is the only transient toast; unresolved routes use the prompt.
pub fn notice(capture: &NoteCapture) -> Option<Notice> {
    if capture.status != Status::Filed {
        return None;
    }
    let title = capture.title.trim();
    Some(Notice {
        title: capture.destination(),
        body: if !title.is_empty() {
            title.to_owned()
        } else if !capture.excerpt.is_empty() {
            capture.excerpt.clone()
        } else {
            "Your note was filed.".to_owned()
        },
        action_label: "Open note",
    })
}

/// The filed toast: the capture it shows until [`NOTICE_SECS`] pass, it is
/// dismissed, or a newer filing replaces it.
#[derive(Debug, Clone, Default)]
pub struct Toast(Option<NoteCapture>);

impl Toast {
    /// Show `capture` if it was filed. Returns the id whose timer should expire
    /// it after [`NOTICE_SECS`].
    pub fn offer(&mut self, capture: &NoteCapture) -> Option<String> {
        if capture.status != Status::Filed {
            return None;
        }
        self.0 = Some(capture.clone());
        Some(capture.id.clone())
    }

    /// The timer for `id` ran out: hide the toast unless a newer filing
    /// replaced it. Returns whether it changed.
    pub fn expire(&mut self, id: &str) -> bool {
        if self.0.as_ref().is_some_and(|capture| capture.id == id) {
            self.0 = None;
            return true;
        }
        false
    }

    pub fn take(&mut self) -> Option<NoteCapture> {
        self.0.take()
    }

    pub fn current(&self) -> Option<&NoteCapture> {
        self.0.as_ref()
    }
}

/// Notes Autopilot accepted but could not file on its own.
pub fn unresolved(captures: &[NoteCapture]) -> Vec<&NoteCapture> {
    captures.iter().filter(|c| c.status.unresolved()).collect()
}

/// The top bar's count on the Capture button.
pub fn awaiting(captures: &[NoteCapture]) -> usize {
    captures.iter().filter(|c| c.status.unresolved()).count()
}

/// `CapturePrompt`: the persistent bottom-right prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub title: String,
    pub body: String,
    pub count: usize,
}

pub const PROMPT_ACTION: &str = "Choose project";

pub fn prompt(captures: &[NoteCapture]) -> Option<Prompt> {
    let waiting = unresolved(captures);
    let first = waiting.first()?;
    let count = waiting.len();
    let body = [
        first.error.as_deref(),
        first.reason.as_deref(),
        Some(first.excerpt.as_str()),
    ]
    .into_iter()
    .flatten()
    .find(|text| !text.is_empty())
    .unwrap_or("Choose where this note should go and it will be filed without being lost.")
    .to_owned();
    Some(Prompt {
        title: if count == 1 {
            "Autopilot couldn't place a note".to_owned()
        } else {
            format!("Autopilot couldn't place {count} notes")
        },
        body,
        count,
    })
}

/// `upsertNoteCapture`: newest first, at most [`KEEP`].
pub fn upsert(captures: &mut Vec<NoteCapture>, capture: NoteCapture) {
    captures.retain(|c| c.id != capture.id);
    captures.push(capture);
    captures.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    captures.truncate(KEEP);
}

/// Whether the quick capture can submit: the server trims and needs one
/// character, as the web's disabled button does.
pub fn can_submit(body: &str) -> bool {
    !body.trim().is_empty()
}

/// The `note.capture` payload. The body is sent as typed; `#project` is the
/// server's to interpret.
pub fn capture_payload(body: &str) -> Option<Value> {
    can_submit(body).then(|| json!({ "body": body }))
}

pub fn resolve_payload(capture_id: &str, project_id: &str) -> Result<Value, &'static str> {
    if project_id.is_empty() {
        return Err(CHOOSE_FIRST);
    }
    Ok(json!({ "captureId": capture_id, "projectId": project_id }))
}

pub fn id_payload(capture_id: &str) -> Value {
    json!({ "captureId": capture_id })
}

/// The `capture` a `note.capture*` command returns in its result.
pub fn from_result(result: Option<&Value>) -> Option<NoteCapture> {
    NoteCapture::from_value(result?.get("capture")?)
}

/// `GET /api/note-captures` → `{captures}`.
pub fn parse_list(value: &Value) -> Vec<NoteCapture> {
    value
        .get("captures")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(NoteCapture::from_value).collect())
        .unwrap_or_default()
}

pub fn list(client: &ApiClient) -> ApiResult<Vec<NoteCapture>> {
    Ok(parse_list(&client.get_json::<Value>("/api/note-captures")?))
}

/// One `note.capture*` command: the returned capture on success, the
/// server's wording (or `fallback`) otherwise.
pub fn command(
    client: &ApiClient,
    kind: &str,
    payload: Value,
    fallback: &str,
) -> Result<Option<NoteCapture>, String> {
    run_command(client, kind, payload, fallback).map(|result| from_result(result.as_ref()))
}

pub const CAPTURE_FAILED: &str = "The note could not be captured.";
pub const FILE_FAILED: &str = "The note could not be filed.";
pub const RETRY_FAILED: &str = "The note could not be retried.";

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(id: &str, status: &str, created: &str) -> NoteCapture {
        NoteCapture::from_value(&json!({
            "id": id, "title": "", "body": "b", "excerpt": "an excerpt",
            "status": status, "createdAt": created, "candidates": [],
        }))
        .unwrap()
    }

    #[test]
    fn the_toast_shows_filings_and_an_old_timer_keeps_a_newer_one() {
        let mut toast = Toast::default();
        assert_eq!(toast.offer(&capture("a", "pending", "t1")), None);
        assert!(toast.current().is_none());
        assert_eq!(
            toast.offer(&capture("a", "filed", "t1")).as_deref(),
            Some("a")
        );
        assert_eq!(
            toast.offer(&capture("b", "filed", "t2")).as_deref(),
            Some("b")
        );
        assert!(!toast.expire("a"));
        assert_eq!(toast.current().map(|c| c.id.as_str()), Some("b"));
        assert!(toast.expire("b"));
        assert!(toast.current().is_none());
        toast.offer(&capture("c", "filed", "t3"));
        assert_eq!(toast.take().map(|c| c.id), Some("c".to_owned()));
        assert!(!toast.expire("c"));
    }

    #[test]
    fn parses_the_view_leniently() {
        let value = json!({
            "id": "c1", "title": " Idea ", "body": "#web Idea", "excerpt": "Idea",
            "status": "needs_project", "projectId": null, "projectName": null,
            "routing": {"basis": "shorthand", "confidence": 0, "shorthand": "web"},
            "candidates": [
                {"projectId": "p1", "projectName": "Web", "score": 0.4, "reason": "matches"},
                "junk"
            ],
            "reason": "#web matches two projects", "error": null,
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "", "filedAt": null,
        });
        let c = NoteCapture::from_value(&value).unwrap();
        assert_eq!(c.status, Status::NeedsProject);
        assert_eq!(c.candidates.len(), 1);
        assert_eq!(c.candidates[0].project_name, "Web");
        assert_eq!(c.heading(), "Idea");
        assert_eq!(c.problem(), Some("#web matches two projects"));
        assert_eq!(
            c.routing_label().as_deref(),
            Some("#web did not resolve to one project")
        );
        assert!(NoteCapture::from_value(&json!({"title": "no id"})).is_none());
        assert_eq!(Status::parse("weird"), Status::Pending);
        assert_eq!(Status::Pending.label(), "Routing…");
    }

    #[test]
    fn destination_and_notice_match_the_web() {
        let mut c = capture("c", "filed", "1");
        c.project_name = Some("Autopilot".into());
        assert_eq!(c.destination(), "Filed to Autopilot");
        let n = notice(&c).unwrap();
        assert_eq!(n.title, "Filed to Autopilot");
        assert_eq!(n.body, "an excerpt");
        assert_eq!(n.action_label, "Open note");
        c.excerpt.clear();
        assert_eq!(notice(&c).unwrap().body, "Your note was filed.");
        c.project_name = None;
        assert_eq!(c.destination(), "Filed");
        assert!(notice(&capture("c", "needs_project", "1")).is_none());
        assert_eq!(capture("c", "failed", "1").destination(), "Not filed");
        assert_eq!(capture("c", "pending", "1").destination(), "Routing…");
    }

    #[test]
    fn routing_labels() {
        let mut c = capture("c", "filed", "1");
        assert_eq!(c.routing_label(), None);
        c.routing = Some(Routing {
            basis: Basis::Shorthand,
            confidence: 1.0,
            shorthand: Some("web".into()),
        });
        assert_eq!(c.routing_label().as_deref(), Some("Routed by #web"));
        c.routing = Some(Routing {
            basis: Basis::Manual,
            ..Default::default()
        });
        assert_eq!(c.routing_label().as_deref(), Some("Filed by you"));
        c.routing = Some(Routing {
            basis: Basis::Content,
            confidence: 0.726,
            shorthand: None,
        });
        assert_eq!(
            c.routing_label().as_deref(),
            Some("Inferred from note content · 73% confidence")
        );
        c.routing = Some(Routing::default());
        assert_eq!(
            c.routing_label().as_deref(),
            Some("Inferred from note content")
        );
    }

    #[test]
    fn prompt_counts_unresolved_and_prefers_the_error() {
        assert!(prompt(&[capture("a", "filed", "1")]).is_none());
        let mut failed = capture("b", "failed", "2");
        failed.error = Some("Router crashed".into());
        failed.reason = Some("ignored".into());
        let list = vec![failed, capture("c", "needs_project", "1")];
        let p = prompt(&list).unwrap();
        assert_eq!(p.title, "Autopilot couldn't place 2 notes");
        assert_eq!(p.body, "Router crashed");
        assert_eq!(p.count, 2);
        assert_eq!(awaiting(&list), 2);
        let one = prompt(&list[1..]).unwrap();
        assert_eq!(one.title, "Autopilot couldn't place a note");
        assert_eq!(one.body, "an excerpt");
        let mut bare = capture("d", "needs_project", "1");
        bare.excerpt.clear();
        assert!(prompt(&[bare]).unwrap().body.starts_with("Choose where"));
    }

    #[test]
    fn upsert_keeps_newest_first_and_bounded() {
        let mut list: Vec<_> = (0..KEEP)
            .map(|i| capture(&format!("c{i}"), "filed", &format!("2026-01-{:02}", i + 1)))
            .collect();
        upsert(&mut list, capture("new", "pending", "2027-01-01"));
        assert_eq!(list.len(), KEEP);
        assert_eq!(list[0].id, "new");
        upsert(&mut list, capture("new", "filed", "2027-01-01"));
        assert_eq!(list.len(), KEEP);
        assert_eq!(list[0].status, Status::Filed);
    }

    #[test]
    fn payloads_and_results() {
        assert!(capture_payload("  \n ").is_none());
        assert_eq!(
            capture_payload("#web idea\n").unwrap(),
            json!({"body": "#web idea\n"})
        );
        assert_eq!(resolve_payload("c", ""), Err(CHOOSE_FIRST));
        assert_eq!(
            resolve_payload("c", "p").unwrap(),
            json!({"captureId": "c", "projectId": "p"})
        );
        assert_eq!(id_payload("c"), json!({"captureId": "c"}));
        let result = json!({"ok": true, "capture": {"id": "c", "status": "pending"}});
        assert_eq!(from_result(Some(&result)).unwrap().status, Status::Pending);
        assert!(from_result(None).is_none());
        let list = parse_list(&json!({"captures": [{"id": "a"}, {"nope": 1}]}));
        assert_eq!(list.len(), 1);
        assert!(parse_list(&json!({})).is_empty());
    }
}
