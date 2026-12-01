//! The Projects view as the host sees it.

use super::{reorder, ProjectsScreen};
use autopilot_kit::screen;
use autopilot_kit::tracker_panel::TrackerPanels;
use autopilot_kit::OtherTabs;
use autopilot_plugin::{intents, Intent, Plugin, Registrar, View, Workspace};
use autopilot_shared::bug_report::Shown;
use autopilot_shared::layout::contribution_ref;
use autopilot_shared::projects::sections::{Home, ProjectPage};
use autopilot_shared::projects::DetailTab;
use autopilot_shared::usage::ActiveHarness;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::view_state::ProjectsState;
use gpui::{AnyView, App, Context, Entity, Window};
use serde_json::Value;

pub const PLUGIN: &str = "autopilot.projects";
/// The slot a project page's tabs fill.
const DETAIL_SLOT: &str = "detail";
/// The slot other plugins add the Head of Product's chat widgets to.
const CHAT_SLOT: &str = "chat";

pub struct ProjectsPlugin;

impl Plugin for ProjectsPlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.bindings(reorder::bindings());
        registrar.command("portfolio", |host| {
            host.intent(Intent::new(intents::PROJECT_CLOSE))
        });
        // A project's settings are a tab of its Planning view.
        registrar.tab("settings", |context, _, cx| {
            let client = context.client.clone();
            let trackers = TrackerPanels::new(context.clone(), PLUGIN, crate::integrations::SLOT);
            let screen = screen::mount(&context, cx, sync_settings, |cx| {
                ProjectsScreen::settings(client, cx).with_trackers(trackers)
            });
            Box::new(SettingsTab { screen })
        });
        registrar.view("view", |context, _, cx| {
            let saved: ProjectsState = context.saved();
            let (client, links) = (context.client.clone(), context.links.clone());
            let chat = context.chat_slot(&contribution_ref(PLUGIN, CHAT_SLOT));
            let others = OtherTabs::new(context.clone(), PLUGIN, DETAIL_SLOT);
            let trackers = TrackerPanels::new(context.clone(), PLUGIN, crate::integrations::SLOT);
            let screen = screen::mount(&context, cx, sync, |cx| {
                // The Head of Product's conversation shows project managers'
                // reports, the one widget it needs beyond the shared ones.
                let widgets = chat.build(
                    autopilot_chat::widgets::builtins().with(autopilot_kit::pm_report::Report),
                    cx,
                );
                ProjectsScreen::new(
                    client,
                    links,
                    widgets,
                    Home::parse(saved.home.as_deref()),
                    saved.detail_id,
                    saved.tab.as_deref().and_then(ProjectPage::parse),
                    cx,
                )
                .with_other_tabs(others)
                .with_trackers(trackers)
            });
            Box::new(ProjectsView {
                screen,
                workspace: context.workspace,
            })
        });
    }
}

/// The portfolio is drawn from the snapshot, so no data is shown before it.
fn sync(screen: &mut ProjectsScreen, app: &Workspace, cx: &mut Context<ProjectsScreen>) {
    sync_pages(screen, app, cx);
    screen.sync_other_tabs(&app.config, cx);
}

/// The Settings tab shows the project in scope.
fn sync_settings(screen: &mut ProjectsScreen, app: &Workspace, cx: &mut Context<ProjectsScreen>) {
    sync_pages(screen, app, cx);
    screen.set_scope(app.scope.project_id().map(str::to_owned), cx);
}

/// What both screens read from the workspace: the pages and the snapshot.
fn sync_pages(screen: &mut ProjectsScreen, app: &Workspace, cx: &mut Context<ProjectsScreen>) {
    screen.set_tabs(
        app.config
            .resolved
            .slot_tabs(PLUGIN, DETAIL_SLOT, &DetailTab::ALL, DetailTab::key),
        cx,
    );
    if app.loaded {
        screen.set_data(
            app.projects.clone(),
            app.workstreams.clone(),
            app.harnesses.clone(),
            app.providers.clone(),
            cx,
        );
    }
}

/// The Settings tab as Planning's tab row hosts it.
struct SettingsTab {
    screen: Entity<ProjectsScreen>,
}

impl View for SettingsTab {
    fn element(&self) -> AnyView {
        self.screen.clone().into()
    }

    fn on_stream(&self, message: &StreamMessage, cx: &mut App) {
        if screen::is_hint(message) {
            self.screen
                .update(cx, |screen, cx| screen.on_stream(message, cx));
        }
    }
}

struct ProjectsView {
    screen: Entity<ProjectsScreen>,
    workspace: Entity<Workspace>,
}

impl View for ProjectsView {
    fn element(&self) -> AnyView {
        self.screen.clone().into()
    }

    fn on_stream(&self, message: &StreamMessage, cx: &mut App) {
        if screen::is_hint(message) {
            self.screen
                .update(cx, |screen, cx| screen.on_stream(message, cx));
        }
    }

    fn state(&self, cx: &App) -> Value {
        let screen = self.screen.read(cx);
        let opened = screen.opened();
        serde_json::to_value(ProjectsState {
            detail_id: opened.map(|(id, _)| id.to_owned()),
            tab: opened.map(|(_, tab)| tab.key().to_owned()),
            home: Some(screen.home().key().to_owned()),
        })
        .unwrap_or_default()
    }

    fn handle(&self, intent: &Intent, _: &mut Window, cx: &mut App) -> bool {
        screen::act(&self.screen, &self.workspace, cx, sync, |screen, cx| {
            let id = intent.text("id").map(str::to_owned);
            match (intent.name.as_str(), id) {
                (intents::PROJECT_OPEN, Some(id)) => screen.open_project(id, cx),
                (intents::SUPERVISOR_OPEN, _) => screen.show_supervisor(cx),
                (intents::PROJECT_OPEN, None) => {}
                (intents::PROJECT_CLOSE, _) => screen.close_project(cx),
                (intents::PROJECT_IMPORT, _) => screen.show_import(cx),
                // The tabs are a project's pages, so there is one to show only while a project is open.
                (intents::TAB_SHOW, _) => {
                    if let (Some(tab), true) = (intent.tab(&screen.tabs, DetailTab::key), screen.open.is_some()) {
                        screen.set_tab(tab.into(), cx);
                    }
                }
                _ => return false,
            }
            true
        })
    }

    fn active_harness(&self, cx: &App) -> Option<ActiveHarness> {
        screen::turn_harness(self.screen.read(cx).chat_turn(cx))
    }

    fn shown(&self, cx: &App) -> Option<Shown> {
        let opened = self.screen.read(cx).opened();
        Some(Shown::projects(opened.map(|(id, tab)| (id, tab.key()))))
    }
}
