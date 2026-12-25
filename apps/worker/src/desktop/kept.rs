use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use autopilot_contracts::virtual_desktop::{DesktopKind, MAX_KEPT_DESKTOPS};
use autopilot_contracts::worker::{DesktopExec, ExecScreenshot};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::linux;
use crate::engines::containers::{Engine, Runtime};
use crate::engines::owner::{Listed, Owner};
use crate::engines::Power;
use super::{destroy, done, rfb, Desktop, Done, Guest, LINUX_BOOT_TIMEOUT};

const STATE_FILE: &str = "kept-desktops.json";

const IDLE: Duration = Duration::from_secs(120);

const MAX_EVENTS: usize = 200;

struct Kept {
    desktop: Desktop,
    suspended: bool,
    last_seen: Instant,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    workstream: String,
    name: String,
    kind: String,
    image: String,
    password: String,
    kept_at_ms: u64,
}

pub(super) struct Slot {
    record: Record,
    runtime: Runtime,
    starting: AtomicBool,
    kept: tokio::sync::Mutex<Option<Kept>>,
}

impl Slot {
    fn suspended(record: Record, runtime: Runtime, desktop: Desktop) -> Arc<Self> {
        let kept = Kept { desktop, suspended: true, last_seen: Instant::now() };
        Arc::new(Slot { record, runtime, starting: AtomicBool::new(false), kept: tokio::sync::Mutex::new(Some(kept)) })
    }
}

#[derive(Default)]
struct Shelf {
    owner: Owner,
    file: Option<PathBuf>,
    slots: HashMap<String, Arc<Slot>>,
}

impl Shelf {
    fn save(&self) {
        let Some(file) = &self.file else { return };
        let records: Vec<&Record> = self.slots.values().map(|slot| &slot.record).collect();
        if let Err(error) = autopilot_worker_kit::private_file::write(file, &serde_json::to_vec_pretty(&records).unwrap_or_default()) {
            eprintln!("[worker] could not save the kept desktops in {}: {error}", file.display());
        }
    }

    fn remove(&mut self, slot: &Arc<Slot>) {
        let workstream = &slot.record.workstream;
        if self.slots.get(workstream).is_some_and(|current| Arc::ptr_eq(current, slot)) {
            self.slots.remove(workstream);
            self.save();
        }
    }
}

fn shelf() -> MutexGuard<'static, Shelf> {
    static SHELF: OnceLock<Mutex<Shelf>> = OnceLock::new();
    SHELF.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) fn restore(data_dir: &Path, installed: impl Fn(Engine) -> Option<Runtime>) {
    let file = data_dir.join(STATE_FILE);
    let records: Vec<Record> = std::fs::read(&file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    let mut shelf = shelf();
    shelf.file = Some(file);
    shelf.owner = Owner::of(data_dir);
    for record in records {
        let Some(kind) = DesktopKind::parse(&record.kind) else { continue };
        let Some(runtime) = linux::engine_for(kind).and_then(&installed) else { continue };
        let desktop = Desktop {
            name: record.name.clone(),
            kind,
            image: record.image.clone(),
            vnc: rfb::Endpoint { host: String::new(), port: 0, password: record.password.clone() },
            started: Instant::now(),
            shots: 0,
            guest: Guest::Linux { runtime: runtime.clone(), host: String::new() },
        };
        shelf.slots.insert(record.workstream.clone(), Slot::suspended(record, runtime, desktop));
    }
}

pub(super) fn on(engine: Engine) -> Vec<Arc<Slot>> {
    shelf().slots.values().filter(|slot| slot.runtime.engine == engine).cloned().collect()
}

/// A worker that died while a desktop was open left it running.
pub(super) async fn settle(slots: Vec<Arc<Slot>>, listed: &[Listed]) {
    for slot in slots {
        if !listed.iter().any(|desktop| desktop.name == slot.record.name) {
            shelf().remove(&slot);
            continue;
        }
        let Ok(kept) = slot.kept.try_lock() else { continue };
        let suspended = kept.as_ref().is_some_and(|kept| kept.suspended);
        if suspended && slot.runtime.power(&slot.record.name).await == Power::Running {
            let _ = slot.runtime.suspend(&slot.record.name).await;
        }
    }
}

fn finished() -> &'static Mutex<std::collections::HashSet<String>> {
    static FINISHED: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    FINISHED.get_or_init(Default::default)
}

