//! `ChatView`: one chat on screen, composed of the timeline, the pinned
//! items, the composer and a widget registry, over any [`ChatSource`].

use crate::clock::{ActivityClock, Clock, ElapsedDisplay};
use crate::composer::{Composer, ComposerFocus, ComposerImages, PolicyControl, STOP_KEY};
use crate::drafts;
use crate::keymap::{has_content, Phase, Rules};
use crate::pending::{Editing, PendingTray};
use crate::registry::{ChatActions, WidgetCx, WidgetRegistry};
use crate::source::{ChatSource, ChatViewModel};
use crate::timeline::{self, StatusClock, StatusFace};
use crate::write::{decide_key, Outcome, WriteState};
use autopilot_shared::attachments::Attachment;
use autopilot_shared::chat::a2ui;
use autopilot_shared::chat::{
    activity_ticking, running_calls, ChatEntry, ChatRef, ChatRole, ConfigurationRequestView, ConfigurationScope, PendingAction,
    PendingMessage, RoleLabels, StatusFacts,
};
use autopilot_shared::harness::RequestFields;
use autopilot_shared::images::AttachmentRef;
use autopilot_ui::attachments::{clipboard_images, picker_options, read_files, DraftImages};
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::prelude::*;
use autopilot_ui::selection::TranscriptSelection;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, EmptyNote, ImageViewer, InputEvent, Segmented, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    KeyDownEvent, ScrollHandle, SharedString, Task, WeakEntity, Window,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

/// The composer grows to this many rows before it scrolls.
const COMPOSER_ROWS: usize = 8;

/// What a chat shows above its composer. A surface tab that is not the
/// conversation (Decisions, History, a board…) keeps the same chat, so the
/// draft and the write in flight stay put while the tab changes.
#[derive(Clone, Default)]
pub enum Transcript {
    /// The whole transcript and the pinned items.
    #[default]
    Full,
    /// Only the entries `keep` accepts, with `empty` when none do.
    Only {
        keep: Rc<dyn Fn(&ChatEntry) -> bool>,
        empty: SharedString,
    },
    /// Just the composer; the surface renders the tab above it.
    Hidden,
}

/// A message on its way: what the transcript shows for it at once, and
/// what a failed send puts back.
struct Outgoing {
    entry: ChatEntry,
    text: String,
    images: DraftImages,
    /// User entries and pending messages the chat held when it was sent;
    /// more than that means the server's copy has arrived.
    users: usize,
    pending: usize,
    /// The server accepted it; the entry goes once its own copy shows.
    acked: bool,
}

impl Outgoing {
    fn arrived(&self, model: &ChatViewModel) -> bool {
        let users = model
            .entries
            .iter()
            .filter(|entry| entry.role == ChatRole::User)
            .count();
        users > self.users || model.pending.len() > self.pending
    }
}

pub struct ChatView<S: ChatSource> {
    source: Entity<S>,
    registry: Rc<WidgetRegistry>,
    links: LinkHandler,
    /// The selectable text in the transcript, and the focus that receives ⌘C.
    selection: TranscriptSelection,
    transcript_focus: FocusHandle,
    input: Entity<TextInput>,
    /// The conversation whose unsent text the composer keeps in
    /// [`crate::drafts`], so it survives a screen switch.
    draft_key: Option<ChatRef>,
    write: WriteState,
    /// The message the user just sent, shown in the transcript until the
    /// server's own entry replaces it, or taken back if the send fails.
    outgoing: Option<Outgoing>,
    /// The text a failed send put back in the composer; typing over it
    /// is what dismisses the error.
    restored: Option<String>,
    expanded: HashSet<String>,
    /// The question the composer is answering, from a pinned item.
    answering: Option<String>,
    scroll: ScrollHandle,
    filtered_scroll: ScrollHandle,
    shown: usize,
    /// The rows that arrived while this conversation was open: they fade in.
    arrivals: crate::arrivals::Arrivals,
    transcript: Transcript,
    /// One ticking elapsed time per activity entry and running tool call. A
    /// tick repaints the clock entity only; the transcript is not rebuilt.
    clocks: HashMap<String, Entity<ActivityClock>>,
    /// The line under the transcript, ticking the same way while a turn runs.
    status: Option<Entity<StatusClock>>,
    /// The draft's images, where the composer spec takes them.
    images: DraftImages,
    /// The gallery open in the image viewer, and the image shown.
    viewer: Option<(Vec<AttachmentRef>, usize)>,
    viewer_focus: FocusHandle,
    focus_viewer: bool,
    return_focus: Option<FocusHandle>,
    /// The composer's controls share these stable focus handles so Tab keeps
    /// working across renders.
    composer_focus: ComposerFocus,
    /// The configuration request whose protected reply is open. Entry only
    /// starts from an explicit click, never from a new incoming request.
    config: Option<ConfigurationRequestView>,
    config_secret: Entity<TextInput>,
    config_plain: Entity<TextInput>,
    /// The A2UI widget views in the transcript.
    a2ui: crate::widgets::A2uiStore,
    config_scope: ConfigurationScope,
    /// The pending message being edited in place, and its field.
    pending_edit: Option<String>,
    pending_input: Entity<TextInput>,
    /// A policy switch the host owns, shown in the composer.
    policy: Option<PolicyControl>,
    /// Context the host shows beside the composer; the next message sent from
    /// the composer carries it ahead of the user's text.
    context: Option<String>,
}

/// What a chat tells its host.
pub enum ChatEvent {
    /// The composer's message was delivered; its context was consumed.
    Sent,
}

impl<S: ChatSource> EventEmitter<ChatEvent> for ChatView<S> {}

/// The write key for storing a value; one protected reply at a time.
fn save_config_key(request_id: &str) -> String {
    format!("config-save:{request_id}")
}

fn revoke_config_key(request_id: &str) -> String {
    format!("config-revoke:{request_id}")
}

