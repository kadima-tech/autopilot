//! The engineering screen: workstream list + workstream detail.
//!
//! Data comes from the same endpoints and SSE stream the web workbench uses.
//! Every network call runs on GPUI's background executor; results are applied
//! on the UI thread through `WeakEntity::update`. Writes are `/api/commands`
//! calls; their effect arrives through the stream, never optimistically.

use crate::capture;
use crate::input::{InputEvent, TextInput};
use crate::ipc::{self, ShellInput};
use autopilot_shared::actions::{self, ActionContext, ActionKind, Command};
use autopilot_shared::api::{
    ApiClient, ApiResult, ChangeRequest, Diff, EventPage, Project, Provider, Snapshot, StoredEvent,
    Workstream,
};
use autopilot_shared::present::{
    self, merge_events, parse_patch, timeline, DiffLineKind, ParsedDiff, RowKind, TimelineRow, Tone,
};
use autopilot_shared::stream::{self, LiveStream, LiveUpdate, StreamMessage};
use autopilot_shared::surface::{
    Implementation, Route, Screen, ShellToSurface, SurfaceToShell, TestInput, ViewState,
    TEST_INPUT_ENV,
};
use autopilot_shared::theme::{self, DARK, MONO_FONT, UI_FONT};
use futures::channel::mpsc::{unbounded, UnboundedSender};
use futures::StreamExt;
use gpui::{
    actions, div, prelude::*, px, rgb, uniform_list, AnyElement, ClickEvent, Context, ElementId,
    Entity, FocusHandle, Focusable, FontWeight, Rgba, ScrollHandle, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window,
};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

actions!(
    engineering,
    [
        SelectNext,
        SelectPrevious,
        ShowActivity,
        ShowChanges,
        OpenInWeb,
        FocusList
    ]
);

const EVENT_PAGE: u32 = 500;
const ROW_HEIGHT: f32 = 60.0;
const DIFF_ROW_HEIGHT: f32 = 19.0;
const MAX_ANSWER_CHARS: usize = 6000;

pub struct Options {
    pub api: String,
    pub token: Option<String>,
    pub workstream: Option<String>,
    pub hosted: bool,
    pub capture: Option<(PathBuf, Duration, bool)>,
    pub show_changes: Option<bool>,
    pub state: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Activity,
    Changes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Connection {
    Connecting,
    Live,
    Reconnecting(String),
}

enum DiffState {
    Idle,
    Loading,
    Loaded {
        diff: Rc<Diff>,
        parsed: Rc<ParsedDiff>,
    },
    Failed(String),
}

struct Detail {
    workstream_id: String,
    events: Vec<StoredEvent>,
    rows: Vec<TimelineRow>,
    has_more: bool,
    loading_events: bool,
    events_error: Option<String>,
    diff: DiffState,
    diff_stale: bool,
    /// The detail's own `/change` read of a linked PR/MR.
    change: Option<ChangeRequest>,
    change_error: Option<String>,
    /// The write in flight (its button key); one at a time per workstream.
    busy: Option<String>,
    action_error: Option<String>,
    action_note: Option<String>,
    /// The question the composer is answering, from an attention item.
    answering: Option<String>,
}

impl Detail {
    fn new(workstream_id: String) -> Self {
        Self {
            workstream_id,
            events: Vec::new(),
            rows: Vec::new(),
            has_more: false,
            loading_events: true,
            events_error: None,
            diff: DiffState::Idle,
            diff_stale: false,
            change: None,
            change_error: None,
            busy: None,
            action_error: None,
            action_note: None,
            answering: None,
        }
    }

