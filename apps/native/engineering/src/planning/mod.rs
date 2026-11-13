//! The Planning screen: one tabbed main panel for the project's PM and
//! breakout conversations (Conversation, Decisions, History, Breakouts,
//! Notes, the full Board and the Plan), and a hideable panel of the work in
//! progress or waiting for review. The conversation is the shared chat over
//! `/api/chat/{planning|breakout}/:id`; sends, decisions, breakouts and the
//! autonomy policy use the routes the web's `PlanningWorkspace` uses.

mod board;
mod tabs;
mod widgets;

pub use widgets::breakout_card;

use crate::screen::{self, header, ScreenEvent};
use autopilot_chat::{
    chat_view, ApiChatSource, ChatBackend, ChatIntent, ChatSource, ChatView, Extras, Outcome,
    SendRequest, Transcript, WidgetRegistry,
};
use autopilot_shared::api::{ApiClient, ApiResult, Workstream};
use autopilot_shared::chat::{ChatRef, ChatView as ChatPage, ComposerSpec};
use autopilot_shared::design::ProjectTask;
use autopilot_shared::planning::{
    autonomy_settings, message_body, open_decisions, PlanningConversation, PlanningDetail,
    PlanningOverview, PlanningTab, PlanningTarget, ProjectNote, AUTONOMY,
};
use autopilot_shared::memory::{
    filter_value, MemoryDetail, MemorySearchResponse, WorkerMemoryContext,
};
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Banner, Button, EmptyNote, InputEvent, Segmented, Tabs, Tag, TextInput};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Entity, EventEmitter, Focusable,
    SharedString, Subscription, Window,
};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

pub struct PlanningBackend {
    conversation: PlanningConversation,
}

impl ChatBackend for PlanningBackend {
    fn chat(&self) -> ChatRef {
        ChatRef {
            surface: self.conversation.surface(),
            id: self.conversation.id.clone(),
        }
    }

    fn project_id(&self) -> Option<String> {
        Some(self.conversation.project_id.clone())
    }

    fn composer(&self) -> ComposerSpec {
        self.conversation.composer()
    }

    fn working(&self) -> &'static str {
        if self.conversation.is_breakout() {
            "Breakout agent is working…"
        } else {
            "Project manager is working…"
        }
    }

    fn extras(&self, _: &ApiClient, view: &ChatPage) -> ApiResult<Extras> {
        Ok(Extras {
            locked: self.conversation.is_external(),
            open_decisions: open_decisions(&view.entries),
            ..Default::default()
        })
    }

    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome {
        let body = message_body(
            &request.text,
            &request.request_key,
            request.harness.adapter.as_deref(),
            request.harness.profile_id.as_deref(),
            request.harness.model.as_deref(),
        );
        client
            .planning_message(&self.conversation.id, body)
            .map(|_| None)
            .map_err(|error| error.message())
    }

    fn stop(&self, client: &ApiClient) -> Outcome {
        client
            .planning_stop(&self.conversation.id)
            .map(|_| None)
            .map_err(|error| error.message())
    }

    fn decide(&self, client: &ApiClient, target: &str, decision: &str) -> Outcome {
        let result = match PlanningTarget::parse(target) {
            Some(PlanningTarget::Action {
                conversation_id,
                action_id,
            }) => client.planning_action(&conversation_id, &action_id, decision),
            Some(PlanningTarget::Refinement {
                session_id,
                action_id,
            }) => client.planning_refinement(
                &self.conversation.id,
                &session_id,
                decision,
                action_id.as_deref(),
            ),
            _ => return Err("This item can no longer be decided here.".to_owned()),
        };
        result.map(|_| None).map_err(|error| error.message())
    }

    fn changed(&self, message: &StreamMessage) -> bool {
        match message {
            StreamMessage::Chat { surface, id } => {
                *id == self.conversation.id && matches!(surface.as_str(), "planning" | "breakout")
            }
            StreamMessage::Planning {
                conversation_id, ..
            } => *conversation_id == self.conversation.id,
            _ => false,
        }
    }

    fn local(&self, target: &str, _: &str) -> bool {
        matches!(
            PlanningTarget::parse(target),
            Some(PlanningTarget::Breakout { .. } | PlanningTarget::Memory { .. })
        )
    }
}

