//! The engineering screen: workstream list + workstream detail.
//!
//! Data comes from the same endpoints and SSE stream the web workbench uses.
//! Every network call runs on GPUI's background executor; results are applied
//! on the UI thread through `WeakEntity::update`. Writes are `/api/commands`
//! calls; their effect arrives through the stream, never optimistically.

use crate::chat_source::WorkstreamChatSource;
use crate::ipc::{self, ShellInput};
use crate::widgets;
use autopilot_chat::{chat_view, ChatView, WidgetRegistry};
use autopilot_shared::actions::{self, ActionContext, ActionKind, Command};
use autopilot_shared::api::{
    ApiClient, ApiResult, ChangeRequest, Diff, Project, Provider, Snapshot, StoredEvent, Workstream,
};
use autopilot_shared::present::{self, parse_patch, DiffLineKind, ParsedDiff};
use autopilot_shared::stream::{self, LiveStream, LiveUpdate, StreamMessage};
use autopilot_shared::surface::{
    Implementation, Route, Screen, ShellToSurface, SurfaceToShell, ViewState, TEST_INPUT_ENV,
};
use autopilot_ui::list::{self, SelectNext, SelectPrevious};
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, theme, MONO_FONT, UI_FONT};
use autopilot_ui::{
    harness, mono, Banner, Button, ButtonVariant, Count, CountTone, DotTone, EmptyNote, Panel,
    Pill, SelectableList, StatusDot, Tabs, Tag,
};
use futures::channel::mpsc::{unbounded, UnboundedSender};
use futures::StreamExt;
use gpui::{
    actions, div, prelude::*, px, uniform_list, AnyElement, App, ClickEvent, Context, Entity,
    FocusHandle, FontWeight, ScrollStrategy, UniformListScrollHandle, Window,
};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

actions!(
    engineering,
    [ShowActivity, ShowChanges, OpenInWeb, FocusList]
);

const ROW_HEIGHT: f32 = 60.0;
const DIFF_ROW_HEIGHT: f32 = 19.0;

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
    chat: Entity<ChatView<WorkstreamChatSource>>,
    diff: DiffState,
    diff_stale: bool,
    /// The detail's own `/change` read of a linked PR/MR.
    change: Option<ChangeRequest>,
    change_error: Option<String>,
    /// The write in flight (its button key); one at a time per workstream.
    busy: Option<String>,
    action_error: Option<String>,
    action_note: Option<String>,
}

impl Detail {
    fn new(workstream_id: String, chat: Entity<ChatView<WorkstreamChatSource>>) -> Self {
        Self {
            workstream_id,
            chat,
            diff: DiffState::Idle,
            diff_stale: false,
            change: None,
            change_error: None,
            busy: None,
            action_error: None,
            action_note: None,
        }
    }

    fn source(&self, cx: &App) -> Entity<WorkstreamChatSource> {
        self.chat.read(cx).source().clone()
    }
}

enum Inbound {
    Live(LiveUpdate),
    Shell(ShellInput),
}

