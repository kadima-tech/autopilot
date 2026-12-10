//! A run's virtual desktop (`desktop.exec`): a throwaway sandbox where the
//! agent starts, sees and drives the app under test, instead of the user's
//! own screen, input and apps.
//!
//! Three kinds, lightest first (the project picks one):
//! - `container`: a Linux desktop in a Docker container ([`linux`]);
//! - `microvm`: the same Linux desktop in its own lightweight virtual machine
//!   under Apple's `container` ([`linux`]);
//! - `macos`: a copy-on-write clone of a macOS guest under Tart ([`tart`]),
//!   reached over SSH ([`guest`]). Apple allows two per Mac.
//!
//! Every kind shows its screen and takes input through a VNC server only the
//! worker reaches ([`rfb`]); none opens a window or sends input on the host.
//! The worker owns every desktop. One run has at most one; the run's checkout
//! is shared into it read-only. When the lease ends, however it ends,
//! [`release_run`] suspends a Linux desktop and keeps it for the workstream so
//! the user can try the work in it ([`kept`]), and deletes any other. A worker
//! that starts deletes any left by one that crashed ([`sweep`]).
//!
//! When a desktop cannot start (its runtime missing or stopped, the image
//! still being prepared, or the Mac already running its two macOS guests)
//! the call fails and says why. Nothing ever falls back to the user's screen.

mod guest;
mod kept;
pub(crate) mod linux;
mod prepare;
mod rfb;
mod tart;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use autopilot_contracts::virtual_desktop::{is_viewer_op, is_virtual_desktop_op, DesktopKind, MACOS_GUEST_LIMIT, VIRTUAL_DESKTOP_LINUX_IMAGE, VIRTUAL_DESKTOP_MACOS_IMAGE};
use autopilot_contracts::worker::{DesktopExec, ExecScreenshot, WorkspaceExecResult};
use autopilot_worker_kit::command::CommandOutput;
use base64::Engine;
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Child;

use linux::Runtime;
use tart::Tart;

/// How much of a guest command's output goes back to the agent.
const OUTPUT_LIMIT: usize = 64 * 1024;

/// How long a macOS desktop may take to boot and sign in.
const BOOT_TIMEOUT: Duration = Duration::from_secs(240);

/// How long a Linux desktop's screen may take to come up.
const LINUX_BOOT_TIMEOUT: Duration = Duration::from_secs(90);

/// Every desktop a worker starts, of any kind, is named `autopilot-desktop-<run>`.
pub const NAME_PREFIX: &str = "autopilot-desktop-";

/// The desktop name for a run.
pub fn desktop_name(run_id: &str) -> String {
    let safe: String = run_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    format!("{NAME_PREFIX}{safe}")
}

/// The kinds this worker can start; each says why when its runtime is missing.
pub const SUPPORTED_KINDS: [DesktopKind; 3] = DesktopKind::ALL;

/// One run's desktop while it runs.
struct Desktop {
    name: String,
    kind: DesktopKind,
    image: String,
    vnc: rfb::Endpoint,
    started: Instant,
    shots: u32,
    guest: Guest,
}

/// How the worker reaches inside a desktop, by kind.
enum Guest {
    /// A macOS guest: `tart run` (killed with the desktop) and its address for SSH.
    Mac { ip: String, process: Box<Child> },
    /// A Linux container or micro VM, and this computer's address as seen from inside it.
    Linux { runtime: Runtime, host: String },
}

impl Desktop {
    fn keymap(&self) -> rfb::Keymap {
        match self.guest {
            Guest::Mac { .. } => rfb::Keymap::MacGuest,
            Guest::Linux { .. } => rfb::Keymap::X11,
        }
    }

    /// Why the desktop is gone, when it stopped on its own.
    async fn gone(&mut self) -> Option<String> {
        match &mut self.guest {
            Guest::Mac { process, .. } => process.try_wait().ok().flatten().map(|status| status.to_string()),
            Guest::Linux { runtime, .. } => (!runtime.running(&self.name).await).then(|| "it is no longer running".to_owned()),
        }
    }

    /// Run `script` inside the desktop as its user.
    async fn run_script(&self, script: &str, timeout: Duration) -> Result<CommandOutput> {
        match &self.guest {
            Guest::Mac { ip, .. } => {
                let out = guest::ssh(ip, script, timeout).await?;
                guest::ensure_ran(&out)?;
                Ok(out)
            }
            Guest::Linux { runtime, .. } => {
                let out = runtime.exec(&self.name, script, timeout).await;
                if out.spawn_failed {
                    bail!("could not run {} on this computer: {}", runtime.engine.label(), out.stderr.trim());
                }
                Ok(out)
            }
        }
    }
}

