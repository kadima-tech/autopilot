mod canvas;
mod new_design;
mod plugin;
mod preview;
mod questions;
mod session;
mod widgets;

pub use plugin::DesignPlugin;

use autopilot_kit::screen::{self, list_column, list_note, ScreenEvent};
use autopilot_kit::sidebar::{tools, Row, RowGroup};
use autopilot_chat::{
    chat_view, ApiChatSource, ChatBackend, ChatIntent, ChatView, Extras, Outcome, SendRequest,
    Transcript, WidgetRegistry,
};
use autopilot_shared::api::Project;
use autopilot_shared::api::{run_command, ApiClient, ApiResult};
use autopilot_shared::harness::RequestFields;
use autopilot_chat::widgets::approval_command;
use autopilot_shared::chat::{approval_ids, open_approvals, ChatRef, ChatSurface, ChatView as ChatPage, ComposerSpec};
use autopilot_shared::design::questions::answer_entry;
use autopilot_shared::design::{
    design_composer, design_groups, design_tasks, empty_note, message_payload, next_step,
    pick_command, with_selected_harness, row_meta, row_tone, stage_label, step_command, DesignGroup, DesignOption,
    DesignReview, DesignTab, ProjectTask, OPEN_OPTIONS,
};
use autopilot_shared::present::palette::{NEW_DESIGN, SEARCH_PLACEHOLDER};
use autopilot_shared::projects::new_design::{EMPTY_ACTION, EMPTY_BODY, EMPTY_TITLE};
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, EmptyNote, Pill, Tabs, Tag};
use autopilot_ui::{Button, SearchField, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, Subscription,
    Window,
};
use autopilot_ui::layer::{self, FocusBelow};
use new_design::{NewDesignDialog, NewDesignEvent, NEW_DESIGN_DIALOG};
use questions::{QuestionForm, SendAnswers, Slot};
use session::NextRequestDialog;
use std::collections::{BTreeMap, HashMap, HashSet};
use autopilot_kit::OtherTabs;
use autopilot_plugin::ChatSlot;
use autopilot_shared::layout::WorkspaceConfig;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub struct DesignBackend {
    review_id: String,
    latest: Mutex<Option<DesignReview>>,
    approvals: Mutex<HashSet<String>>,
}

impl DesignBackend {
    fn latest(&self) -> Option<DesignReview> {
        self.latest.lock().ok().and_then(|review| review.clone())
    }
}

fn command(client: &ApiClient, kind: &str, payload: serde_json::Value) -> Outcome {
    run_command(client, kind, payload, "The design could not be updated.").map(|_| None)
}

impl ChatBackend for DesignBackend {
    fn chat(&self) -> ChatRef {
        ChatRef {
            surface: ChatSurface::Design,
            id: self.review_id.clone(),
        }
    }

    fn project_id(&self) -> Option<String> {
        self.latest().map(|review| review.project_id).filter(|id| !id.is_empty())
    }

    fn composer(&self) -> ComposerSpec {
        design_composer()
    }

    fn working(&self) -> &'static str {
        "Working on the next output…"
    }

    fn extras(&self, client: &ApiClient, page: &ChatPage) -> ApiResult<Extras> {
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
        let questions = review.open_questions().map(|job| answer_entry(&job.id));
        let approvals = open_approvals(&page.entries, page.turn.as_ref());
        let approval_ids = approval_ids(&approvals);
        let extras = Extras {
            scope_key: None,
            locked: review.handed_off(),
            open_decisions: step.iter().map(|step| step.target.clone()).chain(approval_ids.iter().cloned()).collect(),
            pinned: approvals
                .into_iter()
                .chain(questions)
                .chain(step.iter().map(|step| step.entry()))
                .collect(),
            status,
            error: review.last_error.clone().filter(|e| !e.trim().is_empty()),
        };
        if let Ok(mut latest) = self.latest.lock() {
            *latest = Some(review);
        }
        if let Ok(mut open) = self.approvals.lock() {
            *open = approval_ids;
        }
        Ok(extras)
    }

    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome {
        let mut payload = message_payload(&self.review_id, &request.text, &request.harness);
        payload["attachments"] = autopilot_shared::attachments::payload(&request.attachments);
        command(client, "design.message.send", payload)
    }

    fn decide(
        &self,
        client: &ApiClient,
        target: &str,
        decision: &str,
        harness: &RequestFields,
    ) -> Outcome {
        let approval = self.approvals.lock().is_ok_and(|open| open.contains(target));
        if let Some(command) = approval.then(|| approval_command(target, decision)).flatten() {
            return command.run(client).map(|_| None);
        }
        let review = client
            .design_review(&self.review_id)
            .map_err(|error| error.message())?;
        let (kind, payload) = step_command(&review, target, harness)
            .ok_or_else(|| "This step is no longer available.".to_owned())?;
        command(client, kind, payload)
    }

    fn changed(&self, message: &StreamMessage) -> bool {
        match message {
            StreamMessage::Chat { surface, id, .. } => surface == "design" && *id == self.review_id,
            StreamMessage::Design => true,
            _ => false,
        }
    }

    fn local(&self, _: &str, decision: &str) -> bool {
        decision == OPEN_OPTIONS
    }
}

