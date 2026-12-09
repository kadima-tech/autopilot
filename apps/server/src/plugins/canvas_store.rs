//! The design canvas's documents and their versions, in the plugin's own
//! storage. Writes for one canvas run one at a time, so two batches never read
//! the same revision and both write.
//!
//! A stored value is at most 256 KB, and a canvas of screens rebuilt from
//! elements is larger (a screen is 10-30 KB). A large value is kept as parts:
//! the key holds `{parts: n}` and `key.part0…` hold its JSON in pieces.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::Result;
use autopilot_contracts::canvas::{
    self as model, agent_applies_directly, apply_ops, describe_ops, empty_canvas, parse_ops, read_canvas, read_link, refuse_on_isolated, version_of, CanvasDoc, CanvasError, CanvasFrame, CanvasRoom, CanvasVersion,
    PendingChange, TicketLink, HISTORY_LIMIT,
};
use autopilot_contracts::canvas_design::Issue;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

const DOCS: &str = "canvas";
/// Per canvas: the version list (summaries); each version's rooms and frames are their own value in VERSIONS.
const HISTORY: &str = "history";
const VERSIONS: &str = "version";
/// Per isolated canvas: the design ticket's link (its view and the chosen proposal).
const TICKETS: &str = "ticket";
/// 60 000 characters stay under the limit even when every one is escaped or multi-byte.
const PART_CHARS: usize = 60_000;

pub const STALE_MESSAGE: &str = "The canvas changed. Refresh the proposal before applying.";
/// The history title of a design ticket's reset.
pub const RESET_TITLE: &str = "Reset the proposals to start over";

/// Where the canvas keeps its values, and who hears that one changed.
pub trait CanvasBackend: Send + Sync {
    fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>>;
    fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>>;
    fn delete<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<()>>;
    /// A canvas changed: open views re-read it.
    fn changed<'a>(&'a self, key: &'a str) -> BoxFuture<'a, ()>;
    /// The time, as an ISO string.
    fn now(&self) -> String;
}

/// Why the store refused a change.
#[derive(Debug)]
pub enum StoreError {
    /// The canvas's own sentence (400).
    Refused(String),
    /// A pending change made against an earlier revision (409, the app offers a refresh).
    Stale,
    /// The operations did not parse (400).
    Invalid(Issue),
    Failed(anyhow::Error),
}

impl From<CanvasError> for StoreError {
    fn from(error: CanvasError) -> StoreError {
        StoreError::Refused(error.0)
    }
}

impl From<anyhow::Error> for StoreError {
    fn from(error: anyhow::Error) -> StoreError {
        StoreError::Failed(error)
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Refused(message) => f.write_str(message),
            StoreError::Stale => f.write_str(STALE_MESSAGE),
            StoreError::Invalid(issue) => write!(f, "{issue}"),
            StoreError::Failed(error) => write!(f, "{error:#}"),
        }
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

pub enum ApplyOutcome {
    Applied(CanvasDoc),
    Pending { canvas: CanvasDoc, summary: String },
}

impl ApplyOutcome {
    pub fn canvas(&self) -> &CanvasDoc {
        match self {
            ApplyOutcome::Applied(canvas) | ApplyOutcome::Pending { canvas, .. } => canvas,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Accept,
    Dismiss,
    Refresh,
}

/// A change to a design ticket's link; `None` keeps a field.
#[derive(Default)]
pub struct LinkChange {
    pub view: Option<Option<String>>,
    pub chosen: Option<Option<String>>,
    pub approved: Option<Option<String>>,
}

fn parts_of(value: &Value) -> Option<usize> {
    let object = value.as_object().filter(|object| object.len() == 1)?;
    object.get("parts").and_then(Value::as_u64).map(|parts| parts as usize)
}

/// One lock per canvas key, so its writes run one at a time.
fn lock_for(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.entry(key.to_string()).or_default().clone()
}

fn version_key(key: &str, revision: i64) -> String {
    format!("{key}.{revision}")
}

fn summary(entry: &Value) -> Value {
    json!({ "revision": entry["revision"], "title": entry["title"], "author": entry["author"], "at": entry["at"] })
}

pub struct CanvasStore<'a> {
    pub backend: &'a dyn CanvasBackend,
}

impl CanvasStore<'_> {
    async fn read_large(&self, collection: &str, key: &str) -> Result<Value> {
        let head = self.backend.get(collection, key).await?;
        let Some(parts) = parts_of(&head) else { return Ok(head) };
        let mut json = String::new();
        for index in 0..parts {
            json.push_str(self.backend.get(collection, &format!("{key}.part{index}")).await?.as_str().unwrap_or_default());
        }
        Ok(serde_json::from_str(&json)?)
    }