impl<S: ChatSource> ChatView<S> {
    pub fn new(
        source: Entity<S>,
        registry: Rc<WidgetRegistry>,
        links: LinkHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft_key = source.read(cx).draft_key();
        let draft = draft_key.as_ref().and_then(|key| drafts::get(key, cx));
        let input = cx.new(|cx| {
            let mut input = TextInput::new("", cx)
                .multiline(COMPOSER_ROWS)
                .bare()
                .tab_index(0);
            if let Some(draft) = draft {
                input.set_text(draft, cx);
            }
            input
        });
        let composer_focus = ComposerFocus::new(cx);
        let transcript_focus = cx.focus_handle();
        let selection = TranscriptSelection::new(transcript_focus.clone());
        let config_secret = cx.new(|cx| TextInput::new("Value", cx).secret().tab_index(0));
        let config_plain = cx.new(|cx| TextInput::new("Value", cx).tab_index(0));
        let pending_input =
            cx.new(|cx| TextInput::new("Pending message", cx).multiline(COMPOSER_ROWS));
        cx.subscribe(
            &pending_input,
            |this, _, event: &InputEvent, cx| match event {
                InputEvent::Submit { .. } => {
                    if let Some(id) = this.pending_edit.clone() {
                        this.save_pending(&id, cx);
                    }
                }
            },
        )
        .detach();
        for field in [&config_secret, &config_plain] {
            cx.subscribe(field, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Submit { .. } => this.config_submit(cx),
            })
            .detach();
            cx.observe(field, |this, _, cx| {
                if this.config.is_some() && this.write.error().is_some() {
                    this.write.clear_error();
                }
                cx.notify();
            })
            .detach();
        }
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Submit { now } => this.submit(*now, cx),
        })
        .detach();
        cx.observe(&input, |this, input, cx| {
            if let Some(key) = &this.draft_key {
                let text = input.read(cx).text().to_owned();
                drafts::set(key, &text, cx);
            }
            let text = input.read(cx).text();
            if this.restored.as_deref() != Some(text) {
                this.restored = None;
                if this.write.error().is_some() {
                    this.write.clear_error();
                }
            }
            cx.notify();
        })
        .detach();
        cx.observe(&source, |this, _, cx| this.source_changed(cx))
            .detach();
        if let Some(store) = autopilot_ui::images::store(cx) {
            cx.observe(&store, |_, _, cx| cx.notify()).detach();
        }
        let mut view = Self {
            source,
            registry,
            links,
            selection,
            transcript_focus,
            input,
            draft_key,
            write: WriteState::default(),
            outgoing: None,
            restored: None,
            expanded: HashSet::new(),
            answering: None,
            scroll: ScrollHandle::new(),
            filtered_scroll: ScrollHandle::new(),
            shown: 0,
            arrivals: Default::default(),
            transcript: Transcript::Full,
            clocks: HashMap::new(),
            status: None,
            images: DraftImages::default(),
            viewer: None,
            viewer_focus: cx.focus_handle(),
            focus_viewer: false,
            return_focus: None,
            composer_focus,
            config: None,
            config_secret,
            config_plain,
            a2ui: Default::default(),
            config_scope: ConfigurationScope::Project,
            pending_edit: None,
            pending_input,
            policy: None,
            context: None,
        };
        let weak = cx.entity().downgrade();
        view.a2ui.on_owed(move |cx| {
            let _ = weak.update(cx, |this, cx| this.flush_a2ui(cx));
        });
        view.source_changed(cx);
        view
    }

    pub fn source(&self) -> &Entity<S> {
        &self.source
    }

    /// The writes this chat has in flight, so a surface beside it can show a
    /// decision pending.
    pub fn write(&self) -> &WriteState {
        &self.write
    }

    /// What the composer has selected to run on, for work started from
    /// beside the chat.
    pub fn selected_harness(&self, cx: &App) -> Result<RequestFields, String> {
        self.source.read(cx).selected_harness(cx)
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &App) {
        window.focus(&self.input.focus_handle(cx));
    }

    /// Context sent with the next composer message (`None` to drop it).
    pub fn set_context(&mut self, context: Option<String>) {
        self.context = context;
    }

    pub fn set_policy(&mut self, policy: Option<PolicyControl>, cx: &mut Context<Self>) {
        self.policy = policy;
        cx.notify();
    }

    pub fn set_transcript(&mut self, transcript: Transcript, cx: &mut Context<Self>) {
        self.transcript = transcript;
        cx.notify();
    }

    /// Scroll the transcript to its first row, for a fixture that captures the
    /// historical part of a long conversation.
    pub fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        self.scroll.scroll_to_top_of_item(0);
        cx.notify();
    }

    /// Select a range of a message by its key, as a fixture or keyboard command
    /// would. The surface's pointer selection uses the same range.
    pub fn select(
        &mut self,
        message_id: &str,
        message: String,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        self.selection.select(
            message_id,
            std::rc::Rc::new(std::cell::RefCell::new(message)),
            range.start,
            range.end,
        );
        cx.notify();
    }

    /// Open the rows with these keys: activity groups, tool calls and the
    /// rows inside them.
    pub fn expand(&mut self, keys: impl IntoIterator<Item = String>, cx: &mut Context<Self>) {
        self.expanded.extend(keys);
        cx.notify();
    }

    /// Start the draft with `text` (a reference to a design option) and
    /// focus the composer, as the web's "Reference" does.
    pub fn set_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        // Kept at once, not when the edit is observed, so a host that swaps
        // this chat out in the same update still finds the draft.
        if let Some(key) = &self.draft_key {
            drafts::set(key, &text, cx);
        }
        self.input.update(cx, |input, cx| input.set_text(text, cx));
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Add a source reference while retaining the user's unfinished message.
    pub fn append_context(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let draft = autopilot_shared::chat::append_draft_context(self.input.read(cx).text(), text);
        self.set_draft(draft, window, cx);
    }

    /// Point the composer at `question` and focus it.
    pub fn answer(&mut self, question: String, window: &mut Window, cx: &mut Context<Self>) {
        self.answering = Some(question);
        self.focus_composer(window, cx);
        cx.notify();
    }

    fn source_changed(&mut self, cx: &mut Context<Self>) {
        let count = self.source.read(cx).view().entries.len();
        let first_page = self.shown == 0 && count > 0;
        if first_page || timeline::at_bottom(self.scroll.offset(), self.scroll.max_offset()) {
            self.scroll.scroll_to_bottom();
        }
        self.shown = count;
        let model = self.source.read(cx).view();
        self.arrivals
            .update(model.entries.iter().map(|entry| entry.key.as_str()));
        if self.outgoing.as_ref().is_some_and(|o| o.acked && o.arrived(model)) {
            self.outgoing = None;
        }
        self.sync_clocks(cx);
        self.sync_a2ui(cx);
        cx.notify();
    }

    /// Apply the A2UI messages in the agent's answers, then send what the
    /// renderer owes the agent for them.
    fn sync_a2ui(&mut self, cx: &mut Context<Self>) {
        let answers: Vec<(String, String)> = self
            .source
            .read(cx)
            .view()
            .entries
            .iter()
            .filter(|entry| entry.role == ChatRole::Agent && entry.text().contains("```a2ui"))
            .map(|entry| (entry.key.clone(), entry.text().to_owned()))
            .collect();
        let entries = answers.iter().map(|(key, text)| a2ui::Entry { key, text });
        self.a2ui.sync(entries, cx);
        let replies: Vec<String> = self
            .source
            .read(cx)
            .view()
            .entries
            .iter()
            .filter(|entry| entry.role == ChatRole::User && entry.text().contains("```a2ui"))
            .map(|entry| entry.text().to_owned())
            .collect();
        self.a2ui.sync_answers(replies.iter().map(String::as_str), cx);
        self.flush_a2ui(cx);
    }

    /// Send the errors and function responses a2ui owes the agent, once the
    /// turn that produced them is over and only if nothing has been said
    /// since (a report that was already sent, or is stale, is dropped).
    fn flush_a2ui(&mut self, cx: &mut Context<Self>) {
        let source = self.source.read(cx);
        let view = source.view();
        if view.running() || self.write.busy() {
            return;
        }
        let last_user = view.entries.iter().rposition(|entry| entry.role == ChatRole::User);
        let fresh: HashSet<String> = view
            .entries
            .iter()
            .enumerate()
            .filter(|(ix, _)| last_user.is_none_or(|user| *ix > user))
            .map(|(_, entry)| entry.key.clone())
            .collect();
        if let Some(text) = self.a2ui.owed(|entry| fresh.contains(entry)) {
            self.send_text(text, cx);
        }
    }

    /// Keep one clock per activity entry and per running tool call, following
    /// its start, live state and finished text, and one for the status line.
    /// Runs when the source changes, not once a second.
    fn sync_clocks(&mut self, cx: &mut Context<Self>) {
        let activities: Vec<(String, String, bool, String)> = self
            .source
            .read(cx)
            .view()
            .entries
            .iter()
            .filter_map(|entry| {
                entry.activity.as_ref().map(|activity| {
                    (
                        entry.key.clone(),
                        entry.created_at.clone(),
                        activity_ticking(activity),
                        activity.duration.clone(),
                    )
                })
            })
            .filter(|(_, _, live, finished)| *live || !finished.is_empty())
            .collect();
        let view = self.source.read(cx).view();
        let mut activities = activities;
        activities.extend(
            running_calls(&view.entries)
                .into_iter()
                .map(|(key, started)| (key.to_owned(), started.to_owned(), true, String::new())),
        );
        let status = view.turn_status.as_ref().map(|status| {
            StatusFace(StatusFacts::of(
                status,
                view.refreshing,
                view.error.is_some(),
                view.turn.as_ref().and_then(|turn| turn.waiting.as_deref()),
            ))
        });
        self.clocks
            .retain(|key, _| activities.iter().any(|(activity, ..)| activity == key));
        for (key, started_at, live, finished) in activities {
            let face = ElapsedDisplay::new(&started_at, live, &finished);
            match self.clocks.get(&key) {
                Some(clock) => clock.update(cx, |clock, cx| clock.sync(face, cx)),
                None => {
                    self.clocks.insert(key, cx.new(|cx| Clock::new(face, cx)));
                }
            }
        }
        self.status = match (status, self.status.take()) {
            (Some(face), Some(clock)) => {
                clock.update(cx, |clock, cx| clock.sync(face, cx));
                Some(clock)
            }
            (Some(face), None) => Some(cx.new(|cx| Clock::new(face, cx))),
            (None, _) => None,
        };
    }

    fn rules(&self, cx: &App) -> Rules {
        let source = self.source.read(cx);
        let view = source.view();
        Rules::new(source.composer(), Phase::of(view.running(), view.locked))
    }

    fn takes_images(&self, cx: &App) -> bool {
        self.source.read(cx).composer().attachments
    }

    fn has_content(&self, cx: &App) -> bool {
        let spec = self.source.read(cx).composer();
        has_content(self.input.read(cx).text(), spec, self.images.items().len())
    }

    /// Open the protected reply for `request`, starting at the scope the
    /// agent asked for. Only an explicit click reaches this.
    fn begin_config(
        &mut self,
        request: ConfigurationRequestView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let secret = request.secret;
        self.config_scope = request.default_scope();
        self.config = Some(request);
        for field in [&self.config_secret, &self.config_plain] {
            field.update(cx, |field, cx| field.clear(cx));
        }
        self.write.clear_error();
        let handle = if secret {
            self.config_secret.read(cx).focus_handle(cx)
        } else {
            self.config_plain.read(cx).focus_handle(cx)
        };
        window.focus(&handle);
        cx.notify();
    }

    fn config_field(&self) -> &Entity<TextInput> {
        if self.config.as_ref().is_some_and(|request| !request.secret) {
            &self.config_plain
        } else {
            &self.config_secret
        }
    }

    fn close_config(&mut self, cx: &mut Context<Self>) {
        self.config = None;
        for field in [&self.config_secret, &self.config_plain] {
            field.update(cx, |field, cx| field.clear(cx));
        }
        self.write.clear_error();
        cx.notify();
    }

    fn cancel_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_config(cx);
        self.focus_composer(window, cx);
    }

    /// Submit the masked field. The value exists only in this local string and
    /// the request body; it is never put on the transcript.
    fn config_submit(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.config.clone() else {
            return;
        };
        if self.write.busy() {
            return;
        }
        let value = self.config_field().read(cx).text().to_owned();
        if let Some(error) = request.validate(&value) {
            self.write.refuse(error);
            cx.notify();
            return;
        }
        let scope = self.config_scope;
        let task = self.source.update(cx, |source, cx| {
            source.save_config(&request.id, value, scope, cx)
        });
        self.run(
            save_config_key(&request.id),
            task,
            |this, cx| this.close_config(cx),
            cx,
        );
    }

    fn config_revoke(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.config.clone() else {
            return;
        };
        if self.write.busy() {
            return;
        }
        let task = self
            .source
            .update(cx, |source, cx| source.revoke_config(&request.id, cx));
        self.run(
            revoke_config_key(&request.id),
            task,
            |this, cx| this.close_config(cx),
            cx,
        );
    }

    /// The protected reply, in the conversation input area: destination and
    /// scope first, a masked field, then Save / Replace / Revoke / Cancel.
    fn render_config(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(request) = self.config.clone() else {
            return div().into_any_element();
        };
        let base = theme().base;
        let field = self.config_field().clone();
        let focused = field.read(cx).focus_handle(cx).is_focused(window);
        let value = field.read(cx).text().to_owned();
        let saving = self.write.is_pending(&save_config_key(&request.id));
        let revoking = self.write.is_pending(&revoke_config_key(&request.id));
        let busy = self.write.busy();
        let error = self.write.error().map(str::to_owned);
        let can_save = !value.trim().is_empty() && !busy;
        let scope = self.config_scope;

        let entity = cx.entity().downgrade();
        let (save_to, cancel_to, revoke_to, scope_to) =
            (entity.clone(), entity.clone(), entity.clone(), entity);
        let on_save = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = save_to.update(cx, |this, cx| this.config_submit(cx));
        };
        let on_cancel = move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            let _ = cancel_to.update(cx, |this, cx| this.cancel_config(window, cx));
        };
        let on_revoke = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = revoke_to.update(cx, |this, cx| this.config_revoke(cx));
        };
        let on_scope = move |ix: &usize, _: &mut Window, cx: &mut App| {
            let picked = if *ix == 1 {
                ConfigurationScope::Account
            } else {
                ConfigurationScope::Project
            };
            let _ = scope_to.update(cx, |this, cx| {
                this.config_scope = picked;
                cx.notify();
            });
        };

        let scope_control = Segmented::new("config-scope")
            .items(
                ConfigurationScope::ALL
                    .iter()
                    .map(|scope| scope.label().to_owned()),
            )
            .selected(match scope {
                ConfigurationScope::Project => 0,
                ConfigurationScope::Account => 1,
            })
            .on_select(on_scope);

        let title = if request.is_set() {
            format!("Replace {}", request.name)
        } else {
            format!("Set {}", request.name)
        };
        let save_label = if request.is_set() {
            "Replace"
        } else {
            "Save value"
        };

        div()
            .id("chat-config")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(16.))
            .py(px(10.))
            .border_t_1()
            .border_color(color(base.line))
            .bg(color(base.panel))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(text::body())
                            .text_color(color(base.text))
                            .child(title),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child("Protected reply"),
                    ),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.dim))
                    .child(format!(
                    "Destination: {} — the value is not added to the chat, model context or logs.",
                    request.destination_line()
                )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child("Scope"),
                    )
                    .child(scope_control)
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(base.faint))
                            .child(request.submit_line(scope)),
                    ),
            )
            .child(
                div()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color(if focused { base.accent } else { base.line }))
                    .bg(color(base.panel_2))
                    .px(px(8.))
                    .py(px(6.))
                    .child(field),
            )
            .when_some(error, |el, error| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.red))
                        .child(error),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(request.is_set(), |el| {
                        el.child(
                            Button::new("config-revoke", "Revoke")
                                .danger()
                                .pending(revoking)
                                .pending_label("Revoking…")
                                .disabled(busy && !revoking)
                                .on_click(on_revoke),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("config-cancel", "Cancel")
                            .disabled(busy)
                            .on_click(on_cancel),
                    )
                    .child(
                        Button::new("config-save", save_label)
                            .primary()
                            .pending(saving)
                            .pending_label("Saving…")
                            .disabled(!can_save && !saving)
                            .on_click(on_save),
                    ),
            )
            .into_any_element()
    }

    fn submit(&mut self, now: bool, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        // "No, tell the agent what to do instead": the composer's text is the
        // instructions the declined approval carries to the agent.
        if let Some(approval) = self.answering.as_deref().and_then(autopilot_shared::investigate::declined_approval).map(str::to_owned) {
            if text.is_empty() {
                return;
            }
            let decision = autopilot_shared::investigate::InvestigationDecision {
                approved: false,
                remember: false,
                reach: Default::default(),
                note: Some(text),
            };
            self.decide(&approval, &decision.encode(), cx);
            self.sent(cx);
            return;
        }
        // An approval that asks the user something: the composer's text is the
        // answer the agent reads.
        if let Some(approval) = self.answering.as_deref().and_then(autopilot_shared::chat::answered_approval).map(str::to_owned) {
            if text.is_empty() {
                return;
            }
            self.decide(&approval, &autopilot_shared::chat::approval_answer_decision(&text), cx);
            self.sent(cx);
            return;
        }
        let has_content = self.has_content(cx);
        let images = if self.takes_images(cx) {
            self.images.items().to_vec()
        } else {
            Vec::new()
        };
        self.send_with(text, images, has_content, now, true, cx);
    }

    /// Send `text` as the user's message from a widget (an answer form),
    /// through the same rules and write state as the composer. The draft
    /// stays as it is.
    pub fn send_text(&mut self, text: String, cx: &mut Context<Self>) {
        let has_content = !text.trim().is_empty();
        self.send_with(text, Vec::new(), has_content, false, false, cx);
    }

    fn send_with(
        &mut self,
        text: String,
        images: Vec<Attachment>,
        has_content: bool,
        now: bool,
        // The composer's own text: sending it clears the draft.
        draft: bool,
        cx: &mut Context<Self>,
    ) {
        let rules = self.rules(cx);
        if !rules.sendable(has_content, self.write.busy()) {
            return;
        }
        if let Some(error) = self
            .source
            .read(cx)
            .harness(cx)
            .and_then(|choice| choice.blocking_error())
        {
            self.write.refuse(error);
            cx.notify();
            return;
        }
        let Some(mode) = rules.submit(now) else {
            return;
        };
        let typed = text.clone();
        // Forget the kept draft once it is delivered, even when this view is
        // gone by then (the user switched screens while it was sending).
        let kept = self
            .draft_key
            .clone()
            .filter(|_| draft)
            .map(|key| (key, text.clone()));
        let text = match self.context.as_deref().filter(|_| draft) {
            Some(context) => format!("{context}\n\n{text}"),
            None => text,
        };
        // A surface that asked for its data model gets it with what the user
        // types, as the protocol's transport metadata.
        let wire = match self.a2ui.data_model_metadata() {
            Some(metadata) if draft => a2ui::transport::outbound(&text, &[], Some(&metadata)),
            _ => text,
        };
        let task = self
            .source
            .update(cx, |source, cx| source.send(wire, images, mode, cx));
        let task = match kept {
            Some((key, text)) => cx.spawn(async move |_, cx| {
                let outcome = task.await;
                let _ = cx.update(|cx| match &outcome {
                    Ok(_) => drafts::sent(&key, &text, cx),
                    // Not delivered: the text comes back even when this view
                    // is gone, unless something newer was typed meanwhile.
                    Err(_) if drafts::get(&key, cx).is_none_or(|d| d.trim().is_empty()) => {
                        drafts::set(&key, &text, cx)
                    }
                    Err(_) => {}
                });
                outcome
            }),
            None => task,
        };
        if !draft {
            self.run(mode.key().to_owned(), task, |_, _| {}, cx);
            return;
        }
        // Forward at once: the composer empties and the message shows now.
        // A refusal puts both back (`roll_back`).
        let running = self.source.read(cx).view().running();
        let model = self.source.read(cx).view();
        let users = model
            .entries
            .iter()
            .filter(|entry| entry.role == ChatRole::User)
            .count();
        let pending = model.pending.len();
        let shown = ChatEntry {
            key: format!("sending-{}", self.shown),
            role: ChatRole::User,
            text: Some(typed.clone()),
            ..Default::default()
        };
        self.outgoing = Some(Outgoing {
            entry: shown,
            text: typed,
            images: std::mem::take(&mut self.images),
            users,
            pending,
            acked: false,
        });
        // A message sent behind a running turn lands in the pending tray.
        if running {
            self.outgoing.as_mut().map(|o| o.users = usize::MAX);
        }
        self.input.update(cx, |input, cx| input.clear(cx));
        self.scroll.scroll_to_bottom();
        self.run_then(mode.key().to_owned(), task, Self::delivered, Self::roll_back, cx);
    }

    /// The server took the message: only what the send itself held goes.
    fn delivered(&mut self, cx: &mut Context<Self>) {
        self.answering = None;
        if self.context.take().is_some() {
            cx.emit(ChatEvent::Sent);
        }
        let model = self.source.read(cx).view();
        match self.outgoing.as_mut() {
            Some(outgoing) if outgoing.arrived(model) => self.outgoing = None,
            Some(outgoing) => outgoing.acked = true,
            None => {}
        }
    }

    /// The send failed: the message leaves the transcript and returns to the
    /// composer, ahead of anything typed since, and the error stays shown.
    fn roll_back(&mut self, cx: &mut Context<Self>) {
        let Some(outgoing) = self.outgoing.take() else {
            return;
        };
        let current = self.input.read(cx).text().to_owned();
        let text = if current.trim().is_empty() {
            outgoing.text
        } else {
            format!("{}\n\n{current}", outgoing.text)
        };
        if self.images.is_empty() {
            self.images = outgoing.images;
        }
        self.restored = Some(text.clone());
        self.input.update(cx, |input, cx| input.set_text(text, cx));
    }

    fn sent(&mut self, cx: &mut Context<Self>) {
        self.answering = None;
        self.images.clear();
        self.input.update(cx, |input, cx| input.clear(cx));
        if self.context.take().is_some() {
            cx.emit(ChatEvent::Sent);
        }
    }

    fn pick_images(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(picker_options());
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| this.read_images(paths, cx));
            }
        })
        .detach();
    }

    /// Picked or dropped files, read off the UI thread.
    pub fn read_images(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.takes_images(cx) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { read_files(paths) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.images.add_read(read);
                cx.notify();
            });
        })
        .detach();
    }

    /// A paste with images on the clipboard attaches them instead of text.
    fn paste_images(&mut self, cx: &mut Context<Self>) -> bool {
        let pasted = clipboard_images(cx);
        if pasted.is_empty() || !self.takes_images(cx) {
            return false;
        }
        self.images.add(pasted);
        cx.notify();
        true
    }

    fn remove_image(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.images.remove(ix);
        cx.notify();
    }

    /// Open the image viewer on `images` at `index`.
    pub fn open_images(
        &mut self,
        images: Vec<AttachmentRef>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if index < images.len() {
            self.viewer = Some((images, index));
            self.focus_viewer = true;
            cx.notify();
        }
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.viewer = None;
        match self.return_focus.take() {
            Some(previous) => window.focus(&previous),
            None => self.focus_composer(window, cx),
        }
        cx.notify();
    }

    /// The viewer, last in the chat; focus moves into it on open and back
    /// where it was on close.
    fn render_viewer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ImageViewer> {
        let (images, index) = self.viewer.clone()?;
        if std::mem::take(&mut self.focus_viewer) && !self.viewer_focus.is_focused(window) {
            self.return_focus = window.focused(cx);
            window.focus(&self.viewer_focus);
        }
        let weak = cx.entity().downgrade();
        let (close, show) = (weak.clone(), weak);
        Some(ImageViewer::new(
            images,
            index,
            self.viewer_focus.clone(),
            move |window, cx| {
                let _ = close.update(cx, |this, cx| this.close_viewer(window, cx));
            },
            move |index, _, cx| {
                let _ = show.update(cx, |this, cx| {
                    if let Some((_, shown)) = this.viewer.as_mut() {
                        *shown = index;
                        cx.notify();
                    }
                });
            },
        ))
    }

    fn composer_images(&self, cx: &mut Context<Self>) -> Option<ComposerImages> {
        if !self.takes_images(cx) {
            return None;
        }
        let weak = cx.entity().downgrade();
        let (remove, pick, drop, paste) = (weak.clone(), weak.clone(), weak.clone(), weak);
        Some(ComposerImages {
            strip: self
                .images
                .strip("chat-attachment-remove", move |ix, _, cx| {
                    let _ = remove.update(cx, |this, cx| this.remove_image(ix, cx));
                })
                .map(IntoElement::into_any_element),
            error: self.images.error_line().map(IntoElement::into_any_element),
            on_pick: Rc::new(move |_, cx| {
                let _ = pick.update(cx, |this, cx| this.pick_images(cx));
            }),
            on_drop: Rc::new(move |paths, _, cx| {
                let _ = drop.update(cx, |this, cx| this.read_images(paths, cx));
            }),
            on_paste: Rc::new(move |_, cx| {
                paste
                    .update(cx, |this, cx| this.paste_images(cx))
                    .unwrap_or(false)
            }),
        })
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.write.busy() {
            return;
        }
        if let Some(task) = self.source.update(cx, |source, cx| source.stop(cx)) {
            self.run(STOP_KEY.to_owned(), task, |_, _| {}, cx);
        }
    }

    /// Edit, switch, remove or deliver a pending message.
    fn act_pending(&mut self, action: PendingAction, cx: &mut Context<Self>) {
        if self.write.busy() {
            return;
        }
        let key = action.key();
        let task = self
            .source
            .update(cx, |source, cx| source.pending(action, cx));
        self.run(key, task, |_, _| {}, cx);
    }

    /// Start editing `message` in place, or stop editing with `None`.
    fn edit_pending(
        &mut self,
        message: Option<&PendingMessage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.write.clear_error();
        match message {
            Some(message) => {
                self.pending_edit = Some(message.id.clone());
                let text = message.text.clone();
                self.pending_input
                    .update(cx, |input, cx| input.set_text(text, cx));
                window.focus(&self.pending_input.focus_handle(cx));
            }
            None => {
                self.pending_edit = None;
                self.focus_composer(window, cx);
            }
        }
        cx.notify();
    }

    fn save_pending(&mut self, id: &str, cx: &mut Context<Self>) {
        let text = self.pending_input.read(cx).text().trim().to_owned();
        if text.is_empty() || self.write.busy() {
            return;
        }
        let action = PendingAction::Edit {
            id: id.to_owned(),
            text,
        };
        let key = action.key();
        let task = self
            .source
            .update(cx, |source, cx| source.pending(action, cx));
        self.run(key, task, |this, _| this.pending_edit = None, cx);
    }

    /// Decide `target` as the widget buttons do, for a surface that renders
    /// the decision itself (the refinement session's draft sidebar).
    pub fn decide(&mut self, target: &str, decision: &str, cx: &mut Context<Self>) {
        if self.write.busy() {
            return;
        }
        let task = self
            .source
            .update(cx, |source, cx| source.decide(target, decision, cx));
        self.run(decide_key(target, decision), task, |_, _| {}, cx);
    }

    /// Track one write: pending while it runs, its outcome inline after.
    /// `on_ok` runs only once the server accepted it.
    fn run(
        &mut self,
        key: String,
        task: Task<Outcome>,
        on_ok: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        self.run_then(key, task, on_ok, |_, _| {}, cx);
    }

    /// [`Self::run`], also telling the caller when the server refused.
    fn run_then(
        &mut self,
        key: String,
        task: Task<Outcome>,
        on_ok: fn(&mut Self, &mut Context<Self>),
        on_err: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        if !self.write.begin(key) {
            return;
        }
        cx.notify();
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                this.write.finish(&outcome);
                if outcome.is_ok() {
                    on_ok(this, cx);
                } else {
                    on_err(this, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn actions(&self, cx: &mut Context<Self>) -> ChatActions {
        let entity = cx.entity().downgrade();
        let (decide, toggle, answer, open, config, reply) = (
            entity.clone(),
            entity.clone(),
            entity.clone(),
            entity.clone(),
            entity.clone(),
            entity,
        );
        ChatActions {
            open_images: Rc::new(move |images, index, _, cx| {
                let _ = open.update(cx, |this, cx| this.open_images(images, index, cx));
            }),
            decide: Rc::new(move |target, decision, _, cx| {
                let _ = decide.update(cx, |this, cx| this.decide(target, decision, cx));
            }),
            toggle: Rc::new(move |key, _, cx| {
                let _ = toggle.update(cx, |this, cx| {
                    if !this.expanded.remove(key) {
                        this.expanded.insert(key.to_owned());
                    }
                    cx.notify();
                });
            }),
            answer: Rc::new(move |question, window, cx| {
                let _ = answer.update(cx, |this, cx| this.answer(question.to_owned(), window, cx));
            }),
            begin_config: Rc::new(move |request, window, cx| {
                let _ = config.update(cx, |this, cx| this.begin_config(request, window, cx));
            }),
            reply: Rc::new(move |text, _, cx| {
                let _ = reply.update(cx, |this, cx| this.send_text(text, cx));
            }),
            a2ui: self.a2ui.clone(),
            chat: self.source.read(cx).draft_key(),
        }
    }

    fn placeholder(&self, cx: &App) -> String {
        if let Some(question) = &self.answering {
            if autopilot_shared::investigate::declined_approval(question).is_some() {
                return autopilot_shared::investigate::DECLINE_PLACEHOLDER.to_owned();
            }
            if autopilot_shared::chat::answered_approval(question).is_some() {
                return autopilot_shared::chat::APPROVAL_ANSWER_PLACEHOLDER.to_owned();
            }
            return format!("Answer: {question}");
        }
        let source = self.source.read(cx);
        let placeholder = &source.composer().placeholder;
        match Phase::of(source.view().running(), source.view().locked) {
            Phase::Idle => placeholder.idle.clone(),
            Phase::Running => placeholder.running.clone(),
            Phase::Locked => placeholder.locked.clone(),
        }
    }
}

impl<S: ChatSource> Render for ChatView<S> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let placeholder = self.placeholder(cx);
        self.input.update(cx, |input, cx| {
            if input.placeholder() != placeholder {
                input.set_placeholder(placeholder.clone());
                cx.notify();
            }
        });
        let actions = self.actions(cx);
        let rules = self.rules(cx);
        let has_content = self.has_content(cx);
        let weak = cx.entity().downgrade();
        let (submit_to, stop_to, older_to, reload_to) =
            (weak.clone(), weak.clone(), weak.clone(), weak);
        let on_submit = Rc::new(move |now: bool, _: &mut Window, cx: &mut App| {
            let _ = submit_to.update(cx, |this, cx| this.submit(now, cx));
        });
        let on_stop = Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = stop_to.update(cx, |this, cx| this.stop(cx));
        });
        let source = self.source.clone();
        let load_older = Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = older_to.update(cx, |_, cx| source.update(cx, |s, cx| s.load_older(cx)));
        });
        let source = self.source.clone();
        let reload = Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = reload_to.update(cx, |_, cx| source.update(cx, |s, cx| s.reload(cx)));
        });

        let harness = self.source.read(cx).harness(cx);
        let blocked = harness.as_ref().and_then(|choice| choice.blocking_error());
        let advisory = harness.as_ref().and_then(|choice| choice.advisory());
        let picker = self.source.clone();
        let mut composer = Composer::new(
            self.input.clone(),
            rules,
            &self.write,
            has_content,
            self.composer_focus.clone(),
            on_submit,
            on_stop,
        )
        .images(self.composer_images(cx))
        .locked_text(placeholder)
        .blocked(blocked)
        .advisory(advisory)
        .policy(self.policy.clone());
        let approve_state = self.source.read(cx).auto_approve(cx);
        let approve_source = self.source.clone();
        composer = composer.auto_approve(approve_state, move |on, _, cx| {
            approve_source.update(cx, |source, cx| source.set_auto_approve(on, cx))
        });
        let model_picker = picker.clone();
        composer = composer.harness(
            harness,
            move |choice, _, cx| picker.update(cx, |source, cx| source.pick_instance(choice, cx)),
            move |model, _, cx| model_picker.update(cx, |source, cx| source.pick_model(model, cx)),
        );
        let viewer = self.render_viewer(window, cx);
        let config_open = self.config.is_some();
        let (keep, empty) = match &self.transcript {
            Transcript::Hidden => {
                let bottom = if config_open {
                    self.render_config(window, cx)
                } else {
                    composer.into_any_element()
                };
                return div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(bottom)
                    .children(viewer);
            }
            Transcript::Full => (None, SharedString::default()),
            Transcript::Only { keep, empty } => (Some(keep.clone()), empty.clone()),
        };

        let mut model = self.source.read(cx).view().clone();
        if let Some(outgoing) = self.outgoing.as_ref().filter(|o| !o.arrived(&model)) {
            model.entries.push(outgoing.entry.clone());
        }
        let scroll = match &keep {
            Some(keep) => {
                model.entries.retain(|entry| keep(entry));
                model.pinned.clear();
                model.status = None;
                model.turn_error = None;
                &self.filtered_scroll
            }
            None => &self.scroll,
        };
        let labels = RoleLabels::of(&model.entries);
        let selection = self.selection.clone();
        let ctx = WidgetCx {
            registry: &self.registry,
            links: &self.links,
            write: &self.write,
            open_decisions: &model.open_decisions,
            expanded: &self.expanded,
            actions: &actions,
            nested: false,
            pinned: false,
            clocks: &self.clocks,
            labels: &labels,
            selection: Some(&selection),
        };
        let timeline = if keep.is_some() && model.entries.is_empty() && !model.loading {
            div()
                .flex_1()
                .min_h_0()
                .child(EmptyNote::new(empty))
                .into_any_element()
        } else {
            timeline::render(
                &model,
                &ctx,
                scroll,
                self.status.as_ref(),
                &self.arrivals,
                timeline::Reads {
                    older: load_older,
                    newest: reload,
                },
                window,
                cx,
            )
        };
        // A message being edited that was delivered (or removed) meanwhile
        // leaves edit mode; the server would refuse the save anyway.
        if self
            .pending_edit
            .as_ref()
            .is_some_and(|id| !model.pending.iter().any(|m| &m.id == id && m.editable()))
        {
            self.pending_edit = None;
        }
        let tray = (keep.is_none() && !model.pending.is_empty()).then(|| {
            let (act, edit, save) = (
                cx.entity().downgrade(),
                cx.entity().downgrade(),
                cx.entity().downgrade(),
            );
            PendingTray::new(
                model.pending.clone(),
                model.held.clone(),
                &self.write,
                self.pending_edit.clone().map(|id| Editing {
                    id,
                    input: self.pending_input.clone(),
                }),
                Rc::new(move |action, _, cx| {
                    let _ = act.update(cx, |this, cx| this.act_pending(action, cx));
                }),
                Rc::new(move |message, window, cx| {
                    let _ = edit.update(cx, |this, cx| this.edit_pending(message, window, cx));
                }),
                Rc::new(move |id, _, cx| {
                    let _ = save.update(cx, |this, cx| this.save_pending(id, cx));
                }),
            )
        });
        let pinned_ctx = ctx.pinned();
        let pinned: Vec<_> = model
            .pinned
            .iter()
            .map(|entry| pinned_ctx.render(entry, window, cx))
            .collect();
        let bottom = if config_open {
            self.render_config(window, cx)
        } else {
            composer.into_any_element()
        };

        let behind = keep.is_none()
            && !model.entries.is_empty()
            && !timeline::at_bottom(self.scroll.offset(), self.scroll.max_offset());
        let jump = behind.then(|| {
            let this = cx.entity().downgrade();
            div().flex_none().flex().justify_center().py(px(8.)).child(
                Button::new("jump-to-latest", "Latest activity ↓")
                    .accent()
                    .on_click(move |_: &gpui::ClickEvent, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.scroll.scroll_to_bottom();
                            cx.notify();
                        });
                    }),
            )
        });
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .track_focus(&self.transcript_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if !this.transcript_focus.is_focused(window) {
                    return;
                }
                if event.keystroke.key == "c"
                    && (event.keystroke.modifiers.platform || event.keystroke.modifiers.control)
                {
                    if let Some(text) = this.selection.text() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape" {
                    this.selection.clear();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(timeline)
            .children(jump)
            .when(!pinned.is_empty(), |el| el.child(pinned_stack(pinned)))
            .children(tray)
            .child(bottom)
            .children(viewer)
    }
}

