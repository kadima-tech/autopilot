//! The devices this computer makes when the control plane wants one. The control plane lists what it wants; the worker
//! makes what is missing, suspends what may sleep and destroys what is not listed.

mod docker;
pub mod link;
mod mirror;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use autopilot_contracts::made_devices::{DevicesMade, DevicesReport, FoundDevice, FoundState, WantedDevice};
use autopilot_contracts::worker::WorkerToControl;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::desktop::linux::Power;
use crate::state::Shared;

const REPORT_AGAIN: Duration = Duration::from_secs(60);
const WHILE_MAKING: Duration = Duration::from_secs(2);
/// A device that does not start may still hold work, so it is given up only after this many tries.
const TRIES: u32 = 5;

/// Carries the single-use ticket into a device.
pub const TICKET_ENV: &str = "AUTOPILOT_DEVICE_TICKET";

/// What a new device needs to become one.
pub struct Boot {
    /// Set in the device, besides its id, name and ticket.
    pub env: Vec<(String, String)>,
    /// A name that leads to the device itself.
    pub alias: Option<String>,
    /// The user's configuration, as an archive for the home directory.
    pub home: Vec<u8>,
}

pub struct Found {
    pub device_id: String,
    pub power: Power,
}

/// Makes devices of one kind. Everything else goes through the worker inside.
#[async_trait]
pub trait DeviceDriver: Send + Sync {
    fn id(&self) -> &'static str;
    /// `None` when the image is there, otherwise what is being done to get it or why that failed.
    async fn prepare(&self, image: &str) -> Option<Result<String, String>>;
    async fn create(&self, device: &WantedDevice, boot: &Boot) -> Result<()>;
    /// The devices this worker made that are still there; `None` when that cannot be told now.
    async fn list(&self) -> Option<Vec<Found>>;
    /// The program and arguments that start the end inside the device that talks to its host.
    fn reach(&self, device_id: &str) -> (PathBuf, Vec<String>);
    async fn suspend(&self, device_id: &str) -> Result<()>;
    async fn resume(&self, device_id: &str) -> Result<()>;
    async fn destroy(&self, device_id: &str) -> Result<()>;
}

