//! A run's virtual desktop (`desktop.exec`): a throwaway macOS virtual
//! machine where the agent starts, sees and drives the app under test,
//! instead of the user's own screen, input and apps.
//!
//! The worker owns every desktop. One run has at most one; it is a
//! copy-on-write clone of the project's guest image, booted with no window
//! on the host. Its screen and input go through the machine's own VNC
//! server on loopback ([`rfb`]); commands run in it over SSH ([`guest`]);
//! the run's checkout is shared into it read-only. When the lease ends,
//! however it ends, [`release_run`] stops and deletes it, and a worker that
//! starts deletes any left by one that crashed ([`sweep`]).
//!
//! When a desktop cannot start (no Tart, no Apple Silicon, the guest image
//! still downloading, or Apple's limit of two macOS guests reached) the
//! call fails and says why. Nothing ever falls back to the user's screen.

mod guest;
mod rfb;
mod tart;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use autopilot_contracts::virtual_desktop::{is_virtual_desktop_op, MACOS_GUEST_LIMIT, VIRTUAL_DESKTOP_DEFAULT_IMAGE};
use autopilot_contracts::worker::{DesktopExec, ExecScreenshot, WorkspaceExecResult};
use base64::Engine;
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;

use tart::Tart;

/// How much of a guest command's output goes back to the agent.
const OUTPUT_LIMIT: usize = 64 * 1024;

/// How long a desktop may take to boot and sign in.
const BOOT_TIMEOUT: Duration = Duration::from_secs(240);

/// One run's desktop while it runs.
struct Desktop {
    name: String,
    image: String,
    ip: String,
    vnc: rfb::Endpoint,
    started: Instant,
    /// `tart run`; killed with the desktop.
    process: Child,
    shots: u32,
}

/// What a run's desktop is, or is becoming.
#[derive(Default)]
struct RunEntry {
    /// The run's checkout, shared into the desktop read-only.
    worktree: Option<PathBuf>,
    desktop: Option<Desktop>,
}

type Entry = Arc<tokio::sync::Mutex<RunEntry>>;

fn runs() -> &'static Mutex<HashMap<String, Entry>> {
    static RUNS: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    RUNS.get_or_init(Default::default)
}

fn entry(run_id: &str) -> Entry {
    runs().lock().unwrap_or_else(|p| p.into_inner()).entry(run_id.to_owned()).or_default().clone()
}

/// Remember the run's checkout, so a desktop it starts can see it.
pub async fn register_run(run_id: &str, worktree: &Path) {
    entry(run_id).lock().await.worktree = Some(worktree.to_path_buf());
}

/// The run ended: stop and delete its desktop. Returns what was removed, for the run's log.
pub async fn release_run(run_id: &str) -> Option<String> {
    let entry = runs().lock().unwrap_or_else(|p| p.into_inner()).remove(run_id)?;
    let desktop = entry.lock().await.desktop.take()?;
    let name = desktop.name.clone();
    destroy(desktop).await;
    Some(name)
}

async fn destroy(mut desktop: Desktop) {
    if let Ok(tart) = Tart::find() {
        tart.destroy(&desktop.name).await;
    }
    let _ = desktop.process.kill().await;
}

/// Delete desktops a previous worker left behind: no run owns them any more.
pub async fn sweep() -> Vec<String> {
    let Ok(tart) = Tart::find() else { return Vec::new() };
    let Ok(listed) = tart.list().await else { return Vec::new() };
    let owned: Vec<String> = {
        let runs = runs().lock().unwrap_or_else(|p| p.into_inner());
        runs.keys().map(|run| tart::vm_name(run)).collect()
    };
    let mut removed = Vec::new();
    for vm in listed.into_iter().filter(|vm| vm.name.starts_with(tart::VM_PREFIX) && !owned.contains(&vm.name)) {
        tart.destroy(&vm.name).await;
        removed.push(vm.name);
    }
    removed
}

