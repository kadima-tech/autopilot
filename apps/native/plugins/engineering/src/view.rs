mod chrome;
mod data;
mod detail;
mod fork;
mod plugin;
mod workflow;

pub use plugin::EngineeringPlugin;

use crate::fork::ForkDialog;
use autopilot_kit::widgets;
use autopilot_chat::WidgetRegistry;
use autopilot_kit::ci_panel::{CiEvent, CiPanel};
use autopilot_kit::stages_panel::{StagesEvent, StagesPanel};
use autopilot_kit::verify_inspector::VerifyInspector;
use autopilot_kit::kept_desktop_panel::KeptDesktopPanel;
use autopilot_kit::verify_panel::VerifyPanel;
use autopilot_kit::OtherTabs;
use autopilot_plugin::{Host, ViewContext, Workspace};
use autopilot_shared::api::{ApiClient, Workstream};
use autopilot_shared::images::AttachmentRef;
use autopilot_shared::layout::contribution_ref;
use autopilot_shared::present;
use autopilot_shared::shell::ShellKind;
use autopilot_shared::view_state::EngineeringState;
use autopilot_ui::markdown::LinkHandler;
use detail::Detail;
use gpui::{
    div, prelude::*, Context, Entity, FocusHandle, Subscription, UniformListScrollHandle, Window,
};
use std::collections::BTreeMap;
use std::rc::Rc;

pub const PLUGIN: &str = "autopilot.engineering";
const DETAIL_SLOT: &str = "detail";
const CHAT_SLOT: &str = "chat";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Activity,
    Task,
    Stages,
    Changes,
    Memory,
    Verify,
    Ci,
    Terminal,
    Desktop,
}

impl Tab {
    const ALL: [Tab; 9] = [
        Tab::Activity,
        Tab::Task,
        Tab::Stages,
        Tab::Changes,
        Tab::Memory,
        Tab::Verify,
        Tab::Ci,
        Tab::Terminal,
        Tab::Desktop,
    ];

    fn key(self) -> &'static str {
        match self {
            Tab::Activity => "activity",
            Tab::Task => autopilot_plugin::intents::WORKSTREAM_RUN_TAB,
            Tab::Stages => "stages",
            Tab::Changes => "changes",
            Tab::Memory => "memory",
            Tab::Verify => "verify",
            Tab::Ci => "ci",
            Tab::Terminal => "terminal",
            Tab::Desktop => "desktop",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tab::Activity => "Activity",
            Tab::Task => "Run",
            Tab::Stages => "Stages",
            Tab::Changes => "Changes",
            Tab::Memory => "Memory",
            Tab::Verify => "Check",
            Tab::Ci => "CI",
            Tab::Terminal => "Terminal",
            Tab::Desktop => autopilot_shared::kept_desktop::TITLE,
        }
    }

    fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tab| tab.key() == key && tab.is_page())
    }

    /// The terminal opens in the app's drawer and not on a page of its own.
    fn is_page(self) -> bool {
        self != Tab::Terminal
    }
}

pub struct EngineeringScreen {
    client: ApiClient,
    links: LinkHandler,
    host: Host,
    app: Workspace,
    workstreams: Vec<Workstream>,
    archived: Option<Vec<Workstream>>,
    archived_loading: bool,
    groups: BTreeMap<String, bool>,
    row_cursor: Option<usize>,
    registry: Rc<WidgetRegistry>,
    selected: Option<String>,
    pending_selection: Option<String>,
    pending_landing: Option<(Option<Tab>, Option<String>)>,
    detail: Option<Detail>,
    tab: Tab,
    focus: FocusHandle,
    diff_scroll: UniformListScrollHandle,
    diff_files_scroll: UniformListScrollHandle,
    diff_files_focus: FocusHandle,
    viewer: Option<(Vec<AttachmentRef>, usize)>,
    viewer_focus: FocusHandle,
    focus_viewer: bool,
    return_focus: Option<FocusHandle>,
    fork: Option<(Entity<ForkDialog>, Subscription)>,
    others: OtherTabs,
    verify: Entity<VerifyPanel>,
    ci: Entity<CiPanel>,
    _ci: Subscription,
    desktop: Entity<KeptDesktopPanel>,
    stages: Entity<StagesPanel>,
    _stages: Subscription,
    inspector: Entity<VerifyInspector>,
    workflow: workflow::Workflow,
    _workspace: Subscription,
}

