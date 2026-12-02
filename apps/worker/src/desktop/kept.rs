//! A workstream's kept desktop. When a run in a Linux-desktop project ends,
//! its desktop is suspended and kept here, keyed by the workstream, so the user
//! can open it from the workstream and try what the run built. It is deleted
//! when the workstream is merged, archived or discarded (`desktops.release`),
//! when this computer already keeps [`MAX_KEPT_DESKTOPS`] (the oldest goes), or
//! when the worker restarts ([`super::sweep`]).
//!
//! Docker freezes the desktop's processes in place; Apple's `container` has no
//! pause, so its micro VM stops and, on resume, starts again and opens the app
//! the agent last opened. An opened desktop suspends itself again once nobody
//! has looked at it for [`IDLE`]. The viewer reaches the screen only through
//! the worker, which keeps the screen's password to itself.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use autopilot_contracts::virtual_desktop::MAX_KEPT_DESKTOPS;
use autopilot_contracts::worker::{DesktopExec, ExecScreenshot};
use base64::Engine;
use serde_json::{json, Value};

use super::{destroy, done, linux, rfb, Desktop, Done, Guest, LINUX_BOOT_TIMEOUT};

/// How long an opened desktop may go unlooked at before it suspends again.
const IDLE: Duration = Duration::from_secs(120);

/// How many events one `input` may carry.
const MAX_EVENTS: usize = 200;

struct Kept {
    desktop: Desktop,
    suspended: bool,
    last_seen: Instant,
}

struct Slot {
    name: String,
    since: Instant,
    /// A resume is under way; `state` answers `starting` without waiting for it.
    starting: AtomicBool,
    kept: tokio::sync::Mutex<Option<Kept>>,
}

fn slots() -> &'static Mutex<HashMap<String, Arc<Slot>>> {
    static SLOTS: OnceLock<Mutex<HashMap<String, Arc<Slot>>>> = OnceLock::new();
    SLOTS.get_or_init(Default::default)
}

/// Workstreams released as finished. A run of one that is still ending when it
/// is released (an archive cancels it) must not keep a desktop behind it.
fn finished() -> &'static Mutex<std::collections::HashSet<String>> {
    static FINISHED: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    FINISHED.get_or_init(Default::default)
}

/// A run starts in the workstream: it is live again (a restored one), so its desktop is kept once more.
pub(super) fn reopen(workstream: &str) {
    finished().lock().unwrap_or_else(|p| p.into_inner()).remove(workstream);
}

fn slot(workstream: &str) -> Option<Arc<Slot>> {
    slots().lock().unwrap_or_else(|p| p.into_inner()).get(workstream).cloned()
}

/// The names of the desktops kept now, so a sweep leaves them alone.
pub(super) fn names() -> Vec<String> {
    slots().lock().unwrap_or_else(|p| p.into_inner()).values().map(|slot| slot.name.clone()).collect()
}

/// Delete a slot's desktop and forget the slot (when it is still the one kept for the workstream).
async fn discard(workstream: &str, slot: &Arc<Slot>) -> Option<String> {
    {
        let mut slots = slots().lock().unwrap_or_else(|p| p.into_inner());
        if slots.get(workstream).is_some_and(|current| Arc::ptr_eq(current, slot)) {
            slots.remove(workstream);
        }
    }
    let kept = slot.kept.lock().await.take()?;
    destroy(kept.desktop).await;
    Some(slot.name.clone())
}

