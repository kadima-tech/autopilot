//! The devices this computer makes when the control plane wants one. The control plane lists what it wants; the worker
//! makes what is missing, suspends what may sleep and destroys what is not listed.

mod containers;
mod image;
pub mod link;
#[cfg(target_os = "linux")]
mod micro;
mod mirror;
mod vms;

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use autopilot_contracts::made_devices::{DevicesMade, DevicesReport, Driver, FoundDevice, FoundState, WantedDevice};
use autopilot_contracts::worker::WorkerToControl;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::engines::containers::Engine;
use crate::engines::Power;
use crate::state::Shared;

const REPORT_AGAIN: Duration = Duration::from_secs(60);
const WHILE_MAKING: Duration = Duration::from_secs(2);
const WHILE_WAITING: Duration = Duration::from_secs(15);
/// A step that takes longer goes on beside the other devices.
const AT_ONCE: Duration = Duration::from_secs(5);
/// A device that does not start may still hold work, so it is given up only after this many tries.
const TRIES: u32 = 5;

const PREFIX: &str = "autopilot-device-";
const QUICK: Duration = Duration::from_secs(30);
const SLOW: Duration = Duration::from_secs(180);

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

impl Boot {
    /// Everything that is set in the device, but for its ticket.
    fn settings(&self, device: &WantedDevice, data_dir: &str) -> Vec<(String, String)> {
        let own = [("RUNTIME_ID", device.device_id.as_str()), ("RUNTIME_NAME", &device.name), ("AUTOPILOT_WORKER_DATA_DIR", data_dir)];
        own.into_iter().map(|(name, value)| (name.to_owned(), value.to_owned())).chain(self.env.iter().cloned()).collect()
    }
}

pub struct Found {
    pub device_id: String,
    pub power: Power,
}

/// Why a device cannot start yet, though nothing is wrong with it.
#[derive(Debug)]
pub struct Later(pub String);

impl std::fmt::Display for Later {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Later {}

/// Makes devices of one kind. Everything else goes through the worker inside.
#[async_trait]
pub trait DeviceDriver: Send + Sync {
    fn driver(&self) -> Driver;
    /// Starts what the driver itself needs, when that does not run.
    async fn rouse(&self) {}
    /// `None` when the image is there, otherwise what is being done to get it or why that failed.
    async fn prepare(&self, image: &str) -> Option<Result<String, String>>;
    /// Ends what is still being done for any other image, and removes what that left.
    async fn only_prepare(&self, _images: &[String]) {}
    /// Leaves nothing behind when it fails.
    async fn create(&self, device: &WantedDevice, boot: &Boot) -> Result<()>;
    /// The devices this worker made that are still there; `None` when that cannot be told now.
    async fn list(&self) -> Option<Vec<Found>>;
    /// The program and arguments that start the end inside the device that talks to its host.
    fn reach(&self, device_id: &str) -> (PathBuf, Vec<String>);
    async fn suspend(&self, device_id: &str) -> Result<()>;
    async fn resume(&self, device_id: &str) -> Result<()>;
    async fn destroy(&self, device_id: &str) -> Result<()>;
}

fn drivers(data_dir: &Path) -> Vec<Arc<dyn DeviceDriver>> {
    vec![
        Arc::new(containers::Containers::of(data_dir, Engine::Docker)),
        Arc::new(containers::Containers::of(data_dir, Engine::AppleContainer)),
        Arc::new(vms::Vms::of(data_dir)),
        #[cfg(target_os = "linux")]
        Arc::new(micro::Micro::of(data_dir)),
    ]
}

struct Held {
    task: JoinHandle<()>,
    runs: Arc<AtomicUsize>,
    driver: Arc<dyn DeviceDriver>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Devices {
    wanted: Mutex<Option<Vec<WantedDevice>>>,
    changed: Arc<Notify>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Create,
    Resume,
    Suspend,
}

impl Step {
    /// How the device stands while the step goes on.
    fn during(self) -> (FoundState, Option<String>) {
        match self {
            Step::Create => (FoundState::Making, Some("starting it".to_owned())),
            Step::Resume => (FoundState::Asleep, None),
            Step::Suspend => (FoundState::Running, None),
        }
    }

