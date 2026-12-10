//! A library so a build can add plugins: `scripts/plugins.mjs` generates a binary that calls [`run`] with the installed plugins.

mod bug_report;
mod capture;
mod control;
mod desktop;
mod host;
mod local_runtime;
mod palette;
mod preferences;
mod shell;
mod updates;
mod usage;
mod voice;

use autopilot_plugin::Plugin;
use autopilot_shared::api::API_TOKEN_ENV;
use autopilot_shared::surface::{ControlEvent, Route, ViewId};
use autopilot_shared::window_capture::CaptureFlags;
use autopilot_ui::harness;
use desktop::DesktopEvent;
use futures::StreamExt;
use gpui::{
    point, px, size, App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds,
    WindowOptions,
};
use host::{AppWindow, Options};
use std::path::PathBuf;
gpui::actions!(app, [Quit, CloseWindow, OpenPreferences]);

const USAGE: &str = "usage: autopilot-engineering [--api URL] [--web URL] \
[--screen VIEW] [--workstream ID] [--tab activity|changes] \
[--state PATH] [--control] [--open-usage] [--open-voice] [--open-new-task] [--open-task ID] [--open-settings SECTION] \
[--open-updates check|available|blocked|current|failed] [--open-bug-report none|FAILING_CALL_JSON] \
[--window-size WxH] \
[--capture PATH [--capture-delay-ms N] [--exit-after-capture] [--capture-hidden]]";

fn parse_args() -> Result<Options, String> {
    let mut api =
        std::env::var("AUTOPILOT_API_URL").unwrap_or_else(|_| "http://127.0.0.1:3001".to_owned());
    let mut workstream = None;
    let mut control = false;
    let mut capture = CaptureFlags::app();
    let mut open_usage = false;
    let mut open_voice = false;
    let mut open_new_task = false;
    let mut open_task = None;
    let mut open_settings = None;
    let mut open_updates = None;
    let mut open_bug_report = None;
    let mut show_changes = None;
    let mut state = None;
    let mut screen = None;
    let mut window_size = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if capture
            .accept(&arg, || args.next())
            .map_err(|error| format!("{error}\n{USAGE}"))?
        {
            continue;
        }
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
        };
        match arg.as_str() {
            "--api" => api = value("--api")?,
            "--workstream" => workstream = Some(value("--workstream")?),
            "--control" => control = true,
            "--open-usage" => open_usage = true,
            "--open-voice" => open_voice = true,
            "--open-new-task" => open_new_task = true,
            "--open-task" => open_task = Some(value("--open-task")?),
            "--open-settings" => open_settings = Some(value("--open-settings")?),
            // `check` checks for real; any other state shows a fixed one.
            "--open-updates" => open_updates = Some(value("--open-updates")?),
            // `none`, or a failed call as JSON.
            "--open-bug-report" => {
                let call = value("--open-bug-report")?;
                open_bug_report = Some(match call.as_str() {
                    "none" => None,
                    json => Some(
                        serde_json::from_str(json)
                            .map_err(|error| format!("bad --open-bug-report call: {error}"))?,
                    ),
                });
            }
            "--window-size" => {
                let size = value("--window-size")?;
                let (width, height) = size
                    .split_once(['x', 'X'])
                    .ok_or_else(|| format!("bad window size {size}\n{USAGE}"))?;
                window_size = Some((
                    width
                        .parse()
                        .map_err(|_| format!("bad window width {width}"))?,
                    height
                        .parse()
                        .map_err(|_| format!("bad window height {height}"))?,
                ));
            }
            "--tab" => show_changes = Some(value("--tab")? == "changes"),
            "--state" => state = Some(PathBuf::from(value("--state")?)),
            // A layout view id; an unknown one opens the default.
            "--screen" => screen = Some(ViewId::new(value("--screen")?)),
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    // Dropped from the environment so a spawned helper does not inherit the operator token.
    let token = std::env::var(API_TOKEN_ENV).ok();
    std::env::remove_var(API_TOKEN_ENV);
    Ok(Options {
        api,
        token,
        workstream,
        control,
        capture,
        open_usage,
        open_voice,
        open_new_task,
        open_task,
        open_settings,
        open_updates,
        open_bug_report,
        show_changes,
        state: state.or_else(default_state),
        screen,
        window_size,
    })
}

