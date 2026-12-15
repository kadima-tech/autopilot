//! cargo run -p autopilot-plugin-formal-verification --example statecharts [-- --capture out.png --capture-hidden]

use autopilot_plugin_formal_verification::Models;
use autopilot_shared::api::ApiClient;
use autopilot_shared::stategraph::{read_chart, RunCharts, RunDetail, RunSource, RunSummary};
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Entity, TitlebarOptions, WindowBounds,
    WindowOptions,
};
use serde_json::json;

const HEAD: &str = include_str!("../../../../../crates/contracts/tests/fixtures/stategraph/rate-limiter/chart.mmd");
const HEAD_REPORT: &str = include_str!("../../../../../crates/contracts/tests/fixtures/stategraph/rate-limiter/report.md");
const BASE: &str = include_str!("../../../../../crates/contracts/tests/fixtures/stategraph/rate-limiter-locked/chart.mmd");
const BASE_REPORT: &str = include_str!("../../../../../crates/contracts/tests/fixtures/stategraph/rate-limiter-locked/report.md");

fn models() -> Models {
    let chart = read_chart(&json!({
        "id": "rate-limiter",
        "repository": "notes-api",
        "title": "Rate limiter",
        "kind": "tla+",
        "covers": ["src/limiter.ts"],
        "rules": [{ "name": "NeverOver", "sentence": "A key never gets more than the limit a minute" }],
        "base": { "ref": "main", "mermaid": BASE, "report": BASE_REPORT, "exitCode": 0 },
        "head": { "ref": "3f1c2a0", "mermaid": HEAD, "report": HEAD_REPORT, "exitCode": 1, "seconds": 3.1 },
        "leftOut": "Several API nodes, and the clock",
        "command": "statechart RateLimiter.tla --view view.mjs --out out"
    }))
    .unwrap();
    let run = RunSummary {
        id: "nturn_1".into(),
        at: "2026-12-14T14:20:00Z".into(),
        state: "drawn".into(),
        verdict: "broken".into(),
        source: RunSource { title: Some("Cache the rate limiter count".into()), number: Some(1011), ..Default::default() },
        ..Default::default()
    };
    let detail = RunDetail {
        run: RunCharts { charts: vec![chart], ..Default::default() },
        verdict: "This change breaks a rule that held before: A key never gets more than the limit a minute (Rate limiter). The shortest way to break it takes 6 steps.".into(),
    };
    Models::preview(ApiClient::new("http://127.0.0.1:1"), run, detail)
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1100.), px(1000.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Statecharts".into()), ..Default::default() }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            let view: Entity<Models> = cx.new(|_| models());
            if let Some(request) = capture.request() {
                harness::capture_after(request, window, cx);
            }
            cx.new(|_| Root(view))
        });
        if window.is_err() {
            cx.quit();
        }
        if !capture.hide_window() {
            cx.activate(true);
        }
    });
}

struct Root(Entity<Models>);

impl Render for Root {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().bg(color(theme().base.bg)).text_color(color(theme().base.text)).font_family(UI_FONT).text_size(px(13.)).child(self.0.clone())
    }
}
