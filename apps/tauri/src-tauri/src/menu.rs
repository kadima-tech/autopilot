//! Native application menu, tray icon and tray menu.
//!
//! These are the surfaces that make Autopilot feel like an app rather than a
//! browser tab: a persistent tray entry, a window that parks instead of
//! quitting, and attention items listed where the user already looks.

use crate::attention::{badge_text, AttentionRecord};
use crate::bridge;
use crate::shell;
use autopilot_shared::surface::{Implementation, Route, Screen};
use tauri::menu::{
    CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

const TRAY_ID: &str = "main";

pub fn install_menu(app: &AppHandle) -> tauri::Result<()> {
    let menu = build_app_menu(app)?;
    app.set_menu(menu)?;
    app.on_menu_event(handle_menu_event);
    Ok(())
}

fn item(
    app: &AppHandle,
    id: &str,
    text: &str,
    accelerator: Option<&str>,
) -> tauri::Result<MenuItem<Wry>> {
    MenuItem::with_id(app, id, text, true, accelerator)
}

fn build_app_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let mut submenus: Vec<Submenu<Wry>> = Vec::new();

    #[cfg(target_os = "macos")]
    {
        let about = PredefinedMenuItem::about(app, Some("About Autopilot"), None)?;
        let show = item(
            app,
            "show-window",
            "Show Autopilot",
            Some("CmdOrCtrl+Shift+A"),
        )?;
        let services = PredefinedMenuItem::services(app, None)?;
        let hide = PredefinedMenuItem::hide(app, Some("Hide Autopilot"))?;
        let hide_others = PredefinedMenuItem::hide_others(app, None)?;
        let show_all = PredefinedMenuItem::show_all(app, None)?;
        let quit = PredefinedMenuItem::quit(app, Some("Quit Autopilot"))?;
        let sep1 = PredefinedMenuItem::separator(app)?;
        let sep2 = PredefinedMenuItem::separator(app)?;
        let sep3 = PredefinedMenuItem::separator(app)?;
        let sep4 = PredefinedMenuItem::separator(app)?;

        let app_menu = Submenu::with_items(
            app,
            "Autopilot",
            true,
            &[
                &about,
                &sep1,
                &show,
                &sep2,
                &services,
                &sep3,
                &hide,
                &hide_others,
                &show_all,
                &sep4,
                &quit,
            ],
        )?;
        submenus.push(app_menu);
    }

    {
        let new_task = item(app, "new-task", "New Task", Some("CmdOrCtrl+N"))?;
        let new_project = item(
            app,
            "new-project",
            "New Project…",
            Some("CmdOrCtrl+Shift+N"),
        )?;
        let import = item(
            app,
            "import-projects",
            "Import Projects…",
            Some("CmdOrCtrl+I"),
        )?;
        let search = item(app, "search", "Search", Some("CmdOrCtrl+K"))?;
        let close = PredefinedMenuItem::close_window(app, Some("Close Window"))?;
        let separator = PredefinedMenuItem::separator(app)?;
        #[allow(unused_mut)]
        let mut items: Vec<&dyn IsMenuItem<Wry>> = vec![
            &new_task,
            &new_project,
            &import,
            &search,
            &separator,
            &close,
        ];
        #[cfg(not(target_os = "macos"))]
        {
            let quit = PredefinedMenuItem::quit(app, Some("Quit Autopilot"))?;
            let sep = PredefinedMenuItem::separator(app)?;
            items.push(&sep);
            items.push(&quit);
        }
        let file_menu = Submenu::with_items(app, "File", true, &items)?;
        submenus.push(file_menu);
    }

    {
        let engineering = item(app, "show-engineering", "Engineering", Some("CmdOrCtrl+1"))?;
        let planning = item(app, "show-planning", "Planning", Some("CmdOrCtrl+2"))?;
        let projects = item(app, "show-projects", "Projects", Some("CmdOrCtrl+3"))?;
        let toggle_sidebar = item(app, "toggle-sidebar", "Toggle Sidebar", Some("CmdOrCtrl+B"))?;
        let separator = PredefinedMenuItem::separator(app)?;
        let surfaces = crate::surfaces::config(app);
        let native_engineering = CheckMenuItem::with_id(
            app,
            "native-engineering",
            "Native Views (Preview)",
            !surfaces.locked_by_env(),
            surfaces.is_native(Screen::Engineering),
            None::<&str>,
        )?;
        let surface_separator = PredefinedMenuItem::separator(app)?;
        #[allow(unused_mut)]
        let mut items: Vec<&dyn IsMenuItem<Wry>> = vec![
            &engineering,
            &planning,
            &projects,
            &separator,
            &toggle_sidebar,
            &surface_separator,
            &native_engineering,
        ];

        #[cfg(debug_assertions)]
        let reload = item(app, "reload", "Reload Window", Some("CmdOrCtrl+R"))?;
        #[cfg(debug_assertions)]
        let devtools = item(
            app,
            "toggle-devtools",
            "Toggle Developer Tools",
            Some("CmdOrCtrl+Alt+I"),
        )?;
        #[cfg(debug_assertions)]
        let debug_separator = PredefinedMenuItem::separator(app)?;
        #[cfg(debug_assertions)]
        {
            items.push(&debug_separator);
            items.push(&reload);
            items.push(&devtools);
        }

        let view_menu = Submenu::with_items(app, "View", true, &items)?;
        submenus.push(view_menu);
    }

    {
        let minimize = PredefinedMenuItem::minimize(app, None)?;
        let maximize = PredefinedMenuItem::maximize(app, None)?;
        let close = PredefinedMenuItem::close_window(app, None)?;
        let window_menu =
            Submenu::with_items(app, "Window", true, &[&minimize, &maximize, &close])?;
        submenus.push(window_menu);
    }

    {
        let attention = item(
            app,
            "show-attention",
            "Needs Attention",
            Some("CmdOrCtrl+Shift+U"),
        )?;
        let shortcuts = item(app, "shortcuts", "Keyboard Shortcuts", None)?;
        let help_menu = Submenu::with_items(app, "Help", true, &[&attention, &shortcuts])?;
        submenus.push(help_menu);
    }

    let root: Vec<&dyn IsMenuItem<Wry>> = submenus
        .iter()
        .map(|menu| menu as &dyn IsMenuItem<Wry>)
        .collect();
    Menu::with_items(app, &root)
}

