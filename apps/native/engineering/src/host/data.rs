//! The host's data: the snapshot, the live stream and control channel, the
//! workspace configuration and the state file.

use super::AppWindow;
use crate::control::ControlInput;
use crate::desktop;
use crate::shell::Connection;
use autopilot_plugin::{intents, HostRequest, Intent, Workspace};
use autopilot_shared::api::{ApiClient, ApiResult, Snapshot};
use autopilot_shared::attention;
use autopilot_shared::layout::WorkspaceConfig;
use autopilot_shared::present::{workstreams, ProjectScope};
use autopilot_shared::stream::{self, LiveUpdate, StreamMessage};
use autopilot_shared::surface::{Control, ViewId, ViewState};
use autopilot_ui::harness;
use autopilot_shared::bug_report::FailingCall;
use gpui::{App, Context, Window};
use std::time::Duration;

/// Runtimes and harnesses change rarely and have no stream message of their own.
const MACHINES_POLL: Duration = Duration::from_secs(30);

pub(super) enum Inbound {
    Live(LiveUpdate),
    Control(ControlInput),
    /// A view's request, run on the host's turn with the window at hand.
    Host(HostRequest),
    /// A task reference was clicked in some chat.
    OpenTask(String),
    /// A board reference was clicked in some chat.
    OpenBoard,
    /// A workstream reference was clicked in some chat.
    OpenWorkstream(String),
    /// A layout queued reference ids it could not name.
    LookUpReferences,
    /// A resolved workstream, run, action or note reference was clicked.
    OpenReference(Box<autopilot_shared::refs::Reference>),
    /// "Report" on a failed call in some chat.
    ReportCall(Box<FailingCall>),
    /// The workspace configuration the control plane served.
    Config(Box<WorkspaceConfig>),
    /// A project's workflow, read.
    Workflow(String, Box<autopilot_shared::projects::workflow::ProjectWorkflow>),
    /// Show where the selected tab opens (after its project tab closed).
    ScopeStart,
}

