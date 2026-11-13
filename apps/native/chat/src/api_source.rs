//! [`ApiChatSource`]: a chat read from `/api/chat/:surface/:id`, kept live by
//! the stream's hints, with its writes delegated to a [`ChatBackend`].
//!
//! The server projects the entries, so this source shows them as they come:
//! the newest page is refetched when the stream says the chat changed, and
//! older pages are kept in front of it. Planning and design plug in their
//! own backend (endpoints, pinned items, what counts as a change).

use crate::keymap::SendMode;
use crate::source::{ChatSource, ChatViewModel, HarnessChoice};
use crate::write::Outcome;
use autopilot_shared::api::{idempotency_key, ApiClient, ApiResult, Harness};
use autopilot_shared::attachments::Attachment;
use autopilot_shared::chat::{ChatEntry, ChatRef, ChatTurnState, ChatView, ComposerSpec};
use autopilot_shared::projects::harness::normalize_model;
use autopilot_shared::stream::StreamMessage;
use gpui::{Context, EventEmitter, Task};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

const PAGE: u32 = 200;
/// The web polls a running planning turn this often; hints can be missed
/// across a reconnect.
const RUNNING_POLL: Duration = Duration::from_secs(4);

/// One message on its way to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRequest {
    pub text: String,
    pub mode: SendMode,
    /// Stable across retries of the same draft, so the server can dedupe.
    pub request_key: String,
    /// The harness for this turn; `None` is the surface's default.
    pub harness: Option<String>,
    /// The model for this turn; `None` or empty is the harness default.
    pub model: Option<String>,
}

/// What a surface adds to the server's page: whether the chat takes
/// messages, the items pinned above the composer and the decisions still
/// open.
#[derive(Debug, Clone, Default)]
pub struct Extras {
    pub locked: bool,
    pub pinned: Vec<ChatEntry>,
    pub open_decisions: HashSet<String>,
    /// Replaces the generic "working" line while a turn runs.
    pub status: Option<String>,
    /// Why the chat is stuck, shown where a failed turn's error goes when
    /// the turn itself has none (a blocked design review).
    pub error: Option<String>,
}

/// A surface's side of an [`ApiChatSource`]. Every method but [`local`]
/// runs on a background thread.
///
/// [`local`]: ChatBackend::local
pub trait ChatBackend: Send + Sync + 'static {
    fn chat(&self) -> ChatRef;

    fn composer(&self) -> ComposerSpec;

    /// The running line, as the surface words it ("Project manager is
    /// working…").
    fn working(&self) -> &'static str;

    /// Read whatever else the surface shows beside the page.
    fn extras(&self, client: &ApiClient, view: &ChatView) -> ApiResult<Extras>;

    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome;

    fn stop(&self, _client: &ApiClient) -> Outcome {
        Err("This chat cannot be stopped.".to_owned())
    }

    fn decide(&self, client: &ApiClient, target: &str, decision: &str) -> Outcome;

    /// Whether `message` means this chat changed.
    fn changed(&self, message: &StreamMessage) -> bool;

    /// A decision the screen handles itself (open a breakout, hand off to
    /// the web). It is emitted as a [`ChatIntent`] instead of sent.
    fn local(&self, _target: &str, _decision: &str) -> bool {
        false
    }
}

/// A decision the screen hosting the chat acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatIntent {
    pub target: String,
    pub decision: String,
}

/// One request key per draft: a retry of the same text reuses it, a changed
/// draft or harness gets a new one, an accepted send clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestKeys {
    current: Option<(String, String)>,
}

impl RequestKeys {
    pub fn for_text(&mut self, text: &str, make: impl FnOnce() -> String) -> String {
        match &self.current {
            Some((draft, key)) if draft == text => key.clone(),
            _ => {
                let key = make();
                self.current = Some((text.to_owned(), key.clone()));
                key
            }
        }
    }

    pub fn reset(&mut self) {
        self.current = None;
    }
}

/// The newest page plus the older pages loaded in front of it.
#[derive(Debug, Clone, Default)]
pub struct Pages {
    older: Vec<ChatEntry>,
    latest: Vec<ChatEntry>,
    older_has_more: Option<bool>,
    latest_has_more: bool,
}

impl Pages {
    /// Replace the newest page. With older pages loaded, stored entries that
    /// slid out of it move to the older ones so nothing between them is lost.
    pub fn set_latest(&mut self, entries: Vec<ChatEntry>, has_older: bool) {
        if self.older_has_more.is_some() {
            let kept: HashSet<&str> = entries.iter().map(|e| e.key.as_str()).collect();
            let slid: Vec<ChatEntry> = self
                .latest
                .iter()
                .filter(|e| e.seq.is_some() && !kept.contains(e.key.as_str()))
                .cloned()
                .collect();
            self.older.extend(slid);
        }
        self.latest = entries;
        self.latest_has_more = has_older;
    }

