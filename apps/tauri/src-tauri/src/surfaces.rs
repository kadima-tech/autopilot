//! Routes each screen to its web or native implementation and supervises the
//! native surface process.
//!
//! GPUI cannot share the process with Tauri: both register their own
//! NSApplication subclass and run loop (see
//! `docs/architecture/03-native-surfaces.md`). A native screen therefore runs
//! as a child process (`apps/native/engineering`), spoken to over its
//! stdin/stdout with the `autopilot_shared::surface` line protocol. It reads
//! the same API as the webview.
//!
//! Every navigation entry point (menus, tray, notifications, the web app via
//! the bridge, and the native view itself) goes through [`navigate`], so the
//! toggle is honoured everywhere and a failed native launch falls back to web.

use crate::bridge;
use crate::shell;
use crate::state::{lock, AppState};
use autopilot_shared::surface::{
    decode, encode, Implementation, Route, Screen, ShellToSurface, SurfaceConfig,
    SurfacePreferences, SurfaceToShell, NATIVE_SCREENS_ENV,
};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};

const NATIVE_BIN_ENV: &str = "AUTOPILOT_NATIVE_BIN";
const BINARY: &str = if cfg!(windows) {
    "autopilot-engineering.exe"
} else {
    "autopilot-engineering"
};

struct NativeProcess {
    child: Child,
    stdin: ChildStdin,
}

impl NativeProcess {
    fn send(&mut self, message: &ShellToSurface) -> bool {
        writeln!(self.stdin, "{}", encode(message))
            .and_then(|_| self.stdin.flush())
            .is_ok()
    }

    fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

#[derive(Default)]
pub struct SurfaceState {
    config: Mutex<SurfaceConfig>,
    native: Mutex<Option<NativeProcess>>,
    /// Origin the native surface reads from; set once the stack is healthy.
    api_base: Mutex<Option<String>>,
}

fn preferences_path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|dir| dir.join("surfaces.json"))
}

/// Where the native engineering view keeps its last selection and tab.
fn native_state_path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|dir| dir.join("native-engineering.json"))
}

pub fn load(app: &AppHandle) {
    let saved = preferences_path(app)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<SurfacePreferences>(&text).ok());
    let env = std::env::var(NATIVE_SCREENS_ENV).ok();
    let config = SurfaceConfig::resolve(env.as_deref(), saved.as_ref());
    eprintln!(
        "[tauri] surfaces: {}{}",
        Screen::NATIVE_CAPABLE
            .iter()
            .map(|screen| format!("{screen}={}", config.implementation(*screen).as_str()))
            .collect::<Vec<_>>()
            .join(" "),
        if config.locked_by_env() {
            format!(" (from {NATIVE_SCREENS_ENV})")
        } else {
            String::new()
        }
    );
    *lock(&app.state::<AppState>().surfaces.config) = config;
}

pub fn config(app: &AppHandle) -> SurfaceConfig {
    lock(&app.state::<AppState>().surfaces.config).clone()
}

pub fn set_api_base(app: &AppHandle, base: &str) {
    *lock(&app.state::<AppState>().surfaces.api_base) = Some(base.to_owned());
}

/// Switch a screen's implementation, persist it, and tell the web app.
/// Returns false when the environment pins the choice.
pub fn set_implementation(app: &AppHandle, screen: Screen, implementation: Implementation) -> bool {
    let preferences = {
        let state = app.state::<AppState>();
        let mut config = lock(&state.surfaces.config);
        if !config.set(screen, implementation) {
            return false;
        }
        config.preferences()
    };
    if let Some(path) = preferences_path(app) {
        let _ = path.parent().map(std::fs::create_dir_all);
        if let Err(error) = std::fs::write(
            &path,
            serde_json::to_string_pretty(&preferences).unwrap_or_default(),
        ) {
            eprintln!("[tauri] could not save {}: {error}", path.display());
        }
    }
    if implementation == Implementation::Web && screen == Screen::Engineering {
        stop_native(app);
    }
    let _ = app.emit("autopilot:surfaces", config(app).as_map());
    true
}

/// Open `route` on the implementation the config chooses, or on `force`.
pub fn navigate(app: &AppHandle, route: Route, force: Option<Implementation>) -> Implementation {
    let wanted = force.unwrap_or_else(|| config(app).implementation(route.screen));
    if wanted == Implementation::Native && route.screen.has_native() {
        match show_native(app, &route) {
            Ok(()) => return Implementation::Native,
            Err(error) => eprintln!(
                "[tauri] native {} unavailable, using web: {error}",
                route.screen
            ),
        }
    }
    // After a failed native launch the web app must render the screen itself,
    // or it would hand the route straight back to native.
    show_web(
        app,
        &route,
        force == Some(Implementation::Web) || wanted == Implementation::Native,
    );
    Implementation::Web
}

