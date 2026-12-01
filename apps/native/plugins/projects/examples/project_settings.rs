//! The Settings tab of the Planning view, rendered from a fixture project
//! (the app's own capture cannot click the tab).
//!
//!   cargo run -p autopilot-plugin-projects --example project_settings -- \
//!     --capture out.png --capture-delay-ms 1500 --exit-after-capture --capture-hidden

use autopilot_plugin_projects::ProjectsScreen;
use autopilot_shared::api::{ApiClient, Project};
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};

struct Root {
    screen: Entity<ProjectsScreen>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div().size_full().flex().bg(color(base.bg)).text_color(color(base.text)).child(self.screen.clone())
    }
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Project settings".into()), ..Default::default() }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                let project: Project = serde_json::from_value(serde_json::json!({
                    "id": "proj_1", "name": "Atlas", "slug": "atlas", "stage": "active",
                    "description": "The Atlas platform.", "organization": "acme",
                    "openWorkspaces": 2, "totalWorkspaces": 9
                }))
                .unwrap_or_default();
                let screen = cx.new(|cx| {
                    let mut screen = ProjectsScreen::settings(ApiClient::new("http://127.0.0.1:1".to_owned()), cx);
                    screen.set_data(vec![project], Vec::new(), Vec::new(), Vec::new(), cx);
                    screen.set_scope(Some("proj_1".to_owned()), cx);
                    screen
                });
                Root { screen }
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