struct Held {
    task: JoinHandle<()>,
    runs: Arc<AtomicUsize>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Devices {
    wanted: Mutex<Option<Vec<WantedDevice>>>,
    changed: Notify,
    links: Mutex<HashMap<String, Held>>,
}

impl Devices {
    /// A new connection: nothing is destroyed until the control plane has said what it wants.
    pub fn forget(&self) {
        *self.wanted.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    pub fn want(&self, list: DevicesMade) {
        let mut wanted = self.wanted.lock().unwrap_or_else(|p| p.into_inner());
        if wanted.as_ref() != Some(&list.devices) {
            *wanted = Some(list.devices);
            self.changed.notify_one();
        }
    }

    pub fn wanted(&self) -> Option<Vec<WantedDevice>> {
        self.wanted.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// How many runs work on them now.
    pub fn runs(&self) -> usize {
        self.links.lock().unwrap_or_else(|p| p.into_inner()).values().map(|held| held.runs.load(Ordering::Relaxed)).sum()
    }

    fn let_go(&self, device_id: &str) {
        self.links.lock().unwrap_or_else(|p| p.into_inner()).remove(device_id);
    }
}

struct Keeper {
    shared: Arc<Shared>,
    driver: Box<dyn DeviceDriver>,
    /// Devices that could not be made. The control plane drains them, and nothing is tried twice for one id.
    failed: HashMap<String, String>,
    /// How often in a row a device did not start.
    stuck: HashMap<String, u32>,
}

impl Keeper {
    fn new(shared: Arc<Shared>, driver: Box<dyn DeviceDriver>) -> Self {
        Keeper { shared, driver, failed: HashMap::new(), stuck: HashMap::new() }
    }

    /// Brings what is there closer to what is wanted, and says how it stands. `None` when what is there cannot be told.
    async fn tidy(&mut self, wanted: &[WantedDevice]) -> Option<Vec<FoundDevice>> {
        let known = |id: &String| wanted.iter().any(|device| &device.device_id == id);
        self.failed.retain(|id, _| known(id));
        self.stuck.retain(|id, _| known(id));
        let mut there: HashMap<String, Power> = self.driver.list().await?.into_iter().map(|found| (found.device_id, found.power)).collect();
        let mut report = Vec::new();
        for device in wanted {
            let id = device.device_id.clone();
            let (state, detail) = match there.remove(&id) {
                Some(power) => self.settle(device, power).await,
                None => self.make(device).await,
            };
            report.push(FoundDevice { device_id: id, state, detail });
        }
        for id in there.into_keys() {
            self.shared.devices.let_go(&id);
            match self.driver.destroy(&id).await {
                Ok(()) => self.shared.log(&format!("destroyed the device {id}")),
                Err(err) => {
                    self.shared.log(&format!("could not destroy the device {id} yet: {err:#}"));
                    report.push(FoundDevice { device_id: id, state: FoundState::Asleep, detail: Some(format!("{err:#}")) });
                }
            }
        }
        Some(report)
    }

    async fn settle(&mut self, device: &WantedDevice, power: Power) -> (FoundState, Option<String>) {
        let id = &device.device_id;
        if let Some(problem) = self.failed.get(id) {
            return (FoundState::Failed, Some(problem.clone()));
        }
        let (changed, state) = match (device.awake, power) {
            (true, Power::Running) => (Ok(()), FoundState::Running),
            (true, _) => (self.driver.resume(id).await, FoundState::Running),
            (false, Power::Running) => (self.driver.suspend(id).await, FoundState::Asleep),
            (false, _) => (Ok(()), FoundState::Asleep),
        };
        if let Err(err) = changed {
            let tries = self.stuck.entry(id.clone()).or_default();
            *tries += 1;
            let state = match device.awake {
                true if *tries >= TRIES => FoundState::Failed,
                true => FoundState::Asleep,
                false => FoundState::Running,
            };
            return (state, Some(format!("{err:#}")));
        }
        self.stuck.remove(id);
        if device.awake {
            self.hold(id);
        } else {
            self.shared.devices.let_go(id);
        }
        (state, None)
    }

    async fn make(&mut self, device: &WantedDevice) -> (FoundState, Option<String>) {
        self.shared.devices.let_go(&device.device_id);
        if let Some(problem) = self.failed.get(&device.device_id) {
            return (FoundState::Failed, Some(problem.clone()));
        }
        let made = if device.driver != self.driver.id() {
            Err(format!("this computer cannot make a device with {}", device.driver))
        } else if device.ticket.is_none() {
            Err("its container is gone".to_owned())
        } else {
            match self.driver.prepare(&device.image).await {
                Some(Ok(doing)) => return (FoundState::Making, Some(doing)),
                Some(Err(problem)) => Err(problem),
                None => self.create(device).await.map_err(|err| format!("{err:#}")),
            }
        };
        match made {
            Ok(()) => {
                self.shared.log(&format!("made the device {} ({})", device.name, device.device_id));
                self.hold(&device.device_id);
                (FoundState::Running, None)
            }
            Err(problem) => {
                self.shared.log(&format!("could not make the device {} ({}): {problem}", device.name, device.device_id));
                self.failed.insert(device.device_id.clone(), problem.clone());
                (FoundState::Failed, Some(problem))
            }
        }
    }

    async fn create(&self, device: &WantedDevice) -> Result<()> {
        let way = link::way(&self.shared.config.control_url)?;
        let (home, who) = tokio::join!(tokio::task::spawn_blocking(mirror::archive), mirror::git_identity());
        let mut env = vec![("CONTROL_URL".to_owned(), way.url)];
        env.extend(who);
        self.driver.create(device, &Boot { env, alias: way.alias, home: home?? }).await
    }

    fn hold(&self, device_id: &str) {
        let mut links = self.shared.devices.links.lock().unwrap_or_else(|p| p.into_inner());
        if links.get(device_id).is_some_and(|held| !held.task.is_finished()) {
            return;
        }
        let (runs, (program, args)) = (Arc::new(AtomicUsize::new(0)), self.driver.reach(device_id));
        let task = tokio::spawn(link::hold(self.shared.clone(), program, args, runs.clone()));
        links.insert(device_id.to_owned(), Held { task, runs });
    }
}

/// Keeps the devices of this computer as the control plane wants them.
pub fn watch(shared: Arc<Shared>) {
    let mut keeper = Keeper::new(shared.clone(), Box::new(docker::Docker::of(&shared.config.data_dir)));
    tokio::spawn(async move {
        let (mut told, mut told_at, mut wait) = (Vec::new(), Instant::now(), REPORT_AGAIN);
        loop {
            let asked = tokio::time::timeout(wait, shared.devices.changed.notified()).await.is_ok();
            wait = REPORT_AGAIN;
            if !shared.connected() || shared.is_stopping() {
                continue;
            }
            let Some(wanted) = shared.devices.wanted() else { continue };
            let Some(devices) = keeper.tidy(&wanted).await else { continue };
            if devices.iter().any(|device| device.state == FoundState::Making) {
                wait = WHILE_MAKING;
            }
            if asked || devices != told || told_at.elapsed() >= REPORT_AGAIN {
                crate::control::send(&shared, WorkerToControl::DevicesReport(DevicesReport { devices: devices.clone() }));
                (told, told_at) = (devices, Instant::now());
            }
        }
    });
}

/// Suspends every device as the worker stops: without it they reach nothing.
pub async fn rest(shared: &Shared) {
    let driver = &docker::Docker::of(&shared.config.data_dir);
    let ids: Vec<String> = shared.devices.links.lock().unwrap_or_else(|p| p.into_inner()).drain().map(|(id, _)| id).collect();
    futures::future::join_all(ids.into_iter().map(|id| async move {
        if let Err(err) = driver.suspend(&id).await {
            shared.log(&format!("could not suspend the device {id}: {err:#}"));
        }
    }))
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Devices by id, as an engine has them, and what was done to them.
    #[derive(Default)]
    struct Engine {
        there: HashMap<String, Power>,
        did: Vec<String>,
        down: bool,
        refuses: bool,
        image: Option<Result<String, String>>,
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Engine>>);

    impl Fake {
        fn set(&self, id: &str, verb: &str, power: Option<Power>) -> Result<()> {
            let mut engine = self.0.lock().unwrap();
            engine.did.push(format!("{verb} {id}"));
            anyhow::ensure!(!engine.refuses, "the engine is busy");
            match power {
                Some(power) => engine.there.insert(id.to_owned(), power),
                None => engine.there.remove(id),
            };
            Ok(())
        }

        fn did(&self) -> Vec<String> {
            std::mem::take(&mut self.0.lock().unwrap().did)
        }
    }

    #[async_trait]
    impl DeviceDriver for Fake {
        fn id(&self) -> &'static str {
            "docker"
        }
        async fn prepare(&self, _image: &str) -> Option<Result<String, String>> {
            self.0.lock().unwrap().image.clone()
        }
        async fn create(&self, device: &WantedDevice, boot: &Boot) -> Result<()> {
            assert!(boot.env.iter().any(|(name, value)| name == "CONTROL_URL" && value == "ws://127.0.0.1:47600/api/worker"));
            self.set(&device.device_id, "create", Some(Power::Running))
        }
        async fn list(&self) -> Option<Vec<Found>> {
            let engine = self.0.lock().unwrap();
            (!engine.down).then(|| engine.there.iter().map(|(id, power)| Found { device_id: id.clone(), power: *power }).collect())
        }
        fn reach(&self, _device_id: &str) -> (PathBuf, Vec<String>) {
            (PathBuf::from("no-such-program"), Vec::new())
        }
        async fn suspend(&self, id: &str) -> Result<()> {
            self.set(id, "suspend", Some(Power::Paused))
        }
        async fn resume(&self, id: &str) -> Result<()> {
            self.set(id, "resume", Some(Power::Running))
        }
        async fn destroy(&self, id: &str) -> Result<()> {
            self.set(id, "destroy", None)
        }
    }

    fn wanted(id: &str, awake: bool, ticket: bool) -> WantedDevice {
        WantedDevice { device_id: id.into(), name: id.into(), driver: "docker".into(), image: "autopilot-device".into(), cpus: 2, memory_mb: 4096, awake, ticket: ticket.then(|| "once".into()) }
    }

    fn keeper(dir: &std::path::Path) -> (Keeper, Fake) {
        let (shared, _outbox) = Shared::for_test(dir.into());
        let fake = Fake::default();
        (Keeper::new(Arc::new(shared), Box::new(fake.clone())), fake)
    }

    async fn states(keeper: &mut Keeper, wanted: &[WantedDevice]) -> Vec<FoundState> {
        keeper.tidy(wanted).await.unwrap().into_iter().map(|found| found.state).collect()
    }

    #[tokio::test]
    async fn a_device_is_made_once_sleeps_wakes_and_goes_when_it_is_not_wanted() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, fake) = keeper(dir.path());
        assert_eq!(states(&mut keeper, &[wanted("a", true, true)]).await, [FoundState::Running]);
        assert_eq!(states(&mut keeper, &[wanted("a", true, true)]).await, [FoundState::Running]);
        assert_eq!(states(&mut keeper, &[wanted("a", false, false)]).await, [FoundState::Asleep]);
        assert_eq!(keeper.shared.devices.links.lock().unwrap().len(), 0);
        assert_eq!(states(&mut keeper, &[wanted("a", true, false)]).await, [FoundState::Running]);
        assert_eq!(keeper.shared.devices.links.lock().unwrap().len(), 1);
        assert!(states(&mut keeper, &[]).await.is_empty());
        assert_eq!(fake.did(), ["create a", "suspend a", "resume a", "destroy a"]);
        assert_eq!(keeper.shared.devices.links.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn an_engine_that_does_not_answer_is_not_taken_for_lost_devices() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, fake) = keeper(dir.path());
        fake.0.lock().unwrap().down = true;
        assert!(keeper.tidy(&[wanted("a", true, true)]).await.is_none());
        assert!(fake.did().is_empty());
    }

