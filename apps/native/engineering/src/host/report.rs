//! "Report bug": what the window shows and the computer it runs on, gathered
//! for the report, with the failed call it starts from when there is one.

use super::AppWindow;
use autopilot_shared::bug_report::{self as rules, Environment, FailingCall, Here, Shown, Snapshot};
use autopilot_shared::surface::Route;
use gpui::{Context, Window};

impl AppWindow {
    pub(crate) fn report_bug(
        &mut self,
        failing_call: Option<FailingCall>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app = self.app(cx).clone();
        let shown = self
            .active_view()
            .and_then(|view| view.shown(cx))
            .unwrap_or_else(|| {
                let label = app
                    .config
                    .resolved
                    .view(&self.active)
                    .map(|view| app.config.view_title(view))
                    .unwrap_or_default();
                Shown::view(&self.active, &label)
            });
        let route = match &shown.workstream {
            Some(ws) => Route::workstream(ws.id.clone()),
            None => Route::view(self.active.as_str()),
        };
        let size = window.viewport_size();
        let report = rules::context(Snapshot {
            shown,
            project_filter: app.scope.project_id().map(str::to_owned),
            projects: &app.projects,
            runtimes: &app.runtimes,
            harnesses: &app.harnesses,
            connection: self.connection.label(),
            url: route.native_url(),
            version: None,
            environment: Environment::detect(
                &crate::updates::current().report_version(env!("CARGO_PKG_VERSION")),
                (f32::from(size.width), f32::from(size.height)),
                window.scale_factor(),
            ),
            errors: rules::recent_errors(),
            now: rules::now_iso(),
            here: Here::detect(),
            failing_call,
        });
        self.bug_report
            .update(cx, |reporter, cx| reporter.open(report, window, cx));
    }
}