pub fn build_tray_menu(app: &AppHandle, active: &[AttentionRecord]) -> tauri::Result<Menu<Wry>> {
    let summary = if active.is_empty() {
        "Nothing needs attention".to_owned()
    } else if active.len() == 1 {
        "1 item needs attention".to_owned()
    } else {
        format!("{} items need attention", active.len())
    };

    let summary_item = MenuItem::with_id(app, "attention-summary", summary, false, None::<&str>)?;
    let mut items: Vec<&dyn IsMenuItem<Wry>> = vec![&summary_item];

    let mut attention_items = Vec::new();
    for record in active.iter().take(6) {
        let label = format!(
            "{} {} — {}",
            if record.severity == crate::attention::Severity::Urgent {
                "!"
            } else {
                "•"
            },
            truncate(&record.workstream_title, 24),
            truncate(&record.title, 38)
        );
        attention_items.push(MenuItem::with_id(
            app,
            format!("attention:{}", record.workstream_id),
            label,
            true,
            None::<&str>,
        )?);
    }
    for attention_item in &attention_items {
        items.push(attention_item);
    }

    let view_all = if active.len() > 6 {
        Some(MenuItem::with_id(
            app,
            "show-attention",
            format!("View all {}…", active.len()),
            true,
            None::<&str>,
        )?)
    } else {
        None
    };
    if let Some(view_all) = &view_all {
        items.push(view_all);
    }

    let separator_one = PredefinedMenuItem::separator(app)?;
    let open = MenuItem::with_id(
        app,
        "show-window",
        "Open Autopilot",
        true,
        Some("CmdOrCtrl+Shift+A"),
    )?;
    let separator_two = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Autopilot", true, Some("CmdOrCtrl+Q"))?;
    items.extend([
        &separator_one as &dyn IsMenuItem<Wry>,
        &open,
        &separator_two,
        &quit,
    ]);

    Menu::with_items(app, &items)
}

pub fn create_tray(app: &AppHandle) -> tauri::Result<TrayIcon<Wry>> {
    let menu = build_tray_menu(app, &[])?;

    #[cfg(target_os = "macos")]
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/trayTemplate.png"))?;
    #[cfg(not(target_os = "macos"))]
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("Autopilot")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                shell::toggle_window(tray.app_handle());
            }
        });

    #[cfg(target_os = "macos")]
    {
        builder = builder.icon_as_template(true);
    }

    builder.build(app)
}