type Chat = Entity<ChatView<ApiChatSource>>;

struct OpenReview {
    id: String,
    chat: Chat,
    backend: Arc<DesignBackend>,
    review: Option<DesignReview>,
    _subscriptions: [Subscription; 2],
}

pub struct DesignScreen {
    client: ApiClient,
    links: LinkHandler,
    registry: Rc<WidgetRegistry>,
    tasks: Vec<ProjectTask>,
    loaded: bool,
    loading: bool,
    stale: bool,
    error: Option<String>,
    project: Option<String>,
    selected: Option<String>,
    open: Option<OpenReview>,
    groups: BTreeMap<&'static str, bool>,
    tab: DesignTab,
    tabs: Vec<DesignTab>,
    others: OtherTabs,
    tabs_scroll: gpui::ScrollHandle,
    picking: Option<String>,
    pick_error: Option<String>,
    projects: Vec<Project>,
    query: Entity<TextInput>,
    query_text: String,
    new_design: Option<(Entity<NewDesignDialog>, Subscription)>,
    below_new_design: FocusBelow,
    request: Option<(Entity<NextRequestDialog>, Subscription)>,
    selection_pending: Option<String>,
    _query: Subscription,
    viewer: Option<preview::Viewer>,
    gallery: bool,
    overlay_focus: FocusHandle,
    focus_overlay: bool,
    return_focus: Option<FocusHandle>,
    images: HashMap<String, autopilot_ui::images::Picture>,
    questions: Slot,
    _answers: Option<Subscription>,
}

impl EventEmitter<ScreenEvent> for DesignScreen {}

impl DesignScreen {
    pub fn chat_turn(&self, cx: &gpui::App) -> Option<autopilot_shared::chat::ChatTurnState> {
        use autopilot_chat::ChatSource;
        let open = self.open.as_ref()?;
        open.chat.read(cx).source().read(cx).view().turn.clone()
    }

    pub fn new(
        client: ApiClient,
        links: LinkHandler,
        selected: Option<String>,
        tab: DesignTab,
        chat: ChatSlot,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextInput::new(SEARCH_PLACEHOLDER, cx).bare());
        let typed = cx.observe(&query, |this: &mut Self, query, cx| {
            let text = query.read(cx).text().to_owned();
            if text != this.query_text {
                this.query_text = text;
                this.sync_selection(cx);
            }
            cx.notify();
        });
        let questions = Slot::default();
        let mut screen = Self {
            client,
            links,
            registry: chat.build(widgets::set(questions.clone()), cx),
            tasks: Vec::new(),
            loaded: false,
            loading: false,
            stale: false,
            error: None,
            project: None,
            selected,
            open: None,
            groups: BTreeMap::new(),
            tab,
            tabs: DesignTab::ALL.to_vec(),
            others: OtherTabs::default(),
            tabs_scroll: gpui::ScrollHandle::new(),
            picking: None,
            pick_error: None,
            projects: Vec::new(),
            query,
            query_text: String::new(),
            new_design: None,
            below_new_design: FocusBelow::default(),
            request: None,
            selection_pending: None,
            _query: typed,
            viewer: None,
            gallery: false,
            overlay_focus: cx.focus_handle(),
            focus_overlay: false,
            return_focus: None,
            images: HashMap::new(),
            questions,
            _answers: None,
        };
        screen.load(cx);
        screen
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn selected_task(&self) -> Option<&ProjectTask> {
        let id = self.selected.as_deref()?;
        self.tasks.iter().find(|task| task.id == id)
    }