/// Suspend a run's desktop and keep it for its workstream; what cannot be
/// suspended (a macOS guest, or no workstream) is deleted. Returns the line for the run's log.
pub(super) async fn keep(workstream: Option<&str>, desktop: Desktop) -> String {
    let name = desktop.name.clone();
    let workstream = workstream.filter(|id| !finished().lock().unwrap_or_else(|p| p.into_inner()).contains(*id));
    let (Some(workstream), Guest::Linux { runtime, .. }) = (workstream, &desktop.guest) else {
        destroy(desktop).await;
        return format!("deleted the virtual desktop {name}");
    };
    let runtime = runtime.clone();
    if let Err(err) = runtime.suspend(&name).await {
        destroy(desktop).await;
        return format!("deleted the virtual desktop {name}: it could not be kept ({})", autopilot_worker_kit::error_text(&err));
    }
    let slot = Arc::new(Slot {
        name: name.clone(),
        since: Instant::now(),
        starting: AtomicBool::new(false),
        kept: tokio::sync::Mutex::new(Some(Kept { desktop, suspended: true, last_seen: Instant::now() })),
    });
    let (previous, evicted) = {
        let mut slots = slots().lock().unwrap_or_else(|p| p.into_inner());
        let previous = slots.insert(workstream.to_owned(), slot);
        let mut evicted = Vec::new();
        while slots.len() > MAX_KEPT_DESKTOPS {
            let oldest = slots.iter().filter(|(id, _)| id.as_str() != workstream).min_by_key(|(_, slot)| slot.since).map(|(id, slot)| (id.clone(), slot.clone()));
            let Some((id, oldest)) = oldest else { break };
            slots.remove(&id);
            evicted.push(oldest);
        }
        (previous, evicted)
    };
    for old in previous.into_iter().chain(evicted) {
        if let Some(kept) = old.kept.lock().await.take() {
            destroy(kept.desktop).await;
        }
    }
    format!("suspended the virtual desktop {name} and kept it for the workstream")
}

/// Delete the kept desktops of finished workstreams. Returns the names removed.
pub(super) async fn release(workstreams: &[String]) -> Vec<String> {
    {
        let mut finished = finished().lock().unwrap_or_else(|p| p.into_inner());
        if finished.len() > 1_000 {
            finished.clear();
        }
        finished.extend(workstreams.iter().cloned());
    }
    delete(workstreams).await
}

/// Delete the kept desktops of `workstreams`, without calling them finished (a new run replaces its own).
pub(super) async fn delete(workstreams: &[String]) -> Vec<String> {
    let mut removed = Vec::new();
    for workstream in workstreams {
        if let Some(slot) = slot(workstream) {
            removed.extend(discard(workstream, &slot).await);
        }
    }
    removed
}

/// Answer a viewer operation on a workstream's kept desktop.
pub(super) async fn handle(request: &DesktopExec) -> Result<Done> {
    let workstream = request.workstream_id.as_str();
    if workstream.is_empty() {
        bail!("name the workstream whose desktop this is");
    }
    let Some(slot) = slot(workstream) else {
        return match request.op.as_str() {
            "state" => Ok(state_done("none", "No desktop is kept for this workstream.")),
            "release" | "suspend" => Ok(done("No desktop was kept for this workstream.")),
            _ => bail!("No desktop is kept for this workstream. It is kept when a run of a project with a Linux virtual desktop ends."),
        };
    };
    match request.op.as_str() {
        "state" => {
            if slot.starting.load(Ordering::Relaxed) {
                return Ok(state_done("starting", "The desktop is starting."));
            }
            let kept = slot.kept.lock().await;
            Ok(match kept.as_ref() {
                None => state_done("none", "No desktop is kept for this workstream."),
                Some(kept) if kept.suspended => state_done("suspended", "The desktop is suspended; open it to try the work."),
                Some(_) => state_done("running", "The desktop is open."),
            })
        }
        "resume" => resume(workstream, &slot).await,
        "suspend" => {
            let mut kept = slot.kept.lock().await;
            if let Some(kept) = kept.as_mut() {
                suspend_in_place(kept).await?;
            }
            Ok(state_done("suspended", "Suspended the desktop."))
        }
        "release" => Ok(match discard(workstream, &slot).await {
            Some(name) => done(format!("Deleted the desktop {name}.")),
            None => done("No desktop was kept for this workstream."),
        }),
        "frame" => frame(&slot).await,
        "input" => input(&slot, request).await,
        other => bail!("unknown desktop operation {other:?}"),
    }
}

