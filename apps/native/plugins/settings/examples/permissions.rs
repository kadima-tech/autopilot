//! cargo run -p autopilot-plugin-settings --example permissions [-- --capture out.png --capture-hidden]

use autopilot_kit::permissions::{matrix, Editing};
use autopilot_shared::workstream_permissions::{WorkstreamKind, WorkstreamPermissions, EDIT_HINT};
use autopilot_ui::events::ClickHandler;
use autopilot_ui::theme::{color, theme, UI_FONT};
use autopilot_ui::{hint_text, section_title};
use gpui::{div, prelude::*, px, size, App, Application, Bounds, Context, TitlebarOptions, Window, WindowBounds, WindowOptions};
use std::rc::Rc;

struct Root(WorkstreamPermissions);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let toggle = |_, _| -> ClickHandler { Rc::new(|_, _, _| {}) };
        let switch = || -> ClickHandler { Rc::new(|_, _, _| {}) };
        let editing = Editing { toggle: &toggle, switch_default: &switch };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(24.))
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(section_title("Workstream permissions"))
            .child(hint_text(EDIT_HINT))
            .children([WorkstreamKind::Review, WorkstreamKind::Discovery].map(|kind| matrix(kind, &self.0, Some(editing))))
    }
}

fn main() {
    let capture = autopilot_ui::harness::fixture_flags(|_, _| {});
    let permissions: WorkstreamPermissions = serde_json::from_value(serde_json::json!({
        "review": { "areas": { "repositories": { "write": false }, "tools": { "write": false } } },
        "discovery": { "default": "deny", "areas": { "memory": { "read": true }, "repositories": { "read": true } } }
    }))
    .expect("permissions");
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(1500.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Workstream permissions".into()), ..Default::default() }),
            ..Default::default()
        };
        let window = cx.open_window(autopilot_ui::harness::window_options(&capture, options), |window, cx| {
            if let Some(request) = capture.request() {
                autopilot_ui::harness::capture_after(request, window, cx);
            }
            cx.new(|_| Root(permissions.clone()))
        });
        if window.is_err() {
            cx.quit();
        }
        if !capture.hide_window() {
            cx.activate(true);
        }
    });
}
