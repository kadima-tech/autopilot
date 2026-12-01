//! What a built-in screen asks of the host that shows it, and the layout
//! pieces the screens share.

use autopilot_plugin::{intents, Host, HostRequest, Intent, ViewContext, Workspace};
use autopilot_shared::api::{ApiClient, ApiResult};
use autopilot_shared::chat::ChatTurnState;
use autopilot_shared::present::ProjectScope;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::usage::ActiveHarness;
use autopilot_ui::theme::{color, text, theme};
use autopilot_shared::panel_sizes::{Edge, PanelSpec};
use autopilot_ui::{Panel, Resizable};
use gpui::{
    div, prelude::*, px, AnyElement, App, Context, Div, Entity, EventEmitter, FontWeight,
    SharedString, Window,
};

/// What a built-in screen asks of the host. [`forward`] turns each into the
/// host request a plugin view sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenEvent {
    /// Select this project tab (the planning project picker).
    PickProject(String),
    /// Reuse Planning's existing board for a portfolio drill-down.
    OpenBoard(String),
    /// Show the Head of Product, which supervises every project (Projects).
    OpenSupervisor,
    /// Open the originating PM, including when its project is already selected.
    OpenPm {
        project: String,
        conversation: Option<String>,
    },
    /// Show this project's settings, a tab of its Planning view.
    OpenSettings(String),
    /// Show this workstream on the Engineering view.
    OpenWorkstream(String),
    /// The selection changed; the host saves its state.
    Changed,
    /// Show the view that handles the intent `handles`, scoped to a project,
    /// or a workstream on the Engineering view.
    Open {
        handles: &'static str,
        project: Option<String>,
        workstream: Option<String>,
    },
    /// A write succeeded; re-read the snapshot and the machines.
    Refresh,
    /// Change voice mode (Settings › Voice).
    Voice(autopilot_shared::voice::settings::Command),
}

impl ScreenEvent {
    fn request(&self) -> HostRequest {
        let in_project = |intent: Intent, project: &Option<String>| match project {
            Some(id) => intent.in_project(id.clone()),
            None => intent,
        };
        match self {
            Self::PickProject(id) => HostRequest::Scope(ProjectScope::Project(id.clone())),
            Self::OpenBoard(id) => {
                HostRequest::Intent(Intent::new(intents::BOARD_OPEN).in_project(id.clone()))
            }
            Self::OpenSupervisor => {
                HostRequest::Intent(Intent::new(intents::SUPERVISOR_OPEN))
            }
            Self::OpenPm {
                project,
                conversation,
            } => {
                let intent = Intent::new(intents::PM_OPEN).in_project(project.clone());
                HostRequest::Intent(match conversation {
                    Some(id) => intent.with("conversation", id.clone()),
                    None => intent,
                })
            }
            Self::OpenSettings(project) => HostRequest::Intent(
                Intent::new(intents::PROJECT_SETTINGS_OPEN)
                    .with("id", project.clone())
                    .in_project(project.clone()),
            ),
            Self::OpenWorkstream(id) => {
                HostRequest::Intent(Intent::new(intents::WORKSTREAM_OPEN).with("id", id.clone()))
            }
            Self::Changed => HostRequest::Changed,
            Self::Open {
                project,
                workstream: Some(id),
                ..
            } => HostRequest::Intent(in_project(
                Intent::new(intents::WORKSTREAM_OPEN).with("id", id.clone()),
                project,
            )),
            Self::Open {
                handles, project, ..
            } => HostRequest::Show {
                handles: (*handles).to_owned(),
                project: project.clone(),
            },
            Self::Refresh => HostRequest::Refresh,
            Self::Voice(command) => HostRequest::Voice(command.clone()),
        }
    }
}

/// The views a built-in screen sends the user to, each named by an intent the
/// target handles so the layout decides which view that is.
pub mod show {
    use autopilot_plugin::intents;

    pub const ENGINEERING: &str = intents::WORKSTREAM_OPEN;
    pub const PLANNING: &str = intents::PM_OPEN;
    pub const DESIGN: &str = intents::DESIGN_TASK_OPEN;
    pub const PROJECTS: &str = intents::PROJECT_OPEN;
}

/// Send everything `screen` emits to the host, for as long as it lives.
pub fn forward<E: EventEmitter<ScreenEvent> + 'static>(screen: &Entity<E>, host: Host, cx: &mut App) {
    cx.subscribe(screen, move |_, event: &ScreenEvent, _| host.request(event.request()))
        .detach();
}

