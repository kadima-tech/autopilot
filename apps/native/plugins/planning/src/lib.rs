//! The Planning screen: one tabbed main panel for the project's PM and
//! breakout conversations (the primary row is Conversation, Breakouts,
//! Board, Notes and Memory; Decisions, History and Plan keep their records
//! and views but are no longer in the row), and a hideable panel of the work
//! in progress or waiting for review. The conversation is the shared chat over
//! `/api/chat/{planning|breakout}/:id`; sends, decisions, breakouts and the
//! autonomy policy use the routes the web's `PlanningWorkspace` uses.

mod board;
mod breakouts;
mod conversations;
mod deployments;
mod header;
mod in_flight;
mod mcps;
mod memory;
mod note;
mod plugin;
mod refinement;
mod tabs;
mod widgets;

pub use plugin::PlanningPlugin;

pub use widgets::breakout_card;
pub use in_flight::{AskPm, InFlightEvent, InFlightPanel};

use autopilot_chat::{
    ApiChatSource, ChatSource, ChatView, PolicyControl, Transcript, WidgetRegistry,
};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_kit::terminal_panel::TerminalPanel;
use autopilot_kit::verify_panel::VerifyPanel;
use autopilot_kit::OtherTabs;
use autopilot_plugin::ChatSlot;
use autopilot_shared::api::{ApiClient, Project, Workstream};
use autopilot_shared::design::ProjectTask;
use autopilot_shared::layout::WorkspaceConfig;
use autopilot_shared::memory::{MemoryDetail, MemorySearchResponse, WorkerMemoryContext};
use autopilot_shared::planning::{
    list_should_reload, open_decisions, BreakoutFilter, NoteFilter, PlanningConversation,
    PlanningDetail, PlanningOverview, PlanningTab, ProjectNote, ProjectNoteBody, AUTONOMY,
    AUTONOMY_HINT,
};
use autopilot_shared::project_mcps::is_mcps_hint;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::terminal::TerminalScope;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::{Banner, InputEvent, TextInput};
use gpui::{div, prelude::*, px, AnyElement, Context, Entity, EventEmitter, Subscription, Window};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

type Chat = Entity<ChatView<ApiChatSource>>;

/// A write the screen itself makes (the chat tracks its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Busy {
    Autonomy,
    Breakout,
    Refinement,
}