impl<S: ChatSource> Focusable for ChatView<S> {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

/// The share of the chat's height the pinned items take before they scroll,
/// so the composer and the transcript above stay on screen however many
/// decisions wait.
const PINNED_MAX_SHARE: f32 = 0.6;
/// The pinned stack's element id, and its selector in tests.
const PINNED_STACK: &str = "chat-pinned";

/// The items pinned above the composer, one under the other. Each takes
/// the height of its content: a card fills the width of its row (`flex_1`),
/// never a share of the stack's height, so a one-line card beside a tall
/// approval leaves the approval's decisions on screen (issue #619). When
/// they need more room than [`PINNED_MAX_SHARE`] of the chat, they scroll.
fn pinned_stack(pinned: Vec<AnyElement>) -> impl IntoElement {
    div()
        .id(PINNED_STACK)
        .debug_selector(|| PINNED_STACK.to_owned())
        .flex_none()
        .max_h(gpui::relative(PINNED_MAX_SHARE))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(20.))
        .pb(px(8.))
        .children(
            pinned
                .into_iter()
                .map(|item| div().flex_none().w_full().flex().child(item)),
        )
}

/// Builds the chat of a feature in one call.
pub fn chat_view<S: ChatSource>(
    source: Entity<S>,
    registry: Rc<WidgetRegistry>,
    links: LinkHandler,
    cx: &mut App,
) -> Entity<ChatView<S>> {
    cx.new(|cx| ChatView::new(source, registry, links, cx))
}