/// Create a built-in screen for the host: it is kept in step with the app's
/// data through `sync`, and everything it emits reaches the host.
pub fn mount<S: EventEmitter<ScreenEvent> + 'static>(
    context: &ViewContext,
    cx: &mut App,
    sync: fn(&mut S, &Workspace, &mut Context<S>),
    build: impl FnOnce(&mut Context<S>) -> S,
) -> Entity<S> {
    let workspace = context.workspace.clone();
    let entity = cx.new(|cx| {
        let mut screen = build(cx);
        cx.observe(&workspace, move |screen: &mut S, workspace, cx| {
            let app = workspace.read(cx).clone();
            sync(screen, &app, cx);
        })
        .detach();
        let app = workspace.read(cx).clone();
        sync(&mut screen, &app, cx);
        screen
    });
    forward(&entity, context.host.clone(), cx);
    entity
}

/// Carry out an intent on a screen. The host has just changed the workspace
/// (the intent's scope) and the screen's observer has not run yet, so the
/// screen is brought in step first: the intent acts on the project it names.
pub fn act<S: 'static, R>(
    screen: &Entity<S>,
    workspace: &Entity<Workspace>,
    cx: &mut App,
    sync: fn(&mut S, &Workspace, &mut Context<S>),
    act: impl FnOnce(&mut S, &mut Context<S>) -> R,
) -> R {
    let app = workspace.read(cx).clone();
    screen.update(cx, |screen, cx| {
        sync(screen, &app, cx);
        act(screen, cx)
    })
}

/// A chat's last turn as the status bar's harness, when it names one.
pub fn turn_harness(turn: Option<ChatTurnState>) -> Option<ActiveHarness> {
    let turn = turn.filter(|turn| !turn.adapter.is_empty())?;
    Some(ActiveHarness {
        profile: Some(turn.profile_id.clone()),
        adapter: Some(turn.adapter),
        model: Some(turn.model),
    })
}

/// Whether a stream message is a change hint rather than one of the three
/// the host has already applied to the workspace (snapshot, workstream,
/// event), which the hint-driven screens never consumed.
pub fn is_hint(message: &StreamMessage) -> bool {
    !matches!(
        message,
        StreamMessage::Snapshot(_) | StreamMessage::Workstream(_) | StreamMessage::Event(_)
    )
}

/// A re-read that keeps one request in flight. A refresh asked for while one
/// runs is queued rather than dropped or sent alongside, so a burst of change
/// hints costs at most two requests and the latest state still lands.
#[derive(Debug, Default)]
pub struct Coalesced {
    busy: bool,
    again: bool,
}

impl Coalesced {
    /// Whether to send the request now; otherwise one more is queued.
    pub fn start(&mut self) -> bool {
        self.again = self.busy;
        !std::mem::replace(&mut self.busy, true)
    }

    /// The request landed; whether to send the queued one.
    pub fn finish(&mut self) -> bool {
        self.busy = false;
        std::mem::take(&mut self.again)
    }
}

/// Run `request` off the UI thread and apply its result to the screen.
pub fn fetch<V: 'static, T: Send + 'static>(
    client: &ApiClient,
    cx: &mut Context<V>,
    request: impl FnOnce(ApiClient) -> ApiResult<T> + Send + 'static,
    apply: impl FnOnce(&mut V, ApiResult<T>, &mut Context<V>) + 'static,
) {
    let client = client.clone();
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

/// Which answer a [`query`] is applying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// What the client last read, shown while the request runs. Only applied
    /// when every read the request makes is held; a view that has nothing
    /// cached sees only [`Stage::Fresh`] and keeps its loading state.
    Cached,
    /// The request's own answer, success or failure.
    Fresh,
}

impl Stage {
    /// The screen is still waiting for fresh content.
    pub fn refreshing(self) -> bool {
        self == Self::Cached
    }
}