/// Answer one `desktop.exec`.
pub async fn handle(request: &DesktopExec) -> WorkspaceExecResult {
    let timeout = Duration::from_millis(request.timeout_ms.clamp(1_000, 30 * 60_000) as u64);
    let outcome = match tokio::time::timeout(timeout, run_op(request)).await {
        Ok(outcome) => outcome,
        Err(_) => Err(anyhow!("the desktop did not finish `{}` within {} seconds", request.op, timeout.as_secs())),
    };
    match outcome {
        Ok(Done { detail, output, screenshot, exit_code }) => WorkspaceExecResult {
            request_id: request.request_id.clone(),
            ok: true,
            detail,
            output: Some(output),
            screenshot,
            checkout: None,
            exit_code,
        },
        Err(err) => WorkspaceExecResult {
            request_id: request.request_id.clone(),
            ok: false,
            detail: autopilot_worker_kit::error_text(&err),
            output: None,
            screenshot: None,
            checkout: None,
            exit_code: None,
        },
    }
}

#[derive(Default)]
struct Done {
    detail: String,
    output: String,
    screenshot: Option<ExecScreenshot>,
    exit_code: Option<i64>,
}

fn done(detail: impl Into<String>) -> Done {
    let detail = detail.into();
    Done { output: detail.clone(), detail, ..Default::default() }
}

async fn run_op(request: &DesktopExec) -> Result<Done> {
    if !is_virtual_desktop_op(&request.op) {
        bail!("unknown desktop operation {:?}", request.op);
    }
    let entry = entry(&request.run_id);
    let mut run = entry.lock().await;
    let args = &request.args;
    match request.op.as_str() {
        "start" => start(&mut run, &request.run_id, &request.image).await,
        "status" => status(&run, &request.image).await,
        "stop" => Ok(match run.desktop.take() {
            Some(desktop) => {
                let name = desktop.name.clone();
                destroy(desktop).await;
                done(format!("Stopped and deleted the desktop {name}."))
            }
            None => done("No desktop was running for this run."),
        }),
        op => {
            let desktop = run.desktop.as_mut().ok_or_else(|| anyhow!("no desktop is running for this run: start one with `autopilot desktop start`"))?;
            if let Ok(Some(status)) = desktop.process.try_wait() {
                let name = desktop.name.clone();
                run.desktop = None;
                bail!("the desktop {name} stopped on its own ({status}); start a new one with `autopilot desktop start`");
            }
            match op {
                "screenshot" => screenshot(desktop).await,
                "click" => {
                    let (x, y) = (coordinate(args, "x")?, coordinate(args, "y")?);
                    let button = match text_arg(args, "button").as_deref() {
                        None | Some("left") => 1,
                        Some("middle") => 2,
                        Some("right") => 3,
                        Some(other) => bail!("unknown button {other:?}: use left, right or middle"),
                    };
                    let double = args.get("double").and_then(Value::as_bool).unwrap_or(false);
                    let mut vnc = rfb::Vnc::connect(&desktop.vnc).await?;
                    vnc.click(x, y, button, double).await?;
                    vnc.settle().await;
                    Ok(done(format!("{} at ({x}, {y}).", if double { "Double-clicked" } else { "Clicked" })))
                }
                "type" => {
                    let text = text_arg(args, "text").ok_or_else(|| anyhow!("give the text to type"))?;
                    let mut vnc = rfb::Vnc::connect(&desktop.vnc).await?;
                    vnc.text(&text).await?;
                    vnc.settle().await;
                    Ok(done(format!("Typed {} characters.", text.chars().count())))
                }
                "key" => {
                    let spec = text_arg(args, "key").ok_or_else(|| anyhow!("name a key, for example return or cmd+q"))?;
                    let chord = rfb::parse_chord(&spec)?;
                    let mut vnc = rfb::Vnc::connect(&desktop.vnc).await?;
                    vnc.chord(&chord).await?;
                    vnc.settle().await;
                    Ok(done(format!("Pressed {spec}.")))
                }
                "exec" => {
                    let command = text_arg(args, "command").ok_or_else(|| anyhow!("give the command to run in the desktop"))?;
                    let limit = Duration::from_millis(request.timeout_ms.max(1_000) as u64);
                    let out = guest::ssh(&desktop.ip, &command, limit).await?;
                    guest::ensure_ran(&out)?;
                    let code = if out.timed_out { None } else { Some(out.code as i64) };
                    let detail = match code {
                        Some(0) => "The command exited 0.".to_owned(),
                        Some(code) => format!("The command exited {code}."),
                        None => "The command was stopped at its time limit.".to_owned(),
                    };
                    Ok(Done { detail, output: guest::command_output(&out, OUTPUT_LIMIT), screenshot: None, exit_code: code })
                }
                "open" => {
                    let path = text_arg(args, "path").ok_or_else(|| anyhow!("name the app or file to open, as a path in the run's checkout"))?;
                    let source = guest_path(run.worktree.as_deref(), &path)?;
                    let app_args: Vec<String> = args
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                        .unwrap_or_default();
                    let desktop = run.desktop.as_mut().expect("checked above");
                    let out = guest::ssh(&desktop.ip, &guest::open_script(&source, &app_args)?, Duration::from_secs(300)).await?;
                    guest::ensure_ran(&out)?;
                    if !out.ok() || !out.stdout.contains("opened") {
                        bail!("could not open {path} in the desktop: {}", guest::command_output(&out, 4096).trim());
                    }
                    Ok(done(format!("Opened {path} in the desktop. Take a screenshot to see it; it may need a few seconds to draw its window.")))
                }
                other => bail!("unknown desktop operation {other:?}"),
            }
        }
    }
}

