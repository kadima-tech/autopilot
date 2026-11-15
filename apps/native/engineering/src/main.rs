//! The Autopilot native app (GPUI): Engineering, Planning, Design, Projects
//! and Runtimes in one window, against any Autopilot API. It is its own app and
//! shares nothing with the Tauri shell; `pnpm native` starts the local stack
//! and this binary together.
//!
//!   autopilot-engineering --api http://127.0.0.1:3001 [--workstream <id>]
//!
//! A control plane that requires a token reads it from `AUTOPILOT_API_TOKEN`.

mod bug_report;
mod capture;
mod cards;
mod chat_source;
mod control;
mod design;
mod desktop;
mod fork;
mod palette;
mod planning;
mod preferences;
mod projects;
mod settings;
mod screen;
mod shell;
mod usage;
mod view;
mod widgets;

use autopilot_shared::api::API_TOKEN_ENV;
use autopilot_shared::surface::{ControlEvent, Route, Screen};
use desktop::DesktopEvent;
use futures::StreamExt;
use gpui::{
    point, px, size, App, AppContext, Application, Bounds, KeyBinding, Menu, MenuItem,
    TitlebarOptions, WindowBounds, WindowOptions,
};
use std::path::PathBuf;
use std::time::Duration;
use view::{
    EngineeringView, FocusList, ImportProjects, Options, ShowActivity, ShowChanges, ShowDesign,
    ShowEngineering, ShowPlanning, ShowProjects,
};

gpui::actions!(app, [Quit, CloseWindow, OpenPreferences]);

const USAGE: &str = "usage: autopilot-engineering [--api URL] [--web URL] \
[--screen engineering|planning|design|projects|runtimes] [--workstream ID] [--tab activity|changes] \
[--state PATH] [--control] [--open-usage] \
[--capture PATH [--capture-delay-ms N] [--exit-after-capture]]";

fn parse_args() -> Result<Options, String> {
    let mut api =
        std::env::var("AUTOPILOT_API_URL").unwrap_or_else(|_| "http://127.0.0.1:3001".to_owned());
    let mut workstream = None;
    let mut control = false;
    let mut capture: Option<PathBuf> = None;
    let mut delay = Duration::from_secs(5);
    let mut exit_after_capture = false;
    let mut open_usage = false;
    let mut show_changes = None;
    let mut state = None;
    let mut screen = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--api" => api = value("--api")?,
            "--workstream" => workstream = Some(value("--workstream")?),
            "--control" => control = true,
            "--capture" => capture = Some(PathBuf::from(value("--capture")?)),
            "--capture-delay-ms" => {
                let ms = value("--capture-delay-ms")?;
                delay = Duration::from_millis(ms.parse().map_err(|_| format!("bad delay {ms}"))?);
            }
            "--exit-after-capture" => exit_after_capture = true,
            // Development harness: open the usage inspector for a screenshot
            // without requiring a synthetic click on the status bar.
            "--open-usage" => open_usage = true,
            "--tab" => show_changes = Some(value("--tab")? == "changes"),
            "--state" => state = Some(PathBuf::from(value("--state")?)),
            "--screen" => {
                let name = value("--screen")?;
                screen =
                    Some(Screen::parse(&name).ok_or_else(|| format!("no screen {name}\n{USAGE}"))?);
            }
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    // Dropped from the environment so a spawned helper (the browser opener)
    // does not inherit the operator token.
    let token = std::env::var(API_TOKEN_ENV).ok();
    std::env::remove_var(API_TOKEN_ENV);
    Ok(Options {
        api,
        token,
        workstream,
        control,
        capture: capture.map(|path| (path, delay, exit_after_capture)),
        open_usage,
        show_changes,
        state: state.or_else(default_state),
        screen,
    })
}

fn default_state() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/tech.kadima.autopilot.native")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("autopilot-native")
    };
    Some(dir.join("state.json"))
}

/// The few icons the native app draws from SVG.
struct Assets;

impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        Ok(match path {
            bug_report::ICON => Some(std::borrow::Cow::Borrowed(include_bytes!(
                "../assets/icons/bug.svg"
            ))),
            _ => None,
        })
    }

    fn list(&self, _path: &str) -> gpui::Result<Vec<gpui::SharedString>> {
        Ok(vec![bug_report::ICON.into()])
    }
}

