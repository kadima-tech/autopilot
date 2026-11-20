//! The branch CI inspector beside a workstream's conversation, rendered from
//! fixtures: a branch's runs and one run's full execution log, or one of the
//! states that has none. Nothing is fetched; a live read needs a connected
//! CI provider.
//!
//!   cargo run -p autopilot-kit --example ci_inspector [-- --state runs] [--capture out.png]
//!
//! `--state` is one of runs (default), loading, unresolved, unconfigured,
//! connection, empty, denied, stale, expired, logdenied, missing.
//! `--width` sets the window width (default 1180). `--capture-hidden`
//! captures without ever showing the window.

use autopilot_kit::ci_panel::CiPanel;
use autopilot_shared::api::{ApiClient, Workstream};
use autopilot_shared::bug_report::iso_from_millis;
use autopilot_shared::ci::{BranchCiView, CiJob, CiRun, CiRunDetail, CiSource, CiStep};
use autopilot_shared::present::now_seconds;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, text, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, relative, size, App, Application, Bounds, Context, Entity,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};

/// An ISO time `minutes` ago.
fn ago(minutes: i64) -> String {
    iso_from_millis((now_seconds() - minutes * 60) * 1000)
}

/// A run: `outcome` is its status and conclusion, `when` how many minutes ago it started and how long it took.
fn run(
    id: &str,
    name: &str,
    sha: &str,
    outcome: (&str, Option<&str>),
    when: (i64, f64),
    trigger: &str,
) -> CiRun {
    let ((status, conclusion), (minutes, took)) = (outcome, when);
    CiRun {
        id: id.into(),
        name: name.into(),
        number: id.parse().ok(),
        sha: sha.into(),
        status: status.into(),
        conclusion: conclusion.map(Into::into),
        started_at: Some(ago(minutes)),
        duration_seconds: Some(took),
        url: Some(format!(
            "https://github.com/acme/autopilot/actions/runs/{id}"
        )),
        trigger: trigger.into(),
    }
}

fn step(name: &str, status: &str, minutes: i64) -> CiStep {
    CiStep {
        name: name.into(),
        status: status.into(),
        started_at: Some(ago(minutes)),
        ..Default::default()
    }
}

fn workstream() -> Workstream {
    Workstream {
        id: "ws_ci".into(),
        branch: "agent/gh-423-ci-ownership-and-branch-logs".into(),
        pr_number: Some(412),
        pr_provider: Some("github".into()),
        ..Default::default()
    }
}

fn view(state: &str, minutes_old: i64) -> BranchCiView {
    let runs = if state == "empty" {
        Vec::new()
    } else {
        vec![
            run(
                "582",
                "Lint",
                "9fa23c1d",
                ("running", None),
                (0, 18.),
                "branch",
            ),
            run(
                "581",
                "Checks",
                "9fa23c1d",
                ("failed", Some("failure")),
                (2, 166.),
                "change",
            ),
            run(
                "580",
                "Checks",
                "b37d5f0e",
                ("passed", None),
                (13, 151.),
                "branch",
            ),
            run(
                "579",
                "Test",
                "b37d5f0e",
                ("failed", Some("timed_out")),
                (16, 600.),
                "change",
            ),
        ]
    };
    let ok = matches!(
        state,
        "runs" | "empty" | "stale" | "expired" | "logdenied" | "missing"
    );
    BranchCiView {
        state: match state {
            "unconfigured" => "unconfigured",
            "connection" => "connection_required",
            "denied" => "denied",
            _ => "ok",
        }
        .into(),
        repository: "autopilot".into(),
        host: Some("GitHub".into()),
        source: (state != "unconfigured").then(|| CiSource {
            provider: "github".into(),
            label: "GitHub Actions".into(),
            target: "acme/autopilot".into(),
        }),
        verified_at: ok.then(|| ago(minutes_old)),
        branch: workstream().branch,
        change: Some(412),
        runs: if ok { runs } else { Vec::new() },
        message: match state {
            "connection" => {
                Some("GitHub is not connected. Connect it in Provider connections.".into())
            }
            "denied" => Some("GitHub did not allow reading checks for this repository.".into()),
            _ => None,
        },
        ..Default::default()
    }
}

fn detail(state: &str, run: CiRun) -> CiRunDetail {
    let log_state = match state {
        "expired" => "expired",
        "logdenied" => "denied",
        "missing" => "missing",
        _ => "ok",
    };
    let stamp =
        |minutes: i64, text: &str| format!("{} {text}", ago(minutes).replace(".000Z", ".1234567Z"));
    let build_log = [
        stamp(2, "##[group]Run cargo build"),
        stamp(2, "$ cargo build --workspace"),
        stamp(2, "   Compiling autopilot-shared v0.1.0"),
        stamp(1, "    Finished `dev` profile in 39.2s"),
        stamp(1, "##[endgroup]"),
    ]
    .join("\n");
    let test_log = [
        stamp(1, "##[group]Run cargo test"),
        stamp(1, "$ cargo test -p autopilot-shared"),
        stamp(1, "running 18 tests"),
        stamp(1, "test ci::tests::branch_scope_keeps_the_checked_commit ... FAILED"),
        stamp(1, "thread 'ci::tests::branch_scope_keeps_the_checked_commit' panicked at shared/src/ci.rs:412"),
        stamp(1, "##[error]Process completed with exit code 101."),
    ]
    .join("\n");
    let job = |id: &str, name: &str, status: &str, steps: Vec<CiStep>, log: String| CiJob {
        id: id.into(),
        name: name.into(),
        status: status.into(),
        started_at: Some(ago(2)),
        steps,
        log: (log_state == "ok").then_some(log),
        log_state: log_state.into(),
        ..Default::default()
    };
    CiRunDetail {
        run,
        jobs: vec![
            job(
                "1",
                "Build",
                "passed",
                vec![step("Checkout", "passed", 2), step("Compile", "passed", 2)],
                build_log,
            ),
            job(
                "2",
                "Tests",
                "failed",
                vec![
                    step("Checkout", "passed", 2),
                    step("Run suite", "failed", 1),
                    step("Upload report", "skipped", 1),
                ],
                test_log,
            ),
        ],
    }
}

struct Root(Entity<CiPanel>);

impl Render for Root {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(
                div()
                    .w(relative(0.32))
                    .min_w(px(220.))
                    .flex_none()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .text_size(text::body())
                    .child(div().text_size(px(16.)).child("Conversation"))
                    .child(
                        div()
                            .text_color(color(base.dim))
                            .child("The workstream's activity stays in view while CI is open."),
                    ),
            )
            .child(self.0.clone())
    }
}

fn main() {
    let mut state = "runs".to_owned();
    let mut width = 1180.;
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--state" => state = value().unwrap_or_default(),
        "--width" => width = value().and_then(|w| w.parse().ok()).unwrap_or(width),
        _ => {}
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(width), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Branch CI".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            let ws = workstream();
            let read =
                (state != "loading").then(|| view(&state, if state == "stale" { 43 } else { 0 }));
            let open = read.as_ref().and_then(|v| v.runs.get(1).cloned());
            let run = open.map(|run| Ok(detail(&state, run)));
            let panel = cx.new(|cx| {
                let mut panel = CiPanel::new(ApiClient::new("http://127.0.0.1:9"), cx);
                panel.show_read(&ws, read, run, cx);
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