async fn start(run: &mut RunEntry, run_id: &str, image: &str) -> Result<Done> {
    if let Some(desktop) = run.desktop.as_mut() {
        if desktop.process.try_wait().ok().flatten().is_none() {
            return Ok(done(format!("The desktop {} is already running. {}", desktop.name, describe(desktop))));
        }
        run.desktop = None;
    }
    let tart = Tart::find().map_err(|reason| anyhow!("No virtual desktop could start: {reason}. Nothing was started on the user's own screen."))?;
    if !tart.has_image(image).await? {
        tart::forget_failed_pull(image);
        let progress = match tart::pull_status(image) {
            Some(Err(error)) => bail!("No virtual desktop could start: {error}. Nothing was started on the user's own screen."),
            Some(Ok(progress)) => progress,
            None => {
                tart.start_pull(image);
                "starting".to_owned()
            }
        };
        let size = if image == VIRTUAL_DESKTOP_DEFAULT_IMAGE { "about 25 GB; " } else { "" };
        bail!(
            "The guest image {image} is not on this computer yet, so no desktop started. Autopilot is downloading it now ({size}{progress}). \
             Run `autopilot desktop status` to follow it and `autopilot desktop start` again once it is done. Nothing was started on the user's own screen."
        );
    }
    let running = tart.running().await?;
    if running.len() >= MACOS_GUEST_LIMIT {
        bail!(tart::limit_refusal(MACOS_GUEST_LIMIT, &running.join(", ")));
    }

    let name = tart::vm_name(run_id);
    // A machine with this name can only be an earlier attempt of this run.
    tart.destroy(&name).await;
    tart.clone_image(image, &name).await?;
    match boot(&tart, &name, image, run.worktree.as_deref()).await {
        Ok(desktop) => {
            let message = format!("Started the desktop {name} from {image}. {}", describe(&desktop));
            run.desktop = Some(desktop);
            Ok(done(message))
        }
        Err(err) => {
            tart.destroy(&name).await;
            Err(anyhow!("No virtual desktop could start: {}. Nothing was started on the user's own screen.", autopilot_worker_kit::error_text(&err)))
        }
    }
}

async fn boot(tart: &Tart, name: &str, image: &str, worktree: Option<&Path>) -> Result<Desktop> {
    let mut process = tart.spawn_run(name, worktree)?;
    let stdout = process.stdout.take().expect("piped stdout");
    let stderr = process.stderr.take().expect("piped stderr");
    let printed = Arc::new(Mutex::new(String::new()));
    let (found, mut endpoint) = tokio::sync::mpsc::channel::<rfb::Endpoint>(1);
    for stream in [Box::new(stdout) as Box<dyn tokio::io::AsyncRead + Send + Unpin>, Box::new(stderr)] {
        let (printed, found) = (printed.clone(), found.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(at) = rfb::parse_endpoint(&line) {
                    let _ = found.try_send(at);
                }
                let mut printed = printed.lock().unwrap_or_else(|p| p.into_inner());
                if printed.len() < 16 * 1024 {
                    printed.push_str(&line);
                    printed.push('\n');
                }
            }
        });
    }
    drop(found);
    let vnc = tokio::select! {
        at = endpoint.recv() => at,
        status = process.wait() => {
            // Give the readers a moment to collect what it printed.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let said = printed.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if let Some(limit) = tart::limit_message(&said, MACOS_GUEST_LIMIT) {
                bail!(limit);
            }
            bail!("the virtual machine exited while starting ({}): {}", status.map(|s| s.to_string()).unwrap_or_default(), said.trim())
        }
        _ = tokio::time::sleep(Duration::from_secs(120)) => None,
    }
    .ok_or_else(|| anyhow!("the virtual machine did not open its screen"))?;
    let ip = tart.ip(name).await?;
    guest::wait_ready(&ip, BOOT_TIMEOUT).await?;
    Ok(Desktop { name: name.to_owned(), image: image.to_owned(), ip, vnc, started: Instant::now(), process, shots: 0 })
}