    async fn write_large(&self, collection: &str, key: &str, value: Value) -> Result<()> {
        let before = parts_of(&self.backend.get(collection, key).await?).unwrap_or(0);
        let json = value.to_string();
        let units: Vec<u16> = json.encode_utf16().collect();
        let parts = if units.len() > PART_CHARS { units.len().div_ceil(PART_CHARS) } else { 0 };
        for index in 0..parts {
            let piece = String::from_utf16_lossy(&units[index * PART_CHARS..((index + 1) * PART_CHARS).min(units.len())]);
            self.backend.put(collection, &format!("{key}.part{index}"), Value::String(piece)).await?;
        }
        self.backend.put(collection, key, if parts > 0 { json!({ "parts": parts }) } else { value }).await?;
        for index in parts..before {
            self.backend.delete(collection, &format!("{key}.part{index}")).await?;
        }
        Ok(())
    }

    async fn delete_large(&self, collection: &str, key: &str) -> Result<()> {
        let parts = parts_of(&self.backend.get(collection, key).await?).unwrap_or(0);
        for index in 0..parts {
            self.backend.delete(collection, &format!("{key}.part{index}")).await?;
        }
        self.backend.delete(collection, key).await
    }

    async fn write_doc(&self, doc: &CanvasDoc) -> Result<()> {
        self.write_large(DOCS, &doc.project_id, serde_json::to_value(doc)?).await
    }

    pub async fn read(&self, key: &str) -> Result<CanvasDoc> {
        Ok(read_canvas(key, &self.read_large(DOCS, key).await?, &self.backend.now()))
    }

    /// The version list. History written before versions were kept one per
    /// value is a list of whole versions; it reads the same.
    pub async fn history(&self, key: &str) -> Result<Vec<Value>> {
        Ok(self.backend.get(HISTORY, key).await?.as_array().map(|entries| entries.iter().map(summary).collect()).unwrap_or_default())
    }

    pub async fn version(&self, key: &str, revision: i64) -> Result<Option<CanvasVersion>> {
        let listed = self.backend.get(HISTORY, key).await?;
        let Some(entry) = listed.as_array().into_iter().flatten().find(|entry| entry["revision"].as_i64() == Some(revision)) else { return Ok(None) };
        let kept = if entry.get("frames").is_some() { entry.clone() } else { self.read_large(VERSIONS, &version_key(key, revision)).await? };
        if !kept.is_object() {
            return Ok(None);
        }
        let text = |field: &str| entry[field].as_str().unwrap_or_default().to_string();
        Ok(Some(CanvasVersion {
            revision,
            title: text("title"),
            author: text("author"),
            at: text("at"),
            rooms: model::lenient_list::<CanvasRoom>(kept.get("rooms")),
            frames: model::lenient_list::<CanvasFrame>(kept.get("frames")),
        }))
    }

    /// The document with its pending change applied, for comparing before accepting.
    pub fn preview(doc: &CanvasDoc) -> Option<CanvasDoc> {
        let pending = doc.pending.as_ref()?;
        apply_ops(doc, &pending.ops, pending.by()).ok()
    }

