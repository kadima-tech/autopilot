//! Autopilot's Tauri desktop shell.
//!
//! This is the first Rust iteration: the native shell, process supervisor,
//! attention monitor, tray, menus and notifications are Rust, while the
//! existing React workbench is reused as the window content. The control plane
//! and worker are still the Node processes in `apps/api` and
//! `workers/runtime-agent`; porting those is the next iteration.

pub mod attention;
pub mod backend;
pub mod bridge;
pub mod menu;
pub mod monitor;
pub mod screenshot;
pub mod shell;
pub mod state;
pub mod surfaces;

use state::{lock, AppState};
use std::sync::atomic::Ordering;
use tauri::Manager;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

pub fn run() {
    let builder = tauri::Builder::default()
        // The single-instance plugin must be registered before other plugins so
        // a second launch opens the first window instead of starting a second
        // backend.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            shell::show_window(app);
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        shell::toggle_window(app);
                    }
                })
                .build(),
        )
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            bridge::renderer_ready,
            bridge::open_external,
            screenshot::capture_webview,
            screenshot::capture_screenshot,
            bridge::surface_config,
            bridge::navigate_surface
        ])
        .setup(|app| {
            let handle = app.handle().clone();

            // The window starts on the bundled splash page and navigates to the
            // workbench once the local stack (or an attached stack) is healthy.
            surfaces::load(&handle);
            shell::create_main_window(&handle)?;
            menu::install_menu(&handle)?;
            menu::create_tray(&handle)?;
            shell::install_notification_handler(&handle);

            // A global shortcut failure is not fatal: the tray and menus still
            // work, and the OS may have assigned the combination elsewhere.
            if let Err(error) = handle
                .global_shortcut()
                .register("CommandOrControl+Shift+A")
            {
                eprintln!("[tauri] could not register CommandOrControl+Shift+A: {error}");
            }

            shell::boot(handle);
            Ok(())
        });

    let app = builder
        .build(tauri::generate_context!())
        .expect("error while building the Autopilot desktop shell");

    app.run(|app, event| match event {
        tauri::RunEvent::ExitRequested { code, api, .. } => {
            if code.is_none() {
                let state = app.state::<AppState>();
                if !state.stopping() {
                    // Cmd+Q and the predefined Quit item request an exit. Run
                    // the same shutdown path as the tray's Quit so the backend
                    // does not outlive the window.
                    api.prevent_exit();
                    shell::quit(app);
                }
            }
        }
        tauri::RunEvent::Exit => {
            let state = app.state::<AppState>();
            state.poller_stop.store(true, Ordering::SeqCst);
            surfaces::stop_native(app);
            if let Some(mut backend) = lock(&state.backend).take() {
                backend.stop();
            };
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen {
            has_visible_windows,
            ..
        } => {
            if !has_visible_windows {
                shell::show_window(app);
            }
        }
        _ => {}
    });
}
