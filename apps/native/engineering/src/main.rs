//! Native engineering view (GPUI), hosted as a separate process.
//!
//! GPUI and Tauri (tao) each need to own the macOS NSApplication and its run
//! loop, so this view cannot live in the Tauri process. The shell launches it
//! with `--ipc` and talks to it over stdin/stdout (see
//! `autopilot_shared::surface`); it can also run standalone against any API:
//!
//!   autopilot-engineering --api http://127.0.0.1:3001 [--workstream <id>]
//!
//! A control plane that requires a token reads it from `AUTOPILOT_API_TOKEN`.

mod cards;
mod chat_source;
mod design;
mod ipc;
mod planning;
mod projects;
mod screen;
mod shell;
mod view;
mod widgets;

use autopilot_shared::api::API_TOKEN_ENV;
use autopilot_shared::surface::{Screen, SurfaceToShell};
use gpui::{
    point, px, size, App, AppContext, Application, Bounds, KeyBinding, Menu, MenuItem,
    TitlebarOptions, WindowBounds, WindowOptions,
};
use std::path::PathBuf;
use std::time::Duration;
use view::{
    EngineeringView, FocusList, OpenInWeb, Options, ShowActivity, ShowChanges, ShowEngineering,
    ShowPlanning, ShowProjects,
};

gpui::actions!(app, [Quit, CloseWindow]);

const USAGE: &str =
    "usage: autopilot-engineering [--api URL] [--screen engineering|planning|design|projects] \
[--workstream ID] [--ipc] [--tab activity|changes] [--state PATH] \
[--capture PATH [--capture-delay-ms N] [--exit-after-capture]]";

fn parse_args() -> Result<Options, String> {
    let mut api =
        std::env::var("AUTOPILOT_API_URL").unwrap_or_else(|_| "http://127.0.0.1:3001".to_owned());
    let mut workstream = None;
    let mut hosted = false;
    let mut capture: Option<PathBuf> = None;
    let mut delay = Duration::from_secs(5);
    let mut exit_after_capture = false;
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
            "--ipc" => hosted = true,
            "--capture" => capture = Some(PathBuf::from(value("--capture")?)),
            "--capture-delay-ms" => {
                let ms = value("--capture-delay-ms")?;
                delay = Duration::from_millis(ms.parse().map_err(|_| format!("bad delay {ms}"))?);
            }
            "--exit-after-capture" => exit_after_capture = true,
            "--tab" => show_changes = Some(value("--tab")? == "changes"),
            "--state" => state = Some(PathBuf::from(value("--state")?)),
            "--screen" => {
                let name = value("--screen")?;
                screen = Some(
                    Screen::parse(&name)
                        .filter(|screen| screen.has_native())
                        .ok_or_else(|| format!("no native screen {name}\n{USAGE}"))?,
                );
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
        hosted,
        capture: capture.map(|path| (path, delay, exit_after_capture)),
        show_changes,
        state,
        screen,
    })
}

/// A hosted surface is part of the Autopilot app, so it gets no Dock icon or
/// menu bar of its own; the Tauri shell keeps those.
#[cfg(target_os = "macos")]
fn become_accessory() {
    use objc::runtime::{Class, Object};
    use objc::{msg_send, sel, sel_impl};
    const ACCESSORY: isize = 1;
    unsafe {
        let Some(class) = Class::get("NSApplication") else {
            return;
        };
        let app: *mut Object = msg_send![class, sharedApplication];
        let _: bool = msg_send![app, setActivationPolicy: ACCESSORY];
    }
}

#[cfg(not(target_os = "macos"))]
fn become_accessory() {}

fn main() {
    let options = match parse_args() {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let hosted = options.hosted;
    Application::new().run(move |cx: &mut App| {
        // Plain keys navigate only while the composer is not focused.
        let list = Some("Engineering && !TextInput");
        autopilot_ui::init(cx);
        cx.bind_keys(autopilot_ui::list::bindings("Engineering && !TextInput"));
        cx.bind_keys(projects::reorder::bindings());
        cx.bind_keys([
            KeyBinding::new("1", ShowActivity, list),
            KeyBinding::new("2", ShowChanges, list),
            KeyBinding::new("escape", FocusList, Some("Engineering")),
            KeyBinding::new("cmd-o", OpenInWeb, Some("Engineering")),
            // The shell's View menu shortcuts.
            KeyBinding::new("cmd-1", ShowEngineering, Some("Engineering")),
            KeyBinding::new("cmd-2", ShowPlanning, Some("Engineering")),
            KeyBinding::new("cmd-3", ShowProjects, Some("Engineering")),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &CloseWindow, cx| {
            if let Some(window) = cx.active_window() {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
        });
        cx.on_window_closed(move |cx| {
            if cx.windows().is_empty() {
                if hosted {
                    ipc::send(&SurfaceToShell::Closed);
                }
                cx.quit();
            }
        })
        .detach();

        if hosted {
            become_accessory();
        } else {
            cx.set_menus(vec![Menu {
                name: "Autopilot Engineering".into(),
                items: vec![MenuItem::action("Quit", Quit)],
            }]);
        }

        let bounds = Bounds::centered(None, size(px(1320.), px(860.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Autopilot — Engineering".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(14.))),
                }),
                window_min_size: Some(size(px(900.), px(560.))),
                app_id: Some("tech.kadima.autopilot.engineering".to_owned()),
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
        if hosted {
            // The view may have restored another screen from its state file.
            let screen = window
                .read_with(cx, |view, _| view.screen())
                .unwrap_or(Screen::Engineering);
            ipc::send(&SurfaceToShell::Ready { screen });
        }
    });
}