fn state_done(state: &str, detail: &str) -> Done {
    Done { detail: detail.to_owned(), output: json!({ "state": state }).to_string(), ..Default::default() }
}

async fn suspend_in_place(kept: &mut Kept) -> Result<()> {
    if kept.suspended {
        return Ok(());
    }
    let Guest::Linux { runtime, .. } = &kept.desktop.guest else { bail!("only a Linux desktop can be suspended") };
    runtime.suspend(&kept.desktop.name).await?;
    kept.suspended = true;
    Ok(())
}

async fn resume(workstream: &str, slot: &Arc<Slot>) -> Result<Done> {
    if slot.starting.swap(true, Ordering::SeqCst) {
        return Ok(state_done("starting", "The desktop is already starting."));
    }
    let outcome = resume_desktop(slot).await;
    slot.starting.store(false, Ordering::SeqCst);
    match outcome {
        Ok(done) => {
            watch_idle(slot.clone());
            Ok(done)
        }
        Err(err) => {
            // A desktop that will not wake is not worth keeping: the next run makes another.
            discard(workstream, slot).await;
            Err(anyhow!("the kept desktop could not be opened and was deleted: {}", autopilot_worker_kit::error_text(&err)))
        }
    }
}

async fn resume_desktop(slot: &Arc<Slot>) -> Result<Done> {
    let mut guard = slot.kept.lock().await;
    let kept = guard.as_mut().ok_or_else(|| anyhow!("the desktop is gone"))?;
    if !kept.suspended {
        kept.last_seen = Instant::now();
        return Ok(state_done("running", "The desktop is open."));
    }
    let Guest::Linux { runtime, .. } = &kept.desktop.guest else { bail!("only a Linux desktop can be resumed") };
    let (runtime, name, password) = (runtime.clone(), kept.desktop.name.clone(), kept.desktop.vnc.password.clone());
    runtime.resume(&name).await?;
    // A restarted micro VM may have a new address.
    let (vnc, gateway) = runtime.endpoint(&name, &password).await?;
    runtime.wait_ready(&name, &vnc, LINUX_BOOT_TIMEOUT).await?;
    if runtime.restarts_on_resume() {
        // Best effort: what the agent had open opens again, so there is something to try.
        let reopen = format!("[ ! -f \"{file}\" ] || sh \"{file}\"", file = linux::REOPEN_FILE);
        let _ = runtime.exec(&name, &reopen, Duration::from_secs(30)).await;
    }
    kept.desktop.vnc = vnc;
    if let Guest::Linux { host, .. } = &mut kept.desktop.guest {
        *host = gateway;
    }
    kept.suspended = false;
    kept.last_seen = Instant::now();
    Ok(state_done("running", "The desktop is open."))
}

/// Suspend the desktop again once nobody has looked at it for a while.
fn watch_idle(slot: Arc<Slot>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let mut guard = slot.kept.lock().await;
            match guard.as_mut() {
                Some(kept) if !kept.suspended => {
                    if kept.last_seen.elapsed() >= IDLE {
                        let _ = suspend_in_place(kept).await;
                        return;
                    }
                }
                _ => return,
            }
        }
    });
}

/// The open desktop, or why there is none to show.
fn open(kept: &mut Option<Kept>) -> Result<&mut Kept> {
    let kept = kept.as_mut().ok_or_else(|| anyhow!("the desktop is gone"))?;
    if kept.suspended {
        bail!("the desktop is suspended; open it first");
    }
    kept.last_seen = Instant::now();
    Ok(kept)
}

async fn frame(slot: &Slot) -> Result<Done> {
    let mut guard = slot.kept.lock().await;
    let kept = open(&mut guard)?;
    let mut vnc = rfb::Vnc::connect(&kept.desktop.vnc).await?;
    let frame = vnc.frame().await.context("could not read the desktop's screen")?;
    let png = rfb::png_fast(&frame)?;
    Ok(Done {
        detail: format!("{}×{}", frame.width, frame.height),
        output: String::new(),
        screenshot: Some(ExecScreenshot { name: "desktop.png".into(), mime_type: "image/png".into(), data: base64::engine::general_purpose::STANDARD.encode(png) }),
        exit_code: None,
    })
}