impl EngineeringScreen {
    pub fn new(context: ViewContext, cx: &mut Context<Self>) -> Self {
        let saved: EngineeringState = context.saved();
        let workspace = cx.observe(&context.workspace, |this, workspace, cx| {
            let app = workspace.read(cx).clone();
            this.sync(app, cx);
        });
        let app = context.workspace.read(cx).clone();
        let registry = context
            .chat_slot(&contribution_ref(PLUGIN, CHAT_SLOT))
            .build(widgets::workstream(), cx);
        let mut others = OtherTabs::new(context.clone(), PLUGIN, DETAIL_SLOT);
        others.sync(&app.config);
        let verify = cx.new(|_| VerifyPanel::new(context.client.clone()));
        let ci = cx.new(|cx| CiPanel::new(context.client.clone(), cx));
        let host = context.host.clone();
        let ci_events = cx.subscribe(&ci, move |this, _, event: &CiEvent, cx| {
            match event {
                CiEvent::OpenConnections => this.open_connections(&host),
            }
            cx.notify();
        });
        let desktop = cx.new(|cx| KeptDesktopPanel::new(context.client.clone(), cx));
        let stages = cx.new(|_| StagesPanel::new(context.client.clone()));
        let stage_events = cx.subscribe(&stages, |this, _, event: &StagesEvent, _| match event {
            StagesEvent::OpenTicket(id) => this.open_stage_ticket(id),
        });
        let inspector = cx.new(|_| VerifyInspector::new(context.client.clone()));
        let mut screen = Self {
            others,
            verify,
            ci,
            _ci: ci_events,
            desktop,
            stages,
            _stages: stage_events,
            inspector,
            workflow: workflow::Workflow::default(),
            client: context.client,
            links: context.links,
            host: context.host,
            workstreams: app.workstreams.clone(),
            app,
            archived: None,
            archived_loading: false,
            groups: saved.groups,
            row_cursor: None,
            registry,
            selected: None,
            pending_selection: saved.workstream_id,
            pending_landing: None,
            detail: None,
            tab: saved
                .tab
                .as_deref()
                .and_then(Tab::parse)
                .unwrap_or(Tab::Activity),
            focus: context.focus,
            diff_scroll: UniformListScrollHandle::new(),
            diff_files_scroll: UniformListScrollHandle::new(),
            diff_files_focus: cx.focus_handle(),
            viewer: None,
            viewer_focus: cx.focus_handle(),
            focus_viewer: false,
            return_focus: None,
            fork: None,
            _workspace: workspace,
        };
        if screen.group_open(present::GroupKey::Archived.key()) {
            screen.load_archived(cx);
        }
        if screen.app.loaded {
            screen.restore_selection(cx);
        }
        screen
    }

    fn tabs(&self) -> Vec<Tab> {
        let desktop = self.selected_workstream().is_some_and(|ws| {
            self.app.project(&ws.project_id).is_some_and(|project| {
                autopilot_shared::kept_desktop::offered(
                    project.effective_configuration.as_ref().unwrap_or(&project.configuration),
                )
            })
        });
        let mut tabs = self
            .app
            .config
            .resolved
            .slot_tabs(PLUGIN, DETAIL_SLOT, &Tab::ALL, Tab::key);
        tabs.retain(|tab| *tab != Tab::Desktop || desktop);
        if tabs.is_empty() {
            tabs.push(Tab::Activity);
        }
        tabs
    }

    fn current_tab(&self) -> Tab {
        let tabs = self.tabs();
        if tabs.contains(&self.tab) {
            self.tab
        } else {
            tabs.into_iter().find(|tab| tab.is_page()).unwrap_or(Tab::Activity)
        }
    }

    fn state(&self) -> EngineeringState {
        EngineeringState {
            workstream_id: self.selected.clone(),
            tab: Some(self.tab.key().to_owned()),
            groups: self.groups.clone(),
        }
    }
}

impl Render for EngineeringScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewer = self.render_viewer(window, cx);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .children((self.app.shell == ShellKind::Classic).then(|| self.render_sidebar(cx)))
            .child(self.render_detail(cx))
            .children(self.update_dialog())
            .children(self.fork.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(viewer)
    }
}
