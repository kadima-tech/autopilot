use crate::attention::{notification_for, window_title, AttentionChange, AttentionRecord};
use crate::backend::{find_root, Backend, BackendOptions};
use crate::bridge;
use crate::menu;
use crate::monitor::{spawn_poller, HttpSnapshotSource, PollOutcome};
use crate::state::{lock, AppState};
use autopilot_shared::surface::Route;
use std::env;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{
    AppHandle, Emitter, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_notification::NotificationExt;

const APP_NAME: &str = "Autopilot";

pub fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("main")
}

pub fn create_main_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let state = app.state::<AppState>();
    let allowed = state.allowed_origins.clone();

    #[allow(unused_mut)]
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("splash.html".into()))
        .title(APP_NAME)
        .inner_size(1440.0, 920.0)
        .min_inner_size(980.0, 640.0)
        .background_color(tauri::window::Color(12, 13, 15, 255))
        .initialization_script(bridge::bridge_script());

    #[cfg(target_os = "macos")]
    {
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);
    }

    let allowed_for_navigation = allowed.clone();
    builder = builder
        .on_navigation(move |url| {
            if matches!(url.scheme(), "tauri" | "about" | "data") {
                return true;
            }
            let origin = origin_of(url);
            if lock(&allowed_for_navigation).contains(&origin) {
                return true;
            }
            if matches!(url.scheme(), "http" | "https") {
                bridge::open_external_url(url.as_str());
            }
            false
        })
        .on_new_window(|url, _features| {
            bridge::open_external_url(url.as_str());
            tauri::webview::NewWindowResponse::Deny
        })
        .on_document_title_changed(|window, _title| {
            let app = window.app_handle();
            let state = app.state::<AppState>();
            let _ = window.set_title(&window_title(state.active_attention()));
        });

    let window = builder.build()?;

    let app_handle = app.clone();
    let window_handle = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            // Closing the window parks Autopilot in the dock/tray so an
            // approval can still reach the user. Quit lives in the menus.
            if !app_handle.state::<AppState>().stopping() {
                api.prevent_close();
                let _ = window_handle.hide();
            }
        }
    });

    Ok(window)
}

fn origin_of(url: &Url) -> String {
    match url.port() {
        Some(port) => format!(
            "{}://{}:{}",
            url.scheme(),
            url.host_str().unwrap_or_default(),
            port
        ),
        None => format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default()),
    }
}

fn origin_of_str(raw: &str) -> Option<String> {
    Url::parse(raw).ok().map(|url| origin_of(&url))
}

pub fn show_window(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn hide_window(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let _ = window.hide();
    }
}

pub fn toggle_window(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let visible = window.is_visible().unwrap_or(false);
        let focused = window.is_focused().unwrap_or(false);
        if visible && focused {
            let _ = window.hide();
            return;
        }
    }
    show_window(app);
}

pub fn reveal_workstream(app: &AppHandle, workstream_id: &str) {
    if workstream_id.is_empty() {
        return;
    }
    crate::surfaces::navigate(app, Route::workstream(workstream_id), None);
}

pub fn quit(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.quitting.swap(true, Ordering::SeqCst) {
        return;
    }
    state.poller_stop.store(true, Ordering::SeqCst);
    crate::surfaces::stop_native(app);

    // Taking the backend stops it exactly once; `Backend` also stops on drop,
    // but taking it here makes the shutdown ordering explicit.
    let backend = lock(&state.backend).take();
    if let Some(mut backend) = backend {
        backend.stop();
    }

    // Do not join the poller: it may be blocked handing a poll to this very
    // main thread. It observes the stop flag and exits with the process.
    drop(lock(&state.poller).take());
    app.exit(0);
}

struct Startup {
    url: String,
    backend: Option<Backend>,
}

pub fn boot(app: AppHandle) {
    std::thread::spawn(move || match resolve_startup(&app) {
        Ok(startup) => {
            // An attached workbench (AUTOPILOT_APP_URL) proxies /api itself.
            let api_base = startup
                .backend
                .as_ref()
                .map(Backend::api_url)
                .unwrap_or_else(|| startup.url.clone());
            crate::surfaces::set_api_base(&app, &api_base);
            let attached = startup.backend.is_none();
            if let Some(backend) = startup.backend {
                let state = app.state::<AppState>();
                *lock(&state.backend) = Some(backend);
            }
            if let Some(origin) = origin_of_str(&startup.url) {
                app.state::<AppState>().allow_origin(origin);
            }
            if attached {
                crate::remote::grant_bridge(&app, &startup.url);
            }

            let app_for_ui = app.clone();
            let url = startup.url.clone();
            if let Err(error) = app.run_on_main_thread(move || {
                navigate_workbench(&app_for_ui, &url);
            }) {
                eprintln!("[tauri] could not schedule the workbench navigation: {error}");
            }
            start_monitor(&app, &startup.url);
        }
        Err(error) => {
            eprintln!("[tauri] startup failed: {error}");
            let app_for_ui = app.clone();
            let _ = app.run_on_main_thread(move || {
                show_error(&app_for_ui, &error);
            });
        }
    });
}