    fn rebuild(&mut self) {
        self.rows = timeline(&self.events);
    }
}

enum Inbound {
    Live(LiveUpdate),
    Shell(ShellInput),
}

pub struct EngineeringView {
    client: ApiClient,
    hosted: bool,
    test_input: bool,
    state_path: Option<PathBuf>,
    workstreams: Vec<Workstream>,
    projects: HashMap<String, Project>,
    providers: Vec<Provider>,
    composer: Entity<TextInput>,
    loaded: bool,
    load_error: Option<String>,
    selected: Option<String>,
    pending_selection: Option<String>,
    detail: Option<Detail>,
    tab: Tab,
    connection: Connection,
    focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
    timeline_scroll: ScrollHandle,
    diff_scroll: UniformListScrollHandle,
    inbound: UnboundedSender<Inbound>,
    stream: Option<LiveStream>,
}

impl EngineeringView {
    pub fn new(options: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (inbound, mut receiver) = unbounded::<Inbound>();
        let focus = cx.focus_handle();
        window.focus(&focus);

        cx.spawn_in(window, async move |this, cx| {
            while let Some(message) = receiver.next().await {
                let keep_going = this
                    .update_in(cx, |this, window, cx| {
                        this.handle_inbound(message, window, cx)
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        if options.hosted {
            let sender = inbound.clone();
            ipc::listen(move |input| {
                let _ = sender.unbounded_send(Inbound::Shell(input));
            });
        }

        // Relative times ("3m ago") need a periodic repaint even when idle.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(30))
                .await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        })
        .detach();

        if let Some((path, delay, exit)) = options.capture {
            cx.spawn_in(window, async move |_, cx| {
                cx.background_executor().timer(delay).await;
                let _ = cx.update(|window, cx| {
                    match capture::capture_window(window, &path) {
                        Ok(()) => eprintln!("[native] captured {}", path.display()),
                        Err(error) => eprintln!("[native] capture failed: {error}"),
                    }
                    if exit {
                        cx.quit();
                    }
                });
            })
            .detach();
        }

        let saved = options
            .state
            .as_deref()
            .map(ViewState::load)
            .unwrap_or_default();
        let show_changes = options
            .show_changes
            .unwrap_or(saved.tab.as_deref() == Some("changes"));
        let composer = cx.new(|cx| TextInput::new("Message the agent…", cx));
        cx.subscribe(&composer, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Submit { now } => this.send_message(*now, cx),
        })
        .detach();

        let mut view = Self {
            client: ApiClient::new(options.api).with_token(options.token),
            hosted: options.hosted,
            test_input: options.hosted && std::env::var(TEST_INPUT_ENV).as_deref() == Ok("1"),
            state_path: options.state,
            workstreams: Vec::new(),
            projects: HashMap::new(),
            providers: Vec::new(),
            composer,
            loaded: false,
            load_error: None,
            selected: None,
            pending_selection: options.workstream.or(saved.workstream_id),
            detail: None,
            tab: if show_changes {
                Tab::Changes
            } else {
                Tab::Activity
            },
            connection: Connection::Connecting,
            focus,
            list_scroll: UniformListScrollHandle::new(),
            timeline_scroll: ScrollHandle::new(),
            diff_scroll: UniformListScrollHandle::new(),
            inbound,
            stream: None,
        };
        view.load_snapshot(cx);
        view.load_providers(cx);
        view
    }

    /* ---------------------------------------------------------------- */
    /* Writes                                                            */
    /* ---------------------------------------------------------------- */

    /// Providers decide whether "Open pull request" is offered. A failed read
    /// leaves the list empty, which only hides that action.
    fn load_providers(&mut self, cx: &mut Context<Self>) {
        self.fetch(
            cx,
            |client| client.providers(),
            |this, result, cx| {
                if let Ok(providers) = result {
                    this.providers = providers;
                    this.load_change(cx);
                }
            },
        );
    }

    fn load_change(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.selected_workstream() else {
            return;
        };
        let linked = ws.pr_url.is_some() || ws.pr_number.is_some();
        if !linked || !matches!(ws.status.as_str(), "ready_to_merge" | "ready_for_review") {
            return;
        }
        let id = ws.id.clone();
        let request_id = id.clone();
        self.fetch(
            cx,
            move |client| client.change_request(&request_id),
            move |this, result, _| {
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                match result {
                    Ok(change) => {
                        detail.change = change;
                        detail.change_error = None;
                    }
                    Err(error) => detail.change_error = Some(error.to_string()),
                }
            },
        );
    }

    /// Send one command for the selected workstream and report the outcome
    /// inline. `key` names the button that shows the pending state.
    fn run_command(&mut self, key: impl Into<String>, command: Command, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if detail.busy.is_some() {
            return;
        }
        detail.busy = Some(key.into());
        detail.action_error = None;
        detail.action_note = None;
        let id = detail.workstream_id.clone();
        let Command {
            kind,
            payload,
            fallback_error,
        } = command;
        cx.notify();
        self.fetch(
            cx,
            move |client| client.command(kind, payload),
            move |this, result, cx| {
                let ws = this.workstreams.iter().find(|ws| ws.id == id).cloned();
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                detail.busy = None;
                match result {
                    Ok(response) if response.ok => {
                        let merged = detail.change.as_ref().is_some_and(|c| c.merged);
                        detail.action_note = ws.as_ref().and_then(|ws| {
                            let noun = actions::change_noun(ws.pr_provider.as_deref());
                            actions::success_note(kind, response.result.as_ref(), ws, noun, merged)
                        });
                        if kind == "workstream.message" {
                            detail.answering = None;
                            this.composer.update(cx, |input, cx| input.clear(cx));
                        }
                        if matches!(
                            kind,
                            "workstream.markReady"
                                | "workstream.openChange"
                                | "workstream.integrate"
                        ) {
                            this.load_change(cx);
                        }
                    }
                    Ok(response) => {
                        detail.action_error = Some(response.error.unwrap_or(fallback_error));
                        if kind == "workstream.integrate" {
                            this.load_change(cx);
                        }
                    }
                    Err(error) => detail.action_error = Some(error.to_string()),
                }
            },
        );
    }

    fn send_message(&mut self, interrupt: bool, cx: &mut Context<Self>) {
        let Some(ws) = self.selected_workstream() else {
            return;
        };
        let text = self.composer.read(cx).text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let interrupt = interrupt && ws.run_active();
        let command = Command::message(&ws.id, &text, interrupt);
        self.run_command(if interrupt { "send-now" } else { "send" }, command, cx);
    }

    fn primary(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.selected_workstream().cloned() else {
            return;
        };
        let Some(action) = self.primary_action(&ws) else {
            return;
        };
        if action.disabled {
            if let Some(detail) = self.detail.as_mut() {
                detail.action_error = action.title;
            }
            cx.notify();
            return;
        }
        let noun = actions::change_noun(ws.pr_provider.as_deref());
        match Command::for_action(action.kind, &ws, noun) {
            Some(command) => self.run_command("primary", command, cx),
            None => {
                if let Some(detail) = self.detail.as_mut() {
                    detail.action_error = Some(match action.kind {
                        ActionKind::Approve => "The approval is no longer available.".to_owned(),
                        _ => "There is no run for this action.".to_owned(),
                    });
                }
                cx.notify();
            }
        }
    }

    fn primary_action(&self, ws: &Workstream) -> Option<actions::PrimaryAction> {
        let detail = self.detail.as_ref().filter(|d| d.workstream_id == ws.id);
        let context = ActionContext::new(
            ws,
            self.projects.get(&ws.project_id),
            &self.providers,
            detail.and_then(|d| d.change.as_ref()),
            detail.and_then(|d| d.change_error.as_deref()),
        );
        actions::primary_action(&context)
    }

    /* ---------------------------------------------------------------- */
    /* Data                                                              */
    /* ---------------------------------------------------------------- */

    fn fetch<T: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        request: impl FnOnce(ApiClient) -> ApiResult<T> + Send + 'static,
        apply: impl FnOnce(&mut Self, ApiResult<T>, &mut Context<Self>) + 'static,
    ) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { request(client) })
                .await;
            let _ = this.update(cx, |this, cx| {
                apply(this, result, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn load_snapshot(&mut self, cx: &mut Context<Self>) {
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
                    this.load_error = Some(error.to_string());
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
        self.loaded = true;
        self.load_error = None;
        self.projects = snapshot
            .projects
            .into_iter()
            .map(|project| (project.id.clone(), project))
            .collect();
        self.workstreams = snapshot.workstreams;
        self.sort();
        let wanted = self
            .pending_selection
            .take()
            .or_else(|| self.selected.clone())
            .filter(|id| self.workstreams.iter().any(|ws| &ws.id == id))
            .or_else(|| self.workstreams.first().map(|ws| ws.id.clone()));
        if let Some(id) = wanted {
            if self.selected.as_deref() != Some(id.as_str()) {
                self.select(id, cx);
            }
        }
    }

    fn sort(&mut self) {
        self.workstreams
            .sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    }

    /// An archived workstream leaves the list, except the selected one, which
    /// stays (marked archived) so it can be restored from the detail.
    fn upsert(&mut self, workstream: Workstream, cx: &mut Context<Self>) {
        let selected = self.selected.as_deref() == Some(workstream.id.as_str());
        if workstream.archived && !selected {
            self.workstreams.retain(|ws| ws.id != workstream.id);
            return;
        }
        let review_changed = match self
            .workstreams
            .iter_mut()
            .find(|ws| ws.id == workstream.id)
        {
            Some(existing) => {
                let changed =
                    existing.status != workstream.status || existing.pr_url != workstream.pr_url;
                *existing = workstream;
                changed
            }
            None => {
                self.workstreams.push(workstream);
                true
            }
        };
        self.sort();
        if selected && review_changed {
            self.load_change(cx);
        }
    }

    fn selected_workstream(&self) -> Option<&Workstream> {
        let id = self.selected.as_deref()?;
        self.workstreams.iter().find(|ws| ws.id == id)
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(id.as_str()) {
            return;
        }
        if let Some(ix) = self.workstreams.iter().position(|ws| ws.id == id) {
            self.list_scroll.scroll_to_item(ix, ScrollStrategy::Top);
        }
        self.workstreams.retain(|ws| !ws.archived || ws.id == id);
        self.selected = Some(id.clone());
        self.detail = Some(Detail::new(id.clone()));
        self.composer.update(cx, |input, cx| input.clear(cx));
        self.load_events(id, None, cx);
        if self.tab == Tab::Changes {
            self.load_diff(cx);
        }
        self.load_change(cx);
        self.save_state();
        cx.notify();
    }

    fn save_state(&self) {
        let Some(path) = &self.state_path else {
            return;
        };
        let state = ViewState {
            workstream_id: self.selected.clone(),
            tab: Some(
                match self.tab {
                    Tab::Activity => "activity",
                    Tab::Changes => "changes",
                }
                .to_owned(),
            ),
        };
        if let Err(error) = state.save(path) {
            eprintln!("[native] could not save {}: {error}", path.display());
        }
    }

    fn load_events(&mut self, id: String, before: Option<i64>, cx: &mut Context<Self>) {
        let request_id = id.clone();
        self.fetch(
            cx,
            move |client| client.workstream_events(&request_id, before, EVENT_PAGE),
            move |this, result: ApiResult<EventPage>, _cx| {
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                detail.loading_events = false;
                match result {
                    Ok(page) => {
                        if before.is_none() || page.has_more {
                            detail.has_more = page.has_more;
                        } else {
                            detail.has_more = false;
                        }
                        merge_events(&mut detail.events, page.events);
                        detail.rebuild();
                        detail.events_error = None;
                        if before.is_none() {
                            this.timeline_scroll.scroll_to_bottom();
                        }
                    }
                    Err(error) => detail.events_error = Some(error.to_string()),
                }
            },
        );
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        let Some(oldest) = detail.events.first().map(|event| event.seq) else {
            return;
        };
        detail.loading_events = true;
        let id = detail.workstream_id.clone();
        self.load_events(id, Some(oldest), cx);
    }

    fn load_diff(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if matches!(detail.diff, DiffState::Loading) {
            return;
        }
        detail.diff = DiffState::Loading;
        detail.diff_stale = false;
        let id = detail.workstream_id.clone();
        let request_id = id.clone();
        self.fetch(
            cx,
            move |client| client.workstream_diff(&request_id),
            move |this, result, _cx| {
                let Some(detail) = this.detail.as_mut().filter(|d| d.workstream_id == id) else {
                    return;
                };
                detail.diff = match result {
                    Ok(diff) => {
                        let parsed = Rc::new(parse_patch(&diff.patch));
                        DiffState::Loaded {
                            diff: Rc::new(diff),
                            parsed,
                        }
                    }
                    Err(error) => DiffState::Failed(error.to_string()),
                };
            },
        );
    }

    fn timeline_at_bottom(&self) -> bool {
        let offset = self.timeline_scroll.offset();
        let max = self.timeline_scroll.max_offset();
        (-offset.y) >= max.height - px(24.)
    }

    fn apply_event(&mut self, event: StoredEvent, cx: &mut Context<Self>) {
        let follow = self.timeline_at_bottom();
        let tab = self.tab;
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if event.workstream_id.as_deref() != Some(detail.workstream_id.as_str()) {
            return;
        }
        let touches_diff = matches!(
            event.kind.as_str(),
            "file.changed" | "git.commit" | "run.completed" | "workstream.integrated"
        );
        merge_events(&mut detail.events, [event]);
        detail.rebuild();
        if follow {
            self.timeline_scroll.scroll_to_bottom();
        }
        if touches_diff {
            detail.diff_stale = true;
            if tab == Tab::Changes {
                self.load_diff(cx);
            }
        }
    }

    fn handle_inbound(
        &mut self,
        message: Inbound,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match message {
            Inbound::Live(LiveUpdate::Connected) => self.connection = Connection::Live,
            Inbound::Live(LiveUpdate::Disconnected(error)) => {
                self.connection = Connection::Reconnecting(error)
            }
            Inbound::Live(LiveUpdate::Message(message)) => match message {
                StreamMessage::Snapshot(snapshot) => self.apply_snapshot(*snapshot, cx),
                StreamMessage::Workstream(workstream) => self.upsert(*workstream, cx),
                StreamMessage::Event(event) => self.apply_event(*event, cx),
                StreamMessage::Other(_) => return true,
            },
            Inbound::Shell(ShellInput::Message(ShellToSurface::Show { route })) => {
                if let Some(id) = route.workstream_id {
                    if self.loaded {
                        self.select(id, cx);
                    } else {
                        self.pending_selection = Some(id);
                    }
                }
                window.activate_window();
                cx.activate(true);
            }
            Inbound::Shell(ShellInput::Message(ShellToSurface::Hide)) => window.minimize_window(),
            Inbound::Shell(ShellInput::Message(ShellToSurface::TestInput { input })) => {
                if self.test_input {
                    dispatch_test_input(input, window, cx);
                }
            }
            Inbound::Shell(ShellInput::Message(ShellToSurface::Capture { path })) => {
                match capture::capture_window(window, std::path::Path::new(&path)) {
                    Ok(()) => eprintln!("[native] captured {path}"),
                    Err(error) => eprintln!("[native] capture failed: {error}"),
                }
            }
            Inbound::Shell(ShellInput::Message(ShellToSurface::Quit))
            | Inbound::Shell(ShellInput::Gone) => {
                cx.quit();
                return false;
            }
        }
        cx.notify();
        true
    }

    /* ---------------------------------------------------------------- */
    /* Actions                                                           */
    /* ---------------------------------------------------------------- */

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.workstreams.is_empty() {
            return;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|id| self.workstreams.iter().position(|ws| &ws.id == id));
        let next = match current {
            Some(ix) => {
                (ix as isize + delta).clamp(0, self.workstreams.len() as isize - 1) as usize
            }
            None => 0,
        };
        let id = self.workstreams[next].id.clone();
        self.select(id, cx);
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(1, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(-1, cx);
    }

    fn show_activity(&mut self, _: &ShowActivity, _: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(Tab::Activity, cx);
    }

    fn show_changes(&mut self, _: &ShowChanges, _: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(Tab::Changes, cx);
    }

    fn open_in_web_action(&mut self, _: &OpenInWeb, _: &mut Window, _: &mut Context<Self>) {
        self.open_in_web();
    }

    fn focus_list(&mut self, _: &FocusList, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        cx.notify();
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.save_state();
        if tab == Tab::Changes {
            let needs = self.detail.as_ref().is_some_and(|d| {
                matches!(d.diff, DiffState::Idle | DiffState::Failed(_)) || d.diff_stale
            });
            if needs {
                self.load_diff(cx);
            }
        }
        cx.notify();
    }

    /// Hand the selected workstream to the web workbench for interactions the
    /// native view does not implement yet (approve, reply, terminal, merge…).
    fn open_in_web(&self) {
        if !self.hosted {
            eprintln!("[native] open in web needs the desktop shell (run via `pnpm app`)");
            return;
        }
        let route = match &self.selected {
            Some(id) => Route::workstream(id.clone()),
            None => Route::screen(Screen::Engineering),
        };
        ipc::send(&SurfaceToShell::Navigate {
            route,
            implementation: Some(Implementation::Web),
        });
    }

    /* ---------------------------------------------------------------- */
    /* Rendering                                                         */
    /* ---------------------------------------------------------------- */

    fn render_list_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let ws = &self.workstreams[ix];
        let selected = self.selected.as_deref() == Some(ws.id.as_str());
        let id = ws.id.clone();
        let now = present::now_seconds();
        let project = self
            .projects
            .get(&ws.project_id)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| "—".to_owned());

        let mut meta = div()
            .flex()
            .gap(px(5.))
            .text_size(px(11.))
            .text_color(c(DARK.faint))
            .overflow_hidden()
            .whitespace_nowrap()
            .child(project)
            .child("·")
            .child(ws.model_label().unwrap_or_else(|| "—".to_owned()))
            .child("·")
            .child(present::relative_time(&ws.updated_at, now));
        if ws.stats.files_changed > 0 {
            meta = meta
                .child("·")
                .child(format!("{} files", ws.stats.files_changed))
                .child(
                    div()
                        .text_color(c(DARK.green))
                        .child(format!("+{}", ws.stats.additions)),
                )
                .child(
                    div()
                        .text_color(c(DARK.red))
                        .child(format!("−{}", ws.stats.deletions)),
                );
        }

        let content = div()
            .flex_1()
            .min_w_0()
            .px(px(12.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(pill(&ws.status, present::status_label(&ws.status)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(13.))
                            .child(ws.title.clone()),
                    )
                    .when(ws.source.as_deref() == Some("conductor"), |row| {
                        row.child(tag("conductor"))
                    })
                    .when(!ws.attentions.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .min_w(px(18.))
                                .px(px(5.))
                                .rounded(px(9.))
                                .bg(c(0x3a2614))
                                .text_color(c(DARK.amber))
                                .text_size(px(10.5))
                                .flex()
                                .justify_center()
                                .child(ws.attentions.len().to_string()),
                        )
                    }),
            )
            .child(meta);

        div()
            .id(ix)
            .w_full()
            .h(px(ROW_HEIGHT))
            .flex()
            .border_b_1()
            .border_color(c(DARK.line_soft))
            .when(selected, |row| row.bg(c(DARK.panel_3)))
            .when(!selected, |row| row.hover(|row| row.bg(c(DARK.panel_2))))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.select(id.clone(), cx)))
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .when(selected, |stripe| stripe.bg(c(DARK.accent))),
            )
            .child(content)
            .into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.workstreams.len();
        let (dot, label) = match &self.connection {
            Connection::Live => (DARK.green, "live".to_owned()),
            Connection::Connecting => (DARK.faint, "connecting".to_owned()),
            Connection::Reconnecting(_) => (DARK.amber, "reconnecting".to_owned()),
        };
        let body: AnyElement = if !self.loaded {
            empty_note(match &self.load_error {
                Some(error) => format!("Waiting for the control plane…\n{error}"),
                None => "Loading workstreams…".to_owned(),
            })
        } else if count == 0 {
            empty_note("No workstreams yet.\nCreate one from the web workbench (⌘N).".to_owned())
        } else {
            uniform_list(
                "workstreams",
                count,
                cx.processor(|this, range: Range<usize>, _window, cx| {
                    range
                        .map(|ix| this.render_list_row(ix, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(self.list_scroll.clone())
            .flex_1()
            .into_any_element()
        };

        div()
            .w(px(360.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(DARK.panel))
            .border_r_1()
            .border_color(c(DARK.line))
            .child(
                // Room for the traffic lights of the transparent titlebar.
                div()
                    .h(px(42.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .pl(px(84.))
                    .pr(px(14.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(c(DARK.line))
                    .text_size(px(12.))
                    .text_color(c(DARK.dim))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(DARK.text))
                            .child("All work"),
                    )
                    .child(div().flex_1())
                    .child(div().size(px(6.)).rounded(px(3.)).bg(c(dot)))
                    .child(label)
                    .child(div().text_color(c(DARK.faint)).child(count.to_string())),
            )
            .child(body)
    }

    fn render_detail_head(&self, ws: &Workstream, cx: &mut Context<Self>) -> impl IntoElement {
        let mut sub = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(c(DARK.dim))
            .child(pill(&ws.status, present::status_label(&ws.status)))
            .when(ws.archived, |el| el.child(pill("archived", "Archived")))
            .child(mono(ws.branch.clone()));
        if let Some(session) = present::session_label(ws) {
            sub = sub.child(session);
        }
        if ws.stats.files_changed > 0 {
            sub = sub.child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(format!("{} files", ws.stats.files_changed))
                    .child(
                        div()
                            .text_color(c(DARK.green))
                            .child(format!("+{}", ws.stats.additions)),
                    )
                    .child(
                        div()
                            .text_color(c(DARK.red))
                            .child(format!("−{}", ws.stats.deletions)),
                    ),
            );
        }
        let tests = ws.stats.tests_passed + ws.stats.tests_failed;
        if tests > 0 {
            let failed = if ws.stats.tests_failed > 0 {
                format!(", {} failed", ws.stats.tests_failed)
            } else {
                String::new()
            };
            sub = sub.child(format!("{} passed{failed}", ws.stats.tests_passed));
        }
        if let Some(number) = ws.pr_number {
            sub = sub.child(
                div()
                    .text_color(c(DARK.accent))
                    .child(format!("PR #{number}")),
            );
        }

        let tab_button = |label: &'static str, tab: Tab, cx: &mut Context<Self>| {
            let active = self.tab == tab;
            div()
                .id(label)
                .px(px(10.))
                .py(px(7.))
                .text_size(px(12.))
                .cursor_pointer()
                .border_b_2()
                .when(active, |el| {
                    el.border_color(c(DARK.accent)).text_color(c(DARK.text))
                })
                .when(!active, |el| {
                    el.border_color(c(DARK.bg))
                        .text_color(c(DARK.dim))
                        .hover(|el| el.text_color(c(DARK.text)))
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_tab(tab, cx)))
                .child(label)
        };

        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(20.))
            .pt(px(12.))
            .border_b_1()
            .border_color(c(DARK.line))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(ws.title.clone()),
                            )
                            .child(sub),
                    )
                    .child(self.render_head_actions(ws, cx)),
            )
            .when(
                !ws.objective.trim().is_empty() && ws.objective.trim() != ws.title.trim(),
                |el| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .text_color(c(DARK.dim))
                            .line_clamp(3)
                            .child(ws.objective.trim().to_owned()),
                    )
                },
            )
            .when(!ws.archived, |el| {
                el.children(
                    ws.attentions
                        .iter()
                        .map(|item| self.render_attention(ws, item, cx)),
                )
            })
            .children(self.render_action_status())
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(tab_button("Activity", Tab::Activity, cx))
                    .child(tab_button("Changes", Tab::Changes, cx)),
            )
    }

    fn render_head_actions(&self, ws: &Workstream, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.detail.as_ref().and_then(|d| d.busy.clone());
        let idle = busy.is_none();
        let primary = self.primary_action(ws).map(|action| {
            let pending = busy.as_deref() == Some("primary");
            let variant = match action.kind {
                ActionKind::Cancel => Variant::Plain,
                _ => Variant::Primary,
            };
            styled_button(
                "primary-action",
                pending_label(&action.label, pending),
                variant,
                idle && !action.disabled,
            )
            // Clicking a disabled action explains why, like the web's banner.
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.primary(cx)))
        });
        let archived = ws.archived;
        let archive_label = if archived { "Restore" } else { "Archive" };
        let id = ws.id.clone();
        div()
            .flex()
            .flex_none()
            .gap(px(6.))
            .children(primary)
            .child(
                styled_button(
                    "archive",
                    pending_label(archive_label, busy.as_deref() == Some("archive")),
                    Variant::Plain,
                    idle,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.run_command("archive", Command::archive(&id, !archived), cx)
                })),
            )
            .child(
                button("Open in web", self.hosted)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.open_in_web())),
            )
    }

    /// Pending, refused and confirmed writes, under the header.
    fn render_action_status(&self) -> Option<AnyElement> {
        let detail = self.detail.as_ref()?;
        if let Some(error) = &detail.action_error {
            return Some(
                div()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(DARK.radius_px))
                    .bg(c(0x241314))
                    .border_1()
                    .border_color(c(0x3d2220))
                    .text_color(c(0xffb3a6))
                    .text_size(px(12.))
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        let text = match (&detail.busy, &detail.action_note) {
            (Some(_), _) => "Sending to the control plane…".to_owned(),
            (None, Some(note)) => note.clone(),
            (None, None) => return None,
        };
        Some(
            div()
                .text_size(px(12.))
                .text_color(c(DARK.dim))
                .child(text)
                .into_any_element(),
        )
    }

    fn render_attention(
        &self,
        ws: &Workstream,
        item: &autopilot_shared::api::Attention,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let urgent = item.severity == "urgent";
        let busy = self.detail.as_ref().and_then(|d| d.busy.clone());
        let idle = busy.is_none();
        let is = |key: &str| busy.as_deref() == Some(key);
        let mut buttons: Vec<AnyElement> = Vec::new();
        match (item.kind.as_str(), item.approval_id.clone()) {
            ("approval", Some(approval)) => {
                let (approve_key, deny_key) =
                    (format!("approve:{}", item.id), format!("deny:{}", item.id));
                let (approval_a, approve_key_a) = (approval.clone(), approve_key.clone());
                buttons.push(
                    styled_button(
                        SharedString::from(approve_key.clone()),
                        pending_label("Approve", is(&approve_key)),
                        Variant::Primary,
                        idle,
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.run_command(
                            approve_key_a.clone(),
                            Command::resolve_approval(&approval_a, true),
                            cx,
                        )
                    }))
                    .into_any_element(),
                );
                let deny_key_a = deny_key.clone();
                buttons.push(
                    styled_button(
                        SharedString::from(deny_key.clone()),
                        pending_label("Deny", is(&deny_key)),
                        Variant::Danger,
                        idle,
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.run_command(
                            deny_key_a.clone(),
                            Command::resolve_approval(&approval, false),
                            cx,
                        )
                    }))
                    .into_any_element(),
                );
            }
            _ if item.action == "retry" && ws.latest_run.is_some() => {
                let run = ws
                    .latest_run
                    .as_ref()
                    .map(|r| r.id.clone())
                    .unwrap_or_default();
                let key = format!("retry:{}", item.id);
                let key_a = key.clone();
                buttons.push(
                    styled_button(
                        SharedString::from(key.clone()),
                        pending_label("Retry", is(&key)),
                        Variant::Plain,
                        idle,
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.run_command(key_a.clone(), Command::retry(&run), cx)
                    }))
                    .into_any_element(),
                );
            }
            _ if item.action == "answer" || item.kind == "clarification" => {
                let prompt = item.title.clone();
                buttons.push(
                    styled_button(
                        SharedString::from(format!("answer:{}", item.id)),
                        "Answer",
                        Variant::Primary,
                        true,
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.tab = Tab::Activity;
                        if let Some(detail) = this.detail.as_mut() {
                            detail.answering = Some(prompt.clone());
                        }
                        window.focus(&this.composer.focus_handle(cx));
                        cx.notify();
                    }))
                    .into_any_element(),
                );
            }
            _ => buttons.push(
                div()
                    .text_color(c(DARK.faint))
                    .child(format!("{} in web", item.action))
                    .into_any_element(),
            ),
        }

        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(DARK.radius_px))
            .bg(c(0x1f1a12))
            .border_1()
            .border_color(c(if urgent { 0x5a2a20 } else { 0x4a3a22 }))
            .text_size(px(12.))
            .child(
                div()
                    .flex_none()
                    .text_color(c(if urgent { DARK.red } else { DARK.amber }))
                    .child(item.kind.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(item.title.clone())
                    .when(!item.detail.is_empty(), |el| {
                        el.child(
                            div()
                                .text_color(c(DARK.dim))
                                .line_clamp(2)
                                .child(item.detail.clone()),
                        )
                    }),
            )
            .child(div().flex_none().flex().gap(px(6.)).children(buttons))
            .into_any_element()
    }

    fn render_timeline(&self, detail: &Detail, cx: &mut Context<Self>) -> AnyElement {
        if detail.rows.is_empty() {
            let text = if detail.loading_events {
                "Loading activity…".to_owned()
            } else if let Some(error) = &detail.events_error {
                format!("Could not load activity: {error}")
            } else {
                "No activity yet.".to_owned()
            };
            return empty_note(text);
        }
        let older = detail.has_more.then(|| {
            div().flex().justify_center().py(px(6.)).child(
                button(
                    if detail.loading_events {
                        "Loading…"
                    } else {
                        "Load older events"
                    },
                    true,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.load_older(cx))),
            )
        });
        div()
            .id("timeline")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.timeline_scroll)
            .px(px(20.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(older)
            .children(detail.rows.iter().map(timeline_row))
            .into_any_element()
    }

    fn render_changes(&self, detail: &Detail) -> AnyElement {
        let (diff, parsed) = match &detail.diff {
            DiffState::Idle | DiffState::Loading => {
                return empty_note("Loading changes…".to_owned())
            }
            DiffState::Failed(error) => {
                return empty_note(format!("Could not load the diff: {error}"))
            }
            DiffState::Loaded { diff, parsed } => (diff.clone(), parsed.clone()),
        };
        if let Some(error) = diff.error.clone() {
            return empty_note(error);
        }
        if diff.patch.trim().is_empty() {
            return empty_note(
                diff.note
                    .clone()
                    .unwrap_or_else(|| "No changes on this branch yet.".to_owned()),
            );
        }

        let summary = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .py(px(8.))
            .border_b_1()
            .border_color(c(DARK.line_soft))
            .text_size(px(12.))
            .text_color(c(DARK.dim))
            .child(format!(
                "{} files",
                diff.files.max(parsed.files.len() as i64)
            ))
            .child(
                div()
                    .text_color(c(DARK.green))
                    .child(format!("+{}", diff.additions)),
            )
            .child(
                div()
                    .text_color(c(DARK.red))
                    .child(format!("−{}", diff.deletions)),
            )
            .when_some(
                diff.base.clone().zip(diff.head.clone()),
                |el, (base, head)| el.child(mono(format!("{base} … {head}"))),
            )
            .when(!diff.commits.is_empty(), |el| {
                el.child(format!("{} commits", diff.commits.len()))
            })
            .when(detail.diff_stale, |el| {
                el.child(div().text_color(c(DARK.amber)).child("updating…"))
            });

        let lines = parsed.clone();
        let list = uniform_list(
            "diff",
            parsed.lines.len(),
            move |range: Range<usize>, _window, _cx| {
                range.map(|ix| diff_row(&lines, ix)).collect::<Vec<_>>()
            },
        )
        .track_scroll(self.diff_scroll.clone())
        .flex_1();

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(summary)
            .child(list)
            .into_any_element()
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let (Some(ws), Some(detail)) = (self.selected_workstream(), self.detail.as_ref()) else {
            return empty_note(if self.loaded {
                "Select a workstream.".to_owned()
            } else {
                "Connecting to the control plane…".to_owned()
            });
        };
        let ws = ws.clone();
        let body = match self.tab {
            Tab::Activity => self.render_timeline(detail, cx),
            Tab::Changes => self.render_changes(detail),
        };
        let composer =
            (self.tab == Tab::Activity && !ws.archived).then(|| self.render_composer(&ws, cx));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_detail_head(&ws, cx))
            .child(body)
            .children(composer)
            .into_any_element()
    }

    fn render_composer(&self, ws: &Workstream, cx: &mut Context<Self>) -> AnyElement {
        let run_active = ws.run_active();
        let busy = self.detail.as_ref().and_then(|d| d.busy.clone());
        let idle = busy.is_none();
        let has_text = !self.composer.read(cx).text().trim().is_empty();
        let send_label = if run_active { "Queue" } else { "Send" };
        let placeholder = match self.detail.as_ref().and_then(|d| d.answering.clone()) {
            Some(question) => format!("Answer: {question}"),
            None if run_active => "Steer this run — sent when the current turn ends…".to_owned(),
            None => "Message the agent…".to_owned(),
        };
        self.composer.update(cx, |input, cx| {
            if input.placeholder() != placeholder {
                input.set_placeholder(placeholder);
                cx.notify();
            }
        });
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .py(px(10.))
            .border_t_1()
            .border_color(c(DARK.line))
            .bg(c(DARK.panel))
            .child(self.composer.clone())
            .when(run_active, |el| {
                el.child(
                    styled_button(
                        "send-now",
                        pending_label("Send now", busy.as_deref() == Some("send-now")),
                        Variant::Plain,
                        idle && has_text,
                    )
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.send_message(true, cx)),
                    ),
                )
            })
            .child(
                styled_button(
                    "send",
                    if busy.as_deref() == Some("send") {
                        "Sending…".to_owned()
                    } else {
                        send_label.to_owned()
                    },
                    Variant::Primary,
                    idle && has_text,
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send_message(false, cx))),
            )
            .into_any_element()
    }
}

