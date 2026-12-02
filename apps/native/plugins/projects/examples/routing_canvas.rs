//! The model routing canvas on a policy being built, from a fixture (the app's
//! own capture cannot click or drag).
//!
//!   cargo run -p autopilot-plugin-projects --example routing_canvas -- \
//!     --capture out.png --capture-delay-ms 1500 --exit-after-capture --capture-hidden
//!   … --pulling   a line held down from the Jev selector's "No eligible model"
//!                 output, on its way to a fallback not yet added

use autopilot_plugin_projects::RoutingPanel;
use autopilot_shared::routing::{NodeKind, Policy};
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use serde_json::json;

struct Root {
    panel: Entity<RoutingPanel>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .p(px(16.))
            .bg(color(base.bg))
            .text_color(color(base.text))
            .child(self.panel.clone())
    }
}

fn kinds() -> Vec<NodeKind> {
    let port = |id: &str, label: &str, kind: &str| json!({ "id": id, "label": label, "type": kind });
    serde_json::from_value(json!([
        { "id": "input.context", "label": "Context / input", "start": true, "inputs": [],
          "outputs": [port("next", "Context", "context")] },
        { "id": "condition.risk", "label": "Risk gate", "inputs": [port("in", "Context", "context")],
          "outputs": [port("match", "Match", "context"), port("no-match", "No match", "context")] },
        { "id": "select.jev", "label": "Jev selector", "inputs": [port("in", "Context", "context")],
          "outputs": [port("selected", "Selected", "model"), port("none", "No eligible model", "context")] },
        { "id": "model.target", "label": "Model target", "terminal": true,
          "inputs": [port("in", "Model", "model")], "outputs": [] },
        { "id": "model.fallback", "label": "Fallback model", "terminal": true,
          "inputs": [port("in", "Context", "context")], "outputs": [] }
    ]))
    .expect("node kinds")
}

fn policy() -> Policy {
    let node = |id: &str, kind: &str, label: &str, x: f64, y: f64, config: serde_json::Value| {
        json!({ "id": id, "kind": kind, "label": label, "position": { "x": x, "y": y }, "config": config })
    };
    let edge = |id: &str, from: &str, port: &str, to: &str, input: &str| {
        json!({ "id": id, "fromNode": from, "fromPort": port, "toNode": to, "toPort": input })
    };
    serde_json::from_value(json!({
        "id": "rpol_1", "projectId": "preview", "name": "Risky work goes to Jev", "version": 1,
        "nodes": [
            node("n1", "input.context", "Context / input", 30., 150., json!({})),
            node("n2", "condition.risk", "Risk gate", 290., 150., json!({ "risks": ["high", "critical"] })),
            node("n3", "select.jev", "Jev selector", 550., 40., json!({ "eligible": ["a", "b"] })),
            node("n4", "model.target", "Model target", 820., 20., json!({})),
            node("n5", "model.fallback", "Fallback model", 550., 290., json!({ "model": "claude/default" })),
        ],
        "edges": [
            edge("e1", "n1", "next", "n2", "in"),
            edge("e2", "n2", "match", "n3", "in"),
            edge("e3", "n3", "selected", "n4", "in"),
            edge("e4", "n2", "no-match", "n5", "in"),
        ]
    }))
    .expect("policy")
}

fn main() {
    let mut pulling = false;
    let capture = harness::fixture_flags(|arg, _| {
        if arg == "--pulling" {
            pulling = true;
        }
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Model routing".into()), ..Default::default() }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                let panel = cx.new(|cx| {
                    let mut panel = RoutingPanel::preview(kinds(), policy(), cx);
                    if pulling {
                        panel.preview_gesture(("n3", "none"), (700., 330.), cx);
                    }
                    panel
                });
                Root { panel }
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