    fn after(self) -> Power {
        if self == Step::Suspend { Power::Paused } else { Power::Running }
    }
}

struct Doing {
    step: Step,
    task: JoinHandle<Result<()>>,
}

type Stand = (FoundState, Option<String>);

struct Keeper {
    shared: Arc<Shared>,
    drivers: Vec<Arc<dyn DeviceDriver>>,
    /// Devices that could not be made. The control plane drains them, and nothing is tried twice for one id.
    failed: HashMap<String, String>,
    /// How often in a row a device did not start.
    stuck: HashMap<String, u32>,
    doing: HashMap<String, Doing>,
    rousing: HashMap<Driver, JoinHandle<()>>,
    /// The devices made since this worker started.
    made: HashSet<String>,
    /// When to look again of itself.
    again: Duration,
    at_once: Duration,
}

impl Keeper {
    fn new(shared: Arc<Shared>, drivers: Vec<Arc<dyn DeviceDriver>>) -> Self {
        Keeper { shared, drivers, failed: HashMap::new(), stuck: HashMap::new(), doing: HashMap::new(), rousing: HashMap::new(), made: HashSet::new(), again: REPORT_AGAIN, at_once: AT_ONCE }
    }

    /// Brings what is there closer to what is wanted, and says how it stands.
    async fn tidy(&mut self, wanted: &[WantedDevice]) -> DevicesReport {
        let known = |id: &String| wanted.iter().any(|device| &device.device_id == id);
        self.failed.retain(|id, _| known(id));
        self.stuck.retain(|id, _| known(id));
        self.made.retain(known);
        self.again = REPORT_AGAIN;
        let (mut there, silent) = self.look(wanted).await;
        for driver in self.drivers.iter().filter(|driver| !silent.contains(&driver.driver())) {
            let new = wanted.iter().filter(|device| device.ticket.is_some() && device.driver == driver.driver().as_str() && !there.contains_key(&device.device_id));
            driver.only_prepare(&new.map(|device| device.image.clone()).collect::<Vec<_>>()).await;
        }
        let mut devices = Vec::new();
        for device in wanted {
            let id = device.device_id.clone();
            let found = there.remove(&id).map(|(_, power)| power);
            let (state, detail) = match Driver::parse(&device.driver).and_then(|driver| self.driver(driver)) {
                None => (FoundState::Failed, Some(format!("this computer cannot make a device with {}", device.driver))),
                Some(driver) if silent.contains(&driver.driver()) => {
                    let state = if device.ticket.is_some() { FoundState::Making } else { FoundState::Asleep };
                    self.look_again_in(WHILE_WAITING);
                    (state, Some(format!("{} does not answer", driver.driver().label())))
                }
                Some(driver) => self.settle(device, &driver, found).await,
            };
            devices.push(FoundDevice { device_id: id, state, detail });
        }
        for (id, doing) in &self.doing {
            if !known(id) && !doing.task.is_finished() {
                there.remove(id);
                let (state, detail) = doing.step.during();
                devices.push(FoundDevice { device_id: id.clone(), state, detail });
            }
        }
        self.doing.retain(|id, doing| known(id) || !doing.task.is_finished());
        for (id, (driver, _)) in there {
            self.shared.devices.let_go(&id);
            match driver.destroy(&id).await {
                Ok(()) => self.shared.log(&format!("destroyed the device {id}")),
                Err(err) => {
                    self.shared.log(&format!("could not destroy the device {id} yet: {err:#}"));
                    devices.push(FoundDevice { device_id: id, state: FoundState::Asleep, detail: Some(format!("{err:#}")) });
                }
            }
        }
        DevicesReport { devices, silent: silent.into_iter().map(|driver| driver.as_str().to_owned()).collect() }
    }

    fn driver(&self, driver: Driver) -> Option<Arc<dyn DeviceDriver>> {
        self.drivers.iter().find(|known| known.driver() == driver).cloned()
    }

    fn look_again_in(&mut self, wait: Duration) {
        self.again = self.again.min(wait);
    }

