use super::{EngineeringScreen, Tab, PLUGIN};
use autopilot_plugin::{intents, HostRequest, Intent, Plugin, Registrar, View};
use autopilot_shared::bug_report::Shown;
use autopilot_shared::present::ProjectScope;
use autopilot_shared::shell::{AgentRef, Place, ShellKind};
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::usage::ActiveHarness;
use gpui::{AnyElement, AnyView, App, AppContext, Entity, Window};
use serde_json::Value;

pub struct EngineeringPlugin;

impl Plugin for EngineeringPlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.command("all-work", |host| {
            host.request(HostRequest::Scope(ProjectScope::All));
            host.request(HostRequest::Show {
                handles: intents::WORKSTREAM_OPEN.to_owned(),
                project: None,
            });
        });
        registrar.view("view", |context, _, cx| {
            Box::new(EngineeringView(
                cx.new(|cx| EngineeringScreen::new(context, cx)),
            ))
        });
    }
}

struct EngineeringView(Entity<EngineeringScreen>);

impl View for EngineeringView {
    fn element(&self) -> AnyView {
        self.0.clone().into()
    }

    fn on_stream(&self, message: &StreamMessage, cx: &mut App) {
        self.0
            .update(cx, |screen, cx| screen.on_stream(message, cx));
    }

    fn state(&self, cx: &App) -> Value {
        serde_json::to_value(self.0.read(cx).state()).unwrap_or_default()
    }

    fn handle(&self, intent: &Intent, _: &mut Window, cx: &mut App) -> bool {
        self.0.update(cx, |screen, cx| match intent.name.as_str() {
            intents::WORKSTREAM_OPEN => {
                if let Some(id) = intent.text("id") {
                    let tab = intent.text("tab").and_then(|_| intent.tab(&screen.tabs(), Tab::key));
                    let focus = intent.text("focus").map(str::to_owned);
                    screen.open_workstream(id.to_owned(), tab, focus, cx);
                }
                true
            }
            intents::SELECT_NEXT | intents::SELECT_PREVIOUS if screen.app.shell == ShellKind::Tree => false,
            intents::SELECT_NEXT => {
                screen.move_selection(1, cx);
                true
            }
            intents::SELECT_PREVIOUS => {
                screen.move_selection(-1, cx);
                true
            }
            intents::TAB_SHOW => {
                if let Some(tab) = intent.tab(&screen.tabs(), Tab::key) {
                    screen.set_tab(tab, cx);
                }
                true
            }
            _ => false,
        })
    }

    fn actions(&self, cx: &mut App) -> Vec<AnyElement> {
        self.0.update(cx, |screen, cx| screen.crumb_actions(cx))
    }

    fn active_harness(&self, cx: &App) -> Option<ActiveHarness> {
        let run = self.0.read(cx).selected_workstream()?.latest_run.as_ref()?;
        (!run.adapter.is_empty()).then(|| ActiveHarness {
            adapter: Some(run.adapter.clone()),
            profile: run.profile_id.clone(),
            model: run.model.clone(),
        })
    }

    fn shown(&self, cx: &App) -> Option<Shown> {
        Some(Shown::engineering(
            self.0.read(cx).selected_workstream().cloned(),
        ))
    }

    fn place(&self, cx: &App) -> Place {
        let screen = self.0.read(cx);
        Place {
            agent: screen.selected.clone().map(AgentRef::Workstream),
            title: screen.selected_workstream().map(|ws| ws.title.clone()),
            ..Place::default()
        }
    }
}