impl AppWindow {
    pub(super) fn app<'a>(&self, cx: &'a App) -> &'a Workspace {
        self.workspace.read(cx)
    }

    fn sync_attention(&mut self, cx: &App) {
        let change = self
            .attention
            .update(attention::collect(&self.app(cx).workstreams));
        desktop::apply(&change);
    }

    pub(super) fn fetch<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        request: impl FnOnce(ApiClient) -> ApiResult<T> + Send + 'static,
        apply: impl FnOnce(&mut Self, ApiResult<T>, &mut Context<Self>) + 'static,
    ) {
        autopilot_kit::screen::fetch(&self.client, cx, request, apply);
    }

    pub(super) fn load_snapshot(&mut self, cx: &mut Context<Self>) {
        // Paint what the last run left before the network answers; the fresh
        // snapshot below replaces it in place.
        if !self.app(cx).loaded {
            if let Some((cached, age)) = self.client.cached_snapshot() {
                self.apply_snapshot(cached, cx);
                // Until the fresh snapshot lands, the bar says how old what is on screen is.
                self.connection = Connection::Cached(autopilot_shared::present::age_in_words(age.as_secs() as i64));
            }
        }
        self.fetch(
            cx,
            |client| client.snapshot(),
            |this, result, cx| match result {
                Ok(snapshot) => {
                    let cursor = snapshot.cursor;
                    this.apply_snapshot(snapshot, cx);
                    this.start_stream(cursor);
                }
                Err(error) => {
                    this.connection = Connection::Offline(error.to_string());
                    // Retry: the shell can launch the view before the API is up.
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_secs(2)).await;
                        let _ = this.update(cx, |this, cx| this.load_snapshot(cx));
                    })
                    .detach();
                }
            },
        );
    }

    /// The installed plugins and the layout. A failed read keeps the layout
    /// on show; the next `workspace` hint or reconnect reads it again.
    pub(super) fn load_workspace(&mut self, cx: &mut Context<Self>) {
        self.fetch(
            cx,
            |client| client.workspace(),
            |this, result, _| {
                // Applied on the host's turn: a changed layout may need a
                // view created, which takes the window.
                if let Ok(config) = result {
                    let _ = this
                        .inbound
                        .unbounded_send(Inbound::Config(Box::new(config.usable())));
                }
            },
        );
    }

    /// Providers decide whether "Open pull request" is offered. A failed read
    /// leaves the list empty, which only hides that action.
    pub(super) fn load_providers(&mut self, cx: &mut Context<Self>) {
        self.fetch(
            cx,
            |client| client.providers(),
            |this, result, cx| {
                if let Ok(providers) = result {
                    this.workspace.update(cx, |app, cx| {
                        app.providers = providers;
                        cx.notify();
                    });
                }
            },
        );
    }

    pub(super) fn load_machines(&mut self, cx: &mut Context<Self>) {
        self.catalog.update(cx, |catalog, cx| catalog.reload(cx));
    }

    pub(super) fn poll_machines(&mut self, cx: &mut Context<Self>) {
        self.load_machines(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MACHINES_POLL).await;
            let _ = this.update(cx, |this, cx| this.poll_machines(cx));
        })
        .detach();
    }

    fn start_stream(&mut self, cursor: i64) {
        if self.stream.is_some() {
            return;
        }
        let sender = self.inbound.clone();
        self.stream = Some(stream::subscribe(&self.client, cursor, move |update| {
            let _ = sender.unbounded_send(Inbound::Live(update));
        }));
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        if matches!(self.connection, Connection::Offline(_) | Connection::Cached(_)) {
            self.connection = Connection::Connecting;
        }
        self.cursor = self.cursor.max(snapshot.cursor);
        // A project removed from the catalog loses its tab; the selected tab
        // falls back to All Work. A project selected from an older state file
        // opens here so the scope always has a tab.
        let mut changed = self.open.retain_known(&snapshot.projects);
        let mut scope = self.app(cx).scope.clone();
        if let Some(id) = scope.project_id().map(str::to_owned) {
            if snapshot.projects.iter().any(|project| project.id == id) {
                changed |= self.open.open(id);
            } else {
                scope = ProjectScope::All;
                changed = true;
            }
        }
        let message = StreamMessage::Snapshot(Box::new(snapshot.clone()));
        self.workspace.update(cx, |app, cx| {
            app.loaded = true;
            app.runtimes = snapshot.runtimes;
            app.projects = snapshot.projects;
            app.workstreams = workstreams::merge_snapshot(&app.workstreams, snapshot.workstreams);
            app.scope = scope;
            cx.notify();
        });
        if changed {
            self.save_state(cx);
        }
        self.sync_attention(cx);
        self.sync_shell(cx);
        self.sync_capture_projects(cx);
        self.forward(&message, cx);
    }

    /// Hand a live message to every view the window has created.
    fn forward(&self, message: &StreamMessage, cx: &mut App) {
        for open in self.views.values() {
            open.view.on_stream(message, cx);
        }
    }

    pub(super) fn save_state(&mut self, cx: &App) {
        let state = self.current_state(cx);
        self.saved = state;
        let Some(path) = &self.state_path else {
            return;
        };
        if let Err(error) = self.saved.save(path) {
            eprintln!("[native] could not save {}: {error}", path.display());
        }
    }

    /// What the window shows now, as the state file records it. A view not
    /// created this session keeps what it saved last.
    fn current_state(&self, cx: &App) -> ViewState {
        let app = self.app(cx);
        let mut views = self.saved.views.clone();
        for (id, open) in &self.views {
            views.insert(id.clone(), open.view.state(cx));
        }
        ViewState {
            project_id: app.scope.project_id().map(str::to_owned),
            open_projects: self.open.ids().to_vec(),
            screen: Some(ViewId::new(&self.active)),
            project_views: self.project_views.clone(),
            views,
            workspace: Some(app.config.clone()),
            voice: self.voice.read(cx).settings().clone(),
            panel_sizes: autopilot_ui::resizable::sizes(cx),
        }
    }

    pub(super) fn handle_inbound(
        &mut self,
        message: Inbound,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match message {
            Inbound::Live(LiveUpdate::Connected) => {
                self.connection = Connection::Live;
                self.capture.update(cx, |capture, cx| capture.refresh(cx));
                self.load_workspace(cx);
            }
            Inbound::Live(LiveUpdate::Disconnected(error)) => {
                self.connection = Connection::Reconnecting(error)
            }
            Inbound::Live(LiveUpdate::Message(message)) => match message {
                StreamMessage::Snapshot(snapshot) => self.apply_snapshot(*snapshot, cx),
                StreamMessage::Workstream(workstream) => {
                    let update = (*workstream).clone();
                    self.workspace.update(cx, |app, cx| {
                        workstreams::upsert(&mut app.workstreams, update, None);
                        cx.notify();
                    });
                    self.sync_attention(cx);
                    self.forward(&StreamMessage::Workstream(workstream), cx);
                }
                StreamMessage::Event(event) => {
                    self.cursor = self.cursor.max(event.seq);
                    self.forward(&StreamMessage::Event(event), cx);
                }
                message => {
                    match &message {
                        StreamMessage::Other(kind) if kind == "projects" => {
                            self.load_snapshot(cx);
                            self.load_tasks(cx);
                            if let Some(project) = self.app(cx).scope.project_id().map(str::to_owned) {
                                self.load_workflow(&project, cx);
                            }
                        }
                        StreamMessage::Other(kind) if kind == "board" => self.load_tasks(cx),
                        StreamMessage::Other(kind) if kind == "runtime" => self.load_machines(cx),
                        StreamMessage::Other(kind) if kind == "workspace" => {
                            // Which harnesses are offered follows the plugins in effect.
                            self.load_machines(cx);
                            self.load_workspace(cx)
                        }
                        _ => {}
                    }
                    self.capture
                        .update(cx, |capture, cx| capture.on_stream(&message, cx));
                    self.voice
                        .update(cx, |voice, cx| voice.on_stream(&message, cx));
                    self.forward(&message, cx);
                    return true;
                }
            },
            Inbound::Control(ControlInput::Message(Control::Show { route })) => {
                self.show_route(route, window, cx)
            }
            Inbound::Control(ControlInput::Message(Control::Hide)) => window.minimize_window(),
            Inbound::Control(ControlInput::Message(Control::TestInput { input })) => {
                if self.test_input {
                    harness::dispatch(input, window, cx);
                }
            }
            Inbound::Control(ControlInput::Message(Control::Capture { path })) => {
                harness::capture_to(path.into(), window, cx);
            }
            Inbound::Control(ControlInput::Message(Control::Quit))
            | Inbound::Control(ControlInput::Gone) => {
                cx.quit();
                return false;
            }
            Inbound::Host(request) => self.on_request(request, window, cx),
            Inbound::OpenTask(id) => self.open_task(&id, None, window, cx),
            Inbound::OpenBoard => {
                self.dispatch(Intent::new(intents::BOARD_OPEN), window, cx);
            }
            Inbound::OpenWorkstream(id) => {
                self.dispatch(
                    Intent::new(intents::WORKSTREAM_OPEN).with("id", id),
                    window,
                    cx,
                );
            }
            Inbound::LookUpReferences => self.look_up_references(cx),
            Inbound::OpenReference(reference) => self.open_reference(&reference, window, cx),
            Inbound::ReportCall(call) => self.report_bug(Some(*call), window, cx),
            Inbound::Config(config) => self.set_config(*config, window, cx),
            Inbound::Workflow(project, workflow) => self.apply_workflow(project, *workflow, window, cx),
            Inbound::ScopeStart => self.show_scope_start(window, cx),
        }
        cx.notify();
        true
    }
}