    pub fn push_older(&mut self, mut entries: Vec<ChatEntry>, has_older: bool) {
        entries.append(&mut self.older);
        self.older = entries;
        self.older_has_more = Some(has_older);
    }

    pub fn has_older(&self) -> bool {
        self.older_has_more.unwrap_or(self.latest_has_more)
    }

    /// The seq the next older page ends before.
    pub fn oldest_seq(&self) -> Option<i64> {
        self.older
            .iter()
            .chain(&self.latest)
            .filter_map(|entry| entry.seq)
            .min()
    }

    /// Oldest first, each key once (a refreshed newest page can overlap the
    /// older ones).
    pub fn entries(&self) -> Vec<ChatEntry> {
        let latest: HashSet<&str> = self.latest.iter().map(|e| e.key.as_str()).collect();
        self.older
            .iter()
            .filter(|entry| !latest.contains(entry.key.as_str()))
            .chain(&self.latest)
            .cloned()
            .collect()
    }
}

pub struct ApiChatSource {
    client: ApiClient,
    backend: Arc<dyn ChatBackend>,
    composer: ComposerSpec,
    pages: Pages,
    extras: Extras,
    view: ChatViewModel,
    keys: RequestKeys,
    harnesses: Vec<Harness>,
    harness: String,
    model: String,
    /// Whether the user chose the harness/model themselves. A synced value
    /// from the last turn is refreshed; an explicit choice is not.
    harness_touched: bool,
    model_touched: bool,
    fetching: bool,
    stale: bool,
    polling: bool,
}

impl EventEmitter<ChatIntent> for ApiChatSource {}

impl ApiChatSource {
    pub fn new(client: ApiClient, backend: Arc<dyn ChatBackend>, cx: &mut Context<Self>) -> Self {
        let mut source = Self {
            client,
            composer: backend.composer(),
            backend,
            pages: Pages::default(),
            extras: Extras::default(),
            view: ChatViewModel {
                loading: true,
                ..Default::default()
            },
            keys: RequestKeys::default(),
            harnesses: Vec::new(),
            harness: String::new(),
            model: String::new(),
            harness_touched: false,
            model_touched: false,
            fetching: false,
            stale: false,
            polling: false,
        };
        source.refresh(cx);
        if source.composer.harness_picker {
            source.load_harnesses(cx);
        }
        source
    }

    pub fn chat(&self) -> ChatRef {
        self.backend.chat()
    }

