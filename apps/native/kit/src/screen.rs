use autopilot_plugin::{intents, Host, HostRequest, Intent, ViewContext, Workspace};
use autopilot_shared::api::{ApiClient, ApiResult};
use autopilot_shared::chat::ChatTurnState;
use autopilot_shared::present::ProjectScope;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::terminal_drawer::Spot;
use autopilot_shared::usage::ActiveHarness;
use autopilot_ui::theme::{color, text, theme};
use autopilot_shared::panel_sizes::{Edge, PanelSpec};
use autopilot_ui::{Panel, Resizable};
use std::time::Duration;
use gpui::{
    div, prelude::*, px, AnyElement, App, Context, Div, Entity, EventEmitter, FontWeight,
    SharedString, Window,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenEvent {
    PickProject(String),
    OpenBoard(String),
    OpenSupervisor,
    OpenPm {
        project: String,
        conversation: Option<String>,
    },
    OpenSettings(String),
    OpenWorkstream(String),
    OpenTerminal(Option<Spot>),
    Changed,
    Open {
        handles: &'static str,
        project: Option<String>,
        workstream: Option<String>,
    },
    Refresh,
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
            Self::OpenTerminal(spot) => HostRequest::Intent(match spot {
                Some(spot) => Intent::terminal(spot),
                None => Intent::new(intents::TERMINAL_OPEN),
            }),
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

pub mod show {
    use autopilot_plugin::intents;

    pub const ENGINEERING: &str = intents::WORKSTREAM_OPEN;
    pub const PLANNING: &str = intents::PM_OPEN;
    pub const DESIGN: &str = intents::DESIGN_TASK_OPEN;
    pub const PROJECTS: &str = intents::PROJECT_OPEN;
}

pub fn forward<E: EventEmitter<ScreenEvent> + 'static>(screen: &Entity<E>, host: Host, cx: &mut App) {
    cx.subscribe(screen, move |_, event: &ScreenEvent, _| host.request(event.request()))
        .detach();
}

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

pub fn turn_harness(turn: Option<ChatTurnState>) -> Option<ActiveHarness> {
    let turn = turn.filter(|turn| !turn.adapter.is_empty())?;
    Some(ActiveHarness {
        profile: Some(turn.profile_id.clone()),
        adapter: Some(turn.adapter),
        model: Some(turn.model),
    })
}

pub fn is_hint(message: &StreamMessage) -> bool {
    !matches!(
        message,
        StreamMessage::Snapshot(_) | StreamMessage::Workstream(_) | StreamMessage::Event(_)
    )
}

#[derive(Debug, Default)]
pub struct Coalesced {
    busy: bool,
    again: bool,
}

impl Coalesced {
    pub fn start(&mut self) -> bool {
        self.again = self.busy;
        !std::mem::replace(&mut self.busy, true)
    }

    pub fn finish(&mut self) -> bool {
        self.busy = false;
        std::mem::take(&mut self.again)
    }
}

/// Runs `act` in a second, once for everything that asks for it meanwhile.
pub fn within_a_second<V: 'static>(
    view: &mut V,
    due: fn(&mut V) -> &mut bool,
    cx: &mut Context<V>,
    act: impl FnOnce(&mut V, &mut Context<V>) + 'static,
) {
    if std::mem::replace(due(view), true) {
        return;
    }
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(Duration::from_secs(1)).await;
        let _ = this.update(cx, |this, cx| {
            *due(this) = false;
            act(this, cx);
        });
    })
    .detach();
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Cached,
    Fresh,
}

impl Stage {
    pub fn refreshing(self) -> bool {
        self == Self::Cached
    }
}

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

pub use autopilot_chat::timeline::refresh_row;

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

pub fn toolbar(leading: Option<AnyElement>, actions: Vec<AnyElement>) -> Div {
    let base = theme().base;
    div()
        .flex_none()
        .flex()
        .items_end()
        .gap(px(12.))
        .px(px(PAGE_MARGIN))
        .pt(px(10.))
        .min_h(px(44.))
        .border_b_1()
        .border_color(color(base.line_soft))
        .child(div().flex_1().min_w_0().flex().flex_col().children(leading))
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .pb(px(7.))
                .children(actions),
        )
}

pub const PAGE_MARGIN: f32 = 24.;

pub fn tab_body(id: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(12.))
        .px(px(PAGE_MARGIN))
        .py(px(18.))
}

const SECTION_HINT: &str = "section-hint";

pub fn section_head(label: impl Into<SharedString>, hint: Option<&str>) -> Div {
    let base = theme().base;
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .when(hint.is_some(), |el| el.flex_none())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(base.text))
                .child(label.into()),
        )
        .when_some(hint, |el, hint| {
            el.child(
                div()
                    .debug_selector(|| SECTION_HINT.into())
                    .flex_1()
                    .min_w_0()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(hint.to_owned()),
            )
        })
}

pub fn filter_row(search: impl IntoElement, filter: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(div().flex_1().min_w_0().child(search))
        .child(div().flex_none().child(filter))
}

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
    use super::{section_head, tab_body, Coalesced, PAGE_MARGIN, SECTION_HINT};
    use gpui::{div, px, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, Window};

    const HINT: &str = "Each computer that runs the app or takes work. Approve a computer before it can take work or use stored credentials.";

    struct Page {
        width: f32,
        beside_a_button: bool,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let head = section_head("Computers", Some(HINT)).debug_selector(|| "head".into());
            let button = div().debug_selector(|| "button".into()).flex_none().w(px(90.)).h(px(20.));
            let row = if self.beside_a_button { div().flex().items_center().gap(px(8.)).child(head).child(div().flex_1()).child(button) } else { head };
            let longer_than_the_page = div().flex_none().h(px(900.));
            let section = div().flex().flex_col().gap(px(8.)).child(row).child(longer_than_the_page);
            let page = div().flex_1().min_w_0().flex().flex_col().child(tab_body("page").child(section));
            div().w(px(self.width)).h(px(600.)).flex().child(page)
        }
    }

    #[gpui::test]
    fn a_section_heads_hint_stays_in_its_row(cx: &mut TestAppContext) {
        for width in (400..2400).step_by(50).map(|width| width as f32) {
            for beside_a_button in [false, true] {
                let (_, cx) = cx.add_window_view(|_, _| Page { width, beside_a_button });
                cx.run_until_parked();
                let mut bounds = |name| cx.debug_bounds(name).expect("it was laid out");
                let (head, hint) = (bounds("head"), bounds(SECTION_HINT));
                assert!(hint.top() >= head.top() && hint.bottom() <= head.bottom(), "{width} {beside_a_button}: {hint:?} in {head:?}");
                let edge = if beside_a_button { bounds("button").left() } else { px(width - PAGE_MARGIN) };
                assert!(hint.right() <= edge && hint.size.width >= px(100.), "{width} {beside_a_button}: {hint:?} before {edge:?}");
            }
        }
    }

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