impl Render for EngineeringView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let footer = div()
            .h(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .border_t_1()
            .border_color(c(DARK.line))
            .bg(c(DARK.panel))
            .text_size(px(11.))
            .text_color(c(DARK.faint))
            .child("Engineering · native preview")
            .child(div().flex_1())
            .when_some(
                match &self.connection {
                    Connection::Reconnecting(error) => Some(error.clone()),
                    _ => None,
                },
                |el, error| el.child(div().text_color(c(DARK.amber)).child(error)),
            )
            .child(mono(self.client.base().to_owned()));

        div()
            .key_context("Engineering")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::show_activity))
            .on_action(cx.listener(Self::show_changes))
            .on_action(cx.listener(Self::open_in_web_action))
            .on_action(cx.listener(Self::focus_list))
            .size_full()
            .flex()
            .flex_col()
            .bg(c(DARK.bg))
            .text_color(c(DARK.text))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_list(cx))
                    .child(self.render_detail(cx)),
            )
            .child(footer)
    }
}

/// Keystrokes go through GPUI's dispatch (after this update); clicks are
/// real NSEvents sent from a later main-thread task.
fn dispatch_test_input(input: TestInput, window: &mut Window, cx: &mut Context<EngineeringView>) {
    if let TestInput::Click { x, y } = input {
        match capture::content_view(window) {
            Ok(view) => cx
                .spawn(async move |_, _| {
                    if let Err(error) = capture::click(view, x as f64, y as f64) {
                        eprintln!("[native] test click failed: {error}");
                    }
                })
                .detach(),
            Err(error) => eprintln!("[native] test click failed: {error}"),
        }
        return;
    }
    window.defer(cx, move |window, cx| type_test_input(input, window, cx));
}

