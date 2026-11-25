//! The workflow canvas on the stub graph, for a capture.
//!
//!   cargo run -p autopilot-plugin-workflow --example editor -- --capture out.png --capture-hidden
//!   cargo run -p autopilot-plugin-workflow --example editor -- --menu --capture menu.png --capture-hidden

use autopilot_plugin_workflow::WorkflowScreen;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, IntoElement, Render, Window, WindowBounds,
    WindowOptions,
};

struct Preview {
    screen: gpui::Entity<WorkflowScreen>,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(self.screen.clone())
    }
}

fn main() {
    let mut menu = false;
    let capture = harness::fixture_flags(|arg, _| {
        if arg == "--menu" {
            menu = true;
        }
    });

    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Workflow".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                let screen = cx.new(|cx| WorkflowScreen::preview(menu, cx));
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Preview { screen }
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
