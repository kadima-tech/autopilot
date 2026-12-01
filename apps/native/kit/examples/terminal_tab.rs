//! The integrated terminal, rendered from a fixture: the Planning view's
//! Terminal tab with a shell in each of a project's repositories. Nothing is
//! fetched and no shell runs.
//!
//!   cargo run -p autopilot-kit --example terminal_tab [-- --capture out.png]
//!
//! `--width` sets the window width (default 1180). `--capture-hidden`
//! captures without ever showing the window.

use autopilot_kit::terminal_panel::TerminalPanel;
use autopilot_shared::api::ApiClient;
use autopilot_shared::terminal::{Screen, TerminalInfo, TerminalScope};
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme, UI_FONT};
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, Context, Entity, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};

fn info(id: &str, name: &str, repo: &str) -> TerminalInfo {
    TerminalInfo {
        id: id.into(),
        name: name.into(),
        cwd: format!("/Users/me/.autopilot/data/main/{repo}"),
        status: "running".into(),
        cols: 100,
        rows: 30,
        ..Default::default()
    }
}

fn screen() -> Screen {
    let mut screen = Screen::new(110, 30);
    screen.feed(
        "\x1b[32mme@mac\x1b[0m \x1b[34mrepo_bc44ff8050\x1b[0m % git status\r\n\
         HEAD detached at \x1b[33m3f2a91c\x1b[0m\r\nnothing to commit, working tree clean\r\n\
         \x1b[32mme@mac\x1b[0m \x1b[34mrepo_bc44ff8050\x1b[0m % ls -la\r\n\
         total 16\r\ndrwxr-xr-x  5 me  staff  160 Dec  1 02:04 \x1b[1;34m.\x1b[0m\r\n\
         -rw-r--r--  1 me  staff    3 Dec  1 02:04 README.md\r\n\
         \x1b[32mme@mac\x1b[0m \x1b[34mrepo_bc44ff8050\x1b[0m % pnpm test\r\n\
         \x1b[1m> demo@1.0.0 test\x1b[0m\r\n\x1b[32m✔\x1b[0m 42 tests passed\r\n\
         \x1b[32mme@mac\x1b[0m \x1b[34mrepo_bc44ff8050\x1b[0m % ",
    );
    screen
}

struct Root(Entity<TerminalPanel>);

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
    let capture = harness::fixture_flags(|arg, value| {
        if arg == "--width" {
            width = value().and_then(|w| w.parse().ok()).unwrap_or(width);
        }
    });
    Application::new().run(move |cx: &mut App| {
        autopilot_ui::init(cx);
        let bounds = Bounds::centered(None, size(px(width), px(700.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Terminal".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let window = cx.open_window(harness::window_options(&capture, options), |window, cx| {
            let web = TerminalScope::Repository("repo_web".into());
            let api = TerminalScope::Repository("repo_api".into());
            let panel = cx.new(|cx| {
                let mut panel = TerminalPanel::new(ApiClient::new("http://127.0.0.1:9"), cx);
                panel.show_fixture(
                    vec![(web.clone(), "web".into()), (api.clone(), "api".into())],
                    vec![
                        (web.clone(), info("t1", "Terminal 1", "repo_web"), screen()),
                        (web, info("t2", "Terminal 2", "repo_web"), Screen::new(100, 30)),
                        (api, info("t3", "Terminal 1", "repo_api"), Screen::new(100, 30)),
                    ],
                    cx,
                );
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