    /// Apply a batch. A user's batch, and an agent's that stays inside its own
    /// open proposals, becomes a new version. Any other agent batch (and a
    /// user's draft) is checked against the document and kept as the pending
    /// change. It joins a pending change by the same author made against the
    /// same revision and replaces one the canvas has moved past.
    ///
    /// A design ticket's isolated canvas (`isolated`) holds only its agent's
    /// proposals, so every batch there applies at once; it refuses an app
    /// room and a merge, so it can never change the application canvas.
    pub async fn apply(&self, key: &str, input: &Value, author: &str, title: Option<&str>, draft: bool, isolated: bool) -> StoreResult<ApplyOutcome> {
        let ops = parse_ops(input).map_err(StoreError::Invalid)?;
        if isolated {
            refuse_on_isolated(&ops)?;
        }
        let lock = lock_for(key);
        let _held = lock.lock().await;
        let doc = self.read(key).await?;
        let summary = title.map(str::trim).filter(|title| !title.is_empty()).map_or_else(|| describe_ops(&doc, &ops), str::to_string);
        if isolated || !(draft || (author == "agent" && !agent_applies_directly(&doc, &ops))) {
            let applied = apply_ops(&doc, &ops, author)?;
            return Ok(ApplyOutcome::Applied(self.commit(&doc, applied, &summary, author).await?));
        }
        let current = doc.pending.as_ref().filter(|pending| pending.base_revision == doc.revision);
        if current.is_some_and(|pending| pending.by() != author) {
            let message = if draft { "The agent has a change waiting. Apply or dismiss it before drafting edits." } else { "Your draft is waiting. Commit or discard it before the agent edits." };
            return Err(StoreError::Refused(message.into()));
        }
        let pending = match current {
            Some(earlier) => {
                let combined: Vec<Value> = earlier.ops.iter().chain(&ops).cloned().collect();
                PendingChange { summary: autopilot_contracts::js::truncate(&format!("{}; {summary}", earlier.summary), 500), ops: combined, ..earlier.clone() }
            }
            None => PendingChange {
                id: format!("change_{}_{}", doc.revision, radix36(chrono::Utc::now().timestamp_millis())),
                summary: summary.clone(),
                ops: ops.clone(),
                base_revision: doc.revision,
                created_at: self.backend.now(),
                author: Some(author.into()),
            },
        };
        // Refuse a batch that would not apply now.
        apply_ops(&doc, &pending.ops, author)?;
        let next = CanvasDoc { pending: Some(pending), updated_at: self.backend.now(), ..doc };
        self.write_doc(&next).await?;
        self.backend.changed(key).await;
        Ok(ApplyOutcome::Pending { canvas: next, summary })
    }

    /// A design ticket's link, kept beside its isolated canvas; none before it is picked up.
    pub async fn link(&self, key: &str) -> Result<Option<TicketLink>> {
        Ok(read_link(&self.backend.get(TICKETS, key).await?))
    }

    /// Change a design ticket's link; the first change picks the ticket up.
    pub async fn set_link(&self, key: &str, change: LinkChange) -> Result<TicketLink> {
        let lock = lock_for(key);
        let _held = lock.lock().await;
        let before = self.link(key).await?;
        let kept = |field: fn(&TicketLink) -> &Option<String>| before.as_ref().and_then(|link| field(link).clone());
        let next = TicketLink {
            view: change.view.unwrap_or_else(|| kept(|link| &link.view)),
            chosen: change.chosen.unwrap_or_else(|| kept(|link| &link.chosen)),
            approved: change.approved.unwrap_or_else(|| kept(|link| &link.approved)),
            picked_at: before.map(|link| link.picked_at).filter(|at| !at.is_empty()).unwrap_or_else(|| self.backend.now()),
        };
        self.backend.put(TICKETS, key, serde_json::to_value(&next)?).await?;
        self.backend.changed(key).await;
        Ok(next)
    }

    /// Reset a design ticket's isolated canvas to zero: no rounds, no
    /// proposals, nothing pending and nothing chosen. It is a new version, so
    /// history keeps what was there. A document that no longer reads starts
    /// from an empty one, so a broken canvas can be recovered too.
    pub async fn reset_ticket(&self, key: &str) -> Result<CanvasDoc> {
        let canvas = {
            let lock = lock_for(key);
            let _held = lock.lock().await;
            let doc = self.read(key).await.unwrap_or_else(|_| empty_canvas(key, &self.backend.now()));
            let emptied = CanvasDoc { rooms: Vec::new(), frames: Vec::new(), pending: None, ..doc.clone() };
            self.commit(&doc, emptied, RESET_TITLE, "user").await?
        };
        self.set_link(key, LinkChange { chosen: Some(None), ..LinkChange::default() }).await?;
        Ok(canvas)
    }

    /// Put an earlier version back as a new one; history is never rewritten.
    pub async fn restore(&self, key: &str, revision: i64, title: Option<&str>) -> StoreResult<CanvasDoc> {
        let lock = lock_for(key);
        let _held = lock.lock().await;
        let doc = self.read(key).await?;
        let Some(version) = self.version(key, revision).await? else { return Err(StoreError::Refused(format!("Version {revision} is no longer kept."))) };
        let title = title.map(str::trim).filter(|title| !title.is_empty()).map_or_else(|| format!("Restored version {revision}"), str::to_string);
        let restored = CanvasDoc { rooms: version.rooms, frames: version.frames, ..doc.clone() };
        Ok(self.commit(&doc, restored, &title, "user").await?)
    }

