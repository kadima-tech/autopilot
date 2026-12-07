//! How an investigation reads in the engineering panel, from fixtures: a
//! workstream that reports findings instead of ending in a pull request. Each
//! row is the selector's own wording (its state mark and the "Investigation · no
//! PR" line) beside the header's badge, built from the same shared functions
//! the panel uses. It is not the whole screen; nothing is fetched.
//!
//!   cargo run -p autopilot-kit --example investigation_marks [-- --capture out.png]

use autopilot_shared::api::Workstream;
use autopilot_shared::branch::{branch_state, BranchMarks, INVESTIGATION_BADGE};
use autopilot_ui::badge::Pill;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};

fn workstreams() -> Vec<Workstream> {
    let investigation = |id: &str, title: &str, status: &str| Workstream {
        id: id.into(),
        title: title.into(),
        status: status.into(),
        kind: Some("investigation".into()),
        ..Default::default()
    };
    vec![
        investigation("ws_1", "Render errors in production since Monday?", "running"),
        investigation("ws_2", "Is the render queue backed up?", "done"),
        Workstream {
            id: "ws_3".into(),
            title: "Add retry to the render client".into(),
            status: "ready_for_review".into(),
            branch: "agent/retry-render-client".into(),
            pr_number: Some(412),
            ..Default::default()
        },
    ]
}

struct Root(Vec<Workstream>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(20.))
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .text_size(px(13.))
            .children(self.0.iter().map(|ws| {
                let mark = branch_state(ws).mark();
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().w(px(18.)).child(mark.glyph.to_string()))
                    .child(div().w(px(130.)).text_color(color(base.dim)).child(mark.label.to_string()))
                    .child(div().flex_1().child(ws.title.clone()))
                    .when(ws.is_investigation(), |el| {
                        el.child(Pill::new("investigation", INVESTIGATION_BADGE))
                    })
            }))
    }
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(900.), px(220.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Investigations".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Root(workstreams())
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