/// [`fetch`] with stale-while-revalidate, for a request made only of reads.
/// `apply` first gets the cached result (when there is one), then the live
/// one; unchanged data is applied again as equal, so views replace in place.
/// The same request runs both times, so it must not write: a write is refused
/// on the cache-only pass.
pub fn query<V: 'static, T: Send + 'static>(
    client: &ApiClient,
    cx: &mut Context<V>,
    request: impl Fn(ApiClient) -> ApiResult<T> + Send + 'static,
    mut apply: impl FnMut(&mut V, ApiResult<T>, Stage, &mut Context<V>) + 'static,
) {
    let client = client.clone();
    cx.spawn(async move |this, cx| {
        let (request, cached, client) = cx
            .background_executor()
            .spawn(async move {
                let cached = request(client.cache_only()).ok();
                (request, cached, client)
            })
            .await;
        if let Some(cached) = cached {
            let _ = this.update(cx, |this, cx| {
                apply(this, Ok(cached), Stage::Cached, cx);
                cx.notify();
            });
        }
        let result = cx
            .background_executor()
            .spawn(async move { request(client) })
            .await;
        let _ = this.update(cx, |this, cx| {
            apply(this, result, Stage::Fresh, cx);
            cx.notify();
        });
    })
    .detach();
}

/// The one "Refreshing…" / "Could not refresh" note under cached content.
pub use autopilot_chat::timeline::refresh_row;

/// [`fetch`], with the window for moving focus once the result is applied.
pub fn fetch_in<V: 'static, T: Send + 'static>(
    client: &ApiClient,
    window: &mut Window,
    cx: &mut Context<V>,
    request: impl FnOnce(ApiClient) -> ApiResult<T> + Send + 'static,
    apply: impl FnOnce(&mut V, ApiResult<T>, &mut Window, &mut Context<V>) + 'static,
) {
    let client = client.clone();
    cx.spawn_in(window, async move |this, cx| {
        let result = cx
            .background_executor()
            .spawn(async move { request(client) })
            .await;
        let _ = this.update_in(cx, |this, window, cx| {
            apply(this, result, window, cx);
            cx.notify();
        });
    })
    .detach();
}

/// The screen's list column, the sidebar's surface: a fixed head (search and
/// create) over the scrolling list, resizable as `spec`.
pub fn list_column(
    spec: PanelSpec,
    head: AnyElement,
    children: Vec<AnyElement>,
) -> impl IntoElement {
    let panel = Panel::new()
        .size_full()
        .border_r_1()
        .child(head)
        .child(
            div()
                .id("screen-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(children),
        );
    Resizable::new(spec, Edge::Right, panel)
}

/// A detail header: title, a line of facts, and actions on the right.
pub fn header(
    title: impl Into<SharedString>,
    sub: Div,
    actions: Vec<AnyElement>,
    below: Option<AnyElement>,
) -> Div {
    let base = theme().base;
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(20.))
        .py(px(12.))
        .border_b_1()
        .border_color(color(base.line))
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
                                .child(title.into()),
                        )
                        .child(
                            sub.flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.))
                                .text_size(text::control())
                                .text_color(color(base.dim)),
                        ),
                )
                .child(div().flex_none().flex().gap(px(6.)).children(actions)),
        )
        .children(below)
}

/// A tab's scrolling body between the header and the composer.
pub fn tab_body(id: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(10.))
        .px(px(20.))
        .py(px(14.))
}

/// A section title with an optional count and hint, as the web's
/// `task-page-panel-head`.
pub fn section_head(label: impl Into<SharedString>, hint: Option<&str>) -> Div {
    let base = theme().base;
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.text))
                .child(label.into()),
        )
        .when_some(hint, |el, hint| {
            el.child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(hint.to_owned()),
            )
        })
}

/// A list's search field beside its status switch, as the Notes and
/// Breakouts tabs show them under their heading.
pub fn filter_row(search: impl IntoElement, filter: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(div().flex_1().min_w_0().child(search))
        .child(div().flex_none().child(filter))
}

/// A short list header inside the list column ("Conversations").
pub fn list_note(text_: impl Into<SharedString>) -> AnyElement {
    div()
        .px(px(12.))
        .py(px(8.))
        .text_size(text::small())
        .text_color(color(theme().base.faint))
        .child(text_.into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::Coalesced;

    #[test]
    fn a_burst_of_refreshes_sends_one_more_request() {
        let mut read = Coalesced::default();
        assert!(read.start());
        assert!(!read.start());
        assert!(!read.start());
        assert!(read.finish(), "the refreshes asked for meanwhile run once");
        assert!(read.start());
        assert!(!read.finish(), "nothing was asked for meanwhile");
        assert!(read.start());
    }
}
