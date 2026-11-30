//! The Planning "In flight" panel from fixture initiatives, for the states a
//! capture of the running app cannot reach (an opened initiative, a signed-off
//! one, loading and the load error).
//!
//!   cargo run -p autopilot-plugin-planning --example in_flight -- \
//!     --state list|detail|detail-done|signed-off|empty|loading|error \
//!     --capture out.png --exit-after-capture --capture-hidden

use autopilot_plugin_planning::InFlightPanel;
use autopilot_shared::initiatives::Initiative;
use autopilot_ui::harness;
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use serde_json::json;
use std::rc::Rc;

struct Root {
    panel: Entity<InFlightPanel>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().flex().child(self.panel.clone())
    }
}

/// Today, `hh:mm` UTC, so the captions read as they do in the app.
fn today(clock: &str) -> String {
    let now = autopilot_shared::present::now_seconds();
    let (y, m, d) = autopilot_shared::present::civil_from_days(now.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}T{clock}:00.000Z")
}

fn initiatives() -> Vec<Initiative> {
    let item = |id: &str, kind: &str, label: &str, title: &str, owner: &str, state: &str, state_label: &str, tone: &str| {
        json!({"id":id,"kind":kind,"kindLabel":label,"title":title,"owner":owner,"state":state,"stateLabel":state_label,"tone":tone})
    };
    let row = |id: &str, title: &str, status: &str, label: &str, tone: &str, headline: &str, owner: &str| {
        json!({"id":id,"title":title,"status":status,"statusLabel":label,"tone":tone,"headline":headline,"owner":owner})
    };
    let mut rate = row("init_rate", "API rate limiting", "needs_check", "Needs a check", "attention", "Retry path still unverified", "Platform");
    rate["items"] = json!([
        item("i1", "check", "Check", "Retry-path regression", "QA", "open", "Open", "attention"),
        item("i2", "watch", "Watch", "429 rate · review Friday", "SRE", "watching", "Watching", "info"),
        item("i3", "flag", "Flag", "notes_rate_limit", "SRE", "active", "Active", "info"),
        item("i4", "cleanup", "Cleanup", "Remove rollout fallback", "Platform", "open", "Open", "attention"),
        item("i5", "ticket", "Ticket", "Rate-limit the public API", "Platform", "done", "Done", "good"),
        item("i6", "ticket", "Ticket", "Seam derivation core", "Platform", "done", "Done", "good"),
    ]);
    rate["latest"] = json!({"actorKind":"pm","actorName":"Project manager","summary":"Completed implementation",
        "evidence":[{"kind":"pr","label":"PR #184 · API checks passed"}],"at":today("09:42")});
    let mut signed = row("init_signed", "Notes import", "signed_off", "Signed off", "good", "Signed off", "Platform");
    signed["proof"] = json!([
        {"kind":"run","label":"Run run_5a1c · retry checks passed"},
        {"kind":"brief","label":"Worker report · 429 rate within threshold"},
        {"kind":"pr","label":"PR #61 · flag and fallback removed"},
    ]);
    signed["signedOff"] = json!({"by":"You","at":today("15:20"),"note":""});
    signed["events"] = json!([
        {"actorName":"You","summary":"You signed off","at":today("15:20")},
        {"actorName":"Project manager","summary":"Completed cleanup","at":today("14:10")},
    ]);
    serde_json::from_value(json!([
        rate,
        row("init_reconnect", "Reconnect reliability", "watching", "Watching", "info", "Duplicate sync after reconnect", "Platform"),
        row("init_export", "Safer notes export", "needs_cleanup", "Needs cleanup", "attention", "Remove the old export flag", "SRE"),
        row("init_list", "Faster notes list", "ready", "Ready for sign-off", "good", "Review the staging behavior", "Maya Chen"),
        row("init_search", "Full-text search", "in_progress", "In progress", "info", "Indexing work underway", "Platform"),
        signed,
    ]))
    .expect("fixture initiatives")
}

fn main() {
    let mut state = "list".to_owned();
    let capture = harness::fixture_flags(|arg, value| {
        if arg == "--state" {
            state = value().unwrap_or_default();
        }
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(520.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("In flight".into()), ..Default::default() }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                let panel = cx.new(|cx| {
                    let mut panel = InFlightPanel::new();
                    panel.on_ask(Rc::new(|_, _, _| {}));
                    match state.as_str() {
                        "loading" => {}
                        "error" => panel.set_failed(cx),
                        "empty" => panel.set_initiatives(Vec::new(), cx),
                        other => {
                            panel.set_initiatives(initiatives(), cx);
                            match other {
                                "detail" => panel.open(Some("init_rate".into()), cx),
                                "detail-done" => {
                                    panel.open(Some("init_rate".into()), cx);
                                    panel.set_show_done_items(true, cx);
                                }
                                "signed-off" => panel.open(Some("init_signed".into()), cx),
                                _ => panel.set_show_signed_off(true, cx),
                            }
                        }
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
