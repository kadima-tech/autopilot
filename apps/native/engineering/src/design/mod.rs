//! The Design screen: design tickets grouped as the web's design studio
//! groups them, and the selected review as the shared chat over
//! `/api/chat/design/:id`. Replies are `design.message.send`; the review's
//! next step (start discovery, approve the brief or the spec) is pinned
//! above the composer. The canvas (rendered previews, picking a design)
//! stays in the web.

mod widgets;

use crate::screen::{self, header, list_column, list_note, ScreenEvent};
use crate::shell::sidebar::{Row, RowGroup};
use autopilot_chat::{
    chat_view, ApiChatSource, ChatBackend, ChatIntent, ChatView, Extras, Outcome, SendRequest,
    WidgetRegistry,
};
use autopilot_shared::api::{ApiClient, ApiResult};
use autopilot_shared::chat::{ChatRef, ChatSurface, ChatView as ChatPage, ComposerSpec};
use autopilot_shared::design::{
    design_composer, design_groups, design_tasks, message_payload, next_step, row_meta, row_tone,
    stage_label, step_command, DesignGroup, ProjectTask, OPEN_IN_WEB,
};
use autopilot_shared::present::Tone;
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::{DotTone, EmptyNote, Pill, Tag};
use gpui::{div, prelude::*, AnyElement, Context, Entity, EventEmitter, Subscription, Window};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

pub struct DesignBackend {
    review_id: String,
}

fn command(client: &ApiClient, kind: &str, payload: serde_json::Value) -> Outcome {
    match client.command(kind, payload) {
        Ok(response) if response.ok => Ok(None),
        Ok(response) => Err(response
            .error
            .unwrap_or_else(|| "The design could not be updated.".to_owned())),
        Err(error) => Err(error.message()),
    }
}

impl ChatBackend for DesignBackend {
    fn chat(&self) -> ChatRef {
        ChatRef {
            surface: ChatSurface::Design,
            id: self.review_id.clone(),
        }
    }

    fn composer(&self) -> ComposerSpec {
        design_composer()
    }

    fn working(&self) -> &'static str {
        "Working on the next output…"
    }

    fn extras(&self, client: &ApiClient, _: &ChatPage) -> ApiResult<Extras> {
        let review = client.design_review(&self.review_id)?;
        let step = next_step(&review);
        let status = review.active().map(|job| {
            let stage = stage_label(&job.stage);
            let doing = if job.status == "queued" {
                "Waiting for a design runtime…"
            } else if job.progress.trim().is_empty() {
                "Working on the next output…"
            } else {
                job.progress.trim()
            };
            format!("Design agent · {stage} · {doing}")
        });
        Ok(Extras {
            locked: review.handed_off(),
            open_decisions: step.iter().map(|step| step.target.clone()).collect(),
            pinned: step.iter().map(|step| step.entry()).collect(),
            status,
            error: review.last_error.clone().filter(|e| !e.trim().is_empty()),
        })
    }

    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome {
        command(
            client,
            "design.message.send",
            message_payload(&self.review_id, &request.text, request.harness.as_deref()),
        )
    }

    fn decide(&self, client: &ApiClient, target: &str, _: &str) -> Outcome {
        let review = client
            .design_review(&self.review_id)
            .map_err(|error| error.message())?;
        let (kind, payload) = step_command(&review, target)
            .ok_or_else(|| "This step is no longer available.".to_owned())?;
        command(client, kind, payload)
    }

    fn changed(&self, message: &StreamMessage) -> bool {
        match message {
            StreamMessage::Chat { surface, id } => surface == "design" && *id == self.review_id,
            StreamMessage::Design => true,
            _ => false,
        }
    }

    fn local(&self, _: &str, decision: &str) -> bool {
        decision == OPEN_IN_WEB
    }
}

type Chat = Entity<ChatView<ApiChatSource>>;

pub struct DesignScreen {
    client: ApiClient,
    links: LinkHandler,
    registry: Rc<WidgetRegistry>,
    hosted: bool,
    tasks: Vec<ProjectTask>,
    loaded: bool,
    loading: bool,
    stale: bool,
    error: Option<String>,
    project: Option<String>,
    selected: Option<String>,
    chat: Option<(String, Chat)>,
    groups: BTreeMap<&'static str, bool>,
    _intents: Option<Subscription>,
}

impl EventEmitter<ScreenEvent> for DesignScreen {}

