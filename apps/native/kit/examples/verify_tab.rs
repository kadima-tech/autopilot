//! A workstream's Verify tab, rendered from fixtures: a step preparing a
//! checkout on a computer that never ran the work, a step that ran there, and
//! each reason a step does not run. Nothing is fetched.
//!
//!   cargo run -p autopilot-kit --example verify_tab [-- --state prepared] [--capture out.png]
//!
//! `--state` is one of before, preparing, prepared, existing, failed,
//! no_checkout, credential, stale, unpushed, skipped, unsupported, error.
//! `before` is what the panel showed for a computer without the checkout
//! before checkouts could be prepared on demand. `--width` sets the window
//! width (default 1180). `--capture-hidden` captures without ever showing the
//! window.

use autopilot_kit::verify_panel::VerifyPanel;
use autopilot_shared::api::ApiClient;
use autopilot_shared::verify::{VerifyAction, VerifyOutcome, VerifyProgress, VerifyState};
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use autopilot_ui::Banner;
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};

const ACTIONS: [VerifyAction; 3] = [VerifyAction::Test, VerifyAction::Fake, VerifyAction::Capture];

fn outcome(ok: bool, state: VerifyState, runtime: &str, detail: &str, output: &str) -> VerifyOutcome {
    VerifyOutcome {
        ok,
        state,
        runtime_name: runtime.into(),
        detail: detail.into(),
        output: output.into(),
        screenshot_kept: false,
    }
}

type Shown = (Option<(VerifyAction, VerifyProgress)>, Option<(VerifyAction, VerifyOutcome)>);

fn state(name: &str) -> Shown {
    let test = VerifyAction::Test;
    let done = |o: VerifyOutcome| (None, Some((test, o)));
    match name {
        "preparing" => (
            Some((
                test,
                VerifyProgress {
                    state: "preparing".into(),
                    runtime_name: "Mac mini".into(),
                    detail: "Downloading github.com/acme/app: 48% (61.2 MB)".into(),
                },
            )),
            None,
        ),
        "prepared" => done(outcome(
            true,
            VerifyState::Prepared,
            "Mac mini",
            "Finished successfully.",
            "> pnpm test\n\n  tests 412  pass 412  fail 0\n  duration 38.4s",
        )),
        "existing" => done(outcome(true, VerifyState::Existing, "Laptop", "Finished successfully.", "  tests 412  pass 412")),
        "failed" => done(outcome(
            false,
            VerifyState::Prepared,
            "Mac mini",
            "Exited with status 1.",
            "  ✖ checkout prepares at the recorded tip\n  tests 412  pass 411  fail 1",
        )),
        "no_checkout" => done(outcome(
            false,
            VerifyState::NoCheckout,
            "",
            "None of the online computers keeps its own checkout, so none can prepare this work's branch.",
            "",
        )),
        "credential" => done(outcome(
            false,
            VerifyState::CredentialUnavailable,
            "",
            "The control plane has no forge credential it can seal to Mac mini for https://github.com/acme/app.git, so the branch cannot be fetched there. Connect the forge with an account that can read the repository, check Mac mini is approved, then try again.",
            "",
        )),
        "stale" => done(outcome(
            false,
            VerifyState::Stale,
            "Mac mini",
            "agent/gh-473-run-anywhere on the forge is at 9fa23c1, but Autopilot recorded b37d5f0 as the work under review. Nothing ran, so stale code was not tested.",
            "",
        )),
        "unpushed" => done(outcome(
            false,
            VerifyState::Stale,
            "",
            "Laptop holds commits of this work that never reached the remote (4c1e9a2), and it is offline. Any other computer would run the branch without them, so nothing ran. Bring Laptop back online, or discard those commits on the work first.",
            "",
        )),
        "skipped" => done(outcome(
            false,
            VerifyState::Skipped,
            "",
            "A Verify step is already running for this work. Wait for it to finish.",
            "",
        )),
        "unsupported" => done(outcome(
            false,
            VerifyState::Unsupported,
            "",
            "Laptop, which ran this work, is offline, and Mac mini runs an older worker that cannot prepare a checkout. Update the worker on Mac mini and try again.",
            "",
        )),
        "error" => done(outcome(
            false,
            VerifyState::Error,
            "Mac mini",
            "Could not prepare a checkout: Could not fetch main from https://github.com/acme/app.git: Could not resolve host: github.com",
            "",
        )),
        _ => (None, None),
    }
}

struct Root {
    panel: Entity<VerifyPanel>,
    /// The old panel's error banner, for `before`.
    before: Option<&'static str>,
}

impl Render for Root {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(20.))
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(div().text_color(color(base.dim)).child("Verify"))
            .child(self.panel.clone())
            .children(self.before.map(Banner::error))
    }
}

fn main() {
    let mut name = "prepared".to_owned();
    let mut width = 1180.;
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--state" => name = value().unwrap_or_default(),
        "--width" => width = value().and_then(|w| w.parse().ok()).unwrap_or(width),
        _ => {}
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(width), px(640.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Verify".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            let (running, last) = state(&name);
            let panel = cx.new(|_| {
                let mut panel = VerifyPanel::new(ApiClient::new("http://127.0.0.1:9"));
                panel.show_state(ACTIONS.to_vec(), running, last);
                panel
            });
            let before = (name == "before").then_some(
                "This computer has no checkout of the workstream. Run the work here first, or use the computer that ran it.",
            );
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Root { panel, before }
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