fn show_web(app: &AppHandle, route: &Route, forced: bool) {
    shell::show_window(app);
    if forced {
        // Lets the web app render a natively-configured screen in place for
        // this visit instead of handing it straight back.
        let _ = app.emit("autopilot:navigate", route);
    }
    match &route.workstream_id {
        Some(id) => bridge::open_workstream(app, id),
        None => bridge::send_command(app, route.screen.web_command()),
    }
}

fn show_native(app: &AppHandle, route: &Route) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut native = lock(&state.surfaces.native);
    if let Some(process) = native.as_mut() {
        if process.running()
            && process.send(&ShellToSurface::Show {
                route: route.clone(),
            })
        {
            return Ok(());
        }
        *native = None;
    }

    let base = lock(&state.surfaces.api_base)
        .clone()
        .ok_or_else(|| "the control plane is not ready yet".to_owned())?;
    let binary = find_binary()?;
    let mut command = Command::new(&binary);
    command
        .arg("--ipc")
        .arg("--api")
        .arg(&base)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    command.arg("--screen").arg(route.screen.as_str());
    if let Some(id) = &route.workstream_id {
        command.arg("--workstream").arg(id);
    }
    if let Some(path) = native_state_path(app) {
        command.arg("--state").arg(path);
    }
    // The environment, not argv: argv is readable by every user via `ps`.
    match crate::remote::api_token() {
        Some(token) => command.env(crate::remote::API_TOKEN_ENV, token),
        None => command.env_remove(crate::remote::API_TOKEN_ENV),
    };
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start {}: {error}", binary.display()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or("no stdin for the native surface")?;
    if let Some(stdout) = child.stdout.take() {
        listen(app.clone(), stdout);
    }
    eprintln!(
        "[tauri] started native surface {} ({base})",
        binary.display()
    );
    *native = Some(NativeProcess { child, stdin });
    Ok(())
}

fn listen(app: AppHandle, stdout: std::process::ChildStdout) {
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Some(message) = decode::<SurfaceToShell>(&line) else {
                continue;
            };
            let app_for_ui = app.clone();
            let _ = app.run_on_main_thread(move || handle_message(&app_for_ui, message));
        }
    });
}

fn handle_message(app: &AppHandle, message: SurfaceToShell) {
    match message {
        SurfaceToShell::Ready { screen } => eprintln!("[tauri] native {screen} ready"),
        SurfaceToShell::Navigate {
            route,
            implementation,
        } => {
            navigate(app, route, implementation);
        }
        SurfaceToShell::OpenExternal { url } => {
            if !bridge::open_external_url(&url) {
                eprintln!("[tauri] refused to open {url} from the native surface");
            }
        }
        SurfaceToShell::Closed => {
            if let Some(mut process) = lock(&app.state::<AppState>().surfaces.native).take() {
                let _ = process.child.wait();
            }
        }
    }
}

pub fn stop_native(app: &AppHandle) {
    let Some(mut process) = lock(&app.state::<AppState>().surfaces.native).take() else {
        return;
    };
    process.send(&ShellToSurface::Quit);
    drop(process.stdin);
    for _ in 0..20 {
        if !matches!(process.child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = process.child.kill();
    let _ = process.child.wait();
}

/// `AUTOPILOT_NATIVE_BIN`, then next to the shell binary (a bundle, where
/// Tauri's `externalBin` puts it), then the newer of the checkout's
/// `apps/native/target/{release,debug}` builds, so a stale release build
/// never shadows the one just made.
fn find_binary() -> Result<PathBuf, String> {
    if let Some(explicit) = std::env::var_os(NATIVE_BIN_ENV) {
        let path = PathBuf::from(explicit);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!(
                "{NATIVE_BIN_ENV}={} does not exist",
                path.display()
            ))
        };
    }
    if let Some(bundled) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(BINARY)))
        .filter(|path| path.is_file())
    {
        return Ok(bundled);
    }
    let native = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../native/target");
    newest([
        native.join("release").join(BINARY),
        native.join("debug").join(BINARY),
    ])
    .ok_or_else(|| "build it first with `pnpm native:build`".to_owned())
}

fn newest(candidates: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates
        .into_iter()
        .filter_map(|path| {
            let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
            path.is_file().then_some((modified, path))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::newest;

    #[test]
    fn the_newest_existing_build_wins() {
        let dir = std::env::temp_dir().join(format!("ap-native-bin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join("release"), dir.join("debug"));
        std::fs::write(&old, "old").unwrap();
        let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(earlier)
            .unwrap();
        std::fs::write(&new, "new").unwrap();
        assert_eq!(
            newest([old.clone(), new.clone(), dir.join("missing")]),
            Some(new)
        );
        assert_eq!(newest([dir.join("missing")]), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
