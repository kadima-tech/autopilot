//! The workflow canvas as the host sees it.
//!
//! The view is registered so the window can show it. It is not in the layout
//! or in a project's toggle yet: the graph it draws is a stub, and the
//! workflow model it should edit is still landing.

use super::screen::{sync, WorkflowScreen};
use autopilot_kit::screen::{self, ScreenEvent};
use autopilot_plugin::{Plugin, Registrar, View};
use autopilot_shared::projects::workflow_editor::{CanvasSource, StubCanvas};
use gpui::{AnyView, App, Entity};

pub struct WorkflowPlugin;

impl Plugin for WorkflowPlugin {
    fn id(&self) -> &'static str {
        "autopilot.workflow"
    }

    fn register(&self, registrar: &mut Registrar) {
        registrar.view("view", |context, _, cx| {
            let screen = screen::mount(&context, cx, sync, |cx| {
                WorkflowScreen::open(Box::new(StubCanvas::demo()) as Box<dyn CanvasSource>, false, cx)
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

    fn on_stream(&self, _: &autopilot_shared::stream::StreamMessage, _: &mut App) {}
}

impl gpui::EventEmitter<ScreenEvent> for WorkflowScreen {}
