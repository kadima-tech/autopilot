mod models;

pub use models::Models;

use autopilot_plugin::{Plugin, Registrar, Subject, View};
use gpui::{AnyView, App, AppContext, Entity};


pub const PLUGIN: &str = "autopilot.formal-verification";

pub struct FormalVerificationPlugin;

impl Plugin for FormalVerificationPlugin {
    fn id(&self) -> &'static str {
        PLUGIN
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.tab("models", |context, _, cx| {
            let project = context.subject.project_id.clone();
            let client = context.client.clone();
            Box::new(ModelsTab(cx.new(|cx| Models::new(client, project, cx))))
        });
    }
}

struct ModelsTab(Entity<Models>);

impl View for ModelsTab {
    fn element(&self) -> AnyView {
        self.0.clone().into()
    }

    fn subject_changed(&self, subject: &Subject, cx: &mut App) {
        let project = subject.project_id.clone();
        self.0
            .update(cx, |models, cx| models.show(project, cx));
    }
}
