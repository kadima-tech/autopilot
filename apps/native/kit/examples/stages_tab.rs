//! A workstream's Stages tab, rendered from fixtures: the latest result with
//! the earlier stages below it, or one stage's log. Nothing is fetched; the
//! live tab reads `GET /api/workstreams/:id/stages`.
//!
//!   cargo run -p autopilot-kit --example stages_tab [-- --state latest] [--capture out.png]
//!
//! `--state` is one of latest (default: Review passed after Discovery and
//! Implementation), discovery (Discovery's log, its findings and resulting
//! tickets), review (the Review log), running (Implementation running, Review
//! pending), split (a Discovery split waiting on you), debt (the technical
//! debt check after the merge, open), loading.
//! `--width` sets the window width (default 1000). `--capture-hidden`
//! captures without ever showing the window.

use autopilot_kit::stages_panel::StagesPanel;
use autopilot_shared::api::ApiClient;
use autopilot_shared::stages::{WorkStageKind, WorkStages};
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use serde_json::{json, Value};

fn at(clock: &str) -> String {
    format!("2026-11-30T{clock}:00.000Z")
}

fn entry(clock: &str, text: &str) -> Value {
    json!({ "at": at(clock), "text": text })
}

fn discovery(state: &str) -> Value {
    if state == "split" {
        return json!({
            "kind": "discovery", "title": "Discovery", "state": "needs_you", "stateLabel": "Needs you",
            "headline": "Discovery recommends a split", "detail": "2 packages proposed", "at": at("09:21"),
            "log": [entry("09:12", "Discovery queued"), entry("09:12", "Discovery started automatically"), entry("09:21", "Discovery completed · Split proposed")],
            "report": {
                "title": "Findings",
                "summary": "The public API shares a gateway. Burst traffic and missing client retry guidance are separate problems.",
                "sections": [{ "title": "Risks", "items": ["Bursts on one route starve the others"] }],
                "ticketsTitle": "Proposed packages · 2",
                "tickets": [{ "id": null, "title": "Limit public API bursts" }, { "id": null, "title": "Document client retry behavior" }],
                "footnote": null
            }
        });
    }
    json!({
        "kind": "discovery", "title": "Discovery", "state": "complete", "stateLabel": "Complete",
        "headline": "Discovery: split into 2 tickets", "detail": "2 resulting tickets", "at": at("09:21"),
        "log": [
            entry("09:12", "Discovery queued"),
            entry("09:12", "Discovery started automatically"),
            entry("09:21", "Discovery completed · Split"),
            entry("09:24", "You split the ticket into 2 tickets")
        ],
        "report": {
            "title": "Findings",
            "summary": "The public API shares a gateway. Burst traffic and missing client retry guidance are separate problems.",
            "sections": [
                { "title": "Risks", "items": ["Bursts on one route starve the others", "Clients retry immediately without Retry-After"] },
                { "title": "Inspected", "items": ["gateway configuration", "rate limiter tests", "public API client docs"] }
            ],
            "ticketsTitle": "Resulting tickets · 2",
            "tickets": [{ "id": "pt_bursts", "title": "Limit public API bursts" }, { "id": "pt_retry", "title": "Document client retry behavior" }],
            "footnote": null
        }
    })
}

fn implementation(state: &str) -> Value {
    if state == "running" {
        return json!({
            "kind": "implementation", "title": "Implementation", "state": "running", "stateLabel": "Running",
            "headline": "Implementation is running", "detail": "Working", "at": at("09:34"),
            "log": [entry("09:34", "Implementation started")], "report": null
        });
    }
    json!({
        "kind": "implementation", "title": "Implementation", "state": "complete", "stateLabel": "Complete",
        "headline": "Implementation complete", "detail": "PR #214", "at": at("10:06"),
        "log": [entry("09:34", "Implementation started"), entry("10:06", "Implementation completed · PR #214")],
        "report": { "title": "Run summary", "summary": "Gateway limiter and Retry-After added.", "sections": [], "ticketsTitle": null, "tickets": [], "footnote": "Opened PR #214" }
    })
}

fn review(state: &str) -> Value {
    if state == "running" || state == "split" {
        return json!({
            "kind": "review", "title": "Review", "state": "pending", "stateLabel": "Pending",
            "headline": "Review has not run yet", "detail": "Starts when the pull request opens", "at": null,
            "log": [], "report": null
        });
    }
    json!({
        "kind": "review", "title": "Review", "state": "complete", "stateLabel": "Complete",
        "headline": "Review passed", "detail": "PR #214", "at": at("10:09"),
        "log": [entry("10:06", "Review queued"), entry("10:06", "Review started automatically"), entry("10:09", "Review completed · Passed")],
        "report": {
            "title": "Review summary",
            "summary": "Checked burst handling, Retry-After, and the existing gateway tests. All checks passed.",
            "sections": [{ "title": "Comments", "items": ["The limiter's window is configurable; the default matches the gateway's."] }],
            "ticketsTitle": null, "tickets": [], "footnote": "Reviewed PR #214 · ran the app"
        }
    })
}

/// The technical debt check that follows the merge. It is only on show once
/// the work has merged, so the other states leave it out.
fn tech_debt() -> Value {
    json!({
        "kind": "tech_debt", "title": "Technical debt", "state": "complete", "stateLabel": "Complete",
        "headline": "3 debt items found", "detail": "3 items", "at": at("10:21"),
        "log": [entry("10:12", "Debt check queued"), entry("10:12", "Debt check started automatically"), entry("10:21", "Debt check completed · 3 items")],
        "report": {
            "title": "Debt found",
            "summary": "The agent hard-coded the retry window and said it would add the dead-letter queue later; the limiter duplicates the gateway's token bucket.",
            "sections": [
                { "title": "High", "items": ["No dead-letter queue · gateway/limiter.ts · Rejected bursts are lost, not retried"] },
                { "title": "Medium", "items": ["Retry window hard-coded to 30s · gateway/limiter.ts · Cannot be tuned per route", "Token bucket duplicated · gateway/bucket.ts · Two implementations will drift"] },
                { "title": "Could not inspect", "items": ["CI logs"] }
            ],
            "ticketsTitle": null, "tickets": [], "footnote": "Read the transcript and PR #214"
        }
    })
}

fn stages(state: &str) -> WorkStages {
    let mut list = vec![discovery(state)];
    if state != "split" {
        list.push(implementation(state));
    }
    list.push(review(state));
    if state == "debt" {
        list.push(tech_debt());
    }
    serde_json::from_value(json!({ "workstreamId": "ws_bursts", "stages": list })).expect("fixture stages")
}

struct Root(Entity<StagesPanel>);

impl Render for Root {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(self.0.clone())
    }
}

fn main() {
    let mut state = "latest".to_owned();
    let mut width = 1000.;
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--state" => state = value().unwrap_or_default(),
        "--width" => width = value().and_then(|w| w.parse().ok()).unwrap_or(width),
        _ => {}
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(width), px(720.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Stages".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            let read = (state != "loading").then(|| stages(&state));
            let open = match state.as_str() {
                "discovery" => Some(WorkStageKind::Discovery),
                "review" => Some(WorkStageKind::Review),
                "debt" => Some(WorkStageKind::TechDebt),
                _ => None,
            };
            let panel = cx.new(|cx| {
                let mut panel = StagesPanel::new(ApiClient::new("http://127.0.0.1:9"));
                panel.show_read(read, open, cx);
                panel
            });
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Root(panel)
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