fn type_test_input(input: TestInput, window: &mut Window, cx: &mut gpui::App) {
    match input {
        TestInput::Click { .. } => {}
        TestInput::Text { text } => {
            for ch in text.chars() {
                let key = if ch == ' ' {
                    "space".to_owned()
                } else {
                    ch.to_string()
                };
                if let Ok(mut keystroke) = gpui::Keystroke::parse(&key) {
                    keystroke.key_char = Some(ch.to_string());
                    window.dispatch_keystroke(keystroke, cx);
                }
            }
        }
        TestInput::Keys { keys } => {
            for key in keys.split_whitespace() {
                if let Ok(keystroke) = gpui::Keystroke::parse(key) {
                    window.dispatch_keystroke(keystroke, cx);
                }
            }
        }
    }
}

/* -------------------------------------------------------------------- */
/* Small elements                                                        */
/* -------------------------------------------------------------------- */

fn c(hex: u32) -> Rgba {
    rgb(hex)
}

fn tone(tone: Tone) -> u32 {
    match tone {
        Tone::Normal => DARK.text,
        Tone::Faint => DARK.faint,
        Tone::Green => DARK.green,
        Tone::Red => DARK.red,
        Tone::Amber => DARK.amber,
        Tone::Accent => DARK.accent,
    }
}

