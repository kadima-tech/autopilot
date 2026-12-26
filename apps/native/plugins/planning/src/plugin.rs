use super::PlanningScreen;
use autopilot_kit::screen;
use autopilot_kit::OtherTabs;
use autopilot_plugin::{intents, Intent, Plugin, Registrar, View, Workspace};
use autopilot_shared::bug_report::Shown;
use autopilot_shared::layout::contribution_ref;
use autopilot_shared::planning::PlanningTab;
use autopilot_shared::present::{self, ProjectFilters};
use autopilot_shared::shell::Place;
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::usage::ActiveHarness;
use autopilot_shared::view_state::PlanningState;
use gpui::{AnyElement, AnyView, App, Context, Entity, Window};
use serde_json::Value;

pub const PLUGIN: &str = "autopilot.planning";
const TABS_SLOT: &str = "tabs";
const CHAT_SLOT: &str = "chat";

pub struct PlanningPlugin;

impl Plugin for PlanningPlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.view("view", |context, _, cx| {
            let saved: PlanningState = context.saved();
            let (client, links) = (context.client.clone(), context.links.clone());
            let chat = context.chat_slot(&contribution_ref(PLUGIN, CHAT_SLOT));
            let others = OtherTabs::new(context.clone(), PLUGIN, TABS_SLOT);
            let screen = screen::mount(&context, cx, sync, |cx| {
                PlanningScreen::new(
                    client,
                    links,
                    saved.conversations,
                    PlanningTab::parse(saved.tab.as_deref()),
                    chat,
                    cx,
                )
                .with_board_filters(saved.board, cx)
                .with_open_mcp(saved.mcp)
                .with_other_tabs(others)
            });
            Box::new(PlanningView {
                screen,
                workspace: context.workspace,
            })
        });
    }
}

fn sync(screen: &mut PlanningScreen, app: &Workspace, cx: &mut Context<PlanningScreen>) {
    let projects =
        present::filter_projects(&app.projects, &ProjectFilters::default(), &app.workstreams)
            .iter()
            .map(|project| (project.id.clone(), project.name.clone()))
            .collect();
    screen.set_shell(app.shell, cx);
    screen.set_tabs(
        app.config
            .resolved
            .slot_tabs(PLUGIN, TABS_SLOT, &PlanningTab::PRIMARY, PlanningTab::key),
        cx,
    );
    screen.sync_other_tabs(&app.config, cx);
    screen.set_projects(projects, app.scope.project_id().map(str::to_owned), cx);
    screen.set_workstreams(app.workstreams.clone(), cx);
    screen.set_project_record(
        app.scope.project_id().and_then(|id| app.project(id)).cloned(),
        cx,
    );
}

struct PlanningView {
    screen: Entity<PlanningScreen>,
    workspace: Entity<Workspace>,
}

impl View for PlanningView {
    fn element(&self) -> AnyView {
        self.screen.clone().into()
    }

    fn on_stream(&self, message: &StreamMessage, cx: &mut App) {
        if let StreamMessage::Workstream(workstream) = message {
            self.screen.update(cx, |screen, cx| screen.work_changed(&workstream.id, cx));
        }
        if screen::is_hint(message) {
            self.screen
                .update(cx, |screen, cx| screen.on_stream(message, cx));
        }
    }

    fn state(&self, cx: &App) -> Value {
        let screen = self.screen.read(cx);
        serde_json::to_value(PlanningState {
            conversations: screen.remembered().clone(),
            tab: Some(screen.tab().key().to_owned()),
            mcp: screen.open_mcp_id().map(str::to_owned),
            board: screen.board_filters().clone(),
        })
        .unwrap_or_default()
    }

    fn handle(&self, intent: &Intent, window: &mut Window, cx: &mut App) -> bool {
        screen::act(&self.screen, &self.workspace, cx, sync, |screen, cx| {
            match intent.name.as_str() {
                intents::TASK_OPEN => {
                    if let Some(id) = intent.text("id") {
                        screen.focus_task(id.to_owned(), cx);
                        if intent.args.get(intents::TASK_PAGE).and_then(|v| v.as_bool()) == Some(true) {
                            screen.open_task(id.to_owned(), cx);
                        }
                    }
                }
                intents::NOTES_OPEN => {
                    screen.show_notes(cx);
                    if let Some(id) = intent.text("id") {
                        screen.open_note(id.to_owned(), cx);
                    }
                }
                intents::PM_OPEN => {
                    screen.show_pm(intent.text("conversation").map(str::to_owned), cx)
                }
                intents::BOARD_OPEN => screen.show_board(cx),
                intents::PROJECT_SETTINGS_OPEN => {
                    screen.show_other(intents::PROJECT_SETTINGS_TAB, window, cx)
                }
                intents::TAB_SHOW => {
                    match (intent.tab(&screen.tabs, PlanningTab::key), intent.text("tab")) {
                        (Some(tab), _) => screen.set_tab(tab, cx),
                        (None, Some(other)) => screen.show_other(other, window, cx),
                        (None, None) => {}
                    }
                }
                intents::NEW_ITEM => {
                    if screen.tab() == PlanningTab::Board {
                        screen.show_new_task("backlog", window, cx)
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
        Some(Shown::planning(self.screen.read(cx).tab().key()))
    }

    fn place(&self, cx: &App) -> Place {
        self.screen.read(cx).place()
    }

    fn actions(&self, cx: &mut App) -> Vec<AnyElement> {
        self.screen.update(cx, |screen, cx| screen.header_actions(cx))
    }
}
