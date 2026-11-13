//! "Report bug": what the window shows, gathered for the report.

use super::EngineeringView;
use autopilot_shared::bug_report::{self as rules, Environment, Snapshot, TaskOnShow};
use autopilot_shared::surface::{Route, Screen};
use gpui::{Context, Window};

impl EngineeringView {
    pub(super) fn report_bug(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.current_state(cx);
        let screen = state.screen.unwrap_or(Screen::Engineering);
        let route = match (screen, &state.workstream_id) {
            (Screen::Engineering, Some(id)) => Route::workstream(id.clone()),
            _ => Route::screen(screen),
        };
        let task = self.design.as_ref().and_then(|design| {
            design.read(cx).selected_task().map(|task| TaskOnShow {
                id: task.id.clone(),
                title: task.title.clone(),
                status: task.status.clone(),
                project_id: task.project_id.clone(),
            })
        });
        let workstreams: Vec<_> = self
            .workstreams
            .iter()
            .chain(self.archived.iter().flatten())
            .cloned()
            .collect();
        let size = window.viewport_size();
        let report = rules::context(Snapshot {
            state: &state,
            workstreams: &workstreams,
            projects: &self.project_order,
            task,
            runtimes: &self.runtimes,
            harnesses: &self.harnesses,
            connection: self.connection.label(),
            url: route.native_url(),
            version: None,
            environment: Environment::detect(
                env!("CARGO_PKG_VERSION"),
                (f32::from(size.width), f32::from(size.height)),
                window.scale_factor(),
            ),
            errors: rules::recent_errors(),
            now: rules::now_iso(),
        });
        self.bug_report
            .update(cx, |reporter, cx| reporter.open(report, window, cx));
    }
}