fn default_state() -> Option<PathBuf> {
    Some(autopilot_shared::local_plugins::support_dir()?.join("state.json"))
}

struct Assets;

impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        Ok(match path {
            bug_report::ICON => Some(std::borrow::Cow::Borrowed(include_bytes!(
                "../assets/icons/bug.svg"
            ))),
            other => autopilot_ui::icons::asset(other).map(std::borrow::Cow::Borrowed),
        })
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<gpui::SharedString>> {
        Ok(std::iter::once(bug_report::ICON.to_owned())
            .chain(autopilot_ui::icons::assets())
            .filter(|asset| asset.starts_with(path))
            .map(Into::into)
            .collect())
    }
}

pub fn run(extra: Vec<Box<dyn Plugin>>) {
    let options = match parse_args() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let control = options.control;
    let open_usage = options.open_usage;
    let open_voice = options.open_voice;
    let open_new_task = options.open_new_task;
    let open_task = options.open_task.clone();
    let open_settings = options.open_settings.clone();
    let open_updates = options.open_updates.clone();
    let open_bug_report = options.open_bug_report.clone();
    autopilot_ui::locale::init();
    Application::new()
        .with_assets(Assets)
        .with_http_client(autopilot_ui::web_client::WebClient::new())
        .run(move |cx: &mut App| {
            cx.on_action(|_: &Quit, cx| cx.quit());
            // Deferred: the window the action came from is mid-update while it is dispatched.
            cx.on_action(|_: &CloseWindow, cx| {
                cx.defer(|cx| {
                    if let Some(window) = cx.active_window() {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                });
            });
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let harness_run = options.capture.path.is_some() || options.control;
            if let Some(runtime) =
                local_runtime::start(&options.api, options.token.as_deref(), harness_run)
            {
                cx.on_app_quit(move |_| {
                    runtime.stop();
                    async {}
                })
                .detach();
            }

            let (registry, plugin_bindings) = host::plugins(&extra);
            let registry = std::rc::Rc::new(registry);

            let (width, height) = options.window_size.unwrap_or((1320., 860.));
            let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
            let hidden = options.capture.hide_window();
            let window = cx.open_window(
                harness::window_options(
                    &options.capture,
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
                ),
                |window, cx| {
                    cx.new(|cx| AppWindow::new(options, registry, plugin_bindings, window, cx))
                },
            );
            let window = match window {
                Ok(window) => window,
                Err(error) => {
                    eprintln!("[native] could not open the engineering window: {error}");
                    cx.quit();
                    return;
                }
            };
            if !hidden {
                cx.activate(true);
            }
            // Deferred: the action is dispatched inside the active window's update, which cannot be re-entered.
            cx.on_action(move |_: &OpenPreferences, cx| {
                cx.defer(move |cx| {
                    let _ = window.update(cx, |view, window, cx| view.open_preferences(window, cx));
                });
            });
            cx.on_action(move |_: &updates::CheckForUpdates, cx| {
                cx.defer(move |cx| {
                    let _ = window.update(cx, |view, window, cx| view.check_for_updates(window, cx));
                });
            });
            if let Some(state) = open_updates {
                let _ = window.update(cx, |view, window, cx| view.preview_updates(&state, window, cx));
            }
            if open_usage {
                let _ = window.update(cx, |view, window, cx| view.open_usage(window, cx));
            }
            if open_voice {
                let _ = window.update(cx, |view, _, cx| view.toggle_voice(cx));
            }
            if open_new_task {
                // Opens after the first load: the dialog lists the projects the window has read.
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                    let _ = window.update(cx, |view, window, cx| view.open_new_task(window, cx));
                })
                .detach();
            }
            if let Some(id) = open_task {
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                    let _ = window.update(cx, |view, window, cx| view.open_task_page(&id, window, cx));
                })
                .detach();
            }
            if let Some(call) = open_bug_report {
                // Opens after the machines are read: the report names this computer's runtime.
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                    let _ = window.update(cx, |view, window, cx| view.report_bug(call, window, cx));
                })
                .detach();
            }
            if let Some(section) = open_settings {
                let _ = window.update(cx, |view, window, cx| view.open_settings_section(&section, window, cx));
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
                    .unwrap_or_else(|_| ViewId::engineering());
                control::send(&ControlEvent::Ready { screen });
            }
        });
}
