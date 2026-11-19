//! A web preview inside a GPUI window: the fixture for a capture that has to
//! draw a native WebKit view into the frame GPUI rendered.
//!
//!   cargo run -p autopilot-ui --example web_preview [-- --capture out.png] [--capture-hidden]

use autopilot_ui::harness;
use autopilot_ui::theme::{color, text, theme, UI_FONT};
use autopilot_ui::web_preview::web_preview;
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};

const DOCUMENT: &str = "<!doctype html><html><body style=\"margin:0;font:600 28px -apple-system;\
background:linear-gradient(135deg,#0b5fff,#18c29c);color:#fff;display:flex;\
align-items:center;justify-content:center;height:100vh\">\
<div>Rendered by WebKit</div></body></html>";

struct Fixture;

impl Render for Fixture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .p(px(24.))
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .text_size(text::body())
            .child("Rendered by GPUI: the frame around a web preview")
            .child(
                div()
                    .flex_1()
                    .border_1()
                    .border_color(color(base.faint))
                    .child(web_preview("preview", DOCUMENT).size_full()),
            )
    }
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(720.), px(520.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Web preview".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Fixture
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