/// A read the screen loads on demand, kept per key (a project or a
/// conversation) so a stale answer never lands on another selection.
struct Loaded<T> {
    key: String,
    value: Option<T>,
    loading: bool,
    /// `value` is what was kept from an earlier read; fresh content is on its way.
    refreshing: bool,
    error: Option<String>,
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Self {
            key: String::new(),
            value: None,
            loading: false,
            refreshing: false,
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
    /// The project manager's conversation (or the external agents' one):
    /// what every tab's header and composer speak to. Never a breakout.
    chat: Option<(PlanningConversation, Chat)>,
    _chat_subs: Vec<Subscription>,
    /// The breakout open as a thread inside `chat`. Only the Conversation
    /// tab shows it; every other tab keeps the PM thread.
    thread: Option<(PlanningConversation, Chat)>,
    _thread_subs: Vec<Subscription>,
    creating: bool,
    tab: PlanningTab,
    /// One focus handle per primary tab, so the strip is keyboard-navigable.
    /// The tab row, as the layout orders it.
    tabs: Vec<PlanningTab>,
    tab_focus: Vec<gpui::FocusHandle>,
    /// The tabs other plugins contribute to the row.
    others: OtherTabs,
    /// The tab strip's horizontal scroll; the selected tab is kept in view.
    tabs_scroll: gpui::ScrollHandle,
    workstreams: Vec<Workstream>,
    tasks: Loaded<Vec<ProjectTask>>,
    tasks_read: screen::Coalesced,
    history: Loaded<PlanningDetail>,
    history_before: Option<i64>,
    notes: Loaded<Vec<ProjectNote>>,
    notes_read: screen::Coalesced,
    /// The Notes tab's search and status filter; both narrow the loaded list.
    notes_query: Entity<TextInput>,
    notes_filter: NoteFilter,
    /// The notes ticked for a bulk refine or delete.
    notes_selected: BTreeSet<String>,
    notes_archiving: bool,
    /// The editor pane holds a new, not yet created note.
    note_draft: bool,
    /// The title and body last saved (or read), so an edit is told from a fill.
    note_sent: (String, String),
    /// Counts edits; a pending save only runs if no edit came after it.
    note_edits: u64,
    /// The note opened in full, keyed by its id, and its editable fields.
    note_open: Loaded<ProjectNoteBody>,
    /// The open note in one field: the title on its first line, as a heading.
    note_editor: Entity<TextInput>,
    note_busy: bool,
    note_error: Option<String>,
    mcps: mcps::McpTab,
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
    /// New breakout is open as a dialog.
    breakout_dialog: bool,
    /// The Breakouts tab's search and status chip.
    breakout_search: Entity<TextInput>,
    breakout_filter: BreakoutFilter,
    board: board::BoardState,
    /// The note shown beside the open refinement session's conversation.
    refined_note: usize,
    /// The selected project, for its playbook: what a reviewer can run.
    project_record: Option<Project>,
    /// Run the tests, run the app and take a screenshot from a ticket.
    verify: Entity<VerifyPanel>,
    /// The Terminal tab: shells in each repository's main-branch checkout.
    terminal: Entity<TerminalPanel>,
    /// The initiatives beside the PM conversation.
    in_flight: Entity<InFlightPanel>,
    /// Each environment's deployment status and the release button, in the header.
    deployments: deployments::Deployments,
}

impl EventEmitter<ScreenEvent> for PlanningScreen {}

impl PlanningScreen {
    /// The open conversation's last turn, for the status bar.
    pub fn chat_turn(&self, cx: &gpui::App) -> Option<autopilot_shared::chat::ChatTurnState> {
        let (_, chat) = self.shown()?;
        chat.read(cx).source().read(cx).view().turn.clone()
    }

    /// The conversation the open tab shows and its composer sends to: the
    /// open breakout on the Breakouts tab, where it is a subview in place of
    /// the list, and the PM thread everywhere else.
    fn shown(&self) -> Option<&(PlanningConversation, Chat)> {
        match self.tab {
            PlanningTab::Breakouts => self.thread.as_ref().or(self.chat.as_ref()),
            _ => self.chat.as_ref(),
        }
    }

