//! The Head of Product screen against a running control plane, opened on one
//! of its tabs. The app's own capture shows the conversation tab only, since a
//! detail tab is chosen by a click.
//!
//!   cargo run -p autopilot-plugin-projects --example head_of_product -- \
//!     --api http://127.0.0.1:3055 --tab initiatives \
//!     --capture out.png --capture-delay-ms 3000 --exit-after-capture --capture-hidden

use autopilot_plugin_projects::SupervisorScreen;
use autopilot_shared::api::{ApiClient, API_TOKEN_ENV};
use autopilot_shared::supervisor::TABS;
use autopilot_ui::harness;
use autopilot_ui::markdown::LinkHandler;
use autopilot_ui::theme::{color, theme};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use std::rc::Rc;

struct Root {
    screen: Entity<SupervisorScreen>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div().size_full().flex().bg(color(base.bg)).text_color(color(base.text)).child(self.screen.clone())
    }
}

fn main() {
    let mut api = "http://127.0.0.1:3001".to_owned();
    let mut tab = "conversation".to_owned();
    let capture = harness::fixture_flags(|arg, value| match arg {
        "--api" => api = value().unwrap_or(api.clone()),
        "--tab" => tab = value().unwrap_or_default(),
        _ => {}
    });
    let tab = TABS.iter().position(|name| name.to_lowercase().replace(' ', "-") == tab.to_lowercase()).unwrap_or(0);
    let client = ApiClient::new(api).with_token(std::env::var(API_TOKEN_ENV).ok());
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Head of Product".into()), ..Default::default() }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                let widgets = Rc::new(autopilot_chat::widgets::builtins());
                let screen = cx.new(|cx| {
                    let mut screen = SupervisorScreen::new(client.clone(), LinkHandler::new(|_, _| {}), widgets, cx);
                    screen.set_tab(tab, cx);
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