fn pill(status: &str, label: &str) -> impl IntoElement {
    let colors = theme::pill(status, &DARK);
    div()
        .flex_none()
        .px(px(7.))
        .rounded(px(20.))
        .border_1()
        .border_color(c(colors.border))
        .text_color(c(colors.fg))
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .when_some(colors.bg, |el, bg| el.bg(c(bg)))
        .child(label.to_owned())
}

fn tag(label: &str) -> impl IntoElement {
    div()
        .flex_none()
        .px(px(5.))
        .rounded(px(3.))
        .bg(c(DARK.panel_3))
        .text_color(c(DARK.dim))
        .text_size(px(10.))
        .child(label.to_owned())
}

fn mono(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .font_family(MONO_FONT)
        .text_size(px(11.5))
        .child(text.into())
}

fn button(label: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    styled_button(label, label, Variant::Plain, enabled)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Variant {
    Plain,
    Primary,
    Danger,
}

/// `.btn` / `.btn.primary` / `.btn.danger` from the web stylesheet. A
/// disabled button keeps its shape and dims, so the layout does not jump while
/// a command is pending.
fn styled_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    variant: Variant,
    enabled: bool,
) -> gpui::Stateful<gpui::Div> {
    let (bg, border, fg, hover_bg) = match variant {
        Variant::Plain => (DARK.panel_2, DARK.line, DARK.text, DARK.panel_3),
        Variant::Primary => (DARK.accent, DARK.accent, 0x0c0d0f, 0x86a9f7),
        Variant::Danger => (0x241314, 0x4a2723, 0xffb3a6, 0x2e1718),
    };
    div()
        .id(id.into())
        .flex_none()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(DARK.radius_px))
        .border_1()
        .border_color(c(border))
        .bg(c(bg))
        .text_color(c(fg))
        .text_size(px(12.))
        .font_weight(if variant == Variant::Primary {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .when(enabled, |el| {
            el.cursor_pointer().hover(move |el| el.bg(c(hover_bg)))
        })
        .when(!enabled, |el| el.opacity(0.55))
        .child(label.into())
}

/// The label of a button whose command may be pending.
fn pending_label(label: &str, busy: bool) -> String {
    if busy {
        format!("{label}…")
    } else {
        label.to_owned()
    }
}

fn empty_note(text: String) -> AnyElement {
    div()
        .flex_1()
        .p(px(20.))
        .text_size(px(12.))
        .text_color(c(DARK.faint))
        .children(
            text.lines()
                .map(|line| div().child(line.to_owned()))
                .collect::<Vec<_>>(),
        )
        .into_any_element()
}

fn clipped(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max).collect();
    cut.push_str("\n… (open in web for the full message)");
    cut
}

