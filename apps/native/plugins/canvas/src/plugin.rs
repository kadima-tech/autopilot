//! The Canvas view as the host sees it.

use super::model::{CanvasTab, InspectorTab, Representation};
use super::{board, CanvasScreen, CANVAS_OPEN};
use autopilot_kit::screen;
use autopilot_plugin::{Intent, Plugin, Registrar, View, Workspace};
use autopilot_shared::layout::contribution_ref;
use autopilot_shared::stream::StreamMessage;
use gpui::{AnyView, App, Context, Entity, Window};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PLUGIN: &str = "autopilot.canvas";
/// The slot other plugins add chat widgets to the design agent's chat through.
const CHAT_SLOT: &str = "chat";

/// What the view remembers about this window.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct CanvasState {
    wireframe: bool,
    /// The open tab, so the design agent's chat stays open across launches.
    tab: CanvasTab,
    /// The inspector's tab beside the canvas.
    inspector: InspectorTab,
    /// The design ticket open on its isolated canvas.
    #[serde(skip_serializing_if = "Option::is_none")]
    ticket: Option<String>,
}

pub struct CanvasPlugin;

impl Plugin for CanvasPlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.bindings(board::bindings());
        registrar.view("view", |context, _, cx| {
            let saved: CanvasState = context.saved();
            let (client, links) = (context.client.clone(), context.links.clone());
            let chat = context.chat_slot(&contribution_ref(PLUGIN, CHAT_SLOT));
            let screen = screen::mount(&context, cx, sync, |cx| {
                let registry = chat.build(autopilot_chat::widgets::builtins(), cx);
                let repr = if saved.wireframe {
                    Representation::Wireframe
                } else {
                    Representation::Design
                };
                let mut screen = CanvasScreen::new(
                    client,
                    links,
                    registry,
                    repr,
                    saved.tab,
                    saved.inspector,
                    cx,
                );
                screen.reopen_ticket(saved.ticket.clone());
                screen
            });
            Box::new(CanvasView {
                screen,
                workspace: context.workspace,
            })
        });
    }
}

fn sync(screen: &mut CanvasScreen, app: &Workspace, cx: &mut Context<CanvasScreen>) {
    let project = app.scope.project_id().map(str::to_owned);
    let name = app
        .scope_project()
        .map(|project| project.name.clone())
        .unwrap_or_default();
    let applications = app
        .scope_project()
        .map(|project| project.applications())
        .unwrap_or_default();
    screen.set_project(project, name, cx);
    screen.set_applications(applications, cx);
}

struct CanvasView {
    screen: Entity<CanvasScreen>,
    workspace: Entity<Workspace>,
}

impl View for CanvasView {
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
        serde_json::to_value(CanvasState {
            wireframe: screen.repr() == Representation::Wireframe,
            tab: screen.tab(),
            inspector: screen.inspector(),
            ticket: screen.open_ticket_id(),
        })
        .unwrap_or_default()
    }

    fn handle(&self, intent: &Intent, _: &mut Window, cx: &mut App) -> bool {
        // The host has already scoped the window to the intent's project.
        screen::act(&self.screen, &self.workspace, cx, sync, |_, cx| {
            cx.notify();
            intent.name == CANVAS_OPEN
        })
    }
}
