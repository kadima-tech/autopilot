//! [`ApiChatSource`]: a chat read from `/api/chat/:surface/:id`, kept live by
//! the stream's hints, with its writes delegated to a [`ChatBackend`].
//!
//! The server projects the entries, so this source shows them as they come:
//! the newest page is refetched when the stream says the chat changed, and
//! older pages are kept in front of it. Every surface (workstream, planning,
//! design, supervisor) plugs in its own backend: endpoints, pinned items,
//! what counts as a change.

use crate::keymap::SendMode;
use crate::source::{ChatSource, ChatViewModel, HarnessChoice};
use crate::write::Outcome;
use autopilot_shared::actions::Command;
use autopilot_shared::api::{idempotency_key, run_command, ApiClient, ApiError, ApiResult};
use autopilot_shared::attachments::Attachment;
use autopilot_shared::chat::{
    held_line, transcript_shows_error, ChatEntry, ChatHarnessChoice, ChatRef, ChatTurnState,
    ChatView, ComposerSpec, ConfigurationScope, PendingAction, PendingMessage,
};
use autopilot_shared::harness::{HarnessSelection, InstanceChoice, PickerSpec, RequestFields};
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::harness_picker;
use gpui::{App, Context, EventEmitter, Subscription, Task};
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
    /// Images attached to this draft, sent with the message so the model
    /// receives them rather than only the transcript recording them.
    pub attachments: Vec<Attachment>,
    pub mode: SendMode,
    /// Stable across retries of the same draft, so the server can dedupe.
    pub request_key: String,
    /// The harness instance and model for this turn; empty fields leave
    /// them to the surface's default.
    pub harness: RequestFields,
}

/// What a surface adds to the server's page: whether the chat takes
/// messages, the items pinned above the composer and the decisions still
/// open.
#[derive(Debug, Clone, Default)]
pub struct Extras {
    /// A feature's authorized scope. Changing it drops cached older pages.
    pub scope_key: Option<String>,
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

    /// The project whose harness policy the picker applies.
    fn project_id(&self) -> Option<String> {
        None
    }

    fn composer(&self) -> ComposerSpec;

    /// Why the chat keeps the harness of its last turn, where it does. The
    /// composer then shows that harness disabled, with this as the reason.
    fn fixed_harness(&self) -> Option<&'static str> {
        None
    }

    /// The running line, as the surface words it ("Project manager is
    /// working…").
    fn working(&self) -> &'static str;

    /// Read whatever else the surface shows beside the page.
    fn extras(&self, client: &ApiClient, view: &ChatView) -> ApiResult<Extras>;

    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome;

    fn stop(&self, _client: &ApiClient) -> Outcome {
        Err("This chat cannot be stopped.".to_owned())
    }

    /// Decide `target`. `harness` is what the composer has selected, for a
    /// decision that starts a run (a next-step button); one that does not
    /// ignores it.
    fn decide(
        &self,
        client: &ApiClient,
        target: &str,
        decision: &str,
        harness: &RequestFields,
    ) -> Outcome;

    /// Write a value from the protected reply. A surface that has no
    /// credential store leaves the default refusal.
    fn save_config(
        &self,
        _client: &ApiClient,
        _request_id: &str,
        _value: &str,
        _scope: ConfigurationScope,
    ) -> Outcome {
        Err("This chat cannot store configuration.".to_owned())
    }

    fn revoke_config(&self, _client: &ApiClient, _request_id: &str) -> Outcome {
        Err("This chat cannot revoke configuration.".to_owned())
    }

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

/// The text and the attached bytes, so a retry is recognised but a replaced
/// image is not mistaken for the same message. The hash is only compared
/// within one app process; the server keeps the idempotency key it produced.
fn draft_fingerprint(text: &str, attachments: &[Attachment]) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    attachments.len().hash(&mut hasher);
    for attachment in attachments {
        attachment.name.hash(&mut hasher);
        attachment.mime_type.hash(&mut hasher);
        attachment.bytes.hash(&mut hasher);
    }
    format!("{text}\u{0}{:x}", hasher.finish())
}

/// One request key per draft: a retry of the same text reuses it, a changed
/// draft or harness gets a new one, an accepted send clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestKeys {
    current: Option<(String, String)>,
}

