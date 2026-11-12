//! `ChatView`: one chat on screen, composed of the timeline, the pinned
//! items, the composer and a widget registry, over any [`ChatSource`].

use crate::clock::ActivityClock;
use crate::composer::{Composer, STOP_KEY};
use crate::keymap::{Phase, Rules};
use crate::registry::{ChatActions, WidgetCx, WidgetRegistry};
use crate::source::ChatSource;
use crate::timeline;
use crate::write::{decide_key, Outcome, WriteState};
use autopilot_shared::chat::ChatEntry;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::{EmptyNote, InputEvent, TextInput};
use gpui::{
    div, prelude::*, px, App, Context, Entity, FocusHandle, Focusable, ScrollHandle, SharedString,
    Task, WeakEntity, Window,
};
use std::collections::{HashMap, HashSet};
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

pub struct ChatView<S: ChatSource> {
    source: Entity<S>,
    registry: Rc<WidgetRegistry>,
    links: LinkHandler,
    input: Entity<TextInput>,
    write: WriteState,
    expanded: HashSet<String>,
    /// The question the composer is answering, from a pinned item.
    answering: Option<String>,
    scroll: ScrollHandle,
    filtered_scroll: ScrollHandle,
    shown: usize,
    transcript: Transcript,
    /// One ticking elapsed-time row per activity entry. A tick repaints the
    /// clock entity only; the transcript is not rebuilt.
    clocks: HashMap<String, Entity<ActivityClock>>,
}

impl<S: ChatSource> ChatView<S> {
    pub fn new(
        source: Entity<S>,
        registry: Rc<WidgetRegistry>,
        links: LinkHandler,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new("", cx).multiline(COMPOSER_ROWS));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Submit { now } => this.submit(*now, cx),
        })
        .detach();
        cx.observe(&input, |this, _, cx| {
            if this.write.error().is_some() {
                this.write.clear_error();
            }
            cx.notify();
        })
        .detach();
        cx.observe(&source, |this, _, cx| this.source_changed(cx))
            .detach();
        let mut view = Self {
            source,
            registry,
            links,
            input,
            write: WriteState::default(),
            expanded: HashSet::new(),
            answering: None,
            scroll: ScrollHandle::new(),
            filtered_scroll: ScrollHandle::new(),
            shown: 0,
            transcript: Transcript::Full,
            clocks: HashMap::new(),
        };
        view.source_changed(cx);
        view
    }

    pub fn source(&self) -> &Entity<S> {
        &self.source
    }

    pub fn focus_composer(&self, window: &mut Window, cx: &App) {
        window.focus(&self.input.focus_handle(cx));
    }

    pub fn set_transcript(&mut self, transcript: Transcript, cx: &mut Context<Self>) {
        self.transcript = transcript;
        cx.notify();
    }

    /// Start the draft with `text` (a reference to a design option) and
    /// focus the composer, as the web's "Reference" does.
    pub fn set_draft(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text(text, cx));
        self.focus_composer(window, cx);
        cx.notify();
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
        self.sync_clocks(cx);
        cx.notify();
    }

    /// Keep one clock per activity entry, following its start, live state and
    /// finished text. Runs when the source changes, not once a second.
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
                        activity.live,
                        activity.duration.clone(),
                    )
                })
            })
            .filter(|(_, _, live, finished)| *live || !finished.is_empty())
            .collect();
        self.clocks
            .retain(|key, _| activities.iter().any(|(activity, ..)| activity == key));
        for (key, started_at, live, finished) in activities {
            let clock = match self.clocks.get(&key) {
                Some(clock) => clock.clone(),
                None => {
                    let clock = cx.new(|cx| ActivityClock::new(&started_at, live, &finished, cx));
                    self.clocks.insert(key.clone(), clock.clone());
                    clock
                }
            };
            clock.update(cx, |clock, cx| clock.sync(&started_at, live, &finished, cx));
        }
    }

    fn rules(&self, cx: &App) -> Rules {
        let source = self.source.read(cx);
        let view = source.view();
        Rules::new(source.composer(), Phase::of(view.running(), view.locked))
    }

    fn submit(&mut self, now: bool, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_owned();
        let rules = self.rules(cx);
        if !rules.sendable(!text.is_empty(), self.write.busy()) {
            return;
        }
        let Some(mode) = rules.submit(now) else {
            return;
        };
        let task = self
            .source
            .update(cx, |source, cx| source.send(text, mode, cx));
        self.run(mode.key().to_owned(), task, Self::sent, cx);
    }

    fn sent(&mut self, cx: &mut Context<Self>) {
        self.answering = None;
        self.input.update(cx, |input, cx| input.clear(cx));
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.write.busy() {
            return;
        }
        if let Some(task) = self.source.update(cx, |source, cx| source.stop(cx)) {
            self.run(STOP_KEY.to_owned(), task, |_, _| {}, cx);
        }
    }

    fn decide(&mut self, target: &str, decision: &str, cx: &mut Context<Self>) {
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
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn actions(&self, cx: &mut Context<Self>) -> ChatActions {
        let entity = cx.entity().downgrade();
        let (decide, toggle, answer) = (entity.clone(), entity.clone(), entity);
        ChatActions {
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
        }
    }

    fn placeholder(&self, cx: &App) -> String {
        if let Some(question) = &self.answering {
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
        let has_text = !self.input.read(cx).text().trim().is_empty();
        let weak = cx.entity().downgrade();
        let (submit_to, stop_to, older_to) = (weak.clone(), weak.clone(), weak);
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

        let harness = self
            .source
            .read(cx)
            .harness()
            .filter(|_| self.source.read(cx).composer().harness_picker);
        let picker = self.source.clone();
        let composer = Composer::new(
            self.input.clone(),
            rules,
            &self.write,
            has_text,
            on_submit,
            on_stop,
        )
        .locked_text(placeholder)
        .harness(harness, move |adapter, _, cx| {
            picker.update(cx, |source, cx| source.pick_harness(adapter, cx));
        });
        let (keep, empty) = match &self.transcript {
            Transcript::Hidden => return div().flex_none().flex().flex_col().child(composer),
            Transcript::Full => (None, SharedString::default()),
            Transcript::Only { keep, empty } => (Some(keep.clone()), empty.clone()),
        };

        let mut model = self.source.read(cx).view().clone();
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
        };
        let timeline = if keep.is_some() && model.entries.is_empty() && !model.loading {
            div()
                .flex_1()
                .min_h_0()
                .child(EmptyNote::new(empty))
                .into_any_element()
        } else {
            timeline::render(&model, &ctx, scroll, load_older, window, cx)
        };
        let pinned_ctx = ctx.pinned();
        let pinned: Vec<_> = model
            .pinned
            .iter()
            .map(|entry| pinned_ctx.render(entry, window, cx))
            .collect();

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(timeline)
            .when(!pinned.is_empty(), |el| {
                el.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .px(px(20.))
                        .pb(px(8.))
                        .children(pinned),
                )
            })
            .child(composer)
    }
}

impl<S: ChatSource> Focusable for ChatView<S> {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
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