    pub fn tab(&self) -> DesignTab {
        self.tab
    }

    pub fn set_tabs(&mut self, tabs: Vec<DesignTab>, cx: &mut Context<Self>) {
        if tabs == self.tabs || tabs.is_empty() {
            return;
        }
        self.tabs = tabs;
        if !self.tabs.contains(&self.tab) {
            self.set_tab(self.tabs[0], cx);
        }
        cx.notify();
    }

    pub fn with_other_tabs(mut self, others: OtherTabs) -> Self {
        self.others = others;
        self
    }

    pub fn sync_other_tabs(&mut self, config: &WorkspaceConfig, cx: &mut Context<Self>) {
        if self.others.sync(config) {
            cx.notify();
        }
    }

    pub fn set_projects(&mut self, projects: Vec<Project>) {
        self.projects = projects;
    }

    pub fn show_new_design(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((dialog, _)) = &self.new_design {
            if layer::raise(NEW_DESIGN_DIALOG, window, cx) {
                let title = dialog.focus_handle(cx);
                self.below_new_design.take(&title, window, cx);
            }
            return;
        }
        let (client, projects) = (self.client.clone(), self.projects.clone());
        let scope = self.project.clone();
        let dialog =
            cx.new(|cx| NewDesignDialog::new(client, projects, scope.as_deref(), cx));
        self.below_new_design.take(&dialog.focus_handle(cx), window, cx);
        let subscription = cx.subscribe_in(&dialog, window, |this, _, event: &NewDesignEvent, window, cx| {
            this.below_new_design.give_back(NEW_DESIGN_DIALOG, None, window, cx);
            match event {
                NewDesignEvent::Close => this.new_design = None,
                NewDesignEvent::Created {
                    project,
                    tasks,
                    design,
                } => {
                    this.new_design = None;
                    if !tasks.is_empty() {
                        this.tasks = tasks.clone();
                        this.loaded = true;
                    }
                    if design.is_some() {
                        this.selected = design.clone();
                    }
                    this.project = Some(project.clone());
                    this.sync_selection(cx);
                    cx.emit(ScreenEvent::PickProject(project.clone()));
                    cx.emit(ScreenEvent::Changed);
                    this.load(cx);
                }
            }
            cx.notify();
        });
        self.new_design = Some((dialog, subscription));
        cx.notify();
    }

    pub fn set_project(&mut self, project: Option<String>, cx: &mut Context<Self>) {
        if project != self.project {
            self.project = project;
            self.sync_selection(cx);
            cx.notify();
        }
    }

    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        self.others.on_stream(message, cx);
        if let Some(open) = &self.open {
            let source = open.chat.read(cx).source().clone();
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
        screen::query(
            &self.client,
            cx,
            |client| client.project_tasks(),
            |this, result, stage, cx| {
                if stage.refreshing() && this.loaded {
                    return;
                }
                this.loading = stage.refreshing();
                match result {
                    Ok(tasks) => {
                        this.tasks = tasks;
                        this.loaded = true;
                        this.error = None;
                        this.sync_selection(cx);
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                if !stage.refreshing() && std::mem::take(&mut this.stale) {
                    this.load(cx);
                }
            },
        );
    }

    fn visible(&self) -> Vec<&ProjectTask> {
        design_tasks(&self.tasks, self.project.as_deref(), &self.query_text)
    }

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
            Some(review) if self.open.as_ref().map(|open| &open.id) != Some(&review) => {
                self.open_review(review, cx)
            }
            Some(_) => {}
            None => self.open = None,
        }
        if changed {
            cx.emit(ScreenEvent::Changed);
        }
    }

