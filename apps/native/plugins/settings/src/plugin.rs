//! The Settings view as the host sees it. The layout places it in the
//! Preferences window.

use autopilot_kit::screen;
use crate::settings::{SettingsScreen, SettingsSection};
use autopilot_kit::OtherTabs;
use autopilot_plugin::{intents, Intent, Plugin, Registrar, View, Workspace};
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::bug_report::Shown;
use gpui::{AnyView, App, Context, Entity, Window};

pub const PLUGIN: &str = "autopilot.settings";
/// The slot the sidebar's sections fill.
const SECTIONS_SLOT: &str = "sections";

pub struct SettingsPlugin;

impl Plugin for SettingsPlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.view("view", |context, _, cx| {
            let client = context.client.clone();
            let others = OtherTabs::new(context.clone(), PLUGIN, SECTIONS_SLOT);
            let app = context.workspace.read(cx);
            let (runtimes, harnesses) = (app.runtimes.clone(), app.harnesses.clone());
            let screen = screen::mount(&context, cx, sync, |cx| {
                SettingsScreen::new(client, runtimes, harnesses, cx).with_other_sections(others)
            });
            Box::new(SettingsView(screen))
        });
    }
}

fn sync(screen: &mut SettingsScreen, app: &Workspace, cx: &mut Context<SettingsScreen>) {
    screen.set_sections(
        app.config.resolved.slot_tabs(
            PLUGIN,
            SECTIONS_SLOT,
            &SettingsSection::ALL,
            SettingsSection::key,
        ),
        cx,
    );
    screen.sync_other_sections(&app.config, cx);
    screen.set_data(app.runtimes.clone(), app.harnesses.clone(), cx);
    screen.set_voice(app.voice.clone(), cx);
}

struct SettingsView(Entity<SettingsScreen>);

impl View for SettingsView {
    fn element(&self) -> AnyView {
        self.0.clone().into()
    }

    fn on_stream(&self, message: &StreamMessage, cx: &mut App) {
        self.0
            .update(cx, |screen, cx| screen.on_stream(message, cx));
    }

    fn handle(&self, intent: &Intent, _: &mut Window, cx: &mut App) -> bool {
        if intent.name != intents::SETTINGS_SECTION_OPEN {
            return false;
        }
        let Some(section) = intent.text("section") else {
            return false;
        };
        self.0
            .update(cx, |screen, cx| screen.open_section(section, cx))
    }

    fn shown(&self, _: &App) -> Option<Shown> {
        Some(Shown::view("settings", "Settings"))
    }
}