    /// What every driver has, and the drivers that do not answer.
    async fn look(&mut self, wanted: &[WantedDevice]) -> (HashMap<String, (Arc<dyn DeviceDriver>, Power)>, Vec<Driver>) {
        let (mut there, mut silent) = (HashMap::new(), Vec::new());
        let listed = futures::future::join_all(self.drivers.iter().map(|driver| driver.list())).await;
        for (driver, mut listed) in self.drivers.clone().into_iter().zip(listed) {
            if listed.is_none() && wanted.iter().any(|device| device.driver == driver.driver().as_str()) && self.roused(&driver).await {
                listed = driver.list().await;
            }
            match listed {
                Some(listed) => there.extend(listed.into_iter().map(|found| (found.device_id, (driver.clone(), found.power)))),
                None => silent.push(driver.driver()),
            }
        }
        (there, silent)
    }

    /// Whether an attempt to start what the driver needs has ended.
    async fn roused(&mut self, driver: &Arc<dyn DeviceDriver>) -> bool {
        let start = || {
            let (driver, changed) = (driver.clone(), self.shared.devices.changed.clone());
            tokio::spawn(async move {
                driver.rouse().await;
                changed.notify_one();
            })
        };
        let mut task = self.rousing.remove(&driver.driver()).unwrap_or_else(start);
        let ended = tokio::time::timeout(self.at_once, &mut task).await.is_ok();
        if !ended {
            self.rousing.insert(driver.driver(), task);
        }
        ended
    }

    async fn settle(&mut self, device: &WantedDevice, driver: &Arc<dyn DeviceDriver>, mut found: Option<Power>) -> Stand {
        let id = &device.device_id;
        if let Some(doing) = self.doing.remove(id) {
            if !doing.task.is_finished() {
                let stand = doing.step.during();
                self.doing.insert(id.clone(), doing);
                return stand;
            }
            match ended(doing.task.await) {
                Ok(()) => found = Some(self.done(device, doing.step)),
                Err(err) => return self.not_done(device, doing.step, &err),
            }
        }
        if let Some(problem) = self.failed.get(id) {
            return (FoundState::Failed, Some(problem.clone()));
        }
        if found.is_some() && device.ticket.is_some() && !self.made.contains(id) {
            // The worker stopped halfway making it, and nothing in it was ever used.
            match driver.destroy(id).await {
                Ok(()) => found = None,
                Err(err) => return self.not_done(device, Step::Create, &err),
            }
        }
        let step = match (found, device.awake) {
            (None, _) => match self.ready_to_make(device, driver).await {
                None => Step::Create,
                Some(stand) => return stand,
            },
            (Some(Power::Running), true) => return self.awake(id, driver),
            (Some(Power::Running), false) => Step::Suspend,
            (Some(_), true) => Step::Resume,
            (Some(_), false) => {
                self.stuck.remove(id);
                self.shared.devices.let_go(id);
                return (FoundState::Asleep, None);
            }
        };
        match self.begin(device, driver, step).await {
            None => step.during(),
            Some(Err(err)) => self.not_done(device, step, &err),
            Some(Ok(())) if self.done(device, step) == Power::Running => self.awake(id, driver),
            Some(Ok(())) => {
                self.shared.devices.let_go(id);
                (FoundState::Asleep, None)
            }
        }
    }

    fn awake(&mut self, id: &str, driver: &Arc<dyn DeviceDriver>) -> Stand {
        self.stuck.remove(id);
        self.hold(id, driver);
        (FoundState::Running, None)
    }

    /// `None` when the device can be made now.
    async fn ready_to_make(&mut self, device: &WantedDevice, driver: &Arc<dyn DeviceDriver>) -> Option<Stand> {
        self.shared.devices.let_go(&device.device_id);
        if device.ticket.is_none() {
            return Some(self.fail(device, "it is gone from this computer"));
        }
        match driver.prepare(&device.image).await? {
            Ok(doing) => {
                self.look_again_in(WHILE_MAKING);
                Some((FoundState::Making, Some(doing)))
            }
            Err(problem) => Some(self.fail(device, &problem)),
        }
    }