    fn open_review(&mut self, review_id: String, cx: &mut Context<Self>) {
        let backend = Arc::new(DesignBackend {
            review_id: review_id.clone(),
            latest: Mutex::new(None),
            approvals: Mutex::default(),
        });
        let client = self.client.clone();
        let chat_backend: Arc<dyn ChatBackend> = backend.clone();
        let source = cx.new(|cx| ApiChatSource::new(client, chat_backend, cx));
        let intents = cx.subscribe(&source, |this, _, intent: &ChatIntent, cx| {
            if intent.decision == OPEN_OPTIONS {
                this.set_tab(DesignTab::Options, cx);
            }
        });
        let watched = review_id.clone();
        let reads = cx.observe(&source, move |this, _, cx| {
            let mut changed = false;
            if let Some(open) = this.open.as_mut().filter(|open| open.id == watched) {
                if let Some(review) = open.backend.latest() {
                    if open.review.as_ref() != Some(&review) {
                        open.review = Some(review);
                        changed = true;
                    }
                }
            }
            if changed {
                this.sync_questions(cx);
                cx.notify();
            }
        });
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        self.picking = None;
        self.pick_error = None;
        self.viewer = None;
        self.gallery = false;
        self.open = Some(OpenReview {
            id: review_id,
            chat,
            backend,
            review: None,
            _subscriptions: [intents, reads],
        });
        self.sync_questions(cx);
        self.sync_transcript(cx);
    }

    fn sync_questions(&mut self, cx: &mut Context<Self>) {
        let asked = self
            .open
            .as_ref()
            .and_then(|open| open.review.as_ref())
            .and_then(|review| review.open_questions())
            .map(|job| (job.id.clone(), job.questions.clone()));
        let shown = self
            .questions
            .borrow()
            .as_ref()
            .map(|form| form.read(cx).turn_id().to_owned());
        match asked {
            Some((turn, _)) if shown.as_deref() == Some(turn.as_str()) => {}
            Some((turn, questions)) => {
                let form = cx.new(|cx| QuestionForm::new(turn, questions, cx));
                self._answers = Some(cx.subscribe(
                    &form,
                    |this, _, SendAnswers(text): &SendAnswers, cx| {
                        if let Some(open) = &this.open {
                            let text = text.clone();
                            open.chat.update(cx, |chat, cx| chat.send_text(text, cx));
                        }
                    },
                ));
                *self.questions.borrow_mut() = Some(form);
            }
            None => {
                *self.questions.borrow_mut() = None;
                self._answers = None;
            }
        }
    }

    pub fn focus_task(&mut self, task: String, cx: &mut Context<Self>) {
        if !self.query_text.is_empty() {
            self.query_text.clear();
            self.query.update(cx, |query, cx| query.clear(cx));
        }
        self.select(task, cx);
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.sync_selection(cx);
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    fn set_tab(&mut self, tab: DesignTab, cx: &mut Context<Self>) {
        self.others.close();
        if tab != self.tab {
            self.tab = tab;
            self.sync_transcript(cx);
            cx.emit(ScreenEvent::Changed);
        }
        cx.notify();
    }

    fn sync_transcript(&self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let transcript = if self.tab == DesignTab::Conversation {
            Transcript::Full
        } else {
            Transcript::Hidden
        };
        open.chat
            .update(cx, |chat, cx| chat.set_transcript(transcript, cx));
    }

    fn pick(&mut self, option: DesignOption, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        if self.picking.is_some() {
            return;
        }
        let harness = match open.chat.read(cx).selected_harness(cx) {
            Ok(harness) => harness,
            Err(message) => {
                self.pick_error = Some(message);
                cx.notify();
                return;
            }
        };
        let (kind, payload) = pick_command(&open.id, &option);
        let payload = with_selected_harness(payload, &harness);
        let source = open.chat.read(cx).source().clone();
        self.picking = Some(option.id.clone());
        self.pick_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| Ok(command(&client, kind, payload)),
            move |this, result: ApiResult<Outcome>, cx| {
                this.picking = None;
                source.update(cx, |source, cx| source.refresh(cx));
                this.load(cx);
                match result {
                    Ok(Ok(_)) => this.set_tab(DesignTab::Spec, cx),
                    Ok(Err(error)) => this.pick_error = Some(error),
                    Err(error) => this.pick_error = Some(error.message()),
                }
            },
        );
    }

    fn reference(&mut self, option: &DesignOption, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let draft = autopilot_shared::design::reference_draft(option);
        open.chat
            .update(cx, |chat, cx| chat.set_draft(draft, window, cx));
        self.set_tab(DesignTab::Conversation, cx);
    }