    pub fn new(
        client: ApiClient,
        links: LinkHandler,
        remembered: BTreeMap<String, String>,
        tab: PlanningTab,
        chat: ChatSlot,
        cx: &mut Context<Self>,
    ) -> Self {
        let registry = chat.build(widgets::set(), cx);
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
        let breakout_search =
            cx.new(|cx| TextInput::new("Search breakouts…", cx));
        cx.observe(&breakout_search, |_, _, cx| cx.notify()).detach();
        let note_editor = cx.new(|cx| {
            TextInput::new("Title", cx)
                .multiline(10_000)
                .min_rows(30)
                .heading_first_line()
                .bare()
        });
        cx.observe(&note_editor, |this, _, cx| this.note_edited(cx))
            .detach();
        let memory_query = cx.new(|cx| TextInput::new("Search project memory…", cx));
        let notes_query = cx.new(|cx| TextInput::new("Search notes…", cx));
        cx.observe(&notes_query, |_, _, cx| cx.notify()).detach();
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
        let board = board::BoardState::new(cx);
        let tabs = PlanningTab::PRIMARY.to_vec();
        let tab_focus = tabs.iter().map(|_| cx.focus_handle()).collect();
        let tabs_scroll = gpui::ScrollHandle::new();
        let verify = cx.new(|_| VerifyPanel::new(client.clone()));
        let terminal = cx.new(|cx| TerminalPanel::new(client.clone(), cx));
        let in_flight = cx.new(|_| InFlightPanel::new());
        let screen = cx.entity().downgrade();
        in_flight.update(cx, |panel, _| {
            panel.on_ask(Rc::new(move |draft, window, cx| {
                let _ = screen.update(cx, |screen, cx| screen.ask_pm(draft, window, cx));
            }))
        });
        cx.subscribe(&in_flight, |this, _, event: &InFlightEvent, cx| match event {
            InFlightEvent::SignOff(id) => this.sign_off_initiative(id.clone(), cx),
            InFlightEvent::OpenTask(id) => this.focus_task(id.clone(), cx),
            InFlightEvent::Retry => this.load(cx),
        })
        .detach();
        // Deployments change outside Autopilot too: read the status again now and then.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(deployments::REFRESH).await;
            if this.update(cx, |this, cx| this.load_deployments(cx)).is_err() {
                break;
            }
        })
        .detach();
        Self {
            in_flight,
            deployments: deployments::Deployments::default(),
            project_record: None,
            verify,
            terminal,
            client,
            links,
            registry,
            projects: Vec::new(),
            project: None,
            overview: None,
            loading: false,
            error: None,
            remembered,
            want: None,
            chat: None,
            _chat_subs: Vec::new(),
            thread: None,
            _thread_subs: Vec::new(),
            creating: false,
            tab,
            tabs,
            tab_focus,
            others: OtherTabs::default(),
            tabs_scroll,
            workstreams: Vec::new(),
            tasks: Loaded::default(),
            tasks_read: screen::Coalesced::default(),
            history: Loaded::default(),
            history_before: None,
            notes: Loaded::default(),
            notes_read: screen::Coalesced::default(),
            notes_query,
            notes_filter: NoteFilter::default(),
            notes_selected: BTreeSet::new(),
            notes_archiving: false,
            note_draft: false,
            note_sent: Default::default(),
            note_edits: 0,
            note_open: Loaded::default(),
            note_editor,
            note_busy: false,
            note_error: None,
            mcps: mcps::McpTab::new(cx),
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
            breakout_dialog: false,
            breakout_search,
            breakout_filter: BreakoutFilter::default(),
            board,
            refined_note: 0,
        }
    }

    pub fn remembered(&self) -> &BTreeMap<String, String> {
        &self.remembered
    }

    pub fn tab(&self) -> PlanningTab {
        self.tab
    }

    /// The tab row the layout asks for. A selected row tab that left it
    /// gives way to the first; a tab outside the row (History, Plan) stays.
    pub fn set_tabs(&mut self, tabs: Vec<PlanningTab>, cx: &mut Context<Self>) {
        if tabs == self.tabs || tabs.is_empty() {
            return;
        }
        let dropped = self.tabs.contains(&self.tab) && !tabs.contains(&self.tab);
        self.tabs = tabs;
        self.refocus(cx);
        if dropped {
            self.set_tab(self.tabs[0], cx);
        }
        cx.notify();
    }

    pub fn with_other_tabs(mut self, others: OtherTabs) -> Self {
        self.others = others;
        self
    }

    /// The tabs other plugins contribute, as the layout lists them.
    pub fn sync_other_tabs(&mut self, config: &WorkspaceConfig, cx: &mut Context<Self>) {
        if self.others.sync(config) {
            self.refocus(cx);
            cx.notify();
        }
    }

    /// One keyboard stop per tab in the row.
    fn refocus(&mut self, cx: &mut Context<Self>) {
        self.tab_focus = (0..self.tabs.len() + self.others.len())
            .map(|_| cx.focus_handle())
            .collect();
    }

    /// The projects for the picker and the selected project tab (`None` is
    /// All Work, where Planning asks for a project).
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
            self.in_flight.update(cx, |panel, cx| panel.set_loading(cx));
            self.chat = None;
            self._chat_subs.clear();
            self.close_thread();
            self.error = None;
            self.write_error = None;
            self.history = Loaded::default();
            self.notes = Loaded::default();
            self.note_open = Loaded::default();
            self.note_draft = false;
            self.notes_selected.clear();
            self.mcps.reset();
            self.memory = Loaded::default();
            self.memory_detail = Loaded::default();
            self.memory_contexts.clear();
            self.load(cx);
            self.load_tab(cx);
            self.load_deployments(cx);
        }
        cx.notify();
    }

    /// The selected project's record, for the playbook the ticket's checks read.
    pub fn set_project_record(&mut self, project: Option<Project>, cx: &mut Context<Self>) {
        self.project_record = project;
        cx.notify();
    }

    /// The snapshot's workstreams, for the active-work panel.
    pub fn set_workstreams(&mut self, workstreams: Vec<Workstream>, cx: &mut Context<Self>) {
        self.workstreams = workstreams;
        cx.notify();
    }

    pub fn on_stream(&mut self, message: &StreamMessage, cx: &mut Context<Self>) {
        self.others.on_stream(message, cx);
        for (_, chat) in self.chat.iter().chain(&self.thread) {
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
                // A ticket's status is what its initiative items show.
                self.load(cx);
                // A release started or reported, or an environment changed.
                if kind == "board" {
                    self.load_deployments(cx);
                }
                // A PM's save_mcp or remove_mcp, or a run's report of a server.
                if self.mcps_should_reload(is_mcps_hint(kind)) {
                    self.load_mcps(cx);
                }
            }
            StreamMessage::Other(kind)
                if kind == "notes"
                    && list_should_reload(
                        self.tab == PlanningTab::Notes,
                        self.project.is_some(),
                        self.project.as_deref() == Some(self.notes.key.as_str())
                            && self.notes.value.is_some(),
                        true,
                    ) =>
            {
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
        screen::query(
            &self.client,
            cx,
            move |client| client.planning(&id),
            move |this, result, stage, cx| {
                if stage.refreshing() && this.overview.is_some() {
                    return;
                }
                if !stage.refreshing() {
                    this.loading = false;
                }
                if this.project.as_deref() != Some(project.as_str()) {
                    return;
                }
                match result {
                    Ok(overview) => {
                        this.error = None;
                        let initiatives = overview.initiatives.clone();
                        this.in_flight
                            .update(cx, |panel, cx| panel.set_initiatives(initiatives, cx));
                        this.overview = Some(overview);
                        this.sync_transcript(cx);
                        let open = this
                            .thread
                            .as_ref()
                            .or(this.chat.as_ref())
                            .map(|(c, _)| c.id.clone());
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
                            None => {
                                this.chat = None;
                                this.close_thread();
                            }
                        }
                    }
                    Err(error) => {
                        this.in_flight.update(cx, |panel, cx| panel.set_failed(cx));
                        this.error = Some(error.to_string());
                    }
                }
            },
        );
    }

    /// "Ask PM": the outcome goes into the PM composer, in the conversation.
    fn ask_pm(&mut self, draft: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab != PlanningTab::Conversation {
            self.set_tab(PlanningTab::Conversation, cx);
        }
        if let Some((_, chat)) = &self.chat {
            chat.update(cx, |chat, cx| chat.set_draft(draft, window, cx));
        }
    }

    /// A person signs an initiative off; a refusal says what is still open.
    fn sign_off_initiative(&mut self, initiative: String, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        screen::fetch(
            &self.client,
            cx,
            move |client| client.sign_off_initiative(&project, &initiative),
            |this, result, cx| {
                let refusal = result.err().map(|error| error.to_string());
                this.in_flight.update(cx, |panel, cx| panel.signed(refusal, cx));
                this.load(cx);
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
                if list_should_reload(
                    true,
                    self.project.is_some(),
                    self.project.as_deref() == Some(self.notes.key.as_str())
                        && self.notes.value.is_some(),
                    false,
                ) =>
            {
                self.load_notes(cx);
            }
            PlanningTab::Mcps if self.mcps_should_reload(false) => self.load_mcps(cx),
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
        let seq = self.board.read_started();
        screen::query(
            &self.client,
            cx,
            |client| client.project_tasks(),
            move |this, result, stage, cx| {
                // Cached content only fills an empty view: it never replaces
                // what the screen holds, which may be newer after a write.
                if stage.refreshing() && this.tasks.value.is_some() {
                    return;
                }
                this.tasks.refreshing = stage.refreshing();
                if !stage.refreshing() && this.tasks_read.finish() {
                    this.load_tasks(cx);
                }
                match result {
                    Ok(tasks) => {
                        this.tasks.value = Some(this.board.reconcile(&tasks, seq));
                        this.tasks.error = None;
                        this.sync_references(cx);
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
        screen::query(
            &self.client,
            cx,
            move |client| client.planning_detail(&request, before),
            move |this, result, stage, _| {
                if this.history.key != id || this.history_before != before {
                    return;
                }
                if stage.refreshing() && this.history.value.is_some() {
                    return;
                }
                this.history.refreshing = stage.refreshing();
                this.history.loading = stage.refreshing();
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
        if !self.notes_read.start() {
            return;
        }
        self.notes.loading = true;
        let request = project.clone();
        screen::query(
            &self.client,
            cx,
            move |client| client.project_notes(&request),
            move |this, result, stage, cx| {
                let current = this.notes.key == project;
                if current && !(stage.refreshing() && this.notes.value.is_some()) {
                    this.notes.refreshing = stage.refreshing();
                    this.notes.loading = stage.refreshing();
                    match result {
                        Ok(notes) => {
                            this.notes_selected
                                .retain(|id| notes.iter().any(|note| &note.id == id));
                            // Like a notes app, the pane shows a note from the
                            // start: the newest open one until another is picked.
                            let first = notes
                                .iter()
                                .find(|note| note.is_open())
                                .map(|note| note.id.clone());
                            this.notes.value = Some(notes);
                            if this.note_open.key.is_empty() && !this.note_draft {
                                if let Some(first) = first {
                                    this.open_note(first, cx);
                                }
                            }
                            this.notes.error = None;
                        }
                        Err(error) => this.notes.error = Some(error.to_string()),
                    }
                }
                if !stage.refreshing() && this.notes_read.finish() {
                    this.load_notes(cx);
                }
            },
        );
    }

    /// The Notes tab, where a filed capture lands.
    pub fn show_pm(&mut self, conversation: Option<String>, cx: &mut Context<Self>) {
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
        self.set_tab(PlanningTab::Board, cx);
    }

    pub fn show_notes(&mut self, cx: &mut Context<Self>) {
        self.set_tab(PlanningTab::Notes, cx);
    }

    /// Show the contributed tab `reference`, when the layout lists it.
    pub fn show_other(&mut self, reference: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.others.open_reference(reference, window, cx) {
            cx.emit(ScreenEvent::Changed);
            cx.notify();
        }
    }

    /// The Board tab with `task`'s card marked, for a task reference click.
    pub fn focus_task(&mut self, task: String, cx: &mut Context<Self>) {
        self.board.focus(task);
        self.set_tab(PlanningTab::Board, cx);
    }

    fn set_tab(&mut self, tab: PlanningTab, cx: &mut Context<Self>) {
        self.others.close();
        if tab != self.tab {
            self.tab = tab;
            self.sync_transcript(cx);
            self.sync_references(cx);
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
        let policy = self.autonomy_control(cx);
        chat.update(cx, |chat, cx| {
            chat.set_transcript(transcript, cx);
            chat.set_policy(policy, cx);
        });
    }

    /// The autonomy switch for the composer; only the project manager's own
    /// thread has one.
    fn autonomy_control(&self, cx: &mut Context<Self>) -> Option<PolicyControl> {
        let (conversation, _) = self.chat.as_ref()?;
        let overview = self.overview.as_ref()?;
        if conversation.is_breakout() || conversation.is_external() {
            return None;
        }
        let screen = cx.entity().downgrade();
        Some(PolicyControl {
            labels: AUTONOMY.iter().map(|(_, label)| (*label).into()).collect(),
            tooltip: AUTONOMY_HINT.into(),
            selected: AUTONOMY
                .iter()
                .position(|(key, _)| Some(*key) == overview.autonomy()),
            on_select: Rc::new(move |ix, _, cx| {
                let Some((key, _)) = AUTONOMY.get(ix) else {
                    return;
                };
                screen
                    .update(cx, |this, cx| this.set_autonomy(key, cx))
                    .ok();
            }),
        })
    }

    fn project_name(&self) -> String {
        self.projects
            .iter()
            .find(|(id, _)| Some(id) == self.project.as_ref())
            .map(|(_, name)| name.clone())
            .unwrap_or_default()
    }

    /// The Terminal tab: a shell in the main branch of each of the project's
    /// repositories (its applications), never in a workstream's worktree.
    fn render_terminal(&self, cx: &mut Context<Self>) -> AnyElement {
        let scopes = self
            .project_record
            .iter()
            .flat_map(|project| &project.repositories)
            .map(|repository| {
                (
                    TerminalScope::Repository(repository.id.clone()),
                    repository.name.clone(),
                )
            })
            .collect();
        self.terminal.update(cx, |panel, cx| panel.show(scopes, cx));
        self.terminal.clone().into_any_element()
    }

    fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let chat = self.shown().map(|(_, chat)| chat.clone());
        let other = self.others.element();
        let refinement = self.refinement_session(cx).map(|(session, _)| session);
        let on_own_tab = other.is_none();
        let body: Option<AnyElement> = match self.tab {
            _ if !on_own_tab => other.map(IntoElement::into_any_element),
            PlanningTab::Conversation | PlanningTab::Decisions => {
                chat.is_none().then(|| self.render_no_conversation(cx))
            }
            PlanningTab::History => Some(self.render_history(cx)),
            // An open breakout is the tab's subview, in place of the list.
            PlanningTab::Breakouts if self.thread.is_some() => None,
            PlanningTab::Breakouts => Some(self.render_breakouts(cx)),
            PlanningTab::Notes => Some(self.render_notes(cx)),
            PlanningTab::Memory => Some(self.render_memory(cx)),
            PlanningTab::Mcps => Some(self.render_mcps(cx)),
            PlanningTab::Terminal => Some(self.render_terminal(cx)),
            PlanningTab::Board => Some(self.render_board(cx)),
            PlanningTab::Plan => Some(self.render_plan(cx)),
        };
        // New breakout shows its own refusal inside the dialog.
        let error = self
            .write_error
            .clone()
            .filter(|_| !self.breakout_dialog)
            .or_else(|| {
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
            .when_some(
                chat.filter(|_| on_own_tab && self.tab.keeps_composer()),
                |el, chat| match refinement.filter(|_| self.tab == PlanningTab::Breakouts) {
                    // A refinement session has its own arrangement: notes,
                    // conversation and drafts together.
                    Some(session) => el.child(self.render_refinement(session, chat, cx)),
                    None if self.tab == PlanningTab::Conversation => {
                        el.child(self.render_with_in_flight(chat))
                    }
                    None => el.child(chat),
                },
            )
            .children(self.render_breakout_dialog(cx))
            .children(self.render_follow_up_sheet(cx))
            .into_any_element()
    }
}

impl Render for PlanningScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.board.viewport_width = f32::from(window.viewport_size().width);
        let viewer = self.render_viewer(window, cx);
        let body = if self.project.is_none() {
            self.render_all_work(cx)
        } else {
            div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .child(self.render_main(cx))
                .into_any_element()
        };
        // Planning works on one project. The Head of Product, who
        // supervises every project, lives on the Projects screen.
        div().flex_1().min_h_0().min_w_0().flex().child(body).children(viewer)
    }
}