impl DesignScreen {
    pub fn new(
        client: ApiClient,
        links: LinkHandler,
        hosted: bool,
        selected: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut screen = Self {
            client,
            links,
            registry: widgets::registry(),
            hosted,
            tasks: Vec::new(),
            loaded: false,
            loading: false,
            stale: false,
            error: None,
            project: None,
            selected,
            chat: None,
            groups: BTreeMap::new(),
            _intents: None,
        };
        screen.load(cx);
        screen
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn set_project(&mut self, project: Option<String>, cx: &mut Context<Self>) {
        if project != self.project {
            self.project = project;
            self.sync_selection(cx);
            cx.notify();
        }
    }

    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        if let Some((_, chat)) = &self.chat {
            let source = chat.read(cx).source().clone();
            source.update(cx, |source, cx| source.on_stream(message, cx));
        }
        let board =
            matches!(message, StreamMessage::Other(kind) if kind == "board" || kind == "projects");
        if matches!(message, StreamMessage::Design) || board {
            self.load(cx);
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.stale = true;
            return;
        }
        self.loading = true;
        screen::fetch(
            &self.client,
            cx,
            |client| client.project_tasks(),
            |this, result, cx| {
                this.loading = false;
                match result {
                    Ok(tasks) => {
                        this.tasks = tasks;
                        this.loaded = true;
                        this.error = None;
                        this.sync_selection(cx);
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                if std::mem::take(&mut this.stale) {
                    this.load(cx);
                }
            },
        );
    }

    fn visible(&self) -> Vec<&ProjectTask> {
        design_tasks(&self.tasks, self.project.as_deref(), "")
    }

    /// Keep the selection on a visible ticket (the first, as the web does)
    /// and the chat on its review.
    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        if !self.loaded {
            return;
        }
        let visible = self.visible();
        let selected = self
            .selected
            .clone()
            .filter(|id| visible.iter().any(|task| task.id == *id))
            .or_else(|| visible.first().map(|task| task.id.clone()));
        let review = selected.as_ref().and_then(|id| {
            visible
                .iter()
                .find(|task| task.id == *id)
                .and_then(|task| task.design.as_ref())
                .map(|design| design.review_id.clone())
        });
        let changed = selected != self.selected;
        self.selected = selected;
        match review {
            Some(review) if self.chat.as_ref().map(|(id, _)| id) != Some(&review) => {
                self.open_review(review, cx)
            }
            Some(_) => {}
            None => {
                self.chat = None;
                self._intents = None;
            }
        }
        if changed {
            cx.emit(ScreenEvent::Changed);
        }
    }

    fn open_review(&mut self, review_id: String, cx: &mut Context<Self>) {
        let backend = Arc::new(DesignBackend {
            review_id: review_id.clone(),
        });
        let client = self.client.clone();
        let source = cx.new(|cx| ApiChatSource::new(client, backend, cx));
        self._intents = Some(cx.subscribe(&source, |_, _, intent: &ChatIntent, cx| {
            if intent.decision == OPEN_IN_WEB {
                cx.emit(ScreenEvent::OpenInWeb);
            }
        }));
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        self.chat = Some((review_id, chat));
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.sync_selection(cx);
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    fn render_list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let visible = self.visible();
        let groups = design_groups(&visible);
        let mut out = vec![list_note(match (&self.error, self.loaded) {
            (Some(error), _) => format!("Could not load designs: {error}"),
            (None, false) => "Loading designs…".to_owned(),
            (None, true) if visible.is_empty() => "No designs in this view yet.".to_owned(),
            (None, true) => "Design tickets".to_owned(),
        })];
        for (ix, (group, tasks)) in groups.into_iter().enumerate() {
            let ids: Vec<String> = tasks.iter().map(|task| task.id.clone()).collect();
            let rows: Vec<Row> = tasks
                .iter()
                .map(|task| Row {
                    title: task.design_title().to_owned().into(),
                    sub: row_meta(task).into(),
                    dot: Some(match row_tone(task) {
                        Tone::Amber => DotTone::Warning,
                        Tone::Green => DotTone::Live,
                        Tone::Accent => DotTone::Accent,
                        Tone::Faint => DotTone::Idle,
                        _ => DotTone::Accent,
                    }),
                })
                .collect();
            let selected = self
                .selected
                .as_ref()
                .and_then(|id| ids.iter().position(|row| row == id));
            let key = group.key();
            let open = self
                .groups
                .get(key)
                .copied()
                .unwrap_or(group.open_by_default());
            let (toggle, pick) = (cx.entity().downgrade(), cx.entity().downgrade());
            out.push(
                RowGroup {
                    key: key.into(),
                    label: group.label().into(),
                    rows: Rc::new(rows),
                    open,
                    first: ix == 0,
                    attention: group == DesignGroup::NeedsYou,
                    selected,
                    empty: "".into(),
                }
                .render(
                    move |open, _, cx| {
                        let _ = toggle.update(cx, |this, cx| {
                            this.groups.insert(key, open);
                            cx.notify();
                        });
                    },
                    move |row, _, cx| {
                        if let Some(id) = ids.get(row).cloned() {
                            let _ = pick.update(cx, |this, cx| this.select(id, cx));
                        }
                    },
                ),
            );
        }
        out
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let task = self
            .selected
            .as_ref()
            .and_then(|id| self.tasks.iter().find(|task| task.id == *id));
        let Some(task) = task else {
            return EmptyNote::new(if self.loaded {
                "Give the idea room to take shape. Create a design in the web workbench."
            } else {
                "Loading designs…"
            })
            .into_any_element();
        };
        let (status, label) = match task
            .design
            .as_ref()
            .and_then(|d| d.awaiting_gate.as_deref())
        {
            Some("g2") => ("needs_action", "Pick a design".to_owned()),
            Some(_) => ("needs_action", "Needs your feedback".to_owned()),
            None if task.design.as_ref().is_some_and(|d| d.status == "blocked") => {
                ("failed", "Blocked".to_owned())
            }
            None => (task.status.as_str(), task.status.replace('_', " ")),
        };
        let sub = div()
            .child(Pill::new(status.to_owned(), label))
            .when_some(task.design.as_ref(), |el, design| {
                el.child(Tag::new(stage_label(&design.stage)))
            })
            .when_some(task.design_for_task_title.clone(), |el, title| {
                el.child(format!("For “{title}”"))
            });
        let body = match &self.chat {
            Some((_, chat)) => chat.clone().into_any_element(),
            None => EmptyNote::new(
                "No design review is attached yet. Start the design in the web workbench.",
            )
            .into_any_element(),
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(header(
                task.design_title().to_owned(),
                sub,
                vec![screen::open_in_web(self.hosted, cx)],
                None,
            ))
            .child(body)
            .into_any_element()
    }
}

impl Render for DesignScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .child(list_column(self.render_list(cx)))
            .child(self.render_detail(cx))
    }
}