fn timeline_row(row: &TimelineRow) -> AnyElement {
    let clock = div()
        .flex_none()
        .w(px(40.))
        .pt(px(1.))
        .font_family(MONO_FONT)
        .text_size(px(10.5))
        .text_color(c(DARK.faint))
        .child(row.clock.clone());

    let body: AnyElement = match row.kind {
        RowKind::Prompt => div()
            .flex_1()
            .min_w_0()
            .px(px(12.))
            .py(px(8.))
            .rounded(px(DARK.radius_px))
            .bg(c(DARK.panel_2))
            .border_1()
            .border_color(c(DARK.line))
            .children(paragraphs(&clipped(&row.text, MAX_ANSWER_CHARS)))
            .into_any_element(),
        RowKind::Answer => div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .line_height(px(19.))
            .children(paragraphs(&clipped(&row.text, MAX_ANSWER_CHARS)))
            .into_any_element(),
        RowKind::Activity => div()
            .flex_1()
            .min_w_0()
            .flex()
            .gap(px(8.))
            .text_size(px(12.))
            .text_color(c(tone(row.tone)))
            .child(div().flex_none().child(format!("› {}", row.text)))
            .when_some(row.detail.clone(), |el, detail| {
                el.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c(DARK.faint))
                        .child(detail),
                )
            })
            .into_any_element(),
        RowKind::Line => div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(c(tone(row.tone)))
            .child(if row.mono {
                mono(row.text.clone()).into_any_element()
            } else {
                div().child(row.text.clone()).into_any_element()
            })
            .when_some(row.detail.clone(), |el, detail| {
                el.child(div().text_color(c(DARK.dim)).child(mono(detail)))
            })
            .into_any_element(),
    };

    div()
        .flex()
        .gap(px(10.))
        .child(clock)
        .child(body)
        .into_any_element()
}

