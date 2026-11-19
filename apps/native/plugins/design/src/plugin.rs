//! The Design view as the host sees it.

use super::{preview, DesignScreen};
use autopilot_kit::screen;
use autopilot_kit::OtherTabs;
use autopilot_plugin::{intents, Intent, Plugin, Registrar, View, Workspace};
use autopilot_shared::bug_report::{Shown, TaskOnShow};
use autopilot_shared::design::DesignTab;
use autopilot_shared::layout::contribution_ref;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::usage::ActiveHarness;
use autopilot_shared::view_state::DesignState;
use gpui::{AnyView, App, Context, Entity, Window};
use serde_json::Value;

pub const PLUGIN: &str = "autopilot.design";
/// The slot the tab strip fills.
const TABS_SLOT: &str = "tabs";
/// The slot other plugins add Design chat widgets to.
const CHAT_SLOT: &str = "chat";

pub struct DesignPlugin;

impl Plugin for DesignPlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.bindings(preview::bindings());
        registrar.view("view", |context, _, cx| {
            let saved: DesignState = context.saved();
            let (client, links) = (context.client.clone(), context.links.clone());
            let chat = context.chat_slot(&contribution_ref(PLUGIN, CHAT_SLOT));
            let others = OtherTabs::new(context.clone(), PLUGIN, TABS_SLOT);
            let screen = screen::mount(&context, cx, sync, |cx| {
                DesignScreen::new(
                    client,
                    links,
                    saved.task_id,
                    DesignTab::parse(saved.tab.as_deref()),
                    chat,
                    cx,
                )
                .with_other_tabs(others)
            });
            Box::new(DesignView {
                screen,
                workspace: context.workspace,
            })
        });
    }
}

fn sync(screen: &mut DesignScreen, app: &Workspace, cx: &mut Context<DesignScreen>) {
    screen.set_tabs(
        app.config
            .resolved
            .slot_tabs(PLUGIN, TABS_SLOT, &DesignTab::ALL, DesignTab::key),
        cx,
    );
    screen.sync_other_tabs(&app.config, cx);
    screen.set_projects(app.projects.clone());
    screen.set_project(app.scope.project_id().map(str::to_owned), cx);
}

struct DesignView {
    screen: Entity<DesignScreen>,
    workspace: Entity<Workspace>,
}

impl View for DesignView {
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
        serde_json::to_value(DesignState {
            task_id: screen.selected().map(str::to_owned),
            tab: Some(screen.tab().key().to_owned()),
        })
        .unwrap_or_default()
    }

    fn handle(&self, intent: &Intent, window: &mut Window, cx: &mut App) -> bool {
        screen::act(&self.screen, &self.workspace, cx, sync, |screen, cx| {
            match intent.name.as_str() {
                intents::DESIGN_TASK_OPEN => {
                    if let Some(id) = intent.text("id") {
                        screen.focus_task(id.to_owned(), cx);
                    }
                }
                intents::NEW_ITEM => screen.show_new_design(window, cx),
                intents::TAB_SHOW => {
                    if let Some(tab) = intent.tab(&screen.tabs, DesignTab::key) {
                        screen.set_tab(tab, cx);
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
        let screen = self.screen.read(cx);
        let task = screen.selected_task().map(|task| TaskOnShow {
            id: task.id.clone(),
            title: task.title.clone(),
            status: task.status.clone(),
            project_id: task.project_id.clone(),
        });
        Some(Shown::design(screen.selected().map(str::to_owned), task))
    }
}
