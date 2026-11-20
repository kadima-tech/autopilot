//! The Engineering view: workstream list + workstream detail.
//!
//! Data comes from the same endpoints and SSE stream the control plane serves.
//! Every network call runs on GPUI's background executor; results are applied
//! on the UI thread through `WeakEntity::update`. Writes are `/api/commands`
//! calls; their effect arrives through the stream, never optimistically.

mod chrome;
mod data;
mod detail;
mod fork;
mod plugin;

pub use plugin::EngineeringPlugin;

use crate::fork::ForkDialog;
use autopilot_kit::widgets;
use autopilot_chat::WidgetRegistry;
use autopilot_kit::ci_panel::{CiEvent, CiPanel};
use autopilot_kit::verify_inspector::VerifyInspector;
use autopilot_kit::verify_panel::VerifyPanel;
use autopilot_kit::OtherTabs;
use autopilot_plugin::{Host, ViewContext, Workspace};
use autopilot_shared::api::{ApiClient, Workstream};
use autopilot_shared::ci::CiSummary;
use autopilot_shared::images::AttachmentRef;
use autopilot_shared::layout::contribution_ref;
use autopilot_shared::present;
use autopilot_shared::view_state::EngineeringState;
use autopilot_ui::markdown::LinkHandler;
use detail::Detail;
use gpui::{
    div, prelude::*, Context, Entity, FocusHandle, Subscription, UniformListScrollHandle, Window,
};
use std::collections::BTreeMap;
use std::rc::Rc;

pub const PLUGIN: &str = "autopilot.engineering";
/// The slot the detail's tabs fill.
const DETAIL_SLOT: &str = "detail";
/// The slot other plugins add workstream chat widgets to.
const CHAT_SLOT: &str = "chat";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Activity,
    Task,
    Changes,
    Memory,
    /// Run the tests, run the app and take a screenshot from the playbook.
    Verify,
}

impl Tab {
    const ALL: [Tab; 5] = [
        Tab::Activity,
        Tab::Task,
        Tab::Changes,
        Tab::Memory,
        Tab::Verify,
    ];

    fn key(self) -> &'static str {
        match self {
            Tab::Activity => "activity",
            Tab::Task => "task",
            Tab::Changes => "changes",
            Tab::Memory => "memory",
            Tab::Verify => "verify",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tab::Activity => "Activity",
            Tab::Task => "Run",
            Tab::Changes => "Changes",
            Tab::Memory => "Memory",
            Tab::Verify => "Check",
        }
    }

    fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tab| tab.key() == key)
    }
}

pub struct EngineeringScreen {
    client: ApiClient,
    links: LinkHandler,
    host: Host,
    /// The app's data as last published; refreshed by `sync`.
    app: Workspace,
    /// The unarchived workstreams, plus the selected one while it is archived.
    workstreams: Vec<Workstream>,
    /// The archive, loaded the first time its group opens.
    archived: Option<Vec<Workstream>>,
    archived_loading: bool,
    /// Sidebar sections the user opened or closed (`shell::nav::is_open`).
    groups: BTreeMap<String, bool>,
    /// The sidebar row j/k last moved to (a workstream can have several).
    row_cursor: Option<usize>,
    registry: Rc<WidgetRegistry>,
    selected: Option<String>,
    pending_selection: Option<String>,
    detail: Option<Detail>,
    tab: Tab,
    /// The window's focus, taken back after a row click or a closed dialog.
    focus: FocusHandle,
    diff_scroll: UniformListScrollHandle,
    /// The Changes tab's file list: its scroll and keyboard focus survive
    /// refreshes, like the diff's own scroll.
    diff_files_scroll: UniformListScrollHandle,
    diff_files_focus: FocusHandle,
    /// The Run tab's images open here, over the whole view.
    viewer: Option<(Vec<AttachmentRef>, usize)>,
    viewer_focus: FocusHandle,
    focus_viewer: bool,
    return_focus: Option<FocusHandle>,
    fork: Option<(Entity<ForkDialog>, Subscription)>,
    /// The tabs other plugins contribute to the detail.
    others: OtherTabs,
    /// The Check tab: the playbook's tests, run and screenshot for the selected work.
    verify: Entity<VerifyPanel>,
    /// The selected work's branch CI, an inspector opened from the view strip.
    ci: Entity<CiPanel>,
    _ci: Subscription,
    /// The view strip's CI entry, which gets focus back when the inspector closes.
    ci_entry: FocusHandle,
    focus_ci_entry: bool,
    /// Whether the CI inspector is open, kept for the saved state.
    ci_open: bool,
    /// Each listed workstream's CI in one word, for its row and the header.
    ci_summaries: BTreeMap<String, CiSummary>,
    /// A summary read is in flight; another waits for it.
    ci_reading: bool,
    /// The run, build and test steps beside Activity, shown while the work
    /// waits in review or the merge queue (`verify::shows_steps`).
    inspector: Entity<VerifyInspector>,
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
        let ci = cx.new(|cx| {
            let mut panel = CiPanel::new(context.client.clone(), cx);
            panel.restore(saved.ci_open);
            panel
        });
        let host = context.host.clone();
        let ci_entry = cx.focus_handle();
        let ci_events = cx.subscribe(&ci, move |this, _, event: &CiEvent, cx| {
            match event {
                CiEvent::OpenConnections => this.open_connections(&host),
                CiEvent::Read(summary) => {
                    this.ci_summaries.insert(summary.workstream_id.clone(), summary.clone());
                }
                CiEvent::Closed => {
                    this.ci_open = false;
                    this.focus_ci_entry = true;
                    this.host.changed();
                }
            }
            cx.notify();
        });
        let inspector = cx.new(|_| VerifyInspector::new(context.client.clone()));
        let mut screen = Self {
            others,
            verify,
            ci,
            _ci: ci_events,
            ci_entry,
            focus_ci_entry: false,
            ci_open: saved.ci_open,
            ci_summaries: BTreeMap::new(),
            ci_reading: false,
            inspector,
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
        screen.poll_ci_summaries(cx);
        screen
    }

    /// The detail's tabs, as the layout orders them.
    fn tabs(&self) -> Vec<Tab> {
        self.app
            .config
            .resolved
            .slot_tabs(PLUGIN, DETAIL_SLOT, &Tab::ALL, Tab::key)
    }

    /// The tab on show: the chosen one while the layout still lists it.
    fn current_tab(&self) -> Tab {
        let tabs = self.tabs();
        if tabs.contains(&self.tab) {
            self.tab
        } else {
            tabs[0]
        }
    }

    fn state(&self) -> EngineeringState {
        EngineeringState {
            workstream_id: self.selected.clone(),
            tab: Some(self.tab.key().to_owned()),
            groups: self.groups.clone(),
            ci_open: self.ci_open,
        }
    }
}

impl Render for EngineeringScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_ci_entry) {
            window.focus(&self.ci_entry);
        }
        let viewer = self.render_viewer(window, cx);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(self.render_sidebar(cx))
            .child(self.render_detail(cx))
            .children(self.fork.as_ref().map(|(dialog, _)| dialog.clone()))
            .children(viewer)
    }
}