pub fn refresh_tray(app: &AppHandle, active: &[AttentionRecord]) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if let Ok(menu) = build_tray_menu(app, active) {
        let _ = tray.set_menu(Some(menu));
    }
    let tooltip = if active.is_empty() {
        "Autopilot".to_owned()
    } else {
        format!(
            "Autopilot — {} {} attention",
            active.len(),
            if active.len() == 1 { "needs" } else { "need" }
        )
    };
    let _ = tray.set_tooltip(Some(tooltip));
    #[cfg(target_os = "macos")]
    {
        let badge = badge_text(active.len());
        let _ = tray.set_title(if badge.is_empty() { None } else { Some(badge) });
    }
}

fn truncate(value: &str, max: usize) -> String {
    let clean = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = clean.chars().count();
    if count <= max {
        clean
    } else {
        let mut truncated: String = clean.chars().take(max.saturating_sub(1)).collect();
        truncated.push('…');
        truncated
    }
}

fn handle_menu_event(app: &AppHandle, event: MenuEvent) {
    let id = event.id().0.clone();
    match id.as_str() {
        "new-task" => bridge::send_command(app, "new-task"),
        "new-project" => bridge::send_command(app, "new-project"),
        "import-projects" => bridge::send_command(app, "import-projects"),
        "search" => bridge::send_command(app, "search"),
        "toggle-sidebar" => bridge::send_command(app, "toggle-sidebar"),
        "show-engineering" => {
            crate::surfaces::navigate(app, Route::screen(Screen::Engineering), None);
        }
        "native-engineering" => {
            let next = if crate::surfaces::config(app).is_native(Screen::Engineering) {
                Implementation::Web
            } else {
                Implementation::Native
            };
            // One preview switch for every screen with a native implementation.
            let changed = Screen::NATIVE_CAPABLE
                .iter()
                .all(|screen| crate::surfaces::set_implementation(app, *screen, next));
            if changed {
                crate::surfaces::navigate(app, Route::screen(Screen::Engineering), None);
            }
        }
        "show-planning" => {
            crate::surfaces::navigate(app, Route::screen(Screen::Planning), None);
        }
        "show-projects" => {
            crate::surfaces::navigate(app, Route::screen(Screen::Projects), None);
        }
        "show-attention" => {
            shell::show_window(app);
            bridge::send_command(app, "attention");
        }
        "show-window" => shell::show_window(app),
        "quit" => shell::quit(app),
        "reload" => {
            if let Some(window) = shell::main_window(app) {
                let _ = window.eval("window.location.reload()");
            }
        }
        "toggle-devtools" =>
        {
            #[cfg(debug_assertions)]
            if let Some(window) = shell::main_window(app) {
                window.open_devtools();
            }
        }
        "shortcuts" => {
            if let Some(window) = shell::main_window(app) {
                let message = "⌘⇧A  Show or hide Autopilot\\n⌘1   Engineering\\n⌘2   Planning\\n⌘3   Projects\\n⌘N   New task\\n⌘I   Import projects\\n⌘K   Search\\n⌘B   Toggle sidebar\\n⌘⇧U  Needs attention\\n⌘Q   Quit";
                let script = format!(
                    "window.alert({});",
                    serde_json::to_string(message).unwrap_or_default()
                );
                let _ = window.eval(script);
            }
        }
        other if other.starts_with("attention:") => {
            shell::reveal_workstream(app, &other["attention:".len()..]);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    fn read(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    /// The bundler and tray need their own copies of the logo next to
    /// `tauri.conf.json`. Keep them byte-identical to the canonical assets in
    /// the desktop shell so a logo change cannot land in only one of the apps.
    #[test]
    fn bundled_logo_assets_match_the_desktop_shell() {
        let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let desktop_assets = crate_dir.join("../../desktop/assets");
        let icons = crate_dir.join("icons");

        for name in [
            "icon.png",
            "icon.icns",
            "tray.png",
            "trayTemplate.png",
            "trayTemplate@2x.png",
        ] {
            let tauri_icon = read(&icons.join(name));
            let desktop_icon = read(&desktop_assets.join(name));
            assert!(
                tauri_icon == desktop_icon,
                "apps/tauri/src-tauri/icons/{name} is out of sync with apps/desktop/assets/{name}"
            );
        }
    }
}
