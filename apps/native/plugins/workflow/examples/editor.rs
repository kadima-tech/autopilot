//! The workflow canvas on the stub graph, for a capture.
//!
//!   cargo run -p autopilot-plugin-workflow --example editor -- --capture out.png --capture-hidden
//!   cargo run -p autopilot-plugin-workflow --example editor -- --menu --capture menu.png --capture-hidden
//!   … --node design      the inspector for a node, with its options
//!   … --link planning    the inspector for the first line out of a node
//!   … --drop design      the Add menu after a line from a node is dropped on empty canvas

use autopilot_plugin_workflow::{PreviewState, WorkflowScreen};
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
    let mut state = PreviewState::Plain;
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--menu" => state = PreviewState::Menu,
        "--node" => state = PreviewState::Node(value().unwrap_or_default()),
        "--link" => state = PreviewState::Link(value().unwrap_or_default()),
        "--drop" => state = PreviewState::Dropped(value().unwrap_or_default()),
        _ => {}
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
                let screen = cx.new(|cx| WorkflowScreen::preview(state.clone(), cx));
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