    /// Starts a step and gives how it ended; `None` while it goes on.
    async fn begin(&mut self, device: &WantedDevice, driver: &Arc<dyn DeviceDriver>, step: Step) -> Option<Result<()>> {
        let (shared, driver, device) = (self.shared.clone(), driver.clone(), device.clone());
        let (id, changed) = (device.device_id.clone(), shared.devices.changed.clone());
        let work = async move {
            match step {
                Step::Create => create(&shared, &*driver, &device).await,
                Step::Resume => driver.resume(&device.device_id).await,
                Step::Suspend => driver.suspend(&device.device_id).await,
            }
        };
        let mut task = tokio::spawn(told(work, changed));
        match tokio::time::timeout(self.at_once, &mut task).await {
            Ok(result) => Some(ended(result)),
            Err(_) => {
                self.doing.insert(id, Doing { step, task });
                None
            }
        }
    }

    fn done(&mut self, device: &WantedDevice, step: Step) -> Power {
        self.stuck.remove(&device.device_id);
        if step == Step::Create {
            self.shared.log(&format!("made the device {} ({})", device.name, device.device_id));
            self.made.insert(device.device_id.clone());
        }
        step.after()
    }

    fn not_done(&mut self, device: &WantedDevice, step: Step, err: &anyhow::Error) -> Stand {
        let detail = format!("{err:#}");
        if err.is::<Later>() {
            self.look_again_in(WHILE_WAITING);
            return (step.during().0, Some(detail));
        }
        if step == Step::Create {
            return self.fail(device, &detail);
        }
        let tries = self.stuck.entry(device.device_id.clone()).or_default();
        *tries += 1;
        let state = if step == Step::Resume && *tries >= TRIES { FoundState::Failed } else { step.during().0 };
        (state, Some(detail))
    }

    fn fail(&mut self, device: &WantedDevice, problem: &str) -> Stand {
        self.shared.log(&format!("could not make the device {} ({}): {problem}", device.name, device.device_id));
        self.failed.insert(device.device_id.clone(), problem.to_owned());
        (FoundState::Failed, Some(problem.to_owned()))
    }