fn resolve_startup(app: &AppHandle) -> Result<Startup, String> {
    if let Some((name, external)) = external_url() {
        let parsed =
            Url::parse(&external).map_err(|error| format!("{name} is not a valid URL: {error}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!("{name} must be an http(s) URL."));
        }
        let external = external.trim_end_matches('/').to_owned();
        return Ok(Startup {
            url: external,
            backend: None,
        });
    }

    let resource_dir = app.path().resource_dir().ok();
    let root = find_root(resource_dir.as_deref())?;
    let api_port = env_port("AUTOPILOT_API_PORT")
        .or_else(|| env_port("PORT"))
        .unwrap_or(3001);
    let web_port = env_port("AUTOPILOT_WEB_PORT")
        .or_else(|| env_port("WEB_PORT"))
        .unwrap_or(5180);
    let data_dir = env::var_os("AUTOPILOT_DATA_DIR")
        .or_else(|| env::var_os("DATA_DIR"))
        .map(PathBuf::from);

    let mut backend = Backend::new(BackendOptions {
        root,
        api_port,
        web_port,
        data_dir,
    });
    let status = backend.ensure_running()?;
    Ok(Startup {
        url: status.url,
        backend: Some(backend),
    })
}

/// `AUTOPILOT_REMOTE_URL` names a control plane on another machine; `AUTOPILOT_APP_URL` is the older local-attach spelling.
fn external_url() -> Option<(&'static str, String)> {
    pick_external_url(|name| env::var(name).ok())
}

fn pick_external_url(read: impl Fn(&str) -> Option<String>) -> Option<(&'static str, String)> {
    ["AUTOPILOT_REMOTE_URL", "AUTOPILOT_APP_URL"]
        .into_iter()
        .find_map(|name| {
            read(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .map(|value| (name, value))
        })
}

fn env_port(name: &str) -> Option<u16> {
    env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
        .filter(|port| *port > 0)
}

fn navigate_workbench(app: &AppHandle, url: &str) {
    eprintln!("[tauri] loading workbench {url}");
    let Some(window) = main_window(app) else {
        return;
    };
    match Url::parse(url) {
        Ok(parsed) => {
            if let Err(error) = window.navigate(parsed) {
                show_error(app, &format!("Could not open {url}: {error}"));
                return;
            }
            let _ = window.show();
            let _ = window.set_focus();
            #[cfg(target_os = "macos")]
            schedule_capture(&window);
        }
        Err(error) => show_error(app, &format!("Could not open {url}: {error}")),
    }
}

/// Development hook: capture the workbench once it has painted. This is how a
/// run publishes a screenshot without the OS screen-recording permission.
#[cfg(target_os = "macos")]
fn schedule_capture(window: &WebviewWindow) {
    let Some(path) = env::var_os("AUTOPILOT_CAPTURE_PATH") else {
        return;
    };
    let path = PathBuf::from(path);
    let app = window.app_handle().clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(4));
        let outcome = match app.get_webview_window("main") {
            Some(window) => crate::screenshot::capture(&window, path.clone()),
            None => Err("the main window closed before capture".to_owned()),
        };
        match outcome {
            Ok(()) => eprintln!(
                "[tauri] captured the workbench to {}",
                path.to_string_lossy()
            ),
            Err(error) => eprintln!("[tauri] workbench capture failed: {error}"),
        }
    });
}