#[cfg(test)]
mod draft_tests {
    use super::*;
    use crate::keymap::SendMode;
    use crate::source::ChatViewModel;
    use crate::widgets;
    use autopilot_shared::chat::{workstream_composer, ChatRole, ChatSurface, ComposerSpec};
    use gpui::TestAppContext;

    struct Conversation {
        key: ChatRef,
        view: ChatViewModel,
        composer: ComposerSpec,
        refuse: Option<String>,
    }

    impl ChatSource for Conversation {
        fn view(&self) -> &ChatViewModel {
            &self.view
        }
        fn composer(&self) -> &ComposerSpec {
            &self.composer
        }
        fn draft_key(&self) -> Option<ChatRef> {
            Some(self.key.clone())
        }
        fn send(
            &mut self,
            _: String,
            _: Vec<Attachment>,
            _: SendMode,
            _: &mut Context<Self>,
        ) -> Task<Outcome> {
            Task::ready(self.refuse.clone().map_or(Ok(None), Err))
        }
        fn decide(&mut self, _: &str, _: &str, _: &mut Context<Self>) -> Task<Outcome> {
            Task::ready(Ok(None))
        }
        fn load_older(&mut self, _: &mut Context<Self>) {}
    }

    /// A chat as a host builds one when it shows `id`'s conversation.
    fn open(id: &str, cx: &mut TestAppContext) -> Entity<ChatView<Conversation>> {
        cx.update(|cx| {
            let source = cx.new(|_| Conversation {
                key: ChatRef {
                    surface: ChatSurface::Workstream,
                    id: id.to_owned(),
                },
                view: ChatViewModel::default(),
                composer: workstream_composer(),
                refuse: None,
            });
            chat_view(
                source,
                Rc::new(widgets::builtins()),
                LinkHandler::new(|_, _| {}),
                cx,
            )
        })
    }