    /// A stream message; refetches when it concerns this chat.
    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        if self.backend.changed(message) {
            self.refresh(cx);
        }
    }

    /// Refetch the newest page and the surface's extras. Calls while a fetch
    /// runs collapse into one more fetch after it.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.fetching {
            self.stale = true;
            return;
        }
        self.fetching = true;
        let client = self.client.clone();
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let chat = backend.chat();
                    let view = client.chat_view(chat.surface, &chat.id, None, PAGE)?;
                    let extras = backend.extras(&client, &view)?;
                    Ok((view, extras))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.fetching = false;
                this.apply_latest(result, cx);
                if std::mem::take(&mut this.stale) {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    fn apply_latest(&mut self, result: ApiResult<(ChatView, Extras)>, cx: &mut Context<Self>) {
        self.view.loading = false;
        match result {
            Ok((view, extras)) => {
                self.pages.set_latest(view.entries, view.has_older);
                self.view.turn = view.turn;
                self.extras = extras;
                self.view.error = None;
            }
            Err(error) => self.view.error = Some(error.to_string()),
        }
        self.rebuild();
        self.sync_choice_from_turn();
        self.poll_while_running(cx);
        cx.notify();
    }

    /// Show the harness/model the last turn actually used until the user
    /// chooses one. This is display state: the choice is only sent when the
    /// user picked it or the surface already had an explicit selection.
    fn sync_choice_from_turn(&mut self) {
        let Some(turn) = self.view.turn.as_ref() else {
            return;
        };
        if !self.harness_touched && !turn.adapter.is_empty() {
            self.harness = turn.adapter.clone();
        }
        if !self.model_touched && !self.harness.is_empty() {
            self.model = normalize_model(&turn.model, &self.harness).unwrap_or_default();
        }
    }

    fn poll_while_running(&mut self, cx: &mut Context<Self>) {
        if self.polling || !self.view.running() {
            return;
        }
        self.polling = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RUNNING_POLL).await;
            let _ = this.update(cx, |this, cx| {
                this.polling = false;
                if this.view.running() {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    fn rebuild(&mut self) {
        self.view.entries = self.pages.entries();
        self.view.has_older = self.pages.has_older();
        self.view.locked = self.extras.locked;
        self.view.pinned = self.extras.pinned.clone();
        self.view.open_decisions = self.extras.open_decisions.clone();
        let turn = self.view.turn.as_ref();
        self.view.status = turn.filter(|turn| turn.is_active()).map(|turn| {
            match (&self.extras.status, turn.status.as_str()) {
                (Some(status), _) => status.clone(),
                (None, "queued") => "Waiting for runtime capacity…".to_owned(),
                (None, _) => self.backend.working().to_owned(),
            }
        });
        self.view.turn_error = turn
            .and_then(turn_error)
            .or_else(|| self.extras.error.clone());
    }

    fn load_harnesses(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let harnesses = cx
                .background_executor()
                .spawn(async move { client.harnesses() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(harnesses) = harnesses {
                    this.harnesses = ready_harnesses(&harnesses);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn write(
        &mut self,
        cx: &mut Context<Self>,
        call: impl FnOnce(&dyn ChatBackend, &ApiClient) -> Outcome + Send + 'static,
        on_ok: impl FnOnce(&mut Self) + 'static,
    ) -> Task<Outcome> {
        let client = self.client.clone();
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { call(backend.as_ref(), &client) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if outcome.is_ok() {
                    on_ok(this);
                }
                this.refresh(cx);
            });
            outcome
        })
    }
}

/// `readyHarnesses`: the harnesses a turn can run on now, each adapter once.
/// The whole row is kept because its live model catalog travels with it.
pub fn ready_harnesses(harnesses: &[Harness]) -> Vec<Harness> {
    let mut seen = HashSet::new();
    harnesses
        .iter()
        .filter(|harness| harness.status == "ready")
        .filter(|harness| harness.adapter.as_deref().is_some_and(|a| !a.is_empty()))
        .filter(|harness| {
            let adapter = harness.adapter.as_deref().unwrap_or("");
            seen.insert(adapter.to_owned())
        })
        .cloned()
        .collect()
}

/// The failed turn's error, with the web's hint when it names a model.
fn turn_error(turn: &ChatTurnState) -> Option<String> {
    let error = turn.error.as_deref()?.trim();
    if error.is_empty() || turn.is_active() {
        return None;
    }
    Some(if turn.status == "failed" && !turn.adapter.is_empty() {
        format!(
            "{error} Last attempt: {} / {}. Change the harness below if that is what failed, then send a follow-up.",
            turn.adapter,
            if turn.model.is_empty() {
                "default"
            } else {
                &turn.model
            }
        )
    } else {
        error.to_owned()
    })
}

impl ChatSource for ApiChatSource {
    fn view(&self) -> &ChatViewModel {
        &self.view
    }

    fn composer(&self) -> &ComposerSpec {
        &self.composer
    }

    fn harness(&self) -> Option<HarnessChoice> {
        self.composer.harness_picker.then(|| HarnessChoice {
            options: self.harnesses.clone(),
            selected: self.harness.clone(),
            model: self.model.clone(),
        })
    }

    fn pick_harness(&mut self, adapter: String, cx: &mut Context<Self>) {
        if adapter != self.harness {
            self.harness = adapter;
            self.model.clear();
            self.harness_touched = true;
            self.model_touched = true;
            self.keys.reset();
            cx.notify();
        }
    }

    fn pick_model(&mut self, model: String, cx: &mut Context<Self>) {
        if model != self.model {
            self.model = model;
            self.model_touched = true;
            self.keys.reset();
            cx.notify();
        }
    }

    fn send(
        &mut self,
        text: String,
        _attachments: Vec<Attachment>,
        mode: SendMode,
        cx: &mut Context<Self>,
    ) -> Task<Outcome> {
        let request = SendRequest {
            request_key: self.keys.for_text(&text, idempotency_key),
            text,
            mode,
            harness: self
                .harness_touched
                .then(|| self.harness.clone())
                .filter(|h| !h.is_empty()),
            model: self
                .model_touched
                .then(|| self.model.clone())
                .filter(|m| !m.is_empty()),
        };
        self.write(
            cx,
            move |backend, client| backend.send(client, &request),
            |this| this.keys.reset(),
        )
    }

    fn stop(&mut self, cx: &mut Context<Self>) -> Option<Task<Outcome>> {
        self.composer
            .stop
            .then(|| self.write(cx, |backend, client| backend.stop(client), |_| {}))
    }

    fn decide(&mut self, target: &str, decision: &str, cx: &mut Context<Self>) -> Task<Outcome> {
        if self.backend.local(target, decision) {
            cx.emit(ChatIntent {
                target: target.to_owned(),
                decision: decision.to_owned(),
            });
            return Task::ready(Ok(None));
        }
        let (target, decision) = (target.to_owned(), decision.to_owned());
        self.write(
            cx,
            move |backend, client| backend.decide(client, &target, &decision),
            |_| {},
        )
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        if self.view.loading {
            return;
        }
        let Some(before) = self.pages.oldest_seq() else {
            return;
        };
        self.view.loading = true;
        cx.notify();
        let client = self.client.clone();
        let chat = self.backend.chat();
        cx.spawn(async move |this, cx| {
            let page = cx
                .background_executor()
                .spawn(async move { client.chat_view(chat.surface, &chat.id, Some(before), PAGE) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.view.loading = false;
                match page {
                    Ok(page) => this.pages.push_older(page.entries, page.has_older),
                    Err(error) => this.view.error = Some(error.to_string()),
                }
                this.rebuild();
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_shared::api::Harness;

    fn entry(key: &str, seq: Option<i64>) -> ChatEntry {
        ChatEntry {
            key: key.into(),
            seq,
            ..Default::default()
        }
    }

    fn keys(entries: &[ChatEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.key.as_str()).collect()
    }

    #[test]
    fn older_pages_sit_in_front_of_the_newest_without_repeats() {
        let mut pages = Pages::default();
        pages.set_latest(
            vec![entry("e5", Some(5)), entry("e6", Some(6)), entry("a", None)],
            true,
        );
        assert!(pages.has_older());
        assert_eq!(pages.oldest_seq(), Some(5));
        pages.push_older(vec![entry("e3", Some(3)), entry("e4", Some(4))], true);
        pages.push_older(vec![entry("e1", Some(1))], false);
        assert!(!pages.has_older());
        assert_eq!(pages.oldest_seq(), Some(1));
        assert_eq!(keys(&pages.entries()), ["e1", "e3", "e4", "e5", "e6", "a"]);
        // A refreshed newest page that slid back over an older page.
        pages.set_latest(vec![entry("e6", Some(6)), entry("e7", Some(7))], true);
        assert_eq!(keys(&pages.entries()), ["e1", "e3", "e4", "e5", "e6", "e7"]);
        assert!(!pages.has_older(), "the oldest loaded page decides");
    }

    #[test]
    fn a_retry_of_the_same_draft_reuses_its_request_key() {
        let mut keys = RequestKeys::default();
        let mut n = 0;
        let mut make = || {
            n += 1;
            format!("k{n}")
        };
        assert_eq!(keys.for_text("hi", &mut make), "k1");
        assert_eq!(keys.for_text("hi", &mut make), "k1");
        assert_eq!(keys.for_text("hi there", &mut make), "k2");
        keys.reset();
        assert_eq!(keys.for_text("hi there", &mut make), "k3");
    }

    #[test]
    fn ready_harnesses_are_the_ready_adapters_once() {
        let harness = |adapter: Option<&str>, name: &str, status: &str| Harness {
            adapter: adapter.map(str::to_owned),
            name: name.into(),
            status: status.into(),
            ..Default::default()
        };
        let list = ready_harnesses(&[
            harness(Some("codex"), "Codex", "ready"),
            harness(Some("claude"), "", "ready"),
            harness(Some("codex"), "Codex 2", "ready"),
            harness(Some("opencode"), "OpenCode", "missing"),
            harness(None, "Mystery", "ready"),
        ]);
        let adapters: Vec<&str> = list
            .iter()
            .map(|harness| harness.adapter.as_deref().unwrap_or(""))
            .collect();
        assert_eq!(adapters, ["codex", "claude"]);
        assert_eq!(list[1].name, "");
    }

    #[test]
    fn a_failed_turn_says_what_it_ran_on() {
        let turn = |status: &str, error: Option<&str>| ChatTurnState {
            status: status.into(),
            adapter: "codex".into(),
            model: String::new(),
            error: error.map(str::to_owned),
            ..Default::default()
        };
        assert_eq!(
            turn_error(&turn("failed", Some("No runtime."))),
            Some("No runtime. Last attempt: codex / default. Change the harness below if that is what failed, then send a follow-up.".to_owned())
        );
        assert_eq!(
            turn_error(&turn("cancelled", Some("Stopped."))),
            Some("Stopped.".to_owned())
        );
        assert_eq!(turn_error(&turn("running", Some("x"))), None);
        assert_eq!(turn_error(&turn("failed", None)), None);
    }
}