impl RequestKeys {
    /// One key for the draft as it stands: the text plus the images attached.
    /// Changing or replacing an image is a different message, so it gets a new
    /// key; retrying an unchanged draft reuses the old one.
    pub fn for_draft(
        &mut self,
        text: &str,
        attachments: &[Attachment],
        make: impl FnOnce() -> String,
    ) -> String {
        let draft = draft_fingerprint(text, attachments);
        match &self.current {
            Some((current, key)) if current == &draft => key.clone(),
            _ => {
                let key = make();
                self.current = Some((draft, key.clone()));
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
    /// The seq the next older page ends before. It is not the oldest retained
    /// entry: a refresh can leave a newer hole between what was loaded before
    /// and the new page, and that hole is filled first.
    paging_before: Option<i64>,
    /// The last older page still had rows before it; `None` until one is read.
    older_has_more: Option<bool>,
    latest_has_more: bool,
}

impl Pages {
    /// Replace the newest page. Every entry that slid out of it is kept in
    /// front of the newest page: a refresh must not hide history the client
    /// already shows. Pagination only goes further back, so a page leaves the
    /// transcript once the user has seen it only when its key is refreshed.
    pub fn set_latest(&mut self, entries: Vec<ChatEntry>, has_older: bool) {
        let new_oldest = entries.iter().filter_map(|entry| entry.seq).min();
        let previous_newest = self.latest.iter().filter_map(|entry| entry.seq).max();
        let kept: HashSet<&str> = entries.iter().map(|e| e.key.as_str()).collect();
        let slid: Vec<ChatEntry> = self
            .latest
            .iter()
            .filter(|e| e.seq.is_some() && !kept.contains(e.key.as_str()))
            .cloned()
            .collect();
        self.older.extend(slid);
        self.latest = entries;
        // A page that starts after everything seen before leaves a hole; fill
        // it before reading further back. A page that starts at or before the
        // current cursor already connects to the loaded pages.
        let disjoint = matches!(
            (new_oldest, previous_newest),
            (Some(new), Some(previous)) if new > previous
        );
        let extends_back = matches!(
            (new_oldest, self.paging_before),
            (Some(new), Some(cursor)) if new < cursor
        );
        if self.paging_before.is_none() || disjoint || extends_back {
            self.paging_before = new_oldest.or(self.paging_before);
            self.older_has_more = None;
        }
        self.latest_has_more = has_older;
    }

    pub fn push_older(&mut self, mut entries: Vec<ChatEntry>, has_older: bool) {
        let page_oldest = entries.iter().filter_map(|entry| entry.seq).min();
        entries.append(&mut self.older);
        // A gap page can land between two already-loaded pages, so the older
        // side is kept in seq order rather than simply prepended.
        entries.sort_by_key(|entry| entry.seq.unwrap_or(i64::MAX));
        let mut seen = HashSet::new();
        entries.retain(|entry| seen.insert(entry.key.clone()));
        self.older = entries;
        if page_oldest.is_some() {
            self.paging_before = page_oldest;
        }
        self.older_has_more = Some(has_older);
    }

    pub fn has_older(&self) -> bool {
        self.older_has_more.unwrap_or(self.latest_has_more)
    }

    /// The seq the next older page ends before.
    pub fn oldest_seq(&self) -> Option<i64> {
        self.paging_before
    }

    /// Oldest first, each key once (a refreshed newest page can overlap the
    /// older ones).
    pub fn entries(&self) -> Vec<ChatEntry> {
        let latest: HashSet<&str> = self.latest.iter().map(|e| e.key.as_str()).collect();
        let mut seen = HashSet::new();
        self.older
            .iter()
            .filter(|entry| !latest.contains(entry.key.as_str()))
            .chain(&self.latest)
            .filter(|entry| seen.insert(entry.key.as_str()))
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
    /// The server's pending messages for this chat, from the newest page.
    pending: Vec<PendingMessage>,
    view: ChatViewModel,
    keys: RequestKeys,
    spec: PickerSpec,
    selection: HarnessSelection,
    /// Whether an explicit choice is in effect: the user's pick, or the one
    /// the control plane keeps for this chat (`ChatView.harness`). It is then
    /// shown and sent with every turn until they change it. Until then the
    /// picker shows the project default, which is what is routed.
    touched: bool,
    /// The choice the control plane keeps for this chat, shared by every
    /// client and painted from the read cache before the first fetch.
    chosen: Option<ChatHarnessChoice>,
    /// Picks on their way to the control plane; until they land, a fetched
    /// view does not replace the picker.
    saving: usize,
    /// The last pick could not be sent to the control plane as it is; it
    /// stays on screen (the send says why) until the user picks again.
    unsaved: bool,
    /// Moves on every pick and every saved pick, so a view fetched before
    /// either never reverts the picker to an older choice.
    choice_epoch: u64,
    /// Why the last pick could not be kept.
    choice_error: Option<String>,
    fetching: bool,
    stale: bool,
    /// The newest workstream version the stream announced for this chat; a
    /// page built from an older one is fetched again.
    seen_version: i64,
    polling: bool,
    _catalog: Option<Subscription>,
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
            pending: Vec::new(),
            view: ChatViewModel {
                loading: true,
                ..Default::default()
            },
            keys: RequestKeys::default(),
            spec: PickerSpec::chat(),
            selection: HarnessSelection::default(),
            touched: false,
            chosen: None,
            saving: 0,
            unsaved: false,
            choice_epoch: 0,
            choice_error: None,
            fetching: false,
            stale: false,
            seen_version: 0,
            polling: false,
            _catalog: harness_picker::catalog(cx).map(|catalog| {
                cx.observe(&catalog, |this: &mut Self, _, cx| {
                    this.sync_choice(cx);
                    cx.notify();
                })
            }),
        };
        source.paint_cached();
        source.sync_choice(cx);
        source.refresh(cx);
        source
    }

    /// Show the newest page this client last read, before the request
    /// returns. The refresh replaces it in place.
    fn paint_cached(&mut self) {
        let chat = self.backend.chat();
        if let Some(view) = self.client.cached_chat_view(chat.surface, &chat.id, PAGE) {
            self.pages.set_latest(view.entries, view.has_older);
            self.pending = view.pending;
            self.view.turn = view.turn;
            self.chosen = view.harness;
            self.view.loading = false;
            self.view.refreshing = true;
            self.rebuild();
        }
    }

    pub fn chat(&self) -> ChatRef {
        self.backend.chat()
    }

    /// A stream message; refetches when it concerns this chat.
    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        if let StreamMessage::Workstream(workstream) = message {
            if workstream.id == self.backend.chat().id {
                self.seen_version = self.seen_version.max(workstream.version);
            }
        }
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
        let epoch = self.choice_epoch;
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
                this.apply_latest(result, epoch, cx);
                if std::mem::take(&mut this.stale) {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// A fetched page; `epoch` is the choice epoch when the fetch started.
    fn apply_latest(
        &mut self,
        result: ApiResult<(ChatView, Extras)>,
        epoch: u64,
        cx: &mut Context<Self>,
    ) {
        self.view.loading = false;
        self.view.refreshing = false;
        match result {
            Ok((view, extras)) => {
                // Built before the workstream's newest state: the header is ahead, so read again.
                if view.version.is_some_and(|version| version < self.seen_version) {
                    self.stale = true;
                }
                if extras.scope_key != self.extras.scope_key {
                    self.pages = Pages::default();
                }
                self.pages.set_latest(view.entries, view.has_older);
                self.pending = view.pending;
                self.view.turn = view.turn;
                if epoch == self.choice_epoch {
                    self.chosen = view.harness;
                }
                self.extras = extras;
                self.view.error = None;
            }
            Err(error) => {
                if matches!(
                    error,
                    ApiError::Unauthorized { .. }
                        | ApiError::Status {
                            status: 403 | 404,
                            ..
                        }
                ) {
                    self.pages = Pages::default();
                    self.extras = Extras::default();
                    self.pending.clear();
                    self.view.turn = None;
                }
                self.view.error = Some(error.to_string());
            }
        }
        self.rebuild();
        self.sync_choice(cx);
        self.poll_while_running(cx);
        cx.notify();
    }

    /// Show what the next turn runs on. A chat that keeps its last turn's
    /// harness shows that turn's; any other shows the choice the control
    /// plane keeps for it, or the project default without one. Neither
    /// follows the last turn, which may have run before the choice changed.
    fn sync_choice(&mut self, cx: &App) {
        if self.backend.fixed_harness().is_some() {
            let Some(turn) = self.view.turn.clone() else {
                return;
            };
            if let Some(selection) = self.with_context(cx, |ctx| {
                HarnessSelection::from_run(
                    ctx,
                    &turn.adapter,
                    turn.profile_id.as_deref(),
                    &turn.model,
                )
            }) {
                self.selection = selection;
            }
            return;
        }
        if self.saving > 0 || self.unsaved {
            return;
        }
        let Some(chosen) = self.chosen.clone() else {
            self.touched = false;
            self.selection = HarnessSelection::default();
            return;
        };
        // Without the harness list the picker waits for it; a send meanwhile
        // names no harness and the control plane applies this same choice.
        self.touched = true;
        if let Some(selection) = self.with_context(cx, |ctx| {
            HarnessSelection::from_run(
                ctx,
                &chosen.adapter,
                chosen.profile_id.as_deref(),
                chosen.model.as_deref().unwrap_or_default(),
            )
        }) {
            if (&selection.choice, &selection.model)
                != (&self.selection.choice, &self.selection.model)
            {
                self.selection = selection;
            }
        }
    }

    fn with_context<T>(
        &self,
        cx: &App,
        f: impl FnOnce(&autopilot_shared::harness::PickerContext) -> T,
    ) -> Option<T> {
        let catalog = harness_picker::catalog(cx)?;
        let catalog = catalog.read(cx);
        let policy = catalog.policy(self.backend.project_id().as_deref());
        Some(f(&catalog.context(&policy, &self.spec)))
    }

    /// The user changed the harness or model. The control plane keeps it for
    /// this chat, so it holds from the next turn on, on every client, until
    /// they change it. A pick that cannot be sent as it is (a model the live
    /// list no longer reports) stays on screen and the send says why.
    fn chose(&mut self, cx: &mut Context<Self>) {
        self.touched = true;
        self.keys.reset();
        self.choice_error = None;
        self.choice_epoch += 1;
        let fields = self.with_context(cx, |ctx| self.selection.request(ctx));
        self.unsaved = !matches!(fields, Some(Ok(_)));
        let Some(Ok(fields)) = fields else {
            self.rebuild();
            cx.notify();
            return;
        };
        self.saving += 1;
        let client = self.client.clone();
        let chat = self.backend.chat();
        cx.spawn(async move |this, cx| {
            let saved = fields.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move { Command::select_harness(&chat, &fields).run(&client) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.saving -= 1;
                this.choice_epoch += 1;
                match outcome {
                    Ok(_) => {
                        this.chosen = saved.adapter.map(|adapter| ChatHarnessChoice {
                            adapter,
                            profile_id: saved.profile_id,
                            model: saved.model,
                        });
                    }
                    // Not kept: show what the control plane still holds, and why.
                    Err(message) => {
                        this.choice_error = Some(message);
                        this.sync_choice(cx);
                    }
                }
                this.rebuild();
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
        self.rebuild();
        cx.notify();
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
        self.view.pinned = autopilot_shared::investigate::fill_pinned_scopes(&self.extras.pinned, &self.view.entries);
        self.view.open_decisions = self.extras.open_decisions.clone();
        let turn = self.view.turn.as_ref();
        self.view.status = turn.filter(|turn| turn.is_active()).map(|turn| {
            match (&self.extras.status, turn.status.as_str()) {
                (Some(status), _) => status.clone(),
                // The control plane says why when it knows; otherwise every computer is at its limit.
                (None, "queued") => turn
                    .waiting
                    .clone()
                    .unwrap_or_else(|| "Waiting for a computer with room to run this…".to_owned()),
                (None, _) => self.backend.working().to_owned(),
            }
        });
        self.view.turn_status = turn.and_then(|turn| {
            autopilot_shared::chat::turn_status(
                turn,
                &self.view.entries,
                !self.view.open_decisions.is_empty(),
            )
        });
        self.view.turn_error = turn
            .and_then(|turn| turn_error(turn, &self.view.entries, self.composer.harness_picker))
            .or_else(|| self.extras.error.clone())
            .or_else(|| self.choice_error.clone());
        self.view.pending = self.pending.clone();
        self.view.held = held_line(
            &self.pending,
            self.view.running(),
            turn.map(|turn| turn.status.as_str()),
        );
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

/// The failed turn's error, with the web's hint when it names a model and
/// the composer can change it. An error the transcript already ends on is
/// not repeated; its hint still shows.
fn turn_error(
    turn: &ChatTurnState,
    entries: &[ChatEntry],
    can_change_harness: bool,
) -> Option<String> {
    let error = turn.error.as_deref()?.trim();
    if error.is_empty() || turn.is_active() {
        return None;
    }
    let error = (!transcript_shows_error(entries, error)).then_some(error);
    let hint = (can_change_harness && turn.status == "failed" && !turn.adapter.is_empty()).then(|| {
        format!(
            "Last attempt: {} / {}. Change the harness below if that is what failed, then send a follow-up.",
            turn.adapter,
            if turn.model.is_empty() {
                "default"
            } else {
                &turn.model
            }
        )
    });
    match (error, hint) {
        (Some(error), Some(hint)) => Some(format!("{error} {hint}")),
        (Some(error), None) => Some(error.to_owned()),
        (None, hint) => hint,
    }
}

impl ChatSource for ApiChatSource {
    fn view(&self) -> &ChatViewModel {
        &self.view
    }

    fn draft_key(&self) -> Option<ChatRef> {
        Some(self.chat())
    }

    fn composer(&self) -> &ComposerSpec {
        &self.composer
    }

    fn project_id(&self) -> Option<String> {
        self.backend.project_id()
    }

    fn harness(&self, cx: &App) -> Option<HarnessChoice> {
        let fixed = self.backend.fixed_harness();
        if !self.composer.harness_picker && fixed.is_none() {
            return None;
        }
        self.with_context(cx, |ctx| HarnessChoice {
            view: self.selection.view(ctx),
            fixed: fixed.map(str::to_owned),
        })
    }

    fn pick_instance(&mut self, choice: InstanceChoice, cx: &mut Context<Self>) {
        if self.backend.fixed_harness().is_some() {
            return;
        }
        let mut selection = self.selection.clone();
        if self
            .with_context(cx, |ctx| selection.choose(choice, ctx))
            .is_some()
            && selection != self.selection
        {
            self.selection = selection;
            self.chose(cx);
        }
    }

    fn selected_harness(&self, cx: &App) -> Result<RequestFields, String> {
        if !self.touched {
            return Ok(RequestFields::default());
        }
        self.with_context(cx, |ctx| self.selection.request(ctx))
            .unwrap_or_else(|| Ok(RequestFields::default()))
    }

    fn pick_model(&mut self, model: String, cx: &mut Context<Self>) {
        if self.backend.fixed_harness().is_none() && model != self.selection.model {
            self.selection.choose_model(&model);
            self.chose(cx);
        }
    }

    fn send(
        &mut self,
        text: String,
        attachments: Vec<Attachment>,
        mode: SendMode,
        cx: &mut Context<Self>,
    ) -> Task<Outcome> {
        // An explicit choice is sent as chosen or the send is refused; it is
        // never quietly left to the default routing. Before the harness list
        // is in, nothing is named and the control plane applies the choice it
        // keeps for this chat.
        let harness = match self.selected_harness(cx) {
            Ok(fields) => fields,
            Err(message) => return Task::ready(Err(message)),
        };
        let request = SendRequest {
            request_key: self.keys.for_draft(&text, &attachments, idempotency_key),
            text,
            attachments,
            mode,
            harness,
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

    fn save_config(
        &mut self,
        request_id: &str,
        value: String,
        scope: ConfigurationScope,
        cx: &mut Context<Self>,
    ) -> Task<Outcome> {
        let request_id = request_id.to_owned();
        self.write(
            cx,
            move |backend, client| backend.save_config(client, &request_id, &value, scope),
            |_| {},
        )
    }

    fn revoke_config(&mut self, request_id: &str, cx: &mut Context<Self>) -> Task<Outcome> {
        let request_id = request_id.to_owned();
        self.write(
            cx,
            move |backend, client| backend.revoke_config(client, &request_id),
            |_| {},
        )
    }

    fn decide(&mut self, target: &str, decision: &str, cx: &mut Context<Self>) -> Task<Outcome> {
        if self.backend.local(target, decision) {
            cx.emit(ChatIntent {
                target: target.to_owned(),
                decision: decision.to_owned(),
            });
            return Task::ready(Ok(None));
        }
        // A button that starts a run uses the harness the composer shows, as
        // a send does, or is refused.
        let harness = match self.selected_harness(cx) {
            Ok(fields) => fields,
            Err(message) => return Task::ready(Err(message)),
        };
        let (target, decision) = (target.to_owned(), decision.to_owned());
        self.write(
            cx,
            move |backend, client| backend.decide(client, &target, &decision, &harness),
            |_| {},
        )
    }

    fn pending(&mut self, action: PendingAction, cx: &mut Context<Self>) -> Task<Outcome> {
        let chat = self.backend.chat();
        self.write(
            cx,
            move |_, client| {
                let (kind, payload) = action.command(&chat);
                run_command(client, kind, payload, action.fallback()).map(|_| None)
            },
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
        let scope_key = self.extras.scope_key.clone();
        cx.spawn(async move |this, cx| {
            let page = cx
                .background_executor()
                .spawn(async move { client.chat_view(chat.surface, &chat.id, Some(before), PAGE) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.view.loading = false;
                if this.extras.scope_key != scope_key {
                    cx.notify();
                    return;
                }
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

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.view.loading = self.view.entries.is_empty();
        cx.notify();
        self.refresh(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A PM chat that records what it was asked to send.
    struct Pm {
        chat: ChatRef,
        sent: std::sync::Mutex<Vec<RequestFields>>,
    }

    impl ChatBackend for Pm {
        fn chat(&self) -> ChatRef {
            self.chat.clone()
        }
        fn composer(&self) -> ComposerSpec {
            ComposerSpec {
                harness_picker: true,
                ..Default::default()
            }
        }
        fn working(&self) -> &'static str {
            ""
        }
        fn extras(&self, _: &ApiClient, _: &ChatView) -> ApiResult<Extras> {
            Ok(Extras::default())
        }
        fn send(&self, _: &ApiClient, request: &SendRequest) -> Outcome {
            self.sent.lock().unwrap().push(request.harness.clone());
            Ok(None)
        }
        fn decide(&self, _: &ApiClient, _: &str, _: &str, _: &RequestFields) -> Outcome {
            Err(String::new())
        }
        fn changed(&self, _: &StreamMessage) -> bool {
            false
        }
    }

    fn pm_source(
        id: &str,
        cx: &mut gpui::TestAppContext,
    ) -> (Arc<Pm>, gpui::Entity<ApiChatSource>) {
        use gpui::AppContext;
        let backend = Arc::new(Pm {
            chat: ChatRef {
                surface: autopilot_shared::chat::ChatSurface::Planning,
                id: id.to_owned(),
            },
            sent: Default::default(),
        });
        let dyn_backend: Arc<dyn ChatBackend> = backend.clone();
        let source =
            cx.new(|cx| ApiChatSource::new(ApiClient::new("http://127.0.0.1:9"), dyn_backend, cx));
        (backend, source)
    }

    /// A refresh that brings a finished turn on `adapter` and the choice the
    /// control plane keeps.
    fn refresh_with(
        adapter: &str,
        harness: Option<ChatHarnessChoice>,
        source: &gpui::Entity<ApiChatSource>,
        cx: &mut gpui::TestAppContext,
    ) {
        let view = ChatView {
            turn: Some(ChatTurnState {
                id: "t".into(),
                status: "completed".into(),
                adapter: adapter.into(),
                ..Default::default()
            }),
            harness,
            ..Default::default()
        };
        source.update(cx, |source, cx| {
            let epoch = source.choice_epoch;
            source.apply_latest(Ok((view, Extras::default())), epoch, cx)
        });
    }

    fn claude_opus() -> ChatHarnessChoice {
        ChatHarnessChoice {
            adapter: "claude".into(),
            profile_id: None,
            model: Some("opus".into()),
        }
    }

    /// The harness list, empty: nothing is offered on this machine.
    fn empty_catalog(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            harness_picker::init(ApiClient::new("http://127.0.0.1:9"), cx);
        });
    }

    #[gpui::test]
    fn the_kept_choice_is_shown_across_turns_and_never_rerouted(cx: &mut gpui::TestAppContext) {
        empty_catalog(cx);
        let (backend, source) = pm_source("pc_kept", cx);
        // Another client chose Claude / opus; the last turn ran on codex
        // before that.
        refresh_with("codex", Some(claude_opus()), &source, cx);
        let shown = |source: &ApiChatSource| {
            (
                source.selection.choice.clone(),
                source.selection.model.clone(),
            )
        };
        let claude = (InstanceChoice::Instance("claude".into()), "opus".to_owned());
        source.read_with(cx, |source, _| {
            assert!(source.touched);
            assert_eq!(shown(source), claude);
        });
        // Finishing another turn does not replace it.
        refresh_with("codex", Some(claude_opus()), &source, cx);
        source.read_with(cx, |source, _| assert_eq!(shown(source), claude));

        // Nothing offers Claude here, so the send is refused rather than
        // routed to another harness.
        let outcome = source.update(cx, |source, cx| {
            source.send("next".into(), Vec::new(), SendMode::Queue, cx)
        });
        assert!(cx.background_executor.block_test(outcome).is_err());
        assert!(backend.sent.lock().unwrap().is_empty());
    }

    #[gpui::test]
    fn without_a_choice_the_picker_shows_the_default_not_the_last_turn(
        cx: &mut gpui::TestAppContext,
    ) {
        empty_catalog(cx);
        let (backend, source) = pm_source("pc_unchosen", cx);
        refresh_with("codex", None, &source, cx);
        source.read_with(cx, |source, _| {
            assert!(!source.touched);
            assert_eq!(source.selection, HarnessSelection::default());
        });
        // Chosen elsewhere, then returned to the default elsewhere.
        refresh_with("codex", Some(claude_opus()), &source, cx);
        refresh_with("claude", None, &source, cx);
        source.read_with(cx, |source, _| {
            assert!(!source.touched);
            assert_eq!(source.selection, HarnessSelection::default());
        });
        // The default names no harness: the control plane routes it.
        let outcome = source.update(cx, |source, cx| {
            source.send("next".into(), Vec::new(), SendMode::Queue, cx)
        });
        assert_eq!(cx.background_executor.block_test(outcome), Ok(None));
        assert_eq!(
            *backend.sent.lock().unwrap(),
            vec![RequestFields::default()]
        );
    }

    #[gpui::test]
    fn a_view_fetched_before_a_pick_does_not_revert_it(cx: &mut gpui::TestAppContext) {
        let (_, source) = pm_source("pc_racing", cx);
        let before = source.read_with(cx, |source, _| source.choice_epoch);
        source.update(cx, |source, cx| {
            source.selection.choose_model("sonnet");
            source.chose(cx);
        });
        let view = ChatView {
            harness: Some(claude_opus()),
            ..Default::default()
        };
        source.update(cx, |source, cx| {
            source.apply_latest(Ok((view, Extras::default())), before, cx)
        });
        source.read_with(cx, |source, _| {
            assert!(source.touched);
            assert_eq!(source.chosen, None, "an older fetch's choice is not taken");
            assert_eq!(source.selection.model, "sonnet");
        });
    }

    #[test]
    fn a_refresh_keeps_entries_that_slid_out_of_the_newest_page() {
        let mut pages = Pages::default();
        pages.set_latest(vec![entry("e1", Some(1)), entry("e2", Some(2))], true);
        pages.set_latest(vec![entry("e2", Some(2)), entry("e3", Some(3))], true);
        assert_eq!(keys(&pages.entries()), ["e1", "e2", "e3"]);
        pages.set_latest(vec![entry("e3", Some(3)), entry("e4", Some(4))], false);
        assert_eq!(keys(&pages.entries()), ["e1", "e2", "e3", "e4"]);
        assert!(!pages.has_older(), "nothing older is left to load");
    }

    #[test]
    fn a_loaded_older_page_goes_in_front_of_the_retained_entries() {
        let mut pages = Pages::default();
        pages.set_latest(vec![entry("e3", Some(3)), entry("e4", Some(4))], true);
        pages.set_latest(vec![entry("e4", Some(4)), entry("e5", Some(5))], true);
        pages.push_older(vec![entry("e1", Some(1)), entry("e2", Some(2))], false);
        assert_eq!(keys(&pages.entries()), ["e1", "e2", "e3", "e4", "e5"]);
        assert_eq!(pages.oldest_seq(), Some(1));
    }

    #[test]
    fn a_jump_in_the_newest_page_fills_the_hole_before_older_history() {
        let mut pages = Pages::default();
        pages.set_latest(vec![entry("e1", Some(1)), entry("e2", Some(2))], true);
        // Many new events arrived; the newest page no longer touches e1/e2.
        pages.set_latest(
            vec![entry("e100", Some(100)), entry("e101", Some(101))],
            true,
        );
        assert_eq!(keys(&pages.entries()), ["e1", "e2", "e100", "e101"]);
        assert_eq!(pages.oldest_seq(), Some(100), "read the hole before e1");
        assert!(pages.has_older());

        pages.push_older(vec![entry("e50", Some(50)), entry("e51", Some(51))], true);
        assert_eq!(
            keys(&pages.entries()),
            ["e1", "e2", "e50", "e51", "e100", "e101"]
        );
        assert_eq!(pages.oldest_seq(), Some(50));

        pages.push_older(vec![entry("e3", Some(3)), entry("e4", Some(4))], false);
        assert_eq!(
            keys(&pages.entries()),
            ["e1", "e2", "e3", "e4", "e50", "e51", "e100", "e101"]
        );
        assert!(!pages.has_older());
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
        assert_eq!(keys.for_draft("hi", &[], &mut make), "k1");
        assert_eq!(keys.for_draft("hi", &[], &mut make), "k1");
        assert_eq!(keys.for_draft("hi there", &[], &mut make), "k2");
        keys.reset();
        assert_eq!(keys.for_draft("hi there", &[], &mut make), "k3");
        let image = Attachment {
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            bytes: vec![1, 2, 3],
        };
        let with_image = keys.for_draft("hi there", std::slice::from_ref(&image), &mut make);
        assert_ne!(with_image, "k3", "a new image is a new message");
        assert_eq!(
            keys.for_draft("hi there", std::slice::from_ref(&image), &mut make),
            with_image,
            "retrying the same image reuses the key"
        );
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
            turn_error(&turn("failed", Some("No runtime.")), &[], true),
            Some("No runtime. Last attempt: codex / default. Change the harness below if that is what failed, then send a follow-up.".to_owned())
        );
        assert_eq!(
            turn_error(&turn("failed", Some("No runtime.")), &[], false),
            Some("No runtime.".to_owned()),
            "no hint where the composer has no picker to change"
        );
        assert_eq!(
            turn_error(&turn("cancelled", Some("Stopped.")), &[], true),
            Some("Stopped.".to_owned())
        );
        assert_eq!(turn_error(&turn("running", Some("x")), &[], true), None);
        assert_eq!(turn_error(&turn("failed", None), &[], true), None);
    }

    #[test]
    fn an_error_the_transcript_ends_on_is_not_repeated_under_it() {
        let turn = |adapter: &str| ChatTurnState {
            status: "failed".into(),
            adapter: adapter.into(),
            error: Some("No runtime.".into()),
            ..Default::default()
        };
        let transcript = [ChatEntry {
            widget: Some(autopilot_shared::chat::ChatWidgetData {
                kind: autopilot_shared::chat::WidgetKind::RunStatus,
                data: serde_json::json!({ "status": "failed", "error": "No runtime." }),
            }),
            ..Default::default()
        }];
        assert_eq!(turn_error(&turn("codex"), &transcript, false), None);
        assert_eq!(
            turn_error(&turn("codex"), &transcript, true),
            Some("Last attempt: codex / default. Change the harness below if that is what failed, then send a follow-up.".to_owned()),
            "the hint is not in the transcript"
        );
        assert_eq!(
            turn_error(&turn(""), &[], false),
            Some("No runtime.".to_owned()),
            "a surface whose transcript has no failed entry still shows it"
        );
    }
}