pub struct EngineeringView {
    client: ApiClient,
    hosted: bool,
    links: LinkHandler,
    test_input: bool,
    state_path: Option<PathBuf>,
    workstreams: Vec<Workstream>,
    projects: HashMap<String, Project>,
    providers: Vec<Provider>,
    registry: Rc<WidgetRegistry>,
    loaded: bool,
    load_error: Option<String>,
    selected: Option<String>,
    pending_selection: Option<String>,
    detail: Option<Detail>,
    tab: Tab,
    connection: Connection,
    focus: FocusHandle,
    list_scroll: UniformListScrollHandle,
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
            harness::capture_after(path, delay, exit, window, cx);
        }

        let saved = options
            .state
            .as_deref()
            .map(ViewState::load)
            .unwrap_or_default();
        let show_changes = options
            .show_changes
            .unwrap_or(saved.tab.as_deref() == Some("changes"));

        let mut view = Self {
            client: ApiClient::new(options.api).with_token(options.token),
            hosted: options.hosted,
            links: link_handler(options.hosted),
            test_input: options.hosted && std::env::var(TEST_INPUT_ENV).as_deref() == Ok("1"),
            state_path: options.state,
            workstreams: Vec::new(),
            projects: HashMap::new(),
            providers: Vec::new(),
            registry: widgets::registry(),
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
        if let Some(ws) = self.selected_workstream().cloned() {
            self.forward_workstream(ws, cx);
        }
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
        if selected {
            self.forward_workstream(workstream.clone(), cx);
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

    /// The chat keys its composer and pinned items on the workstream.
    fn forward_workstream(&self, workstream: Workstream, cx: &mut Context<Self>) {
        if let Some(detail) = self.detail.as_ref() {
            detail
                .source(cx)
                .update(cx, |source, cx| source.set_workstream(workstream, cx));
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
        let workstream = self
            .workstreams
            .iter()
            .find(|ws| ws.id == id)
            .cloned()
            .unwrap_or_else(|| Workstream {
                id: id.clone(),
                ..Default::default()
            });
        let client = self.client.clone();
        let source = cx.new(|cx| WorkstreamChatSource::new(client, workstream, cx));
        let chat = chat_view(source, self.registry.clone(), self.links.clone(), cx);
        self.detail = Some(Detail::new(id, chat));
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

    fn apply_event(&mut self, event: StoredEvent, cx: &mut Context<Self>) {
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
        detail
            .source(cx)
            .update(cx, |source, cx| source.apply_event(event, cx));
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
                StreamMessage::Planning { .. }
                | StreamMessage::Design
                | StreamMessage::Chat { .. }
                | StreamMessage::Other(_) => return true,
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
                    harness::dispatch(input, window, cx);
                }
            }
            Inbound::Shell(ShellInput::Message(ShellToSurface::Capture { path })) => {
                harness::report_capture(window, std::path::Path::new(&path));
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
        let current = self
            .selected
            .as_ref()
            .and_then(|id| self.workstreams.iter().position(|ws| &ws.id == id));
        if let Some(next) = list::step(current, delta, self.workstreams.len()) {
            let id = self.workstreams[next].id.clone();
            self.select(id, cx);
        }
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

    fn render_list_row(&self, ix: usize) -> AnyElement {
        let ws = &self.workstreams[ix];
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
            .text_color(color(theme().base.faint))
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
                        .text_color(color(theme().base.green))
                        .child(format!("+{}", ws.stats.additions)),
                )
                .child(
                    div()
                        .text_color(color(theme().base.red))
                        .child(format!("−{}", ws.stats.deletions)),
                );
        }

        div()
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
                    .child(Pill::new(
                        ws.status.clone(),
                        present::status_label(&ws.status).to_owned(),
                    ))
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
                        row.child(Tag::new("conductor"))
                    })
                    .when(!ws.attentions.is_empty(), |row| {
                        row.child(Count::new(ws.attentions.len()).tone(CountTone::Warning))
                    }),
            )
            .child(meta)
            .into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.workstreams.len();
        let (dot, label) = match &self.connection {
            Connection::Live => (DotTone::Live, "live"),
            Connection::Connecting => (DotTone::Idle, "connecting"),
            Connection::Reconnecting(_) => (DotTone::Warning, "reconnecting"),
        };
        let body: AnyElement = if !self.loaded {
            EmptyNote::new(match &self.load_error {
                Some(error) => format!("Waiting for the control plane…\n{error}"),
                None => "Loading workstreams…".to_owned(),
            })
            .into_any_element()
        } else if count == 0 {
            EmptyNote::new(
                "No workstreams yet.\nCreate one from the web workbench (⌘N).".to_owned(),
            )
            .into_any_element()
        } else {
            let selected = self
                .selected
                .as_ref()
                .and_then(|id| self.workstreams.iter().position(|ws| &ws.id == id));
            SelectableList::new(
                "workstreams",
                count,
                cx.processor(|this, ix: usize, _window, _cx| this.render_list_row(ix)),
            )
            .row_height(px(ROW_HEIGHT))
            .selected(selected)
            .track_scroll(self.list_scroll.clone())
            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(ws) = this.workstreams.get(*ix) {
                    let id = ws.id.clone();
                    this.select(id, cx);
                }
            }))
            .into_any_element()
        };

        Panel::new()
            .w(px(360.))
            .flex_none()
            .h_full()
            .border_r_1()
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
                    .border_color(color(theme().base.line))
                    .text_size(px(12.))
                    .text_color(color(theme().base.dim))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color(theme().base.text))
                            .child("All work"),
                    )
                    .child(div().flex_1())
                    .child(StatusDot::new(dot))
                    .child(label)
                    .child(
                        div()
                            .text_color(color(theme().base.faint))
                            .child(count.to_string()),
                    ),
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
            .text_color(color(theme().base.dim))
            .child(Pill::new(
                ws.status.clone(),
                present::status_label(&ws.status).to_owned(),
            ))
            .when(ws.archived, |el| {
                el.child(Pill::new("archived", "Archived"))
            })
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
                            .text_color(color(theme().base.green))
                            .child(format!("+{}", ws.stats.additions)),
                    )
                    .child(
                        div()
                            .text_color(color(theme().base.red))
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
                    .text_color(color(theme().base.accent))
                    .child(format!("PR #{number}")),
            );
        }

        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(20.))
            .pt(px(12.))
            .border_b_1()
            .border_color(color(theme().base.line))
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
                            .text_color(color(theme().base.dim))
                            .line_clamp(3)
                            .child(present::summary_line(&ws.objective)),
                    )
                },
            )
            .children(self.render_action_status())
            .child(
                Tabs::new("detail-tabs")
                    .items(["Activity", "Changes"])
                    .selected(match self.tab {
                        Tab::Activity => 0,
                        Tab::Changes => 1,
                    })
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        this.set_tab(
                            if *ix == 0 {
                                Tab::Activity
                            } else {
                                Tab::Changes
                            },
                            cx,
                        )
                    })),
            )
    }

    fn render_head_actions(&self, ws: &Workstream, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.detail.as_ref().and_then(|d| d.busy.clone());
        let idle = busy.is_none();
        let primary = self.primary_action(ws).map(|action| {
            let pending = busy.as_deref() == Some("primary");
            let variant = match action.kind {
                ActionKind::Cancel => ButtonVariant::Plain,
                _ => ButtonVariant::Primary,
            };
            Button::new("primary-action", action.label.clone())
                .variant(variant)
                .pending(pending)
                .disabled(!idle || action.disabled)
                // Clicking a disabled action explains why, like the web's banner.
                .explains_when_disabled()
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
                Button::new("archive", archive_label)
                    .pending(busy.as_deref() == Some("archive"))
                    .disabled(!idle)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.run_command("archive", Command::archive(&id, !archived), cx)
                    })),
            )
            .child(
                Button::new("Open in web", "Open in web")
                    .disabled(!self.hosted)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.open_in_web())),
            )
    }

    /// Pending, refused and confirmed writes, under the header.
    fn render_action_status(&self) -> Option<AnyElement> {
        let detail = self.detail.as_ref()?;
        if let Some(error) = &detail.action_error {
            return Some(Banner::error(error.clone()).into_any_element());
        }
        let text = match (&detail.busy, &detail.action_note) {
            (Some(_), _) => "Sending to the control plane…".to_owned(),
            (None, Some(note)) => note.clone(),
            (None, None) => return None,
        };
        Some(
            div()
                .text_size(px(12.))
                .text_color(color(theme().base.dim))
                .child(text)
                .into_any_element(),
        )
    }

    fn render_changes(&self, detail: &Detail) -> AnyElement {
        let (diff, parsed) = match &detail.diff {
            DiffState::Idle | DiffState::Loading => {
                return EmptyNote::new("Loading changes…".to_owned()).into_any_element()
            }
            DiffState::Failed(error) => {
                return EmptyNote::new(format!("Could not load the diff: {error}"))
                    .into_any_element()
            }
            DiffState::Loaded { diff, parsed } => (diff.clone(), parsed.clone()),
        };
        if let Some(error) = diff.error.clone() {
            return EmptyNote::new(error).into_any_element();
        }
        if diff.patch.trim().is_empty() {
            return EmptyNote::new(
                diff.note
                    .clone()
                    .unwrap_or_else(|| "No changes on this branch yet.".to_owned()),
            )
            .into_any_element();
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
            .border_color(color(theme().base.line_soft))
            .text_size(px(12.))
            .text_color(color(theme().base.dim))
            .child(format!(
                "{} files",
                diff.files.max(parsed.files.len() as i64)
            ))
            .child(
                div()
                    .text_color(color(theme().base.green))
                    .child(format!("+{}", diff.additions)),
            )
            .child(
                div()
                    .text_color(color(theme().base.red))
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
                el.child(
                    div()
                        .text_color(color(theme().base.amber))
                        .child("updating…"),
                )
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
            return EmptyNote::new(if self.loaded {
                "Select a workstream.".to_owned()
            } else {
                "Connecting to the control plane…".to_owned()
            })
            .into_any_element();
        };
        let ws = ws.clone();
        let body = match self.tab {
            Tab::Activity => detail.chat.clone().into_any_element(),
            Tab::Changes => self.render_changes(detail),
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.render_detail_head(&ws, cx))
            .child(body)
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
            .border_color(color(theme().base.line))
            .bg(color(theme().base.panel))
            .text_size(px(11.))
            .text_color(color(theme().base.faint))
            .child("Engineering · native preview")
            .child(div().flex_1())
            .when_some(
                match &self.connection {
                    Connection::Reconnecting(error) => Some(error.clone()),
                    _ => None,
                },
                |el, error| el.child(div().text_color(color(theme().base.amber)).child(error)),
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
            .bg(color(theme().base.bg))
            .text_color(color(theme().base.text))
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

/// Hosted, the shell opens links (one path for the webview and native);
/// standalone, the platform does.
fn link_handler(hosted: bool) -> LinkHandler {
    Rc::new(move |url: &str, cx: &mut App| {
        if hosted {
            ipc::send(&SurfaceToShell::OpenExternal {
                url: url.to_owned(),
            });
        } else {
            cx.open_url(url);
        }
    })
}

fn diff_row(parsed: &ParsedDiff, ix: usize) -> AnyElement {
    let line = &parsed.lines[ix];
    let number = |value: Option<u32>| value.map(|n| n.to_string()).unwrap_or_default();
    let (base, diff) = (theme().base, theme().diff);
    let (bg, fg, sign) = match line.kind {
        DiffLineKind::Add => (Some(diff.add_bg), diff.add_fg, "+"),
        DiffLineKind::Remove => (Some(diff.remove_bg), diff.remove_fg, "−"),
        DiffLineKind::Hunk => (Some(diff.hunk_bg), base.accent, ""),
        DiffLineKind::FileHeader => (Some(base.panel_2), base.text, ""),
        DiffLineKind::Meta => (None, base.faint, ""),
        DiffLineKind::Context => (None, base.dim, " "),
    };
    let gutter = |text: String| {
        div()
            .flex_none()
            .w(px(44.))
            .pr(px(6.))
            .flex()
            .justify_end()
            .text_color(color(theme().base.faint))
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
        .when_some(bg, |el, bg| el.bg(color(bg)));
    match line.kind {
        DiffLineKind::FileHeader => row
            .px(px(12.))
            .border_t_1()
            .border_color(color(theme().base.line))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color(fg))
            .child(line.text.clone())
            .when_some(
                parsed.files.iter().find(|file| file.first_line == ix),
                |el, file| {
                    el.child(div().flex_1())
                        .child(
                            div()
                                .pl(px(12.))
                                .text_color(color(theme().base.green))
                                .child(format!("+{}", file.additions)),
                        )
                        .child(
                            div()
                                .pl(px(6.))
                                .text_color(color(theme().base.red))
                                .child(format!("−{}", file.deletions)),
                        )
                },
            )
            .into_any_element(),
        _ => row
            .child(gutter(number(line.old)))
            .child(gutter(number(line.new)))
            .child(
                div()
                    .flex_none()
                    .w(px(14.))
                    .text_color(color(fg))
                    .child(sign),
            )
            .child(
                div()
                    .text_color(color(fg))
                    .child(line.text.replace('\t', "    ")),
            )
            .into_any_element(),
    }
}
