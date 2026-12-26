use crate::screen::{sync, RequestsScreen};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_plugin::{intents, Intent, Plugin, Registrar, View};
use autopilot_shared::request_page;
use autopilot_shared::shell::Place;
use gpui::{AnyView, App, Entity, Window};

pub struct RequestsPlugin;

impl Plugin for RequestsPlugin {
    fn id(&self) -> &'static str {
        request_page::PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.view("view", |context, _, cx| {
            let screen = screen::mount(&context, cx, sync, |cx| RequestsScreen::new(&context, cx));
            Box::new(RequestsView { screen })
        });
    }
}

struct RequestsView {
    screen: Entity<RequestsScreen>,
}

impl View for RequestsView {
    fn element(&self) -> AnyView {
        self.screen.clone().into()
    }

    fn handle(&self, intent: &Intent, window: &mut Window, cx: &mut App) -> bool {
        self.screen.update(cx, |screen, cx| {
            screen.set_back(intent.text("from"));
            match (intent.name.as_str(), intent.text("id")) {
                (intents::REQUEST_OPEN, Some(id)) => screen.open(id, window, cx),
                (intents::REQUESTS_HANDLED, _) => screen.show_handled(cx),
                _ => return false,
            }
            true
        })
    }

    fn place(&self, cx: &App) -> Place {
        self.screen.read(cx).place()
    }
}

impl gpui::EventEmitter<ScreenEvent> for RequestsScreen {}