    fn render_list(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let visible = self.visible();
        let groups = design_groups(&visible);
        let mut out = Vec::new();
        if let Some(error) = &self.error {
            out.push(list_note(format!("Could not load designs: {error}")));
        }
        for (ix, (group, tasks)) in groups.into_iter().enumerate() {
            let ids: Vec<String> = tasks.iter().map(|task| task.id.clone()).collect();
            let rows: Vec<Row> = tasks
                .iter()
                .map(|task| Row {
                    title: task.design_title().to_owned().into(),
                    sub: row_meta(task).into(),
                    dot: Some(row_tone(task).into()),
                    ..Default::default()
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
        if let Some(note) = empty_note(self.loaded, &self.query_text, visible.is_empty()) {
            out.push(EmptyNote::new(note).compact().into_any_element());
        }
        out
    }

    fn render_tools(&self, cx: &mut Context<Self>) -> AnyElement {
        tools(
            Some(SearchField::new("design-search", self.query.clone())),
            Button::new("design-new", format!("+ {NEW_DESIGN}")).on_click(cx.listener(
                |this, _: &gpui::ClickEvent, window, cx| this.show_new_design(window, cx),
            )),
        )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .px(px(40.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(EMPTY_TITLE),
            )
            .child(
                div()
                    .max_w(px(460.))
                    .text_center()
                    .text_size(text::control())
                    .text_color(color(base.dim))
                    .child(EMPTY_BODY),
            )
            .child(
                Button::new("design-empty-new", EMPTY_ACTION)
                    .primary()
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, window, cx| {
                        this.show_new_design(window, cx)
                    })),
            )
            .into_any_element()
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let task = self
            .selected
            .as_ref()
            .and_then(|id| self.tasks.iter().find(|task| task.id == *id));
        let Some(task) = task else {
            if self.loaded {
                return self.render_empty(cx);
            }
            return EmptyNote::new("Loading designs…").into_any_element();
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
        let facts = || -> Vec<AnyElement> {
            std::iter::once(Pill::new(status.to_owned(), label.clone()).into_any_element())
                .chain(task.design.as_ref().map(|design| Tag::new(stage_label(&design.stage)).into_any_element()))
                .collect()
        };
        let Some(open) = &self.open else {
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(screen::toolbar(None, facts()))
                .child(EmptyNote::new(
                    "No design review is attached yet. Start a design from the Design screen.",
                ))
                .into_any_element();
        };
        let tabs = Tabs::new("design-tabs")
            .scrollable(self.tabs_scroll.clone())
            .items(
                self.tabs
                    .iter()
                    .map(|tab| tab.label().to_owned())
                    .chain(self.others.titles()),
            )
            .selected(match self.others.selected() {
                Some(ix) => self.tabs.len() + ix,
                None => self.tabs.iter().position(|tab| *tab == self.tab).unwrap_or(0),
            })
            .on_select(cx.listener(|this, ix: &usize, window, cx| {
                match this.tabs.get(*ix).copied() {
                    Some(tab) => this.set_tab(tab, cx),
                    None => {
                        this.others.open(*ix - this.tabs.len(), window, cx);
                        cx.notify();
                    }
                }
            }));
        let other = self.others.element();
        let body: Option<AnyElement> = match self.tab {
            _ if other.is_some() => other.map(IntoElement::into_any_element),
            DesignTab::Conversation => None,
            DesignTab::History => Some(self.render_history(open.review.as_ref(), cx)),
            tab => Some(self.render_canvas(tab, open.review.as_ref(), cx)),
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(screen::toolbar(Some(tabs.into_any_element()), facts()))
            .child(self.render_session(open.review.as_ref(), cx))
            .when_some(self.pick_error.clone(), |el, error| {
                el.child(div().px(px(20.)).pt(px(8.)).child(Banner::error(error)))
            })
            .children(body)
            .child(open.chat.clone())
            .into_any_element()
    }
}

impl Render for DesignScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let review = self.open.as_ref().and_then(|open| open.review.clone());
        let overlays = self.render_overlays(review.as_ref(), window, cx);
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .child(list_column(
                autopilot_shared::panel_sizes::panels::DESIGN_LIST,
                self.render_tools(cx),
                self.render_list(cx),
            ))
            .child(self.render_detail(cx))
            .children(self.new_design.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(self.request.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(overlays)
    }
}