    #[tokio::test]
    async fn a_lost_device_is_never_made_again_and_a_failed_one_is_not_tried_twice() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, fake) = keeper(dir.path());
        let lost = keeper.tidy(&[wanted("a", true, false)]).await.unwrap();
        assert_eq!((lost[0].state, lost[0].detail.as_deref()), (FoundState::Failed, Some("its container is gone")));
        fake.0.lock().unwrap().image = Some(Ok("building".into()));
        assert_eq!(states(&mut keeper, &[wanted("b", true, true)]).await, [FoundState::Making]);
        fake.0.lock().unwrap().image = Some(Err("no space left".into()));
        assert_eq!(states(&mut keeper, &[wanted("b", true, true)]).await, [FoundState::Failed]);
        fake.0.lock().unwrap().image = None;
        assert_eq!(states(&mut keeper, &[wanted("b", true, true)]).await, [FoundState::Failed]);
        assert!(fake.did().is_empty());
    }

    #[tokio::test]
    async fn a_device_that_does_not_wake_is_given_up_only_after_several_tries() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, fake) = keeper(dir.path());
        fake.0.lock().unwrap().there.insert("a".into(), Power::Paused);
        fake.0.lock().unwrap().refuses = true;
        for _ in 1..TRIES {
            assert_eq!(states(&mut keeper, &[wanted("a", true, false)]).await, [FoundState::Asleep]);
        }
        assert_eq!(states(&mut keeper, &[wanted("a", true, false)]).await, [FoundState::Failed]);
        fake.0.lock().unwrap().refuses = false;
        assert_eq!(states(&mut keeper, &[wanted("a", true, false)]).await, [FoundState::Running]);
        assert_eq!(states(&mut keeper, &[]).await, []);
    }

    #[tokio::test]
    async fn nothing_is_known_to_be_unwanted_on_a_new_connection() {
        let devices = Devices::default();
        devices.want(DevicesMade { devices: Vec::new() });
        devices.changed.notified().await;
        assert_eq!(devices.wanted(), Some(Vec::new()));
        devices.want(DevicesMade { devices: Vec::new() });
        assert!(tokio::time::timeout(Duration::from_millis(20), devices.changed.notified()).await.is_err(), "the same list again changes nothing");
        devices.forget();
        assert_eq!(devices.wanted(), None);
        devices.want(DevicesMade { devices: Vec::new() });
        devices.changed.notified().await;
    }
}