fn show_error(app: &AppHandle, message: &str) {
    eprintln!("[tauri] {message}");
    let Some(window) = main_window(app) else {
        return;
    };
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
         html,body{{height:100%;margin:0;background:#0c0d0f;color:#e9eaed;font:13px -apple-system,BlinkMacSystemFont,\"Segoe UI\",sans-serif}}\
         main{{height:100%;display:grid;place-items:center;padding:32px}}\
         section{{max-width:720px;width:100%}}\
         h1{{font-size:16px;margin:0 0 10px;font-weight:600}}\
         p{{color:#9aa0a9;line-height:1.55;margin:0 0 16px}}\
         pre{{background:#121316;border:1px solid #262930;border-radius:8px;padding:12px;max-height:46vh;overflow:auto;color:#c9cdd4;font:11.5px ui-monospace,monospace;white-space:pre-wrap}}\
         .hint{{color:#6a707a;font-size:11.5px;margin-top:14px}}\
         </style></head><body><main><section>\
         <h1>Autopilot could not start</h1>\
         <p>{message}</p>\
         <p class=\"hint\">Fix the error, then quit from the menu and start again. The backend log is also printed in the terminal.</p>\
         </section></main></body></html>",
        message = escape_html(message)
    );
    let script = format!(
        "document.open();document.write({});document.close();",
        serde_json::to_string(&body).unwrap_or_else(|_| "\"\"".to_owned())
    );
    let _ = window.eval(script);
    let _ = window.show();
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn start_monitor(app: &AppHandle, base_url: &str) {
    let state = app.state::<AppState>();
    let stop = state.poller_stop.clone();
    let interval_ms = env::var("AUTOPILOT_ATTENTION_POLL_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value >= 250)
        .unwrap_or(4000);

    let source = HttpSnapshotSource::new(base_url.to_owned(), crate::remote::api_token());
    let app_handle = app.clone();
    let poller = spawn_poller(
        source,
        Duration::from_millis(interval_ms),
        stop,
        move |outcome| {
            let app = app_handle.clone();
            let app_for_task = app.clone();
            let _ = app.run_on_main_thread(move || handle_poll(&app_for_task, outcome));
        },
    );
    *lock(&state.poller) = Some(poller);
}

fn handle_poll(app: &AppHandle, outcome: PollOutcome) {
    if let Some(error) = outcome.error {
        eprintln!("[tauri] attention poll failed: {error}");
    }
    if let Some(change) = outcome.change {
        apply_attention(app, change);
    }
}

pub fn apply_attention(app: &AppHandle, change: AttentionChange) {
    let state = app.state::<AppState>();
    let count = change.active.len();
    eprintln!(
        "[tauri] attention: {count} active, {} added, {} removed",
        change.added.len(),
        change.removed.len()
    );
    *lock(&state.attention) = change.active.clone();
    update_surfaces(app, &change.active);
    bridge::emit_attention_state(app, &change.active);

    if change.initialized && !change.added.is_empty() {
        let focused = main_window(app)
            .and_then(|window| window.is_focused().ok())
            .unwrap_or(false);
        if focused {
            eprintln!(
                "[tauri] {} new attention item(s); window is focused, badge only",
                change.added.len()
            );
        } else {
            notify_attention(app, &change.added);
        }
    }
}

fn update_surfaces(app: &AppHandle, active: &[AttentionRecord]) {
    let count = active.len();
    let title = window_title(count);

    if let Some(window) = main_window(app) {
        let _ = window.set_title(&title);
        let _ = window.set_badge_count(if count > 0 { Some(count as i64) } else { None });
        if !cfg!(target_os = "macos")
            && active
                .iter()
                .any(|item| item.severity == crate::attention::Severity::Urgent)
        {
            let _ = window.request_user_attention(Some(tauri::UserAttentionType::Critical));
        }
    }

    menu::refresh_tray(app, active);

    #[cfg(target_os = "macos")]
    {
        if let Some(tray) = app.tray_by_id("main") {
            let badge = crate::attention::badge_text(count);
            let _ = tray.set_title(if badge.is_empty() { None } else { Some(badge) });
        }
    }
}

fn notify_attention(app: &AppHandle, added: &[AttentionRecord]) {
    if env::var("AUTOPILOT_NO_NOTIFICATIONS").ok().as_deref() == Some("1") {
        return;
    }
    let Some(copy) = notification_for(added) else {
        return;
    };
    let state = app.state::<AppState>();
    let id = state.next_notification_id();
    lock(&state.notification_targets).insert(id, added[0].workstream_id.clone());

    let mut builder = app
        .notification()
        .builder()
        .id(id)
        .title(copy.title.clone())
        .body(copy.body.clone());
    if !copy.subtitle.is_empty() {
        builder = builder.summary(copy.subtitle.clone());
    }
    match builder.show() {
        Ok(()) => eprintln!(
            "[tauri] notification: {} ({})",
            copy.title,
            copy.urgency.as_str()
        ),
        Err(error) => eprintln!("[tauri] could not show notification: {error}"),
    }
}

pub fn install_notification_handler(app: &AppHandle) {
    let app = app.clone();
    let app_for_action = app.clone();
    let _ = app.notification().on_action(move |action| {
        let Some(notification) = action.notification() else {
            return;
        };
        let target = {
            let state = app_for_action.state::<AppState>();
            let mut targets = lock(&state.notification_targets);
            targets.remove(&notification.id())
        };
        if let Some(workstream_id) = target {
            reveal_workstream(&app_for_action, &workstream_id);
        }
    });
}

/// Read the attention count for tests and diagnostics.
pub fn attention_count(app: &AppHandle) -> usize {
    app.state::<AppState>().active_attention()
}

pub fn emit_command(app: &AppHandle, command: &str) {
    let _ = app.emit("autopilot:command", command);
}

#[cfg(test)]
mod tests {
    use super::pick_external_url;

    #[test]
    fn remote_url_wins_over_the_local_attach_url() {
        let picked = pick_external_url(|name| match name {
            "AUTOPILOT_REMOTE_URL" => Some(" https://autopilot.example ".to_owned()),
            "AUTOPILOT_APP_URL" => Some("http://127.0.0.1:5180".to_owned()),
            _ => None,
        });
        assert_eq!(
            picked,
            Some((
                "AUTOPILOT_REMOTE_URL",
                "https://autopilot.example".to_owned()
            ))
        );
    }

    #[test]
    fn blank_values_mean_start_the_local_stack() {
        assert_eq!(pick_external_url(|_| Some("  ".to_owned())), None);
        assert_eq!(
            pick_external_url(
                |name| (name == "AUTOPILOT_APP_URL").then(|| "http://127.0.0.1:5180".to_owned())
            ),
            Some(("AUTOPILOT_APP_URL", "http://127.0.0.1:5180".to_owned()))
        );
    }
}