    fn text(chat: &Entity<ChatView<Conversation>>, cx: &mut TestAppContext) -> String {
        cx.read(|cx| chat.read(cx).input.read(cx).text().to_owned())
    }

    fn type_text(chat: &Entity<ChatView<Conversation>>, text: &str, cx: &mut TestAppContext) {
        let input = cx.read(|cx| chat.read(cx).input.clone());
        cx.update(|cx| input.update(cx, |input, cx| input.set_text(text.to_owned(), cx)));
        cx.run_until_parked();
    }

    #[gpui::test]
    fn unsent_text_returns_with_its_conversation(cx: &mut TestAppContext) {
        let first = open("ws_1", cx);
        type_text(&first, "half a thought", cx);
        drop(first);
        cx.run_until_parked();

        let other = open("ws_2", cx);
        assert_eq!(text(&other, cx), "", "another conversation starts empty");
        let again = open("ws_1", cx);
        assert_eq!(text(&again, cx), "half a thought");
    }

    /// A Reference puts text in the composer and the host may swap the chat
    /// out in the same update, before any observer runs.
    #[gpui::test]
    fn a_draft_set_by_the_host_is_kept_within_the_same_update(cx: &mut TestAppContext) {
        let chat = open("ws_1", cx);
        let window = cx.add_empty_window();
        window.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                chat.set_draft("Option B, please".to_owned(), window, cx)
            });
            drop(chat);
        });
        assert_eq!(text(&open("ws_1", window), window), "Option B, please");
    }

    #[gpui::test]
    fn a_sent_message_is_not_kept_as_a_draft(cx: &mut TestAppContext) {
        let chat = open("ws_1", cx);
        type_text(&chat, "ship it", cx);
        cx.update(|cx| chat.update(cx, |chat, cx| chat.submit(false, cx)));
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), "");
        assert_eq!(text(&open("ws_1", cx), cx), "");
    }

    #[gpui::test]
    fn a_send_that_lands_after_the_screen_changed_clears_the_draft(cx: &mut TestAppContext) {
        let chat = open("ws_1", cx);
        type_text(&chat, "ship it", cx);
        cx.update(|cx| chat.update(cx, |chat, cx| chat.submit(false, cx)));
        drop(chat);
        cx.run_until_parked();
        assert_eq!(text(&open("ws_1", cx), cx), "");
    }

    fn outgoing_text(chat: &Entity<ChatView<Conversation>>, cx: &mut TestAppContext) -> Option<String> {
        cx.read(|cx| chat.read(cx).outgoing.as_ref().map(|o| o.text.clone()))
    }

    #[gpui::test]
    fn a_refused_message_returns_to_the_composer_with_the_error(cx: &mut TestAppContext) {
        let chat = open("ws_1", cx);
        let source = cx.read(|cx| chat.read(cx).source.clone());
        cx.update(|cx| source.update(cx, |s, _| s.refuse = Some("Server said no".into())));
        type_text(&chat, "ship it", cx);
        cx.update(|cx| chat.update(cx, |chat, cx| chat.submit(false, cx)));
        cx.run_until_parked();
        assert_eq!(text(&chat, cx), "ship it", "the draft is restored");
        assert_eq!(outgoing_text(&chat, cx), None, "no ghost message stays");
        let error = cx.read(|cx| chat.read(cx).write.error().map(str::to_owned));
        assert_eq!(error.as_deref(), Some("Server said no"));
    }

    #[gpui::test]
    fn a_sent_message_shows_at_once_until_the_servers_copy_arrives(cx: &mut TestAppContext) {
        let chat = open("ws_1", cx);
        type_text(&chat, "ship it", cx);
        cx.update(|cx| chat.update(cx, |chat, cx| chat.submit(false, cx)));
        // Before the write settles the composer is already empty.
        assert_eq!(text(&chat, cx), "");
        assert_eq!(outgoing_text(&chat, cx).as_deref(), Some("ship it"));
        cx.run_until_parked();
        let source = cx.read(|cx| chat.read(cx).source.clone());
        cx.update(|cx| {
            source.update(cx, |source, cx| {
                source.view.entries.push(ChatEntry {
                    key: "u1".into(),
                    role: ChatRole::User,
                    text: Some("ship it".into()),
                    ..Default::default()
                });
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert_eq!(outgoing_text(&chat, cx), None, "the real entry replaced it");
    }

    /// A host that sizes the chat from its content, as a `flex_1` column
    /// in a row does while it measures (the Activity tab beside the run
    /// inspector, Planning's main column).
    struct SizedByContent(Entity<ChatView<Conversation>>);

    impl Render for SizedByContent {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().child(
                div()
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.0.clone()),
            )
        }
    }

    /// Issue #548: a host that measured the transcript's entries laid each
    /// row out at the height of its text wrapped at that measuring width,
    /// so the newest message ended in a screen-tall blank and the history
    /// above it looked gone. The entries are laid out only at the size the
    /// transcript gets, never measured for its host: one line that cannot
    /// wrap does not make the chat any wider.
    #[gpui::test]
    fn the_transcript_is_not_measured_for_its_host(cx: &mut TestAppContext) {
        let chat = open("ws_1", cx);
        let source = cx.read(|cx| chat.read(cx).source.clone());
        cx.update(|cx| {
            source.update(cx, |source, cx| {
                source.view.entries = vec![ChatEntry {
                    key: "a1".into(),
                    seq: Some(1),
                    created_at: "2026-11-23T12:40:00.000Z".into(),
                    role: ChatRole::Agent,
                    text: Some(format!("`{}`", "x".repeat(4000))),
                    ..Default::default()
                }];
                cx.notify();
            })
        });
        let (_, window) = cx.add_window_view(|_, _| SizedByContent(chat.clone()));
        window.run_until_parked();
        let width = window.read(|cx| chat.read(cx).scroll.bounds().size.width);
        assert!(
            width < px(2000.),
            "the transcript took the width of its longest line: {width:?}"
        );
    }

    fn approval(id: &str, data: serde_json::Value) -> ChatEntry {
        ChatEntry {
            key: id.into(),
            role: ChatRole::System,
            kind: autopilot_shared::chat::ChatEntryKind::Widget,
            widget: Some(autopilot_shared::chat::ChatWidgetData {
                kind: autopilot_shared::chat::WidgetKind::Approval,
                data,
            }),
            ..Default::default()
        }
    }

    /// A window the size of a laptop screen, holding the chat.
    struct Screen(Entity<ChatView<Conversation>>);

    impl Render for Screen {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().flex().flex_col().child(self.0.clone())
        }
    }

    /// Issue #619: an investigation approval pinned beside a one-line card
    /// got the same height as it, so its decisions were cut off below the
    /// card and could not be pressed. Every pinned card is as tall as its
    /// content.
    #[gpui::test]
    fn a_pinned_card_keeps_its_decisions_beside_a_shorter_one(cx: &mut TestAppContext) {
        let chat = open("ws_1", cx);
        let source = cx.read(|cx| chat.read(cx).source.clone());
        cx.update(|cx| {
            source.update(cx, |source, cx| {
                source.view.pinned = vec![
                    approval(
                        "apv_read",
                        serde_json::json!({
                            "approvalId": "apv_read",
                            "action": "investigate_command",
                            "title": "Approve a read",
                            "scope": {
                                "target": "Autopilot Bash activity timers", "computer": "Mac Studio", "project": "Autopilot",
                                "mode": "ask", "modeLabel": "Ask mode",
                                "command": "http://localhost:3001/api/projects",
                                "parts": [{ "text": "http://localhost:3001/api/projects", "decision": "ask", "reason": "Not covered by a rule", "rule": null }],
                                "prefix": null, "prefixLabel": null,
                                "reaches": ["computer", "project"], "reach": "computer",
                                "approveLabel": "Yes", "declineLabel": "No, tell the agent what to do instead", "alwaysAsk": true
                            }
                        }),
                    ),
                    approval(
                        "apv_short",
                        serde_json::json!({ "approvalId": "apv_short", "title": "Discovery blocked · Missing access" }),
                    ),
                ];
                source.view.open_decisions = ["apv_read".to_owned(), "apv_short".to_owned()].into_iter().collect();
                cx.notify();
            })
        });
        let (_, window) = cx.add_window_view(|_, _| Screen(chat.clone()));
        window.simulate_resize(gpui::size(px(1728.), px(1084.)));
        window.run_until_parked();
        let card = window
            .debug_bounds(widgets::INVESTIGATION_CARD)
            .expect("the investigation card is drawn");
        let actions = window
            .debug_bounds(widgets::INVESTIGATION_ACTIONS)
            .expect("its decisions are laid out");
        assert!(
            actions.bottom() <= card.bottom(),
            "the decisions end at {:?}, below the card's edge at {:?}",
            actions.bottom(),
            card.bottom()
        );
    }

    /// However many decisions wait, the pinned stack scrolls inside its
    /// share of the chat, and the composer below it stays on screen.
    #[gpui::test]
    fn many_pinned_cards_scroll_instead_of_pushing_the_composer_away(cx: &mut TestAppContext) {
        let chat = open("ws_1", cx);
        let source = cx.read(|cx| chat.read(cx).source.clone());
        let ids: Vec<String> = (0..30).map(|i| format!("apv_{i}")).collect();
        cx.update(|cx| {
            source.update(cx, |source, cx| {
                source.view.pinned = ids
                    .iter()
                    .map(|id| approval(id, serde_json::json!({ "approvalId": id, "title": format!("Approve {id}") })))
                    .collect();
                source.view.open_decisions = ids.iter().cloned().collect();
                cx.notify();
            })
        });
        let (_, window) = cx.add_window_view(|_, _| Screen(chat.clone()));
        window.simulate_resize(gpui::size(px(1000.), px(800.)));
        window.run_until_parked();
        let stack = window
            .debug_bounds(PINNED_STACK)
            .expect("the pinned stack is drawn");
        assert!(
            stack.size.height <= px(800. * PINNED_MAX_SHARE),
            "the pinned stack took {:?} of an 800px window",
            stack.size.height
        );
    }
}