pub(super) fn reopen(workstream: &str) {
    finished().lock().unwrap_or_else(|p| p.into_inner()).remove(workstream);
}

fn slot(workstream: &str) -> Option<Arc<Slot>> {
    shelf().slots.get(workstream).cloned()
}

pub(super) fn owner() -> Owner {
    shelf().owner.clone()
}

pub(super) fn names() -> Vec<String> {
    shelf().slots.values().map(|slot| slot.record.name.clone()).collect()
}

async fn discard(slot: &Arc<Slot>) -> Option<String> {
    shelf().remove(slot);
    let kept = slot.kept.lock().await.take()?;
    destroy(kept.desktop).await;
    Some(slot.record.name.clone())
}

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
    let record = Record {
        workstream: workstream.to_owned(),
        name: name.clone(),
        kind: desktop.kind.as_str().to_owned(),
        image: desktop.image.clone(),
        password: desktop.vnc.password.clone(),
        kept_at_ms: SystemTime::now().duration_since(UNIX_EPOCH).map(|at| at.as_millis() as u64).unwrap_or_default(),
    };
    let (previous, evicted) = {
        let mut shelf = shelf();
        let previous = shelf.slots.insert(workstream.to_owned(), Slot::suspended(record, runtime, desktop));
        let mut evicted = Vec::new();
        while shelf.slots.len() > MAX_KEPT_DESKTOPS {
            let oldest = shelf.slots.values().filter(|slot| slot.record.workstream != workstream).min_by_key(|slot| slot.record.kept_at_ms).cloned();
            let Some(oldest) = oldest else { break };
            shelf.slots.remove(&oldest.record.workstream);
            evicted.push(oldest);
        }
        shelf.save();
        (previous, evicted)
    };
    for old in previous.into_iter().chain(evicted) {
        if let Some(kept) = old.kept.lock().await.take() {
            destroy(kept.desktop).await;
        }
    }
    format!("suspended the virtual desktop {name} and kept it for the workstream")
}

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