    pub async fn decide(&self, key: &str, decision: Decision) -> StoreResult<CanvasDoc> {
        let lock = lock_for(key);
        let _held = lock.lock().await;
        let doc = self.read(key).await?;
        let Some(pending) = doc.pending.clone() else { return Err(StoreError::Refused("There is no agent change waiting for review.".into())) };
        match decision {
            Decision::Dismiss | Decision::Refresh => {
                let kept = if decision == Decision::Dismiss {
                    None
                } else {
                    apply_ops(&doc, &pending.ops, "agent").map_err(|error| StoreError::Refused(format!("The proposal no longer applies: {} Dismiss it and ask the agent again.", error.0)))?;
                    Some(PendingChange { base_revision: doc.revision, ..pending })
                };
                let next = CanvasDoc { pending: kept, updated_at: self.backend.now(), ..doc };
                self.write_doc(&next).await?;
                self.backend.changed(key).await;
                Ok(next)
            }
            Decision::Accept => {
                if pending.base_revision != doc.revision {
                    return Err(StoreError::Stale);
                }
                let by = pending.by().to_string();
                let applied = CanvasDoc { pending: None, ..apply_ops(&doc, &pending.ops, &by)? };
                let title = format!("{} · {}", pending.summary, if by == "user" { "committed" } else { "accepted" });
                Ok(self.commit(&doc, applied, &title, &by).await?)
            }
        }
    }

    async fn commit(&self, before: &CanvasDoc, after: CanvasDoc, title: &str, author: &str) -> Result<CanvasDoc> {
        let at = self.backend.now();
        let key = before.project_id.clone();
        let next = CanvasDoc { revision: before.revision + 1, updated_at: at.clone(), ..after };
        let listed = self.backend.get(HISTORY, &key).await?.as_array().cloned().unwrap_or_default();
        // History from before versions were kept one per value moves to them now.
        for old in listed.iter().filter(|old| old.get("frames").is_some()) {
            self.keep(&key, old["revision"].as_i64().unwrap_or_default(), old).await?;
        }
        let mut history: Vec<Value> = listed.iter().map(summary).collect();
        // The first edit also keeps where the canvas started, so it can be undone.
        if history.is_empty() {
            let start = version_of(before, if before.revision == 0 { "Empty canvas" } else { "Before history was kept" }, "user", &at);
            history.push(self.keep_version(&key, &start).await?);
        }
        history.push(self.keep_version(&key, &version_of(&next, title, author, &at)).await?);
        let dropped = history.len().saturating_sub(HISTORY_LIMIT);
        for old in history.drain(..dropped) {
            self.delete_large(VERSIONS, &version_key(&key, old["revision"].as_i64().unwrap_or_default())).await?;
        }
        self.backend.put(HISTORY, &key, Value::Array(history)).await?;
        self.write_doc(&next).await?;
        self.backend.changed(&key).await;
        Ok(next)
    }

    async fn keep(&self, key: &str, revision: i64, version: &Value) -> Result<()> {
        self.write_large(VERSIONS, &version_key(key, revision), json!({ "rooms": version["rooms"], "frames": version["frames"] })).await
    }

    /// Keep one version's rooms and frames as their own value; returns its list entry.
    async fn keep_version(&self, key: &str, version: &CanvasVersion) -> Result<Value> {
        let whole = serde_json::to_value(version)?;
        self.keep(key, version.revision, &whole).await?;
        Ok(summary(&whole))
    }
}

/// `n.toString(36)`.
fn radix36(mut n: i64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n <= 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The canvas plugin's storage in the server's database; a change is a `canvas` stream hint for its project.
pub struct LiveBackend<'a> {
    pub storage: crate::plugins::native::NativeStorage<'a>,
}

impl CanvasBackend for LiveBackend<'_> {
    fn get<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<Value>> {
        Box::pin(self.storage.get(collection, key))
    }

    fn put<'a>(&'a self, collection: &'a str, key: &'a str, value: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.storage.put(collection, key, value))
    }

    fn delete<'a>(&'a self, collection: &'a str, key: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.storage.delete(collection, key))
    }

    fn changed<'a>(&'a self, key: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // A design ticket's isolated canvas announces itself as its project's canvas.
            let fields = serde_json::Map::from_iter([("projectId".to_string(), json!(model::canvas_project(key)))]);
            let message = autopilot_contracts::stream::hint(autopilot_contracts::stream::StreamHintKind::Canvas, fields);
            let published = async {
                let mut conn = self.storage.db.acquire().await?;
                crate::stream::publish(&mut conn, &message).await
            };
            if let Err(error) = published.await {
                eprintln!("[plugin {}] the canvas change was not announced: {error}", self.storage.plugin_id);
            }
        })
    }

    fn now(&self) -> String {
        crate::db::iso(chrono::Utc::now())
    }
}

#[cfg(test)]
pub(crate) mod tests;