/// What the agent needs to know about a running desktop.
fn describe(desktop: &Desktop) -> String {
    let host = desktop.ip.rsplit_once('.').map(|(net, _)| format!("{net}.1")).unwrap_or_default();
    format!(
        "Its address is {ip}; from inside it, this computer is {host} (a server the app needs must listen there, not only on 127.0.0.1). \
         The run's checkout is in the desktop, read-only, at {share}/{tag}. Up for {secs}s.",
        ip = desktop.ip,
        share = tart::GUEST_SHARE_ROOT,
        tag = tart::SHARE_TAG,
        secs = desktop.started.elapsed().as_secs(),
    )
}

async fn status(run: &RunEntry, image: &str) -> Result<Done> {
    if let Some(desktop) = run.desktop.as_ref() {
        return Ok(done(format!("The desktop {} is running ({}). {}", desktop.name, desktop.image, describe(desktop))));
    }
    let tart = match Tart::find() {
        Ok(tart) => tart,
        Err(reason) => return Ok(done(format!("No desktop is running, and none can start here: {reason}."))),
    };
    let mut lines = vec!["No desktop is running for this run.".to_owned()];
    match tart::pull_status(image) {
        Some(Ok(progress)) => lines.push(format!("The guest image {image} is downloading: {progress}.")),
        Some(Err(error)) => lines.push(format!("Downloading the guest image failed: {error}. `autopilot desktop start` tries again.")),
        None if !tart.has_image(image).await? => lines.push(format!("The guest image {image} is not on this computer; `autopilot desktop start` downloads it.")),
        None => lines.push(format!("The guest image {image} is ready.")),
    }
    let running = tart.running().await?;
    lines.push(format!("{} of {MACOS_GUEST_LIMIT} macOS virtual machines run on this Mac now{}.", running.len(), if running.is_empty() { String::new() } else { format!(" ({})", running.join(", ")) }));
    Ok(done(lines.join(" ")))
}

async fn screenshot(desktop: &mut Desktop) -> Result<Done> {
    let mut vnc = rfb::Vnc::connect(&desktop.vnc).await?;
    let frame = vnc.frame().await.context("could not read the desktop's screen")?;
    let png = rfb::png(&frame)?;
    desktop.shots += 1;
    let name = format!("desktop-{}.png", desktop.shots);
    let message = format!("Captured the desktop's screen ({}×{} pixels; click coordinates use the same pixels).", frame.width, frame.height);
    Ok(Done {
        detail: message.clone(),
        output: message,
        screenshot: Some(ExecScreenshot { name, mime_type: "image/png".into(), data: base64::engine::general_purpose::STANDARD.encode(png) }),
        exit_code: None,
    })
}

fn text_arg(args: &Map<String, Value>, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).filter(|value| !value.is_empty()).map(str::to_owned)
}

fn coordinate(args: &Map<String, Value>, key: &str) -> Result<u16> {
    let value = args.get(key).ok_or_else(|| anyhow!("give {key} in screen pixels"))?;
    let number = value.as_f64().or_else(|| value.as_str().and_then(|text| text.trim().parse().ok())).ok_or_else(|| anyhow!("{key} must be a number"))?;
    if !(0.0..=65535.0).contains(&number) {
        bail!("{key} must be between 0 and the screen size");
    }
    Ok(number.round() as u16)
}

