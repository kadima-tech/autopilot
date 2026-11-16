//! The Projects view as the host sees it.

use super::{reorder, ProjectsScreen};
use autopilot_kit::screen;
use autopilot_kit::tracker_panel::TrackerPanels;
use autopilot_kit::OtherTabs;
use autopilot_plugin::{intents, Intent, Plugin, Registrar, View, Workspace};
use autopilot_shared::bug_report::Shown;
use autopilot_shared::projects::DetailTab;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::view_state::ProjectsState;
use gpui::{AnyView, App, Context, Entity, Window};
use serde_json::Value;

pub const PLUGIN: &str = "autopilot.projects";
/// The slot a project page's tabs fill.
const DETAIL_SLOT: &str = "detail";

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
        registrar.view("view", |context, _, cx| {
            let saved: ProjectsState = context.saved();
            let client = context.client.clone();
            let others = OtherTabs::new(context.clone(), PLUGIN, DETAIL_SLOT);
            let trackers = TrackerPanels::new(context.clone(), PLUGIN, crate::integrations::SLOT);
            let screen = screen::mount(&context, cx, sync, |cx| {
                ProjectsScreen::new(
                    client,
                    saved.detail_id,
                    saved.tab.as_deref().and_then(DetailTab::parse),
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
    screen.set_tabs(
        app.config
            .resolved
            .slot_tabs(PLUGIN, DETAIL_SLOT, &DetailTab::ALL, DetailTab::key),
        cx,
    );
    screen.sync_other_tabs(&app.config, cx);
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
        let opened = self.screen.read(cx).opened();
        serde_json::to_value(ProjectsState {
            detail_id: opened.map(|(id, _)| id.to_owned()),
            tab: opened.map(|(_, tab)| tab.key().to_owned()),
        })
        .unwrap_or_default()
    }

    fn handle(&self, intent: &Intent, _: &mut Window, cx: &mut App) -> bool {
        screen::act(&self.screen, &self.workspace, cx, sync, |screen, cx| {
            let id = intent.text("id").map(str::to_owned);
            match (intent.name.as_str(), id) {
                (intents::PROJECT_OPEN, Some(id)) => screen.open_project(id, cx),
                (intents::PROJECT_SETTINGS_OPEN, Some(id)) => {
                    screen.open_project_tab(id, DetailTab::Harnesses, cx)
                }
                (intents::PROJECT_OPEN | intents::PROJECT_SETTINGS_OPEN, None) => {}
                (intents::PROJECT_CLOSE, _) => screen.close_project(cx),
                (intents::PROJECT_IMPORT, _) => screen.show_import(cx),
                _ => return false,
            }
            true
        })
    }

    fn shown(&self, cx: &App) -> Option<Shown> {
        let opened = self.screen.read(cx).opened();
        Some(Shown::projects(opened.map(|(id, tab)| (id, tab.key()))))
    }
}
