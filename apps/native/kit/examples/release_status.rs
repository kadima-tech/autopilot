//! The deployment status chips (Planning header) and a release's recorded
//! steps, rendered from a fixture: production healthy, staging stale, preview
//! with no status source, and one failed release with its steps.
//!
//!   cargo run -p autopilot-kit --example release_status [--capture out.png] [--capture-hidden]

use autopilot_kit::release::{release_row, release_steps, status_chips};
use autopilot_shared::environments::{EnvironmentLedger, ReleaseRecord};
use autopilot_shared::present::now_seconds;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Window, WindowBounds,
    WindowOptions,
};
use serde_json::json;

fn fixtures() -> (EnvironmentLedger, ReleaseRecord) {
    let ago = |minutes: i64| {
        autopilot_shared::bug_report::iso_from_millis((now_seconds() - minutes * 60) * 1000)
    };
    let ledger = serde_json::from_value(json!({
        "projectId": "proj_notes",
        "environments": [
            {"id": "env_prod", "name": "Production", "kind": "production", "state": {
                "health": "healthy", "version": "1.4.0", "source": "provider",
                "checkedAt": ago(2), "detail": "Deployed from main"}},
            {"id": "env_stage", "name": "Staging", "kind": "staging", "state": {
                "health": "degraded", "version": "1.5.0-rc1", "source": "last-known",
                "checkedAt": ago(300), "stale": true}},
            {"id": "env_prev", "name": "Preview", "kind": "preview", "state": {
                "health": "unknown", "source": "unknown",
                "detail": "No state provider is connected for this environment."}},
        ],
        "runbook": true,
    }))
    .unwrap();
    let release = serde_json::from_value(json!({
        "id": "rel_1", "environmentId": "env_prod", "environmentName": "Production",
        "version": "1.5.0", "status": "failed", "triggeredBy": "user",
        "message": "Failed at \"Publish package\"; the tag v1.5.0 exists, nothing is published.",
        "failedStep": "Publish package", "createdAt": ago(12),
        "steps": [
            {"kind": "status", "name": "Production before: healthy, 1.4.0", "state": "info", "at": ago(12)},
            {"kind": "check", "name": "CI green on main", "state": "passed", "at": ago(11)},
            {"kind": "check", "name": "Changelog updated", "state": "passed", "at": ago(11)},
            {"kind": "step", "name": "Tag v1.5.0", "state": "passed", "at": ago(10)},
            {"kind": "step", "name": "Publish package", "state": "failed",
             "detail": "npm publish: 403, the project grants no publish right", "at": ago(9)},
        ],
    }))
    .unwrap();
    (ledger, release)
}

struct Root;

impl Render for Root {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let (ledger, release) = fixtures();
        let now = now_seconds();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(status_chips(&ledger, now))
            .child(release_row(&release, now))
            .child(release_steps(&release))
    }
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1000.), px(300.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Root
            })
        });
        if window.is_err() {
            cx.quit();
        }
        if !capture.hide_window() {
            cx.activate(true);
        }
    });
}
