//! The Try tab, rendered from a fixture: a kept virtual desktop, open and
//! streaming (`--state running`) or suspended (`--state suspended`). Nothing is
//! fetched.
//!
//!   cargo run -p autopilot-kit --example kept_desktop_tab [-- --capture out.png]
//!
//! `--width` sets the window width (default 1180). `--capture-hidden`
//! captures without ever showing the window.

use autopilot_kit::kept_desktop_panel::KeptDesktopPanel;
use autopilot_shared::api::ApiClient;
use autopilot_shared::kept_desktop::{KeptState, KeptView};
use autopilot_ui::images;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};

/// A stand-in for the desktop's screen: a window manager with a small app open.
const DESKTOP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="1440" height="900" viewBox="0 0 1440 900">
<rect width="1440" height="900" fill="#2f3b47"/>
<rect x="260" y="140" width="900" height="560" rx="8" fill="#f5f6f8" stroke="#1d242c" stroke-width="2"/>
<rect x="260" y="140" width="900" height="36" rx="8" fill="#4a5a6a"/>
<circle cx="284" cy="158" r="6" fill="#ec6a5e"/><circle cx="306" cy="158" r="6" fill="#f4bf4f"/><circle cx="328" cy="158" r="6" fill="#61c554"/>
<rect x="300" y="220" width="360" height="40" rx="6" fill="#ffffff" stroke="#b9c2cc"/>
<rect x="300" y="290" width="820" height="36" fill="#e3e8ee"/><rect x="300" y="334" width="820" height="36" fill="#eef1f5"/>
<rect x="300" y="378" width="820" height="36" fill="#e3e8ee"/><rect x="300" y="422" width="820" height="36" fill="#eef1f5"/>
<rect x="940" y="220" width="180" height="40" rx="6" fill="#3b82f6"/>
</svg>"##;

struct Root(Entity<KeptDesktopPanel>);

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
    let mut width = 1180.;
    let mut suspended = false;
    let capture = harness::fixture_flags(|arg, value| {
        if arg == "--width" {
            width = value().and_then(|w| w.parse().ok()).unwrap_or(width);
        }
        if arg == "--state" {
            suspended = value().as_deref() == Some("suspended");
        }
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(width), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Try it".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            let panel = cx.new(|cx| {
                let mut panel = KeptDesktopPanel::new(ApiClient::new("http://127.0.0.1:9"), cx);
                let (view, picture) = if suspended {
                    (KeptView { state: KeptState::Suspended, detail: String::new() }, None)
                } else {
                    (KeptView { state: KeptState::Running, detail: String::new() }, Some(images::decode(DESKTOP.as_bytes().to_vec())))
                };
                panel.show_fixture(view, picture);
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