type Chat = Entity<ChatView<ApiChatSource>>;

/// A write the screen itself makes (the chat tracks its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    Autonomy,
    Breakout,
}

/// A read the screen loads on demand, kept per key (a project or a
/// conversation) so a stale answer never lands on another selection.
struct Loaded<T> {
    key: String,
    value: Option<T>,
    loading: bool,
    error: Option<String>,
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Self {
            key: String::new(),
            value: None,
            loading: false,
            error: None,
        }
    }
}

pub struct PlanningScreen {
    client: ApiClient,
    links: LinkHandler,
    registry: Rc<WidgetRegistry>,
    /// `(id, name)` of every project, for the picker.
    projects: Vec<(String, String)>,
    project: Option<String>,
    overview: Option<PlanningOverview>,
    loading: bool,
    error: Option<String>,
    /// The conversation last open in each project.
    remembered: BTreeMap<String, String>,
    /// A conversation to open once the overview has it (a new breakout).
    want: Option<String>,
    chat: Option<(PlanningConversation, Chat)>,
    creating: bool,
    _intents: Option<Subscription>,
    tab: PlanningTab,
    context_hidden: bool,
    workstreams: Vec<Workstream>,
    tasks: Loaded<Vec<ProjectTask>>,
    history: Loaded<PlanningDetail>,
    history_before: Option<i64>,
    notes: Loaded<Vec<ProjectNote>>,
    memory: Loaded<MemorySearchResponse>,
    memory_query: Entity<TextInput>,
    memory_status: usize,
    memory_detail: Loaded<MemoryDetail>,
    memory_correction: Entity<TextInput>,
    memory_reason: Entity<TextInput>,
    memory_share: Entity<TextInput>,
    memory_contexts: Vec<WorkerMemoryContext>,
    memory_stale: bool,
    memory_busy: bool,
    memory_error: Option<String>,
    busy: Option<Busy>,
    write_error: Option<String>,
    breakout_title: Entity<TextInput>,
    breakout_problem: Entity<TextInput>,
    board: board::BoardState,
}

impl EventEmitter<ScreenEvent> for PlanningScreen {}

impl PlanningScreen {
    /// The open conversation's last turn, for the status bar.
    pub fn chat_turn(&self, cx: &gpui::App) -> Option<autopilot_shared::chat::ChatTurnState> {
        let (_, chat) = self.chat.as_ref()?;
        chat.read(cx).source().read(cx).view().turn.clone()
    }