    fn hold(&self, device_id: &str, driver: &Arc<dyn DeviceDriver>) {
        let mut links = self.shared.devices.links.lock().unwrap_or_else(|p| p.into_inner());
        if links.get(device_id).is_some_and(|held| !held.task.is_finished()) {
            return;
        }
        let (runs, (program, args)) = (Arc::new(AtomicUsize::new(0)), driver.reach(device_id));
        let task = tokio::spawn(link::hold(self.shared.clone(), device_id.to_owned(), program, args, runs.clone()));
        links.insert(device_id.to_owned(), Held { task, runs, driver: driver.clone() });
    }
}

async fn create(shared: &Shared, driver: &dyn DeviceDriver, device: &WantedDevice) -> Result<()> {
    let way = link::way(&shared.config.control_url)?;
    let (home, who) = tokio::join!(tokio::task::spawn_blocking(mirror::archive), mirror::git_identity());
    let mut env = vec![("CONTROL_URL".to_owned(), way.url)];
    env.extend(who);
    driver.create(device, &Boot { env, alias: way.alias, home: home?? }).await
}

async fn told<T>(work: impl Future<Output = T>, changed: Arc<Notify>) -> T {
    let result = work.await;
    changed.notify_one();
    result
}

fn ended(result: Result<Result<()>, tokio::task::JoinError>) -> Result<()> {
    result.unwrap_or_else(|err| Err(anyhow!("it stopped halfway: {err}")))
}

/// Keeps the devices of this computer as the control plane wants them.
pub fn watch(shared: Arc<Shared>) {
    let mut keeper = Keeper::new(shared.clone(), drivers(&shared.config.data_dir));
    tokio::spawn(async move {
        let (mut told, mut told_at, mut wait) = (DevicesReport::default(), Instant::now(), REPORT_AGAIN);
        loop {
            let asked = tokio::time::timeout(wait, shared.devices.changed.notified()).await.is_ok();
            wait = REPORT_AGAIN;
            if !shared.connected() || shared.is_stopping() {
                continue;
            }
            let Some(wanted) = shared.devices.wanted() else { continue };
            let report = keeper.tidy(&wanted).await;
            wait = keeper.again;
            if asked || report != told || told_at.elapsed() >= REPORT_AGAIN {
                crate::control::send(&shared, WorkerToControl::DevicesReport(report.clone()));
                (told, told_at) = (report, Instant::now());
            }
        }
    });
}

/// Leaves nothing running as the worker stops.
pub async fn stop(shared: &Shared) {
    let drivers = drivers(&shared.config.data_dir);
    let halves = futures::future::join_all(drivers.iter().map(|driver| driver.only_prepare(&[])));
    tokio::join!(halves, rest(shared));
}

/// Suspends every device: without the worker they reach nothing.
async fn rest(shared: &Shared) {
    let held: Vec<(String, Held)> = shared.devices.links.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
    futures::future::join_all(held.into_iter().map(|(id, held)| async move {
        if let Err(err) = held.driver.suspend(&id).await {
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
    struct Fakes {
        there: HashMap<String, Power>,
        did: Vec<String>,
        down: bool,
        refuses: bool,
        full: bool,
        image: Option<Result<String, String>>,
        preparing: Vec<String>,
        /// Steps wait for it.
        busy: Option<Arc<Notify>>,
    }

    #[derive(Clone)]
    struct Fake(Driver, Arc<Mutex<Fakes>>);

    impl Fake {
        async fn set(&self, id: &str, verb: &str, power: Option<Power>) -> Result<()> {
            let busy = self.1.lock().unwrap().busy.clone();
            if let Some(busy) = busy {
                busy.notified().await;
            }
            let mut fakes = self.1.lock().unwrap();
            fakes.did.push(format!("{verb} {id}"));
            anyhow::ensure!(!fakes.refuses, "the engine is busy");
            anyhow::ensure!(!fakes.full || power != Some(Power::Running), Later("two already run".into()));
            match power {
                Some(power) => fakes.there.insert(id.to_owned(), power),
                None => fakes.there.remove(id),
            };
            Ok(())
        }

        fn now<T>(&self, change: impl FnOnce(&mut Fakes) -> T) -> T {
            change(&mut self.1.lock().unwrap())
        }

        fn did(&self) -> Vec<String> {
            self.now(|fakes| std::mem::take(&mut fakes.did))
        }
    }

    #[async_trait]
    impl DeviceDriver for Fake {
        fn driver(&self) -> Driver {
            self.0
        }
        async fn rouse(&self) {
            self.now(|fakes| fakes.did.push("rouse".into()));
        }
        async fn prepare(&self, _image: &str) -> Option<Result<String, String>> {
            self.now(|fakes| fakes.image.clone())
        }
        async fn only_prepare(&self, images: &[String]) {
            self.now(|fakes| fakes.preparing = images.to_vec());
        }
        async fn create(&self, device: &WantedDevice, boot: &Boot) -> Result<()> {
            assert!(boot.settings(device, "/data").contains(&("CONTROL_URL".to_owned(), "ws://127.0.0.1:47600/api/worker".to_owned())));
            self.set(&device.device_id, "create", Some(Power::Running)).await
        }
        async fn list(&self) -> Option<Vec<Found>> {
            self.now(|fakes| (!fakes.down).then(|| fakes.there.iter().map(|(id, power)| Found { device_id: id.clone(), power: *power }).collect()))
        }
        fn reach(&self, _device_id: &str) -> (PathBuf, Vec<String>) {
            (PathBuf::from("no-such-program"), Vec::new())
        }
        async fn suspend(&self, id: &str) -> Result<()> {
            self.set(id, "suspend", Some(Power::Paused)).await
        }
        async fn resume(&self, id: &str) -> Result<()> {
            self.set(id, "resume", Some(Power::Running)).await
        }
        async fn destroy(&self, id: &str) -> Result<()> {
            self.set(id, "destroy", None).await
        }
    }

    fn wanted_with(driver: Driver, id: &str, awake: bool, ticket: bool) -> WantedDevice {
        WantedDevice {
            device_id: id.into(),
            name: id.into(),
            driver: driver.as_str().into(),
            image: "autopilot-device".into(),
            cpus: 2,
            memory_mb: 4096,
            awake,
            ticket: ticket.then(|| "once".into()),
            serves: None,
        }
    }

    fn wanted(id: &str, awake: bool, ticket: bool) -> WantedDevice {
        wanted_with(Driver::Docker, id, awake, ticket)
    }

    fn keeper(dir: &Path) -> (Keeper, Fake, Fake) {
        let (shared, _outbox) = Shared::for_test(dir.into());
        let (docker, tart) = (Fake(Driver::Docker, Default::default()), Fake(Driver::Tart, Default::default()));
        (Keeper::new(Arc::new(shared), vec![Arc::new(docker.clone()), Arc::new(tart.clone())]), docker, tart)
    }

    async fn states(keeper: &mut Keeper, wanted: &[WantedDevice]) -> Vec<FoundState> {
        keeper.tidy(wanted).await.devices.into_iter().map(|found| found.state).collect()
    }

    fn links(keeper: &Keeper) -> usize {
        keeper.shared.devices.links.lock().unwrap().len()
    }

    #[tokio::test]
    async fn a_device_is_made_once_sleeps_wakes_and_goes_when_it_is_not_wanted() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, docker, tart) = keeper(dir.path());
        assert_eq!(states(&mut keeper, &[wanted("a", true, true)]).await, [FoundState::Running]);
        assert_eq!(states(&mut keeper, &[wanted("a", true, true)]).await, [FoundState::Running]);
        assert_eq!(states(&mut keeper, &[wanted("a", false, false)]).await, [FoundState::Asleep]);
        assert_eq!(links(&keeper), 0);
        assert_eq!(states(&mut keeper, &[wanted("a", true, false)]).await, [FoundState::Running]);
        assert_eq!(links(&keeper), 1);
        assert!(states(&mut keeper, &[]).await.is_empty());
        assert_eq!(docker.did(), ["create a", "suspend a", "resume a", "destroy a"]);
        assert_eq!((links(&keeper), tart.did().len()), (0, 0));
    }

    #[tokio::test]
    async fn every_device_is_made_and_put_to_sleep_with_its_own_driver() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, docker, tart) = keeper(dir.path());
        let both = [wanted("a", true, true), wanted_with(Driver::Tart, "b", true, true)];
        assert_eq!(states(&mut keeper, &both).await, [FoundState::Running, FoundState::Running]);
        rest(&keeper.shared).await;
        assert_eq!((docker.did(), tart.did()), (vec!["create a".to_owned(), "suspend a".into()], vec!["create b".to_owned(), "suspend b".into()]));
        let mut unknown = wanted("c", true, true);
        unknown.driver = "abacus".into();
        let report = keeper.tidy(&[unknown]).await;
        assert_eq!(report.devices[0].detail.as_deref(), Some("this computer cannot make a device with abacus"));
    }

    #[tokio::test]
    async fn an_engine_that_does_not_answer_is_not_taken_for_lost_devices() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, docker, tart) = keeper(dir.path());
        docker.now(|fakes| fakes.down = true);
        tart.now(|fakes| fakes.down = true);
        let report = keeper.tidy(&[wanted("a", true, false)]).await;
        assert_eq!((report.devices[0].state, report.devices[0].detail.as_deref()), (FoundState::Asleep, Some("Docker does not answer")));
        assert_eq!(report.silent, ["docker", "tart"]);
        assert_eq!((docker.did(), tart.did().len()), (vec!["rouse".to_owned()], 0), "only what is needed is started");
        docker.now(|fakes| {
            fakes.down = false;
            fakes.there.insert("a".into(), Power::Running);
        });
        assert_eq!(states(&mut keeper, &[wanted("a", true, false)]).await, [FoundState::Running]);
    }

