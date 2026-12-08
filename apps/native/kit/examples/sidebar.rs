use autopilot_kit::sidebar::{Group, Row, Sidebar};
use autopilot_shared::present::GroupKey;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use std::rc::Rc;

fn row(title: &str, sub: &str) -> Row {
    Row {
        title: title.to_owned().into(),
        sub: sub.to_owned().into(),
        ..Default::default()
    }
}

fn group(key: GroupKey, open: bool, rows: Vec<Row>) -> Group {
    Group {
        key,
        open,
        rows: Rc::new(rows),
        selected: None,
        offset: 0,
        loading: false,
    }
}

struct Root;

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        let search = Rc::new(|_: &mut Window, _: &mut App| {});
        let create = search.clone();
        div()
            .size_full()
            .flex()
            .bg(color(base.bg))
            .text_color(color(base.text))
            .font_family(UI_FONT)
            .child(Sidebar {
                groups: vec![
                    group(GroupKey::Ready, false, vec![]),
                    group(
                        GroupKey::NeedsAction,
                        true,
                        vec![row("Run failed", "Checkout timeouts")],
                    ),
                    group(
                        GroupKey::Running,
                        true,
                        vec![row("Add search", "claude · Autopilot")],
                    ),
                    group(GroupKey::Backlog, false, vec![]),
                    group(GroupKey::Queued, false, vec![]),
                    group(
                        GroupKey::Archived,
                        true,
                        vec![
                            row("Merge the palette", "agent/palette"),
                            row("Cancel the import", "agent/import"),
                        ],
                    ),
                ],
                on_toggle: Rc::new(|_, _, _, _| {}),
                on_select: Rc::new(|_, _, _| {}),
                on_search: search,
                on_new_task: create,
            })
    }
}

fn main() {
    let capture = harness::fixture_flags(|_, _| {});
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(1100.), px(900.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Workstreams".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.request() {
                    harness::capture_after(request, window, cx);
                }
                Root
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