    pub fn new(
        client: ApiClient,
        links: LinkHandler,
        remembered: BTreeMap<String, String>,
        tab: PlanningTab,
        context_hidden: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let breakout_title = cx.new(|cx| TextInput::new("Focused breakout", cx));
        let breakout_problem = cx
            .new(|cx| TextInput::new("What should this focused session settle?", cx).multiline(5));
        for input in [&breakout_title, &breakout_problem] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Submit { .. } => this.open_breakout(cx),
            })
            .detach();
            cx.observe(input, |this, _, cx| {
                if this.busy.is_none() && this.write_error.take().is_some() {
                    cx.notify();
                }
            })
            .detach();
        }
        let memory_query = cx.new(|cx| TextInput::new("Search project memory…", cx));
        let memory_correction = cx.new(|cx| TextInput::new("Correct the statement…", cx).multiline(4));
        let memory_reason = cx.new(|cx| TextInput::new("Why is this correction needed?", cx));
        let memory_share = cx.new(|cx| TextInput::new("Project id to share with", cx));
        cx.subscribe(&memory_query, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Submit { .. }) {
                this.load_memory(cx);
            }
        })
        .detach();
        let board = board::BoardState::new(cx);
        Self {
            client,
            links,
            registry: widgets::registry(),
            projects: Vec::new(),
            project: None,
            overview: None,
            loading: false,
            error: None,
            remembered,
            want: None,
            chat: None,
            creating: false,
            _intents: None,
            tab,
            context_hidden,
            workstreams: Vec::new(),
            tasks: Loaded::default(),
            history: Loaded::default(),
            history_before: None,
            notes: Loaded::default(),
            memory: Loaded::default(),
            memory_query,
            memory_status: 0,
            memory_detail: Loaded::default(),
            memory_correction,
            memory_reason,
            memory_share,
            memory_contexts: Vec::new(),
            memory_stale: false,
            memory_busy: false,
            memory_error: None,
            busy: None,
            write_error: None,
            breakout_title,
            breakout_problem,
            board,
        }
    }

    pub fn remembered(&self) -> &BTreeMap<String, String> {
        &self.remembered
    }

    pub fn tab(&self) -> PlanningTab {
        self.tab
    }

    pub fn context_hidden(&self) -> bool {
        self.context_hidden
    }

    /// The projects for the picker and the selected project tab (`None` is
    /// All Work, where the web asks for a project).
    pub fn set_projects(
        &mut self,
        projects: Vec<(String, String)>,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.projects = projects;
        if project != self.project {
            self.project = project;
            self.overview = None;
            self.chat = None;
            self._intents = None;
            self.error = None;
            self.write_error = None;
            self.history = Loaded::default();
            self.notes = Loaded::default();
            self.memory = Loaded::default();
            self.memory_detail = Loaded::default();
            self.memory_contexts.clear();
            self.load(cx);
            self.load_tab(cx);
        }
        cx.notify();
    }

    /// The snapshot's workstreams, for the active-work panel.
    pub fn set_workstreams(&mut self, workstreams: Vec<Workstream>, cx: &mut Context<Self>) {
        self.workstreams = workstreams;
        cx.notify();
    }

    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        if let Some((_, chat)) = &self.chat {
            let source = chat.read(cx).source().clone();
            source.update(cx, |source, cx| source.on_stream(message, cx));
        }
        match message {
            StreamMessage::Planning {
                project_id,
                conversation_id,
            } if Some(project_id) == self.project.as_ref() => {
                self.load(cx);
                if self.tab == PlanningTab::History && self.history.key == *conversation_id {
                    self.load_history(cx);
                }
            }
            StreamMessage::Other(kind) if kind == "board" || kind == "projects" => {
                if self.tasks.value.is_some() || self.tab == PlanningTab::Board {
                    self.load_tasks(cx);
                }
            }
            StreamMessage::Other(kind) if kind == "notes" && self.tab == PlanningTab::Notes => {
                self.load_notes(cx);
            }
            StreamMessage::Planning { project_id, .. }
                if Some(project_id) == self.project.as_ref() && self.tab == PlanningTab::Memory =>
            {
                self.memory_stale = true;
                self.load_memory(cx);
            }
            _ => {}
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.loading {
            return;
        }
        self.loading = true;
        let id = project.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning(&id),
            move |this, result, cx| {
                this.loading = false;
                if this.project.as_deref() != Some(project.as_str()) {
                    return;
                }
                match result {
                    Ok(overview) => {
                        this.error = None;
                        this.overview = Some(overview);
                        let open = this.chat.as_ref().map(|(c, _)| c.id.clone());
                        let wanted = this
                            .want
                            .clone()
                            .filter(|id| this.conversation(id).is_some())
                            .or(open)
                            .or_else(|| this.remembered.get(&project).cloned())
                            .filter(|id| this.conversation(id).is_some())
                            .or_else(|| this.default_conversation());
                        if wanted.is_some() && wanted == this.want {
                            this.want = None;
                        }
                        match wanted {
                            Some(id) => this.select(id, cx),
                            None => this.chat = None,
                        }
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
            },
        );
    }

    /// Load what the open tab reads, the first time it is shown.
    fn load_tab(&mut self, cx: &mut Context<Self>) {
        match self.tab {
            PlanningTab::Board if self.tasks.value.is_none() => self.load_tasks(cx),
            PlanningTab::History => {
                let open = self.chat.as_ref().map(|(c, _)| c.id.as_str());
                if open.is_some_and(|id| id != self.history.key) || self.history.value.is_none() {
                    self.history_before = None;
                    self.load_history(cx);
                }
                if self.tasks.value.is_none() {
                    self.load_tasks(cx);
                }
            }
            PlanningTab::Notes
                if self.project.as_deref() != Some(self.notes.key.as_str())
                    || self.notes.value.is_none() =>
            {
                self.load_notes(cx);
            }
            PlanningTab::Memory
                if self.project.as_deref() != Some(self.memory.key.as_str())
                    || self.memory.value.is_none() =>
            {
                self.load_memory(cx);
                self.load_memory_contexts(cx);
            }
            _ => {}
        }
    }

    fn load_tasks(&mut self, cx: &mut Context<Self>) {
        if self.tasks.loading {
            return;
        }
        self.tasks.loading = true;
        screen::fetch(
            &self.client,
            cx,
            |client| client.project_tasks(),
            |this, result, _| {
                this.tasks.loading = false;
                match result {
                    Ok(tasks) => {
                        this.tasks.value = Some(tasks);
                        this.tasks.error = None;
                    }
                    Err(error) => this.tasks.error = Some(error.to_string()),
                }
            },
        );
    }

    fn load_memory(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.memory.loading {
            return;
        }
        if self.memory.key != project {
            self.memory = Loaded {
                key: project.clone(),
                ..Default::default()
            };
        }
        self.memory.loading = true;
        let query = self.memory_query.read(cx).text().trim().to_owned();
        let status = filter_value(self.memory_status).to_owned();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.memories(&project, &query, &status),
            |this, result, _| {
                this.memory.loading = false;
                match result {
                    Ok(response) => {
                        this.memory.value = Some(response);
                        this.memory.error = None;
                        this.memory_stale = false;
                    }
                    Err(error) => this.memory.error = Some(error.to_string()),
                }
            },
        );
    }

    fn load_memory_contexts(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        screen::fetch(
            &self.client,
            cx,
            move |client| client.memory_worker_contexts(&project),
            |this, result, _| {
                if let Ok(contexts) = result {
                    this.memory_contexts = contexts;
                }
            },
        );
    }

    fn open_memory(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.memory_detail.key != id {
            self.memory_detail = Loaded {
                key: id.clone(),
                ..Default::default()
            };
        }
        self.memory_detail.loading = true;
        self.memory_error = None;
        let request = id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.memory(&project, &request),
            move |this, result, cx| {
                this.memory_detail.loading = false;
                match result {
                    Ok(detail) => {
                        let statement = detail.memory.statement.clone();
                        this.memory_correction
                            .update(cx, |input, cx| input.set_text(statement, cx));
                        this.memory_reason.update(cx, |input, cx| input.set_text("", cx));
                        this.memory_detail.value = Some(detail);
                        this.memory_detail.error = None;
                    }
                    Err(error) => this.memory_detail.error = Some(error.to_string()),
                }
            },
        );
    }

    fn correct_memory(&mut self, retire: bool, cx: &mut Context<Self>) {
        let (Some(project), Some(detail)) = (self.project.clone(), self.memory_detail.value.clone()) else {
            return;
        };
        if self.memory_busy {
            return;
        }
        let statement = self.memory_correction.read(cx).text().trim().to_owned();
        let reason = self.memory_reason.read(cx).text().trim().to_owned();
        let reason = if reason.is_empty() {
            if retire {
                "Retired by the user".to_owned()
            } else {
                "Corrected by the user".to_owned()
            }
        } else {
            reason
        };
        let body = autopilot_shared::memory::correction_body(
            Some(statement.as_str()),
            None,
            &reason,
            detail.memory.revision,
            retire,
        );
        let id = detail.memory.id.clone();
        self.memory_busy = true;
        self.memory_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.correct_memory(&project, &id, body),
            move |this, result, cx| {
                this.memory_busy = false;
                match result {
                    Ok(detail) => {
                        let statement = detail.memory.statement.clone();
                        this.memory_correction
                            .update(cx, |input, cx| input.set_text(statement, cx));
                        this.memory_detail.value = Some(detail);
                        this.memory_stale = true;
                        this.load_memory(cx);
                    }
                    Err(error) => this.memory_error = Some(error.message()),
                }
            },
        );
    }

    fn share_memory(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(detail)) = (self.project.clone(), self.memory_detail.value.clone()) else {
            return;
        };
        let target = self.memory_share.read(cx).text().trim().to_owned();
        if target.is_empty() || self.memory_busy {
            return;
        }
        let id = detail.memory.id.clone();
        self.memory_busy = true;
        self.memory_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.share_memory(&project, &id, &target),
            move |this, result, cx| {
                this.memory_busy = false;
                match result {
                    Ok(detail) => {
                        this.memory_detail.value = Some(detail);
                        this.memory_share.update(cx, |input, cx| input.set_text("", cx));
                    }
                    Err(error) => this.memory_error = Some(error.message()),
                }
            },
        );
    }

    fn rebuild_memory(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.memory_busy {
            return;
        }
        self.memory_busy = true;
        self.memory_error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.rebuild_memory_index(&project),
            |this, result, cx| {
                this.memory_busy = false;
                match result {
                    Ok(index) => {
                        if let Some(response) = this.memory.value.as_mut() {
                            response.index = index;
                        }
                        this.load_memory(cx);
                    }
                    Err(error) => this.memory_error = Some(error.to_string()),
                }
            },
        );
    }

    fn load_history(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.chat.as_ref().map(|(c, _)| c.id.clone()) else {
            return;
        };
        if self.history.key != id {
            self.history = Loaded {
                key: id.clone(),
                ..Default::default()
            };
        }
        self.history.loading = true;
        let before = self.history_before;
        let request = id.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_detail(&request, before),
            move |this, result, _| {
                if this.history.key != id || this.history_before != before {
                    return;
                }
                this.history.loading = false;
                match result {
                    Ok(detail) => {
                        this.history.value = Some(detail);
                        this.history.error = None;
                    }
                    Err(error) => this.history.error = Some(error.to_string()),
                }
            },
        );
    }

    fn load_notes(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.notes.key != project {
            self.notes = Loaded {
                key: project.clone(),
                ..Default::default()
            };
        }
        if self.notes.loading {
            return;
        }
        self.notes.loading = true;
        let request = project.clone();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.project_notes(&request),
            move |this, result, _| {
                if this.notes.key != project {
                    return;
                }
                this.notes.loading = false;
                match result {
                    Ok(notes) => {
                        this.notes.value = Some(notes);
                        this.notes.error = None;
                    }
                    Err(error) => this.notes.error = Some(error.to_string()),
                }
            },
        );
    }

    fn conversations(&self) -> &[PlanningConversation] {
        self.overview
            .as_ref()
            .map(|o| o.conversations.as_slice())
            .unwrap_or(&[])
    }

    fn conversation(&self, id: &str) -> Option<&PlanningConversation> {
        self.conversations().iter().find(|c| c.id == id)
    }

    /// The newest PM thread, else the newest conversation, as the web picks.
    fn default_conversation(&self) -> Option<String> {
        let list = self.conversations();
        list.iter()
            .find(|c| !c.is_breakout() && !c.is_external())
            .or_else(|| list.first())
            .map(|c| c.id.clone())
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(conversation) = self.conversation(&id).cloned() else {
            return;
        };
        if let Some((current, _)) = &mut self.chat {
            if current.id == conversation.id {
                *current = conversation;
                return;
            }
        }
        let backend = Arc::new(PlanningBackend {
            conversation: conversation.clone(),
        });
        let client = self.client.clone();
        let source = cx.new(|cx| ApiChatSource::new(client, backend, cx));
        self._intents = Some(cx.subscribe(&source, |this, _, intent: &ChatIntent, cx| {
            match PlanningTarget::parse(&intent.target) {
                Some(PlanningTarget::Breakout { conversation_id }) => {
                    this.open_conversation(conversation_id, cx);
                }
                Some(PlanningTarget::Memory { memory_id }) => {
                    this.set_tab(PlanningTab::Memory, cx);
                    this.open_memory(memory_id, cx);
                }
                _ => {}
            }
        }));
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        if let Some(project) = &self.project {
            self.remembered.insert(project.clone(), id);
        }
        self.chat = Some((conversation, chat));
        self.write_error = None;
        self.sync_transcript(cx);
        self.load_tab(cx);
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    /// Switch to a conversation and show it, as opening a breakout does on
    /// the web.
    fn open_conversation(&mut self, id: String, cx: &mut Context<Self>) {
        self.select(id, cx);
        self.set_tab(PlanningTab::Conversation, cx);
    }

    /// The Notes tab, where a filed capture lands.
    pub fn show_notes(&mut self, cx: &mut Context<Self>) {
        self.set_tab(PlanningTab::Notes, cx);
    }

    fn set_tab(&mut self, tab: PlanningTab, cx: &mut Context<Self>) {
        if tab != self.tab {
            self.tab = tab;
            self.sync_transcript(cx);
            cx.emit(ScreenEvent::Changed);
        }
        self.load_tab(cx);
        cx.notify();
    }

    fn sync_transcript(&self, cx: &mut Context<Self>) {
        let Some((_, chat)) = &self.chat else {
            return;
        };
        let transcript = match self.tab {
            PlanningTab::Conversation => Transcript::Full,
            PlanningTab::Decisions => Transcript::Only {
                keep: Rc::new(|entry| !open_decisions(std::slice::from_ref(entry)).is_empty()),
                empty: "No proposed changes yet. Ask your project manager to prepare a plan."
                    .into(),
            },
            _ => Transcript::Hidden,
        };
        chat.update(cx, |chat, cx| chat.set_transcript(transcript, cx));
    }

    fn toggle_context(&mut self, cx: &mut Context<Self>) {
        self.context_hidden = !self.context_hidden;
        cx.emit(ScreenEvent::Changed);
        cx.notify();
    }

    /// Pending decisions in the open conversation, for the tab's count: one
    /// per proposal, as the web counts `pending`.
    fn pending_count(&self, cx: &Context<Self>) -> usize {
        let Some((_, chat)) = &self.chat else {
            return 0;
        };
        let source = chat.read(cx).source().read(cx);
        source
            .view()
            .open_decisions
            .iter()
            .filter(|key| {
                matches!(
                    PlanningTarget::parse(key),
                    Some(PlanningTarget::Action { .. })
                        | Some(PlanningTarget::Refinement {
                            action_id: Some(_),
                            ..
                        })
                )
            })
            .count()
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        if self.creating {
            return;
        }
        self.creating = true;
        self.error = None;
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_create(&project, "Project manager"),
            |this, result, cx| {
                this.creating = false;
                match result {
                    Ok(conversation) => {
                        let id = conversation.id.clone();
                        if let Some(overview) = this.overview.as_mut() {
                            overview.conversations.insert(0, conversation);
                        }
                        this.open_conversation(id, cx);
                    }
                    Err(error) => this.error = Some(error.message()),
                }
            },
        );
    }

    /// `PUT …/planning/settings` with the new policy; the header shows the
    /// saved value once the overview reloads.
    fn set_autonomy(&mut self, autonomy: &'static str, cx: &mut Context<Self>) {
        let (Some(project), Some(overview)) = (self.project.clone(), self.overview.as_ref()) else {
            return;
        };
        if self.busy.is_some() || overview.autonomy() == Some(autonomy) {
            return;
        }
        let settings = autonomy_settings(&overview.settings, autonomy);
        self.busy = Some(Busy::Autonomy);
        self.write_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_settings(&project, settings),
            |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(_) => this.load(cx),
                    Err(error) => this.write_error = Some(error.message()),
                }
            },
        );
    }

    /// Open a breakout from the open PM thread (the web's New breakout
    /// dialog), then switch to it.
    fn open_breakout(&mut self, cx: &mut Context<Self>) {
        let Some((conversation, _)) = &self.chat else {
            return;
        };
        if conversation.is_breakout() || conversation.is_external() || self.busy.is_some() {
            return;
        }
        let title = match self.breakout_title.read(cx).text().trim() {
            "" => "Focused breakout".to_owned(),
            title => title.to_owned(),
        };
        let problem = self.breakout_problem.read(cx).text().trim().to_owned();
        if problem.is_empty() {
            self.write_error = Some("Describe the problem this breakout should focus on.".into());
            cx.notify();
            return;
        }
        let parent = conversation.id.clone();
        self.busy = Some(Busy::Breakout);
        self.write_error = None;
        cx.notify();
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_breakout(&parent, &title, &problem),
            |this, result, cx| {
                this.busy = None;
                match result {
                    Ok(breakout) => {
                        this.breakout_title.update(cx, |input, cx| input.clear(cx));
                        this.breakout_problem
                            .update(cx, |input, cx| input.clear(cx));
                        this.want = Some(breakout.conversation_id);
                        this.tab = PlanningTab::Conversation;
                        this.load(cx);
                        cx.emit(ScreenEvent::Changed);
                    }
                    Err(error) => this.write_error = Some(error.message()),
                }
            },
        );
    }

    fn project_name(&self) -> String {
        self.projects
            .iter()
            .find(|(id, _)| Some(id) == self.project.as_ref())
            .map(|(_, name)| name.clone())
            .unwrap_or_default()
    }

    fn render_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(16.))
                    .text_color(color(base.text))
                    .child("Plan with your project manager"),
            )
            .child(div().text_color(color(base.dim)).child(
                "Choose a project to discuss priorities, organize tasks, and coordinate workers.",
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(6.))
                    .children(self.projects.iter().map(|(id, name)| {
                        let id = id.clone();
                        Button::new(
                            SharedString::from(format!("pick-{id}")),
                            format!("{name} ›"),
                        )
                        .on_click(cx.listener(
                            move |_, _: &ClickEvent, _, cx| {
                                cx.emit(ScreenEvent::PickProject(id.clone()))
                            },
                        ))
                    })),
            )
            .into_any_element()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let conversation = self.chat.as_ref().map(|(c, _)| c);
        let breakout = conversation.and_then(|conversation| {
            self.overview
                .iter()
                .flat_map(|o| &o.breakouts)
                .find(|b| b.conversation_id == conversation.id)
                .cloned()
        });
        let kind = match conversation.map(|c| c.kind.as_str()) {
            Some("breakout") => "Breakout",
            Some("mcp") => "External agents",
            _ => "Project manager",
        };
        let is_pm = conversation.is_none_or(|c| !c.is_breakout() && !c.is_external());

        let mut actions = Vec::new();
        if let Some(parent) = breakout.as_ref().map(|b| b.parent_conversation_id.clone()) {
            actions.push(
                Button::new("planning-back", "← PM thread")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_conversation(parent.clone(), cx)
                    }))
                    .into_any_element(),
            );
        } else if conversation.is_some() && is_pm {
            actions.push(
                Button::new("planning-breakout", "+ Breakout")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.set_tab(PlanningTab::Breakouts, cx);
                        window.focus(&this.breakout_title.read(cx).focus_handle(cx));
                    }))
                    .into_any_element(),
            );
        }
        actions.push(
            Button::new(
                "planning-context",
                if self.context_hidden {
                    "Show context"
                } else {
                    "Hide context"
                },
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_context(cx)))
            .into_any_element(),
        );
        let autonomy = self.overview.as_ref().and_then(|o| o.autonomy());
        let saving = self.busy == Some(Busy::Autonomy);
        let sub = div()
            .child(Tag::new(kind))
            .child(self.project_name())
            .when(is_pm && self.overview.is_some(), |el| {
                let selected = AUTONOMY.iter().position(|(key, _)| Some(*key) == autonomy);
                let mut policy = Segmented::new("planning-autonomy")
                    .items(AUTONOMY.iter().map(|(_, label)| *label))
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        if let Some((key, _)) = AUTONOMY.get(*ix) {
                            this.set_autonomy(key, cx);
                        }
                    }));
                if let Some(ix) = selected {
                    policy = policy.selected(ix);
                }
                el.child(policy).when(saving, |el| el.child("Saving…"))
            })
            .when_some(breakout.as_ref(), |el, b| {
                el.child(format!(
                    "Linked from {}",
                    if b.parent_conversation_title.is_empty() {
                        "the PM thread"
                    } else {
                        &b.parent_conversation_title
                    }
                ))
            });

        let pending = self.pending_count(cx);
        let tabs = Tabs::new("planning-tabs")
            .items(PlanningTab::ALL.iter().map(|tab| tab.label()))
            .count(PlanningTab::Decisions.index(), pending)
            .selected(self.tab.index())
            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(tab) = PlanningTab::ALL.get(*ix) {
                    this.set_tab(*tab, cx);
                }
            }));
        let below = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when_some(breakout.as_ref(), |el, b| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_size(text::control())
                        .text_color(color(theme().base.dim))
                        .child(format!("Problem: {}", b.problem))
                        .when(b.status == "returned", |el| {
                            el.child(
                                div()
                                    .text_color(color(theme().base.green))
                                    .child("Findings returned to the PM thread"),
                            )
                        }),
                )
            })
            .child(div().mb(px(-12.)).child(tabs))
            .into_any_element();
        let title = conversation
            .map(|c| c.title.clone())
            .unwrap_or_else(|| "Project manager".to_owned());
        header(title, sub, actions, Some(below)).into_any_element()
    }

    /// The Conversation tab with no conversation yet.
    fn render_no_conversation(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = if self.loading || self.overview.is_none() {
            match &self.error {
                Some(error) => format!("Could not load conversations: {error}"),
                None => "Loading conversations…".to_owned(),
            }
        } else {
            "No PM conversation in this project yet.".to_owned()
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(EmptyNote::new(text))
            .when(self.overview.is_some(), |el| {
                el.child(
                    Button::new("planning-new", "Start a PM conversation")
                        .primary()
                        .pending(self.creating)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create(cx))),
                )
            })
            .into_any_element()
    }

    fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.chat.as_ref().map(|(_, chat)| chat.clone());
        let body: Option<AnyElement> = match self.tab {
            PlanningTab::Conversation | PlanningTab::Decisions => {
                chat.is_none().then(|| self.render_no_conversation(cx))
            }
            PlanningTab::History => Some(self.render_history(cx)),
            PlanningTab::Breakouts => Some(self.render_breakouts(cx)),
            PlanningTab::Notes => Some(self.render_notes(cx)),
            PlanningTab::Memory => Some(self.render_memory(cx)),
            PlanningTab::Board => Some(self.render_board(cx)),
            PlanningTab::Plan => Some(self.render_plan(cx)),
        };
        let error = self.write_error.clone().or_else(|| {
            self.error
                .clone()
                .filter(|_| self.overview.is_some())
                .map(|error| format!("Could not refresh the planning overview: {error}"))
        });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_header(cx))
            .when_some(error, |el, error| {
                el.child(div().px(px(20.)).pt(px(8.)).child(Banner::error(error)))
            })
            .children(body)
            .when_some(chat.filter(|_| self.tab.keeps_composer()), |el, chat| {
                el.child(chat)
            })
            .into_any_element()
    }
}

impl Render for PlanningScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.project.is_none() {
            self.render_picker(cx)
        } else {
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .child(self.render_main(cx))
                .when(!self.context_hidden, |el| {
                    el.child(self.render_active_work(cx))
                })
                .into_any_element()
        };
        div().flex_1().min_h_0().min_w_0().flex().child(body)
    }
}