fn pixel(event: &Value, key: &str) -> u16 {
    event.get(key).and_then(Value::as_f64).map(|value| value.clamp(0.0, 65_535.0) as u16).unwrap_or(0)
}

async fn input(slot: &Slot, request: &DesktopExec) -> Result<Done> {
    let events = request.args.get("events").and_then(Value::as_array).ok_or_else(|| anyhow!("send the input as `events`"))?;
    if events.len() > MAX_EVENTS {
        bail!("send at most {MAX_EVENTS} input events at once");
    }
    let mut guard = slot.kept.lock().await;
    let kept = open(&mut guard)?;
    let mut vnc = rfb::Vnc::connect(&kept.desktop.vnc).await?;
    for event in events {
        let (x, y) = (pixel(event, "x").min(vnc.width.saturating_sub(1)), pixel(event, "y").min(vnc.height.saturating_sub(1)));
        match event.get("type").and_then(Value::as_str) {
            Some("pointer") => vnc.pointer(pixel(event, "buttons") as u8 & 0b111, x, y).await?,
            Some("scroll") => {
                let lines = event.get("lines").and_then(Value::as_i64).unwrap_or(0);
                let wheel = if lines < 0 { 8 } else { 16 };
                for _ in 0..lines.unsigned_abs().min(8) {
                    vnc.pointer(wheel, x, y).await?;
                    vnc.pointer(0, x, y).await?;
                }
            }
            Some("key") => {
                let spec = event.get("key").and_then(Value::as_str).ok_or_else(|| anyhow!("a key event names its key"))?;
                vnc.chord(&rfb::parse_chord(spec, rfb::Keymap::X11)?).await?;
            }
            Some("text") => vnc.text(event.get("text").and_then(Value::as_str).unwrap_or_default(), rfb::Keymap::X11).await?,
            other => bail!("unknown input event {other:?}"),
        }
    }
    vnc.settle().await;
    Ok(done(format!("Sent {} input events.", events.len())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(op: &str, workstream: &str) -> DesktopExec {
        DesktopExec {
            request_id: "q".into(),
            run_id: String::new(),
            workstream_id: workstream.into(),
            op: op.into(),
            kind: "microvm".into(),
            image: "img".into(),
            args: Default::default(),
            timeout_ms: 1_000,
        }
    }

    #[tokio::test]
    async fn a_workstream_without_a_kept_desktop_says_so() {
        let state = handle(&request("state", "ws_nothing_kept")).await.unwrap();
        assert_eq!(state.output, r#"{"state":"none"}"#);
        let frame = handle(&request("frame", "ws_nothing_kept")).await.err().expect("no desktop").to_string();
        assert!(frame.contains("No desktop is kept"), "{frame}");
        assert!(handle(&request("release", "ws_nothing_kept")).await.is_ok(), "releasing nothing is quiet");
        assert!(handle(&request("state", "")).await.is_err(), "a viewer operation names its workstream");
    }

    #[tokio::test]
    async fn releasing_workstreams_without_desktops_removes_nothing() {
        assert!(release(&["ws_a".to_owned(), "ws_b".to_owned()]).await.is_empty());
    }

    #[tokio::test]
    async fn a_finished_workstream_keeps_no_desktop_until_a_run_starts_in_it_again() {
        let is_finished = |id: &str| finished().lock().unwrap().contains(id);
        release(&["ws_done_test".to_owned()]).await;
        assert!(is_finished("ws_done_test"));
        reopen("ws_done_test");
        assert!(!is_finished("ws_done_test"));
    }

    #[test]
    fn reads_pointer_coordinates_leniently() {
        let event = json!({ "x": 12.7, "y": -4, "z": "no" });
        assert_eq!((pixel(&event, "x"), pixel(&event, "y"), pixel(&event, "z"), pixel(&event, "missing")), (12, 0, 0, 0));
    }
}
