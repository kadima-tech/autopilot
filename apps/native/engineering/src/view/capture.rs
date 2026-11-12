//! The window's side of global capture: ⌘⇧M, the menu-bar item, the top
//! bar's Capture button, and "Open note" from the filed toast.

use super::EngineeringView;
use crate::capture::{self, CaptureCenter, OpenNotes, ToggleCapture};
use autopilot_shared::present::ProjectScope;
use autopilot_shared::surface::Screen;
use gpui::{Context, Entity, IntoElement, Window};

impl EngineeringView {
    /// Bring the window forward with the quick capture open.
    pub fn open_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        cx.activate(true);
        self.capture
            .update(cx, |capture, cx| capture.open(window, cx));
    }

    pub(super) fn toggle_capture(
        &mut self,
        _: &ToggleCapture,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capture
            .update(cx, |capture, cx| capture.toggle(window, cx));
    }

    pub(super) fn on_capture_event(
        &mut self,
        _: Entity<CaptureCenter>,
        OpenNotes(project): &OpenNotes,
        cx: &mut Context<Self>,
    ) {
        self.set_scope(ProjectScope::Project(project.clone()), cx);
        self.navigate(Screen::Planning, cx);
        if let Some(planning) = &self.planning {
            planning.update(cx, |screen, cx| screen.show_notes(cx));
        }
    }

    pub(super) fn sync_capture_projects(&mut self, cx: &mut Context<Self>) {
        let projects = self
            .project_order
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        self.capture
            .update(cx, |capture, cx| capture.set_projects(projects, cx));
    }

    pub(super) fn capture_trigger(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let center = self.capture.downgrade();
        capture::trigger(self.capture.read(cx).awaiting(), move |window, cx| {
            let _ = center.update(cx, |capture, cx| capture.open(window, cx));
        })
    }
}
