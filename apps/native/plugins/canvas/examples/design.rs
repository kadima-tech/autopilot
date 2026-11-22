//! One design frame of a canvas, drawn at its own size the way the canvas
//! draws it, to compare a screen rebuilt from elements with the real one.
//!
//!   curl -s $API/api/canvas/<projectId> > page.json
//!   cargo run -p autopilot-plugin-canvas --example design -- --page page.json --frame eng \
//!     [--scale 1] --capture out.png --exit-after-capture --capture-hidden
//!
//! `--capture-hidden` captures without ever showing the window.

use autopilot_ui::harness;
use gpui::{
    div, prelude::*, px, size, AnyElement, App, Application, Bounds, Context, TitlebarOptions,
    Window, WindowBounds, WindowOptions,
};

struct Root {
    page: serde_json::Value,
    frame: String,
    scale: f32,
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let drawn: Option<(AnyElement, (f32, f32))> =
            autopilot_plugin_canvas::render_design_frame(&self.page, &self.frame, self.scale, window);
        match drawn {
            Some((element, (w, h))) => div().relative().w(px(w)).h(px(h)).child(element),
            None => div()
                .size_full()
                .bg(gpui::white())
                .child(format!("The page has no design frame \"{}\".", self.frame)),
        }
    }
}

fn main() {
    let mut page_file = String::new();
    let mut frame = String::new();
    let mut scale = 1.0_f32;
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--page" => page_file = value().unwrap_or_default(),
        "--frame" => frame = value().unwrap_or_default(),
        "--scale" => scale = value().and_then(|v| v.parse().ok()).unwrap_or(scale),
        _ => {}
    });
    let page: serde_json::Value = std::fs::read_to_string(&page_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| panic!("--page {page_file:?} is not a canvas page"));
    let design = page["canvas"]["frames"]
        .as_array()
        .and_then(|frames| frames.iter().find(|candidate| candidate["id"] == frame.as_str()))
        .map(|found| found["design"].clone())
        .unwrap_or_default();
    let width = design["width"].as_f64().unwrap_or(1280.) as f32 * scale;
    let height = design["height"].as_f64().unwrap_or(960.) as f32 * scale;
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Design frame".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Root { page, frame, scale }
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