/// Where a file of the run's checkout appears inside the desktop.
fn guest_path(worktree: Option<&Path>, path: &str) -> Result<String> {
    let worktree = worktree.ok_or_else(|| anyhow!("this run has no checkout to open a file from"))?;
    let raw = Path::new(path);
    let full = if raw.is_absolute() { raw.to_path_buf() } else { worktree.join(raw) };
    let full = full.canonicalize().with_context(|| format!("{path} does not exist in the run's checkout"))?;
    let root = worktree.canonicalize().unwrap_or_else(|_| worktree.to_path_buf());
    let relative = full.strip_prefix(&root).map_err(|_| anyhow!("{path} is outside the run's checkout; only the checkout is shared into the desktop"))?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    Ok(format!("{}/{}/{}", tart::GUEST_SHARE_ROOT, tart::SHARE_TAG, relative))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_checkout_paths_into_the_desktop() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();
        std::fs::write(dir.path().join("target/debug/app"), b"").unwrap();
        assert_eq!(guest_path(Some(dir.path()), "target/debug/app").unwrap(), "/Volumes/My Shared Files/worktree/target/debug/app");
        let absolute = dir.path().join("target/debug/app");
        assert_eq!(guest_path(Some(dir.path()), absolute.to_str().unwrap()).unwrap(), "/Volumes/My Shared Files/worktree/target/debug/app");
        assert!(guest_path(Some(dir.path()), "/etc/hosts").unwrap_err().to_string().contains("outside the run's checkout"));
        assert!(guest_path(Some(dir.path()), "missing").is_err());
        assert!(guest_path(None, "x").is_err());
    }

    #[test]
    fn reads_click_coordinates() {
        let args = json!({ "x": 10.4, "y": "20" }).as_object().cloned().unwrap();
        assert_eq!(coordinate(&args, "x").unwrap(), 10);
        assert_eq!(coordinate(&args, "y").unwrap(), 20);
        assert!(coordinate(&args, "z").is_err());
        let bad = json!({ "x": -1 }).as_object().cloned().unwrap();
        assert!(coordinate(&bad, "x").is_err());
    }

    #[tokio::test]
    async fn an_operation_without_a_desktop_says_how_to_start_one() {
        let request = DesktopExec {
            request_id: "q".into(),
            run_id: "run_test_none".into(),
            op: "screenshot".into(),
            image: "img".into(),
            args: Map::new(),
            timeout_ms: 5_000,
        };
        let result = handle(&request).await;
        assert!(!result.ok);
        assert!(result.detail.contains("autopilot desktop start"), "{}", result.detail);
        let unknown = handle(&DesktopExec { op: "format".into(), ..request }).await;
        assert!(unknown.detail.contains("unknown desktop operation"));
    }

    /// Boots a real desktop. Needs Tart and the guest image on an Apple Silicon Mac:
    /// `AUTOPILOT_DESKTOP_LIVE=<dir with an executable named app> cargo test -p autopilot-worker live_desktop -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn live_desktop() {
        let checkout = PathBuf::from(std::env::var("AUTOPILOT_DESKTOP_LIVE").expect("AUTOPILOT_DESKTOP_LIVE names a checkout"));
        let image = std::env::var("AUTOPILOT_DESKTOP_IMAGE").unwrap_or_else(|_| VIRTUAL_DESKTOP_DEFAULT_IMAGE.into());
        let out_dir = std::env::var("AUTOPILOT_DESKTOP_SHOTS").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        let run = "run_live_test";
        register_run(run, &checkout).await;
        let call = |op: &str, args: Value, timeout_ms: i64| DesktopExec {
            request_id: format!("q-{op}"),
            run_id: run.into(),
            op: op.into(),
            image: image.clone(),
            args: args.as_object().cloned().unwrap_or_default(),
            timeout_ms,
        };
        let shot = |result: &WorkspaceExecResult, name: &str| {
            let data = &result.screenshot.as_ref().expect("a screenshot").data;
            let path = out_dir.join(name);
            std::fs::write(&path, base64::engine::general_purpose::STANDARD.decode(data).unwrap()).unwrap();
            eprintln!("wrote {}", path.display());
        };
        let started = handle(&call("start", json!({}), 600_000)).await;
        eprintln!("start: {} {}", started.ok, started.detail);
        assert!(started.ok, "{}", started.detail);
        let status = handle(&call("status", json!({}), 60_000)).await;
        eprintln!("status: {}", status.detail);
        let exec = handle(&call("exec", json!({ "command": "sw_vers -productVersion" }), 60_000)).await;
        eprintln!("exec: {} {:?}", exec.detail, exec.output);
        assert_eq!(exec.exit_code, Some(0));
        let opened = handle(&call("open", json!({ "path": "app" }), 300_000)).await;
        eprintln!("open: {}", opened.detail);
        assert!(opened.ok, "{}", opened.detail);
        tokio::time::sleep(Duration::from_secs(20)).await;
        let first = handle(&call("screenshot", json!({}), 120_000)).await;
        assert!(first.ok, "{}", first.detail);
        eprintln!("screenshot: {}", first.detail);
        shot(&first, "desktop-live-1.png");
        if let (Ok(x), Ok(y)) = (std::env::var("AUTOPILOT_DESKTOP_CLICK_X"), std::env::var("AUTOPILOT_DESKTOP_CLICK_Y")) {
            let clicked = handle(&call("click", json!({ "x": x, "y": y }), 60_000)).await;
            assert!(clicked.ok, "{}", clicked.detail);
            tokio::time::sleep(Duration::from_secs(3)).await;
            shot(&handle(&call("screenshot", json!({}), 120_000)).await, "desktop-live-2.png");
        }
        if let Ok(text) = std::env::var("AUTOPILOT_DESKTOP_TYPE") {
            // e.g. `open -a TextEdit` so the text lands somewhere visible.
            if let Ok(command) = std::env::var("AUTOPILOT_DESKTOP_TYPE_INTO") {
                assert!(handle(&call("exec", json!({ "command": command }), 60_000)).await.ok);
                tokio::time::sleep(Duration::from_secs(5)).await;
                if let Ok(key) = std::env::var("AUTOPILOT_DESKTOP_KEY_FIRST") {
                    assert!(handle(&call("key", json!({ "key": key }), 60_000)).await.ok);
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
            }
            let typed = handle(&call("type", json!({ "text": text }), 60_000)).await;
            assert!(typed.ok, "{}", typed.detail);
            tokio::time::sleep(Duration::from_secs(2)).await;
            shot(&handle(&call("screenshot", json!({}), 120_000)).await, "desktop-live-3.png");
        }
        let released = release_run(run).await;
        eprintln!("released: {released:?}");
        assert!(released.is_some());
        let tart = Tart::find().unwrap();
        assert!(!tart.list().await.unwrap().iter().any(|vm| vm.name == tart::vm_name(run)), "the desktop is deleted");
    }

    /// With both macOS guest slots taken, `start` refuses and says why:
    /// `cargo test -p autopilot-worker live_guest_limit -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn live_guest_limit() {
        let image = std::env::var("AUTOPILOT_DESKTOP_IMAGE").unwrap_or_else(|_| VIRTUAL_DESKTOP_DEFAULT_IMAGE.into());
        let tart = Tart::find().unwrap();
        let others = ["limit-probe-a", "limit-probe-b"];
        let mut processes = Vec::new();
        for name in others {
            tart.destroy(name).await;
            tart.clone_image(&image, name).await.unwrap();
            processes.push(tart.spawn_run(name, None).unwrap());
        }
        for _ in 0..60 {
            if tart.running().await.unwrap().len() >= MACOS_GUEST_LIMIT {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let refused = handle(&DesktopExec {
            request_id: "q".into(),
            run_id: "run_live_limit".into(),
            op: "start".into(),
            image,
            args: Map::new(),
            timeout_ms: 120_000,
        })
        .await;
        for name in others {
            tart.destroy(name).await;
        }
        drop(processes);
        eprintln!("start: {}", refused.detail);
        assert!(!refused.ok);
        assert!(refused.detail.contains("already runs 2 macOS virtual machines (limit-probe-a, limit-probe-b)"), "{}", refused.detail);
        assert!(!tart.list().await.unwrap().iter().any(|vm| vm.name == tart::vm_name("run_live_limit")), "nothing was cloned for the refused run");
    }

    #[tokio::test]
    async fn releasing_a_run_without_a_desktop_is_quiet() {
        register_run("run_test_release", Path::new("/tmp")).await;
        assert_eq!(release_run("run_test_release").await, None);
        assert_eq!(release_run("run_never_seen").await, None);
    }
}