pub(super) async fn delete(workstreams: &[String]) -> Vec<String> {
    let mut removed = Vec::new();
    for workstream in workstreams {
        if let Some(slot) = slot(workstream) {
            removed.extend(discard(&slot).await);
        }
    }
    removed
}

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
        "resume" => resume(&slot).await,
        "suspend" => {
            let mut kept = slot.kept.lock().await;
            if let Some(kept) = kept.as_mut() {
                suspend_in_place(kept).await?;
            }
            Ok(state_done("suspended", "Suspended the desktop."))
        }
        "release" => Ok(match discard(&slot).await {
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

async fn resume(slot: &Arc<Slot>) -> Result<Done> {
    slot.runtime.answering().await.map_err(|reason| anyhow!("the kept desktop cannot open yet: {reason}"))?;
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
            discard(slot).await;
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
    let restarted = runtime.resume(&name).await?;
    // A restarted desktop may have a new address.
    let (vnc, gateway) = runtime.endpoint(&name, &password).await?;
    runtime.wait_ready(&name, &vnc, LINUX_BOOT_TIMEOUT).await?;
    if restarted {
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
    #[cfg(unix)]
    use super::super::{desktop_name, sweep_linux};
    #[cfg(unix)]
    use crate::engines::fake_engine::FakeEngine;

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

    #[cfg(unix)]
    static ONE_WORKER_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[cfg(unix)]
    struct Computer {
        fake: FakeEngine,
        runtime: Runtime,
        _alone: tokio::sync::MutexGuard<'static, ()>,
    }

    #[cfg(unix)]
    impl Computer {
        async fn new(engine: Engine) -> Self {
            let fake = FakeEngine::new();
            Computer { runtime: Runtime::at(engine, fake.bin()), fake, _alone: ONE_WORKER_AT_A_TIME.lock().await }
        }

        async fn run(&self, run_id: &str) -> Desktop {
            let name = desktop_name(run_id);
            self.runtime.run(&name, &owner(), "img", "secret12", None).await.unwrap();
            Desktop {
                name,
                kind: DesktopKind::Container,
                image: "img".into(),
                vnc: rfb::Endpoint { host: "127.0.0.1".into(), port: 1, password: "secret12".into() },
                started: Instant::now(),
                shots: 0,
                guest: Guest::Linux { runtime: self.runtime.clone(), host: String::new() },
            }
        }

        fn start_worker(&self, data_dir: &str) {
            *shelf() = Shelf::default();
            restore(&self.fake.dir().join(data_dir), |engine| (engine == self.runtime.engine).then(|| self.runtime.clone()));
        }
    }

    #[cfg(unix)]
    impl Drop for Computer {
        fn drop(&mut self) {
            *shelf() = Shelf::default();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_workers_sweep_leaves_another_workers_desktops_alone() {
        for engine in [Engine::Docker, Engine::AppleContainer] {
            let computer = Computer::new(engine).await;
            computer.start_worker("first");
            let first = computer.run("run_first").await.name;
            computer.start_worker("second");
            let second = computer.run("run_second").await.name;
            computer.fake.put("autopilot-desktop-run_old", "running", "dev.autopilot.desktop=1\n");

            computer.start_worker("second");
            assert_eq!(sweep_linux(&computer.runtime).await, [second], "{engine:?}: a worker deletes only its own");
            assert_eq!(computer.fake.state(&first).as_deref(), Some("running"), "{engine:?}");

            computer.start_worker("first");
            assert_eq!(sweep_linux(&computer.runtime).await, [first], "{engine:?}: a restarted worker still knows its own");
            assert_eq!(computer.fake.state("autopilot-desktop-run_old").as_deref(), Some("running"), "{engine:?}: nobody's is left alone");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_restarted_worker_keeps_the_kept_desktops_and_deletes_the_rest() {
        let computer = Computer::new(Engine::Docker).await;
        let (runtime, fake) = (&computer.runtime, &computer.fake);
        let start_worker = || computer.start_worker("data");
        start_worker();
        let [a, b, crashed] = ["run_a", "run_b", "run_crashed"].map(desktop_name);
        for run in ["a", "b"] {
            let note = keep(Some(&format!("ws_restart_{run}")), computer.run(&format!("run_{run}")).await).await;
            assert!(note.starts_with("suspended"), "{note}");
        }
        computer.run("run_crashed").await;

        start_worker();
        assert_eq!(sweep_linux(runtime).await, [crashed], "only the desktop nothing keeps is deleted");
        assert_eq!(fake.state(&a).as_deref(), Some("paused"));
        let state = handle(&request("state", "ws_restart_a")).await.unwrap();
        assert_eq!(state.output, r#"{"state":"suspended"}"#, "the workstream still has its desktop");
        assert_eq!(slot("ws_restart_a").unwrap().kept.lock().await.as_ref().unwrap().desktop.vnc.password, "secret12");

        fake.set(&a, "running");
        start_worker();
        assert!(sweep_linux(runtime).await.is_empty());
        assert_eq!(fake.state(&a).as_deref(), Some("paused"), "one left open by a killed worker is suspended");

        let down = fake.dir().join("down");
        std::fs::write(&down, "").unwrap();
        start_worker();
        assert!(sweep_linux(runtime).await.is_empty());
        let refused = handle(&request("resume", "ws_restart_a")).await.err().expect("Docker is down").to_string();
        assert!(refused.contains("cannot open yet"), "{refused}");
        assert!(slot("ws_restart_a").is_some(), "a desktop outlives an engine that does not answer");
        std::fs::remove_file(down).unwrap();

        runtime.destroy(&b).await;
        assert!(sweep_linux(runtime).await.is_empty());
        assert!(slot("ws_restart_b").is_none(), "one deleted outside the worker is forgotten");

        assert_eq!(release(&["ws_restart_a".to_owned()]).await, [a.as_str()]);
        assert_eq!(fake.state(&a), None);
        start_worker();
        assert!(names().is_empty(), "a released desktop is not kept again");
    }

    #[test]
    fn reads_pointer_coordinates_leniently() {
        let event = json!({ "x": 12.7, "y": -4, "z": "no" });
        assert_eq!((pixel(&event, "x"), pixel(&event, "y"), pixel(&event, "z"), pixel(&event, "missing")), (12, 0, 0, 0));
    }
}
