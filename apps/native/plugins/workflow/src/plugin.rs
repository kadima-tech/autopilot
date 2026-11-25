//! The workflow canvas as the host sees it. A project's toggle lists it after
//! that project's nodes. The graph is the stored workflow; a project that has
//! not saved one is shown the default, and edits are written back one at a time.

use super::screen::{sync, WorkflowScreen};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_plugin::{Plugin, Registrar, View};
use autopilot_shared::projects::workflow_editor;
use autopilot_shared::stream::StreamMessage;
use gpui::{AnyView, App, Entity};

pub struct WorkflowPlugin;

impl Plugin for WorkflowPlugin {
    fn id(&self) -> &'static str {
        workflow_editor::PLUGIN_ID
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.view("view", |context, _, cx| {
            let screen = screen::mount(&context, cx, sync, |cx| {
                WorkflowScreen::open(context.client.clone(), cx)
            });
            Box::new(WorkflowView { screen })
        });
    }
}

struct WorkflowView {
    screen: Entity<WorkflowScreen>,
}

impl View for WorkflowView {
    fn element(&self) -> AnyView {
        self.screen.clone().into()
    }

    fn on_stream(&self, message: &StreamMessage, cx: &mut App) {
        if let StreamMessage::Other(kind) = message {
            if kind == "projects" {
                self.screen.update(cx, |screen, cx| screen.reload(cx));
            }
        }
    }
}

impl gpui::EventEmitter<ScreenEvent> for WorkflowScreen {}
