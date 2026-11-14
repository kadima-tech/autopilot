//! The Planning screen: one tabbed main panel for the project's PM and
//! breakout conversations (Conversation, Decisions, History, Breakouts,
//! Notes, the full Board and the Plan), and a hideable panel of the work in
//! progress or waiting for review. The conversation is the shared chat over
//! `/api/chat/{planning|breakout}/:id`; sends, decisions, breakouts and the
//! autonomy policy use the routes the web's `PlanningWorkspace` uses.

mod backend;
mod board;
mod conversations;
mod header;
mod memory;
mod supervisor;
mod tabs;
mod widgets;

pub use widgets::breakout_card;

use crate::screen::{self, ScreenEvent};
use autopilot_chat::{ApiChatSource, ChatSource, ChatView, Transcript, WidgetRegistry};
use autopilot_shared::api::{ApiClient, Workstream};
use autopilot_shared::design::ProjectTask;
use autopilot_shared::memory::{MemoryDetail, MemorySearchResponse, WorkerMemoryContext};
use autopilot_shared::planning::{
    open_decisions, PlanningConversation, PlanningDetail, PlanningOverview, PlanningTab,
    PlanningTarget, ProjectNote,
};
use autopilot_shared::stream::StreamMessage;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::{Banner, InputEvent, TextInput};
use gpui::{div, prelude::*, px, AnyElement, Context, Entity, EventEmitter, Subscription, Window};
use std::collections::BTreeMap;
use std::rc::Rc;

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
    supervisor: Entity<supervisor::SupervisorScreen>,
    supervisor_open: bool,
    pm_group_open: bool,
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
    tasks_read: screen::Coalesced,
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
        if self.supervisor_open || self.project.is_none() {
            return self.supervisor.read(cx).turn(cx);
        }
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
        let memory_correction =
            cx.new(|cx| TextInput::new("Correct the statement…", cx).multiline(4));
        let memory_reason = cx.new(|cx| TextInput::new("Why is this correction needed?", cx));
        let memory_share = cx.new(|cx| TextInput::new("Project id to share with", cx));
        cx.subscribe(&memory_query, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Submit { .. }) {
                this.load_memory(cx);
            }
        })
        .detach();
        let supervisor =
            cx.new(|cx| supervisor::SupervisorScreen::new(client.clone(), links.clone(), cx));
        cx.subscribe(&supervisor, |_, _, event: &ScreenEvent, cx| {
            cx.emit(event.clone())
        })
        .detach();
        let board = board::BoardState::new(cx);
        Self {
            supervisor,
            supervisor_open: true,
            pm_group_open: true,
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
            tasks_read: screen::Coalesced::default(),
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
            self.supervisor_open = project.is_none();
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
        self.supervisor
            .update(cx, |screen, cx| screen.on_stream(message, cx));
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
        if !self.tasks_read.start() {
            return;
        }
        screen::fetch(
            &self.client,
            cx,
            |client| client.project_tasks(),
            |this, result, cx| {
                if this.tasks_read.finish() {
                    this.load_tasks(cx);
                }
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

    /// The Notes tab, where a filed capture lands.
    pub fn show_pm(&mut self, conversation: Option<String>, cx: &mut Context<Self>) {
        self.supervisor_open = false;
        self.want = conversation.clone();
        self.set_tab(PlanningTab::Conversation, cx);
        if let Some(id) = conversation.filter(|id| self.conversation(id).is_some()) {
            self.open_conversation(id, cx);
            self.want = None;
        } else {
            self.load(cx);
        }
    }

    pub fn show_board(&mut self, cx: &mut Context<Self>) {
        self.supervisor_open = false;
        self.set_tab(PlanningTab::Board, cx);
    }

    pub fn show_notes(&mut self, cx: &mut Context<Self>) {
        self.set_tab(PlanningTab::Notes, cx);
    }

    /// The Board tab with `task`'s card marked, for a task reference click.
    pub fn focus_task(&mut self, task: String, cx: &mut Context<Self>) {
        self.board.focus(task);
        self.set_tab(PlanningTab::Board, cx);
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

    fn project_name(&self) -> String {
        self.projects
            .iter()
            .find(|(id, _)| Some(id) == self.project.as_ref())
            .map(|(_, name)| name.clone())
            .unwrap_or_default()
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
        let body = if self.supervisor_open || self.project.is_none() {
            self.supervisor.clone().into_any_element()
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
        let rows = self
            .projects
            .iter()
            .map(|(_, name)| crate::shell::sidebar::Row {
                title: name.clone().into(),
                sub: "Project manager".into(),
                dot: None,
            })
            .collect();
        let ids: Vec<String> = self.projects.iter().map(|(id, _)| id.clone()).collect();
        let owner = cx.entity().downgrade();
        let toggle = owner.clone();
        let managers = crate::shell::sidebar::RowGroup {
            key: "supervisor-project-managers".into(),
            label: "Project managers".into(),
            rows: Rc::new(rows),
            open: self.pm_group_open,
            first: true,
            attention: false,
            selected: (!self.supervisor_open)
                .then(|| {
                    self.projects
                        .iter()
                        .position(|(id, _)| Some(id) == self.project.as_ref())
                })
                .flatten(),
            empty: "No projects yet".into(),
        }
        .render(
            move |open, _, cx| {
                let _ = toggle.update(cx, |this, cx| {
                    this.pm_group_open = open;
                    cx.notify();
                });
            },
            move |ix, _, cx| {
                if let Some(id) = ids.get(ix) {
                    let _ = owner.update(cx, |this, cx| {
                        this.supervisor_open = false;
                        this.tab = PlanningTab::Conversation;
                        if this.project.as_ref() == Some(id) {
                            this.sync_transcript(cx);
                            cx.notify();
                        } else {
                            cx.emit(ScreenEvent::PickProject(id.clone()));
                        }
                    });
                }
            },
        );
        let head = div()
            .p(px(12.))
            .child(
                autopilot_ui::Button::new("head-of-product", "Head of Product · All projects")
                    .when(self.supervisor_open, |button| button.primary())
                    .full_width()
                    .on_click(cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                        this.supervisor_open = true;
                        cx.notify();
                    })),
            )
            .into_any_element();
        let sidebar = screen::list_column(head, vec![managers]);
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .child(sidebar)
            .child(body)
    }
}
