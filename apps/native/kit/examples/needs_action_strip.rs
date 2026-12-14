//! cargo run -p autopilot-kit --example needs_action_strip [--capture out.png] [--capture-hidden]

use autopilot_kit::needs_action::{open_button, strip};
use autopilot_shared::design::ProjectTask;
use autopilot_shared::needs_action::of_task;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Window, WindowBounds,
    WindowOptions,
};
use serde_json::json;

fn tickets() -> Vec<ProjectTask> {
    [
        json!({ "id": "t1", "status": "in_progress", "workstreams": [{ "id": "ws_1", "status": "needs_action", "updatedAt": "1" }],
            "discovery": { "status": "options_proposed", "open": true, "label": "Needs you · Choose an approach" } }),
        json!({ "id": "t2", "status": "in_progress", "workstreams": [{ "id": "ws_2", "status": "needs_action", "updatedAt": "1" }],
            "discovery": { "status": "blocked", "open": true, "label": "Needs you · Missing access" } }),
        json!({ "id": "t3", "status": "in_progress", "workstreams": [{ "id": "ws_3", "status": "needs_action", "updatedAt": "1" }],
            "discovery": { "status": "needs_human", "open": true, "failed": true, "label": "Needs you · A person decides" } }),
    ]
    .into_iter()
    .map(|task| serde_json::from_value(task).expect("task"))
    .collect()
}

struct Root;

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(24.))
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .children(tickets().iter().flat_map(of_task).enumerate().map(|(ix, item)| {
                let open = item.workstream.is_some().then(|| open_button(&ix.to_string()));
                strip(&item, open)
            }))
    }
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1000.), px(360.)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            if let Some(request) = capture.request() {
                harness::capture_after(request, window, cx);
            }
            cx.new(|_| Root)
        });
        if window.is_err() {
            cx.quit();
        }
        if !capture.hide_window() {
            cx.activate(true);
        }
    });
}