fn paragraphs(text: &str) -> Vec<AnyElement> {
    text.split("\n\n")
        .filter(|block| !block.trim().is_empty())
        .map(|block| {
            let code = block.trim_start().starts_with("```");
            let block = block.trim().trim_matches('`').to_owned();
            if code {
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(4.))
                    .bg(c(DARK.panel))
                    .font_family(MONO_FONT)
                    .text_size(px(11.5))
                    .child(block)
                    .into_any_element()
            } else {
                div().child(block).into_any_element()
            }
        })
        .collect()
}

fn diff_row(parsed: &ParsedDiff, ix: usize) -> AnyElement {
    let line = &parsed.lines[ix];
    let number = |value: Option<u32>| value.map(|n| n.to_string()).unwrap_or_default();
    let (bg, fg, sign) = match line.kind {
        DiffLineKind::Add => (Some(0x12261a), 0xb8e6c0, "+"),
        DiffLineKind::Remove => (Some(0x2a1517), 0xf2b8ae, "−"),
        DiffLineKind::Hunk => (Some(0x141a26), DARK.accent, ""),
        DiffLineKind::FileHeader => (Some(DARK.panel_2), DARK.text, ""),
        DiffLineKind::Meta => (None, DARK.faint, ""),
        DiffLineKind::Context => (None, DARK.dim, " "),
    };
    let gutter = |text: String| {
        div()
            .flex_none()
            .w(px(44.))
            .pr(px(6.))
            .flex()
            .justify_end()
            .text_color(c(DARK.faint))
            .child(text)
    };
    let row = div()
        .id(ix)
        .w_full()
        .h(px(DIFF_ROW_HEIGHT))
        .flex()
        .items_center()
        .font_family(MONO_FONT)
        .text_size(px(11.5))
        .whitespace_nowrap()
        .overflow_hidden()
        .when_some(bg, |el, bg| el.bg(c(bg)));
    match line.kind {
        DiffLineKind::FileHeader => row
            .px(px(12.))
            .border_t_1()
            .border_color(c(DARK.line))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(c(fg))
            .child(line.text.clone())
            .when_some(
                parsed.files.iter().find(|file| file.first_line == ix),
                |el, file| {
                    el.child(div().flex_1())
                        .child(
                            div()
                                .pl(px(12.))
                                .text_color(c(DARK.green))
                                .child(format!("+{}", file.additions)),
                        )
                        .child(
                            div()
                                .pl(px(6.))
                                .text_color(c(DARK.red))
                                .child(format!("−{}", file.deletions)),
                        )
                },
            )
            .into_any_element(),
        _ => row
            .child(gutter(number(line.old)))
            .child(gutter(number(line.new)))
            .child(div().flex_none().w(px(14.)).text_color(c(fg)).child(sign))
            .child(
                div()
                    .text_color(c(fg))
                    .child(line.text.replace('\t', "    ")),
            )
            .into_any_element(),
    }
}