fn main() {
    let options = match parse_args() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let control = options.control;
    let open_usage = options.open_usage;
    Application::new()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            // Plain keys navigate only while the composer is not focused.
            let list = Some("Engineering && !TextInput");
            autopilot_ui::init(cx);
            cx.bind_keys(autopilot_ui::list::bindings("Engineering && !TextInput"));
            cx.bind_keys(projects::reorder::bindings());
            cx.bind_keys(view::search_bindings());
            cx.bind_keys(view::switcher_bindings());
            cx.bind_keys(capture::bindings());
            cx.bind_keys(bug_report::bindings());
            cx.bind_keys([
                KeyBinding::new("1", ShowActivity, list),
                KeyBinding::new("2", ShowChanges, list),
                KeyBinding::new("escape", FocusList, Some("Engineering")),
                KeyBinding::new("cmd-1", ShowEngineering, Some("Engineering")),
                KeyBinding::new("cmd-2", ShowPlanning, Some("Engineering")),
                KeyBinding::new("cmd-3", ShowProjects, Some("Engineering")),
                KeyBinding::new("cmd-i", ImportProjects, Some("Engineering")),
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-w", CloseWindow, None),
                KeyBinding::new("cmd-,", OpenPreferences, None),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.on_action(|_: &CloseWindow, cx| {
                if let Some(window) = cx.active_window() {
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
            });
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            cx.set_menus(vec![
                Menu {
                    name: "Autopilot".into(),
                    items: vec![
                        MenuItem::action("Settings…", OpenPreferences),
                        MenuItem::separator(),
                        MenuItem::action("Quit Autopilot", Quit),
                    ],
                },
                Menu {
                    name: "File".into(),
                    items: vec![
                        MenuItem::action("New Task", view::NewTask),
                        MenuItem::action("Search…", view::OpenSearch),
                        MenuItem::separator(),
                        MenuItem::action("Capture a Note…", capture::ToggleCapture),
                        MenuItem::action("Import Projects…", ImportProjects),
                        MenuItem::separator(),
                        MenuItem::action("Preferences…", OpenPreferences),
                    ],
                },
                Menu {
                    name: "View".into(),
                    items: vec![
                        MenuItem::action("Engineering", ShowEngineering),
                        MenuItem::action("Planning", ShowPlanning),
                        MenuItem::action("Projects", ShowProjects),
                        MenuItem::action("Design", ShowDesign),
                    ],
                },
                Menu {
                    name: "Window".into(),
                    items: vec![MenuItem::action("Close Window", CloseWindow)],
                },
            ]);

            let bounds = Bounds::centered(None, size(px(1320.), px(860.)), cx);
            let window = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Autopilot".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(14.), px(14.))),
                    }),
                    window_min_size: Some(size(px(900.), px(560.))),
                    app_id: Some("tech.kadima.autopilot.native".to_owned()),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| EngineeringView::new(options, window, cx)),
            );
            let window = match window {
                Ok(window) => window,
                Err(error) => {
                    eprintln!("[native] could not open the engineering window: {error}");
                    cx.quit();
                    return;
                }
            };
            cx.activate(true);
            // From any window, including Preferences itself (which brings it forward).
            cx.on_action(move |_: &OpenPreferences, cx| {
                let _ = window.update(cx, |view, _, cx| view.open_preferences(cx));
            });
            if open_usage {
                let _ = window.update(cx, |view, window, cx| view.open_usage(window, cx));
            }

            let (events, mut received) = futures::channel::mpsc::unbounded();
            desktop::init(events);
            cx.spawn(async move |cx| {
                while let Some(event) = received.next().await {
                    let result = cx.update(|cx| match event {
                        DesktopEvent::Quit => cx.quit(),
                        DesktopEvent::Show => {
                            let _ = window.update(cx, |_, window, _| window.activate_window());
                            cx.activate(true);
                        }
                        DesktopEvent::Capture => {
                            let _ =
                                window.update(cx, |view, window, cx| view.open_capture(window, cx));
                        }
                        DesktopEvent::Reveal(id) => {
                            let _ = window.update(cx, |view, window, cx| {
                                view.show_route(Route::workstream(id), window, cx)
                            });
                        }
                    });
                    if result.is_err() {
                        break;
                    }
                }
            })
            .detach();

            if control {
                // The view may have restored another screen from its state file.
                let screen = window
                    .read_with(cx, |view, _| view.screen())
                    .unwrap_or(Screen::Engineering);
                control::send(&ControlEvent::Ready { screen });
            }
        });
}