    #[tokio::test]
    async fn a_lost_device_is_never_made_again_and_a_failed_one_is_not_tried_twice() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, docker, _) = keeper(dir.path());
        let lost = keeper.tidy(&[wanted("a", true, false)]).await.devices;
        assert_eq!((lost[0].state, lost[0].detail.as_deref()), (FoundState::Failed, Some("it is gone from this computer")));
        docker.now(|fakes| fakes.image = Some(Ok("building".into())));
        assert_eq!(states(&mut keeper, &[wanted("b", true, true)]).await, [FoundState::Making]);
        assert_eq!(keeper.again, WHILE_MAKING);
        assert_eq!(docker.now(|fakes| fakes.preparing.clone()), ["autopilot-device"]);
        states(&mut keeper, &[]).await;
        assert!(docker.now(|fakes| fakes.preparing.is_empty()), "nothing is prepared for a device that is not wanted any more");
        docker.now(|fakes| fakes.image = Some(Err("no space left".into())));
        assert_eq!(states(&mut keeper, &[wanted("b", true, true)]).await, [FoundState::Failed]);
        docker.now(|fakes| fakes.image = None);
        assert_eq!(states(&mut keeper, &[wanted("b", true, true)]).await, [FoundState::Failed]);
        assert!(docker.did().is_empty());
    }

    #[tokio::test]
    async fn a_device_that_was_left_half_made_is_made_anew() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, docker, _) = keeper(dir.path());
        docker.now(|fakes| fakes.there.extend([("a".into(), Power::Stopped), ("b".into(), Power::Stopped)]));
        assert_eq!(states(&mut keeper, &[wanted("a", true, true), wanted("b", true, false)]).await, [FoundState::Running, FoundState::Running]);
        assert_eq!(docker.did(), ["destroy a", "create a", "resume b"]);
    }

    #[tokio::test]
    async fn a_device_that_does_not_wake_is_given_up_only_after_several_tries() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, docker, _) = keeper(dir.path());
        docker.now(|fakes| {
            fakes.there.insert("a".into(), Power::Paused);
            fakes.refuses = true;
        });
        for _ in 1..TRIES {
            assert_eq!(states(&mut keeper, &[wanted("a", true, false)]).await, [FoundState::Asleep]);
        }
        assert_eq!(states(&mut keeper, &[wanted("a", true, false)]).await, [FoundState::Failed]);
        docker.now(|fakes| fakes.refuses = false);
        assert_eq!(states(&mut keeper, &[wanted("a", true, false)]).await, [FoundState::Running]);
        assert_eq!(states(&mut keeper, &[]).await, []);
    }

    #[tokio::test]
    async fn a_device_waits_for_a_place_without_being_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, _, tart) = keeper(dir.path());
        tart.now(|fakes| {
            fakes.there.insert("a".into(), Power::Stopped);
            fakes.full = true;
        });
        let both = [wanted_with(Driver::Tart, "a", true, false), wanted_with(Driver::Tart, "b", true, true)];
        for _ in 0..=TRIES {
            let report = keeper.tidy(&both).await.devices;
            assert_eq!((report[0].state, report[1].state), (FoundState::Asleep, FoundState::Making));
            assert_eq!(report[1].detail.as_deref(), Some("two already run"));
        }
        assert_eq!(keeper.again, WHILE_WAITING);
        tart.now(|fakes| fakes.full = false);
        assert_eq!(states(&mut keeper, &both).await, [FoundState::Running, FoundState::Running]);
    }

    #[tokio::test]
    async fn a_slow_device_does_not_hold_up_the_others_and_is_not_removed_halfway() {
        let dir = tempfile::tempdir().unwrap();
        let (mut keeper, docker, tart) = keeper(dir.path());
        let busy = Arc::new(Notify::new());
        tart.now(|fakes| fakes.busy = Some(busy.clone()));
        let both = [wanted_with(Driver::Tart, "slow", true, true), wanted("a", true, true)];
        assert_eq!(states(&mut keeper, &both[1..]).await, [FoundState::Running]);
        keeper.at_once = Duration::from_millis(50);
        assert_eq!(states(&mut keeper, &both).await, [FoundState::Making, FoundState::Running]);
        assert_eq!(states(&mut keeper, &both).await, [FoundState::Making, FoundState::Running]);
        assert_eq!(states(&mut keeper, &both[1..]).await, [FoundState::Running, FoundState::Making], "it is not wanted any more, but still being made");
        assert_eq!((docker.did(), tart.did().len()), (vec!["create a".to_owned()], 0));
        tart.now(|fakes| fakes.busy = None);
        busy.notify_one();
        keeper.shared.devices.changed.notified().await;
        while keeper.doing.values().any(|doing| !doing.task.is_finished()) {
            tokio::task::yield_now().await;
        }
        assert_eq!(states(&mut keeper, &both[1..]).await, [FoundState::Running]);
        assert_eq!(tart.did(), ["create slow", "destroy slow"]);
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