/// What a run's desktop is, or is becoming.
#[derive(Default)]
struct RunEntry {
    /// The run's checkout, shared into the desktop read-only.
    worktree: Option<PathBuf>,
    /// The workstream the run works in; its desktop is kept for it when the run ends.
    workstream: Option<String>,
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
pub async fn register_run(run_id: &str, workstream_id: &str, worktree: &Path) {
    let entry = entry(run_id);
    let mut run = entry.lock().await;
    run.worktree = Some(worktree.to_path_buf());
    run.workstream = Some(workstream_id.to_owned()).filter(|id| !id.is_empty());
    kept::reopen(workstream_id);
}

/// The run ended. A Linux desktop is suspended and kept for the user to try
/// the work in ([`kept`]); any other is stopped and deleted. Returns what
/// happened, for the run's log.
pub async fn release_run(run_id: &str) -> Option<String> {
    let entry = runs().lock().unwrap_or_else(|p| p.into_inner()).remove(run_id)?;
    let mut run = entry.lock().await;
    let desktop = run.desktop.take()?;
    Some(kept::keep(run.workstream.as_deref(), desktop).await)
}

/// Delete the kept desktops of workstreams that were merged, archived or discarded.
pub async fn release_workstreams(workstream_ids: &[String]) -> Vec<String> {
    kept::release(workstream_ids).await
}

async fn destroy(desktop: Desktop) {
    match desktop.guest {
        Guest::Mac { mut process, .. } => {
            if let Ok(tart) = Tart::find() {
                tart.destroy(&desktop.name).await;
            }
            let _ = process.kill().await;
        }
        Guest::Linux { runtime, .. } => runtime.destroy(&desktop.name).await,
    }
}

/// Delete desktops a previous worker left behind, of every kind: no run owns them any more.
pub async fn sweep() -> Vec<String> {
    let owned: Vec<String> = {
        let runs = runs().lock().unwrap_or_else(|p| p.into_inner());
        runs.keys().map(|run| desktop_name(run)).chain(kept::names()).collect()
    };
    let mut removed = Vec::new();
    if let Ok(tart) = Tart::find() {
        if let Ok(listed) = tart.list().await {
            for vm in listed.into_iter().filter(|vm| vm.name.starts_with(NAME_PREFIX) && !owned.contains(&vm.name)) {
                tart.destroy(&vm.name).await;
                removed.push(vm.name);
            }
        }
    }
    for engine in [linux::Engine::Docker, linux::Engine::AppleContainer] {
        let Some(runtime) = Runtime::installed(engine) else { continue };
        for name in runtime.list().await.into_iter().filter(|name| !owned.contains(name)) {
            runtime.destroy(&name).await;
            removed.push(name);
        }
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

/// The kind a request asks for; a control plane from before kinds sends none and meant macOS.
fn request_kind(request: &DesktopExec) -> Result<DesktopKind> {
    if request.kind.is_empty() {
        return Ok(DesktopKind::MacOs);
    }
    DesktopKind::parse(&request.kind).ok_or_else(|| anyhow!("unknown kind of desktop {:?}", request.kind))
}

/// The refusal every failed start ends with.
fn not_started(reason: &str) -> anyhow::Error {
    anyhow!("No virtual desktop could start: {reason}. Nothing was started on the user's own screen.")
}

async fn run_op(request: &DesktopExec) -> Result<Done> {
    if is_viewer_op(&request.op) {
        return kept::handle(request).await;
    }
    if !is_virtual_desktop_op(&request.op) {
        bail!("unknown desktop operation {:?}", request.op);
    }
    let kind = request_kind(request)?;
    let entry = entry(&request.run_id);
    let mut run = entry.lock().await;
    let args = &request.args;
    match request.op.as_str() {
        "start" => start(&mut run, &request.run_id, kind, &request.image).await,
        "status" => status(&run, kind, &request.image).await,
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
            if let Some(why) = desktop.gone().await {
                let name = desktop.name.clone();
                if let Some(desktop) = run.desktop.take() {
                    destroy(desktop).await;
                }
                bail!("the desktop {name} stopped on its own ({why}); start a new one with `autopilot desktop start`");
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
                    vnc.text(&text, desktop.keymap()).await?;
                    vnc.settle().await;
                    Ok(done(format!("Typed {} characters.", text.chars().count())))
                }
                "key" => {
                    let spec = text_arg(args, "key").ok_or_else(|| anyhow!("name a key, for example return, cmd+q or ctrl+q"))?;
                    let chord = rfb::parse_chord(&spec, desktop.keymap())?;
                    let mut vnc = rfb::Vnc::connect(&desktop.vnc).await?;
                    vnc.chord(&chord).await?;
                    vnc.settle().await;
                    Ok(done(format!("Pressed {spec}.")))
                }
                "exec" => {
                    let command = text_arg(args, "command").ok_or_else(|| anyhow!("give the command to run in the desktop"))?;
                    let limit = Duration::from_millis(request.timeout_ms.max(1_000) as u64);
                    let out = desktop.run_script(&command, limit).await?;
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
                    let app_args: Vec<String> = args
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                        .unwrap_or_default();
                    let worktree = run.worktree.clone();
                    let desktop = run.desktop.as_mut().expect("checked above");
                    let source = guest_path(worktree.as_deref(), share_root(desktop.kind), &path)?;
                    let script = match desktop.guest {
                        Guest::Mac { .. } => guest::open_script(&source, &app_args)?,
                        Guest::Linux { .. } => linux::open_script(&source, &app_args),
                    };
                    let out = desktop.run_script(&script, Duration::from_secs(300)).await?;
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

async fn start(run: &mut RunEntry, run_id: &str, kind: DesktopKind, image: &str) -> Result<Done> {
    // A fresh desktop replaces what an earlier run of the workstream left kept.
    if let Some(workstream) = run.workstream.clone() {
        kept::delete(&[workstream]).await;
    }
    if let Some(mut desktop) = run.desktop.take() {
        if desktop.gone().await.is_none() {
            let message = if desktop.kind == kind {
                format!("The desktop {} is already running. {}", desktop.name, describe(&desktop))
            } else {
                format!(
                    "The desktop {} is already running as a {} desktop; the project now asks for {}. Stop it with `autopilot desktop stop` first to start the other kind. {}",
                    desktop.name,
                    kind_label(desktop.kind),
                    kind_label(kind),
                    describe(&desktop)
                )
            };
            run.desktop = Some(desktop);
            return Ok(done(message));
        }
        destroy(desktop).await;
    }
    let name = desktop_name(run_id);
    let desktop = match kind {
        DesktopKind::MacOs => start_mac(&name, image, run.worktree.as_deref()).await?,
        _ => start_linux(&name, kind, image, run.worktree.as_deref()).await?,
    };
    let message = format!("Started the {} desktop {name} from {image}. {}", kind_label(kind), describe(&desktop));
    run.desktop = Some(desktop);
    Ok(done(message))
}

/// How the agent and the user read a kind.
fn kind_label(kind: DesktopKind) -> &'static str {
    match kind {
        DesktopKind::Container => "Linux container",
        DesktopKind::MicroVm => "Linux micro virtual machine",
        DesktopKind::MacOs => "macOS virtual machine",
    }
}

/// Where the checkout appears inside a desktop of `kind`.
fn share_root(kind: DesktopKind) -> String {
    if kind.is_linux() {
        linux::GUEST_SHARE.to_owned()
    } else {
        format!("{}/{}", tart::GUEST_SHARE_ROOT, tart::SHARE_TAG)
    }
}

/// Where preparing an image stands, starting it when nothing runs. A failure
/// is reported once and then forgotten, so the next start tries again.
fn preparing(status: Option<Result<String, String>>, start: impl FnOnce(), forget: impl FnOnce()) -> Result<String, String> {
    match status {
        None => {
            start();
            Ok("starting".to_owned())
        }
        Some(Err(error)) => {
            forget();
            Err(error)
        }
        Some(progress) => progress,
    }
}

/// The refusal while an image is still being prepared, or why preparing it failed.
fn still_preparing(image: &str, size: &str, progress: Result<String, String>) -> Result<Done> {
    let progress = progress.map_err(|error| not_started(&error))?;
    bail!(
        "The image {image} is not on this computer yet, so no desktop started. Autopilot is preparing it now ({size}{progress}). \
         Run `autopilot desktop status` to follow it and `autopilot desktop start` again once it is done. Nothing was started on the user's own screen."
    )
}

async fn start_linux(name: &str, kind: DesktopKind, image: &str, worktree: Option<&Path>) -> Result<Desktop> {
    let engine = linux::Engine::for_kind(kind).expect("a Linux kind");
    let runtime = Runtime::find(engine).await.map_err(|reason| not_started(&reason))?;
    let tag = linux::image_tag(image);
    if !runtime.has_image(&tag).await {
        let progress = preparing(runtime.prepare_status(image), || runtime.start_prepare(image), || runtime.forget_failed_prepare(image));
        let size = if image == VIRTUAL_DESKTOP_LINUX_IMAGE { "a one-off build of about 1 GB, a few minutes; " } else { "" };
        still_preparing(&tag, size, progress)?;
    }
    // A desktop with this name can only be an earlier attempt of this run.
    runtime.destroy(name).await;
    let password = linux::screen_password();
    let booted = async {
        runtime.run(name, image, &password, worktree).await?;
        let (vnc, host) = runtime.endpoint(name, &password).await?;
        runtime.wait_ready(name, &vnc, LINUX_BOOT_TIMEOUT).await?;
        Ok::<_, anyhow::Error>((vnc, host))
    }
    .await;
    match booted {
        Ok((vnc, host)) => Ok(Desktop {
            name: name.to_owned(),
            kind,
            image: image.to_owned(),
            vnc,
            started: Instant::now(),
            shots: 0,
            guest: Guest::Linux { runtime, host },
        }),
        Err(err) => {
            runtime.destroy(name).await;
            Err(not_started(&autopilot_worker_kit::error_text(&err)))
        }
    }
}

async fn start_mac(name: &str, image: &str, worktree: Option<&Path>) -> Result<Desktop> {
    let tart = Tart::find().map_err(|reason| not_started(&reason))?;
    if !tart.has_image(image).await? {
        let progress = preparing(tart::pull_status(image), || tart.start_pull(image), || tart::forget_failed_pull(image));
        let size = if image == VIRTUAL_DESKTOP_MACOS_IMAGE { "about 25 GB; " } else { "" };
        still_preparing(image, size, progress)?;
    }
    let running = tart.running().await?;
    if running.len() >= MACOS_GUEST_LIMIT {
        bail!(tart::limit_refusal(MACOS_GUEST_LIMIT, &running.join(", ")));
    }
    // A machine with this name can only be an earlier attempt of this run.
    tart.destroy(name).await;
    tart.clone_image(image, name).await?;
    match boot_mac(&tart, name, image, worktree).await {
        Ok(desktop) => Ok(desktop),
        Err(err) => {
            tart.destroy(name).await;
            Err(not_started(&autopilot_worker_kit::error_text(&err)))
        }
    }
}

async fn boot_mac(tart: &Tart, name: &str, image: &str, worktree: Option<&Path>) -> Result<Desktop> {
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
    Ok(Desktop {
        name: name.to_owned(),
        kind: DesktopKind::MacOs,
        image: image.to_owned(),
        vnc,
        started: Instant::now(),
        shots: 0,
        guest: Guest::Mac { ip, process: Box::new(process) },
    })
}

/// What the agent needs to know about a running desktop.
fn describe(desktop: &Desktop) -> String {
    let (address, host) = match &desktop.guest {
        Guest::Mac { ip, .. } => (format!("Its address is {ip}; "), ip.rsplit_once('.').map(|(net, _)| format!("{net}.1")).unwrap_or_default()),
        Guest::Linux { host, .. } => (String::new(), host.clone()),
    };
    let inside = if address.is_empty() { "From inside it" } else { "from inside it" };
    let tools = if desktop.kind.is_linux() { " It runs Debian with Chromium; `sudo apt-get install` adds what the app needs." } else { "" };
    format!(
        "{address}{inside}, this computer is {host} (a server the app needs must listen there, not only on 127.0.0.1). \
         The run's checkout is in the desktop, read-only, at {share}.{tools} Up for {secs}s.",
        share = share_root(desktop.kind),
        secs = desktop.started.elapsed().as_secs(),
    )
}

async fn status(run: &RunEntry, kind: DesktopKind, image: &str) -> Result<Done> {
    if let Some(desktop) = run.desktop.as_ref() {
        return Ok(done(format!("The {} desktop {} is running ({}). {}", kind_label(desktop.kind), desktop.name, desktop.image, describe(desktop))));
    }
    let mut lines = vec![format!("No desktop is running for this run. The project's desktop is a {}.", kind_label(kind))];
    if kind == DesktopKind::MacOs {
        let tart = match Tart::find() {
            Ok(tart) => tart,
            Err(reason) => return Ok(done(format!("{} None can start here: {reason}.", lines[0]))),
        };
        lines.push(image_line(image, tart::pull_status(image), tart.has_image(image).await?));
        let running = tart.running().await?;
        lines.push(format!(
            "{} of {MACOS_GUEST_LIMIT} macOS virtual machines run on this Mac now{}.",
            running.len(),
            if running.is_empty() { String::new() } else { format!(" ({})", running.join(", ")) }
        ));
    } else {
        let engine = linux::Engine::for_kind(kind).expect("a Linux kind");
        let runtime = match Runtime::find(engine).await {
            Ok(runtime) => runtime,
            Err(reason) => return Ok(done(format!("{} None can start here: {reason}.", lines[0]))),
        };
        let tag = linux::image_tag(image);
        lines.push(image_line(&tag, runtime.prepare_status(image), runtime.has_image(&tag).await));
        let running = runtime.list().await;
        lines.push(format!(
            "{} Autopilot desktops run under {} now; there is no fixed limit (each takes up to {} CPUs and {}B of memory).",
            running.len(),
            engine.label(),
            linux::CPUS,
            linux::MEMORY.to_uppercase()
        ));
    }
    Ok(done(lines.join(" ")))
}

/// Whether the image is ready, being prepared, or failed.
fn image_line(image: &str, preparing: Option<Result<String, String>>, present: bool) -> String {
    match preparing {
        Some(Ok(progress)) => format!("The image {image} is being prepared: {progress}."),
        Some(Err(error)) => format!("Preparing the image failed: {error}. `autopilot desktop start` tries again."),
        None if !present => format!("The image {image} is not on this computer; `autopilot desktop start` prepares it."),
        None => format!("The image {image} is ready."),
    }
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

/// Where a file of the run's checkout appears inside the desktop, under `share`.
fn guest_path(worktree: Option<&Path>, share: String, path: &str) -> Result<String> {
    let worktree = worktree.ok_or_else(|| anyhow!("this run has no checkout to open a file from"))?;
    let raw = Path::new(path);
    let full = if raw.is_absolute() { raw.to_path_buf() } else { worktree.join(raw) };
    let full = full.canonicalize().with_context(|| format!("{path} does not exist in the run's checkout"))?;
    let root = worktree.canonicalize().unwrap_or_else(|_| worktree.to_path_buf());
    let relative = full.strip_prefix(&root).map_err(|_| anyhow!("{path} is outside the run's checkout; only the checkout is shared into the desktop"))?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    Ok(format!("{share}/{relative}"))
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
        let mac = || share_root(DesktopKind::MacOs);
        assert_eq!(guest_path(Some(dir.path()), mac(), "target/debug/app").unwrap(), "/Volumes/My Shared Files/worktree/target/debug/app");
        let absolute = dir.path().join("target/debug/app");
        assert_eq!(guest_path(Some(dir.path()), mac(), absolute.to_str().unwrap()).unwrap(), "/Volumes/My Shared Files/worktree/target/debug/app");
        assert_eq!(guest_path(Some(dir.path()), share_root(DesktopKind::Container), "target/debug/app").unwrap(), "/workspace/target/debug/app");
        assert!(guest_path(Some(dir.path()), mac(), "/etc/hosts").unwrap_err().to_string().contains("outside the run's checkout"));
        assert!(guest_path(Some(dir.path()), mac(), "missing").is_err());
        assert!(guest_path(None, mac(), "x").is_err());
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
            workstream_id: String::new(),
            op: "screenshot".into(),
            kind: "container".into(),
            image: "img".into(),
            args: Map::new(),
            timeout_ms: 5_000,
        };
        let result = handle(&request).await;
        assert!(!result.ok);
        assert!(result.detail.contains("autopilot desktop start"), "{}", result.detail);
        let unknown = handle(&DesktopExec { op: "format".into(), ..request.clone() }).await;
        assert!(unknown.detail.contains("unknown desktop operation"));
        let odd = handle(&DesktopExec { kind: "vmware".into(), ..request }).await;
        assert!(odd.detail.contains("unknown kind of desktop"), "{}", odd.detail);
    }

    #[test]
    fn a_request_without_a_kind_is_from_before_kinds_and_means_macos() {
        let request = |kind: &str| DesktopExec {
            request_id: "q".into(),
            run_id: "r".into(),
            workstream_id: String::new(),
            op: "start".into(),
            kind: kind.into(),
            image: "img".into(),
            args: Map::new(),
            timeout_ms: 1_000,
        };
        assert_eq!(request_kind(&request("")).unwrap(), DesktopKind::MacOs);
        assert_eq!(request_kind(&request("microvm")).unwrap(), DesktopKind::MicroVm);
    }

    #[test]
    fn a_failed_preparation_is_reported_once_then_retried() {
        let (started, forgot) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let call = |status| preparing(status, || started.set(started.get() + 1), || forgot.set(forgot.get() + 1));
        assert_eq!(call(None), Ok("starting".into()));
        assert_eq!(call(Some(Ok("step 3/5".into()))), Ok("step 3/5".into()));
        assert_eq!(call(Some(Err("no space left on device".into()))), Err("no space left on device".into()));
        assert_eq!((started.get(), forgot.get()), (1, 1));
        let refused = still_preparing("img", "", Err("building failed: no space left on device".into())).err().expect("refused").to_string();
        assert!(refused.starts_with("No virtual desktop could start: building failed: no space left on device."), "{refused}");
    }

    #[test]
    fn names_a_desktop_after_its_run() {
        assert_eq!(desktop_name("run_1a2b"), "autopilot-desktop-run_1a2b");
        assert_eq!(desktop_name("run/../x"), "autopilot-desktop-run----x");
    }

    /// Boots a real desktop of `AUTOPILOT_DESKTOP_KIND` (default macos: Tart and the
    /// guest image on an Apple Silicon Mac; container: a running Docker; microvm:
    /// Apple's container, started):
    /// `AUTOPILOT_DESKTOP_LIVE=<dir with an executable named app> cargo test -p autopilot-worker live_desktop -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn live_desktop() {
        let checkout = PathBuf::from(std::env::var("AUTOPILOT_DESKTOP_LIVE").expect("AUTOPILOT_DESKTOP_LIVE names a checkout"));
        let kind = DesktopKind::parse(&std::env::var("AUTOPILOT_DESKTOP_KIND").unwrap_or_else(|_| "macos".into())).expect("a kind");
        let image = std::env::var("AUTOPILOT_DESKTOP_IMAGE").unwrap_or_else(|_| kind.default_image().into());
        let out_dir = std::env::var("AUTOPILOT_DESKTOP_SHOTS").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
        let run = "run_live_test";
        register_run(run, "ws_live", &checkout).await;
        let call = |op: &str, args: Value, timeout_ms: i64| DesktopExec {
            request_id: format!("q-{op}"),
            run_id: run.into(),
            workstream_id: String::new(),
            op: op.into(),
            kind: kind.as_str().into(),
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
        // The first start prepares the image in the background; ask again until it is there.
        let begun = Instant::now();
        let started = loop {
            let started = handle(&call("start", json!({}), 600_000)).await;
            eprintln!("start ({}s): {} {}", begun.elapsed().as_secs(), started.ok, started.detail);
            if started.ok || !started.detail.contains("preparing it now") || begun.elapsed() > Duration::from_secs(1_800) {
                break started;
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        };
        assert!(started.ok, "{}", started.detail);
        let status = handle(&call("status", json!({}), 60_000)).await;
        eprintln!("status: {}", status.detail);
        let probe = if kind.is_linux() { "uname -sr; cat /etc/debian_version" } else { "sw_vers -productVersion" };
        let exec = handle(&call("exec", json!({ "command": probe }), 60_000)).await;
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
        let name = desktop_name(run);
        let left = match linux::Engine::for_kind(kind) {
            Some(engine) => Runtime::installed(engine).unwrap().list().await,
            None => Tart::find().unwrap().list().await.unwrap().into_iter().map(|vm| vm.name).collect(),
        };
        assert!(!left.contains(&name), "the desktop is deleted");
    }

    /// With both macOS guest slots taken, `start` refuses and says why:
    /// `cargo test -p autopilot-worker live_guest_limit -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn live_guest_limit() {
        let image = std::env::var("AUTOPILOT_DESKTOP_IMAGE").unwrap_or_else(|_| VIRTUAL_DESKTOP_MACOS_IMAGE.into());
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
            workstream_id: String::new(),
            op: "start".into(),
            kind: "macos".into(),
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
        assert!(!tart.list().await.unwrap().iter().any(|vm| vm.name == desktop_name("run_live_limit")), "nothing was cloned for the refused run");
    }

    #[tokio::test]
    async fn releasing_a_run_without_a_desktop_is_quiet() {
        register_run("run_test_release", "ws_test", Path::new("/tmp")).await;
        assert_eq!(release_run("run_test_release").await, None);
        assert_eq!(release_run("run_never_seen").await, None);
    }
}
