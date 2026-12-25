use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use autopilot_contracts::phones::{DeviceTemplate, MadeDevice, PhonePlatform, PhoneReport};
use serde::{Deserialize, Serialize};

use super::runner::Runners;
use super::{emulators, simulators, Connected, Phones};

const LOOK_AGAIN: Duration = Duration::from_secs(10);
const LOOK_FOR_TEMPLATES: Duration = Duration::from_secs(5 * 60);
/// How long an emulator or simulator that no run has stays on.
const IDLE: Duration = Duration::from_secs(10 * 60);
const TRY_AGAIN: Duration = Duration::from_secs(60);
const MAX_DOUBLINGS: u32 = 5;

/// An emulator or simulator before any run had it: its added apps, its files and its settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Pristine {
    pub apps: BTreeSet<String>,
    pub files: BTreeSet<String>,
    pub settings: BTreeMap<String, String>,
}

/// What is written down of each one, from before it exists. Only what is written down is ever changed or deleted.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    template: DeviceTemplate,
    /// What `simctl` knows a simulator by.
    udid: Option<String>,
    /// `None` until it is finished.
    pristine: Option<Pristine>,
}

struct Device {
    record: Record,
    /// What `adb` or `simctl` calls it while it is on.
    address: Option<String>,
    problem: Option<String>,
    failures: u32,
    tried: Option<Instant>,
    used: Instant,
    /// It is started, stopped, cleaned and deleted one at a time.
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl Device {
    fn of(record: Record) -> Device {
        Device { record, address: None, problem: None, failures: 0, tried: None, used: Instant::now(), turn: Arc::default() }
    }

    fn due(&self) -> bool {
        self.tried.is_none_or(|tried| tried.elapsed() >= TRY_AGAIN * 2u32.pow(self.failures.saturating_sub(1).min(MAX_DOUBLINGS)))
    }
}

/// The emulators and simulators this worker made.
#[derive(Default)]
pub(super) struct Made {
    folder: PathBuf,
    devices: Mutex<HashMap<String, Device>>,
    /// What the control plane wants to exist; `None` until it said so.
    wanted: Mutex<Option<Vec<MadeDevice>>>,
    makes: Mutex<Vec<DeviceTemplate>>,
    pub runners: Runners,
}

fn lock<T>(place: &Mutex<T>) -> MutexGuard<'_, T> {
    place.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Names come from the control plane and become file names.
fn proper(name: &str) -> bool {
    name.starts_with("ap-") && name.len() <= 64 && name.bytes().all(|letter| letter.is_ascii_alphanumeric() || letter == b'-')
}

impl Made {
    /// Reads what an earlier worker made, so the first report already lists it.
    pub fn new(folder: PathBuf) -> Made {
        let mut devices = HashMap::new();
        for file in std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|file| file.extension().is_some_and(|extension| extension == "json")) {
            let record = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice::<Record>(&text).ok());
            if let (Some(record), Some(name)) = (record, file.file_stem().and_then(|name| name.to_str())) {
                devices.insert(name.to_owned(), Device::of(record));
            }
        }
        Made { runners: Runners::new(folder.join("webdriveragent")), devices: Mutex::new(devices), folder, ..Made::default() }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.json"))
    }

    fn avds(&self) -> PathBuf {
        self.folder.join("avd")
    }

    fn media(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.media"))
    }

    fn write(&self, name: &str, record: &Record) -> Result<(), String> {
        let text = serde_json::to_vec(record).map_err(|err| err.to_string())?;
        autopilot_worker_kit::private_file::write(&self.file(name), &text).map_err(|err| format!("could not write it down: {err}"))?;
        if let Some(device) = lock(&self.devices).get_mut(name) {
            device.record = record.clone();
        }
        Ok(())
    }

    fn record(&self, name: &str) -> Option<Record> {
        lock(&self.devices).get(name).map(|device| device.record.clone())
    }

    pub fn has(&self, name: &str) -> bool {
        lock(&self.devices).contains_key(name)
    }

    pub fn address(&self, name: &str) -> Option<String> {
        lock(&self.devices).get(name)?.address.clone()
    }

    /// Whether this is the address of one that is on.
    pub fn udid(&self, address: &str) -> bool {
        lock(&self.devices).values().any(|device| device.address.as_deref() == Some(address))
    }

    pub fn makes(&self) -> Vec<DeviceTemplate> {
        lock(&self.makes).clone()
    }

    /// Every finished one, also when it is off, and any that could not be made or started.
    pub fn reports(&self) -> Vec<PhoneReport> {
        let devices = lock(&self.devices);
        let told = devices.iter().filter(|(_, device)| device.record.pristine.is_some() || device.problem.is_some());
        let report = |(name, device): (&String, &Device)| PhoneReport {
            hardware_id: name.clone(),
            platform: device.record.template.platform,
            physical: false,
            name: Some(device.record.template.name.clone()),
            attention: device.problem.clone(),
            facts: device.record.template.facts.clone(),
            access: None,
            address: device.address.clone(),
        };
        told.map(report).collect()
    }

    pub fn on(&self) -> Vec<Connected> {
        self.reports().into_iter().filter_map(|report| Some(Connected { address: report.address.clone()?, report })).collect()
    }

    fn turn(&self, name: &str) -> Option<Arc<tokio::sync::Mutex<()>>> {
        lock(&self.devices).get(name).map(|device| device.turn.clone())
    }

    fn wants(&self, name: &str) -> bool {
        lock(&self.wanted).as_ref().is_none_or(|wanted| wanted.iter().any(|device| device.name == name))
    }

    /// What it runs as now: asks its own tool. An error says nothing about it.
    async fn running(&self, name: &str, record: &Record) -> Result<Option<String>, String> {
        match (record.template.platform, &record.udid) {
            (PhonePlatform::Android, _) => Ok(emulators::running(name).await),
            (PhonePlatform::Ios, Some(udid)) => Ok(simulators::state(udid).await?.filter(|state| state == "Booted").map(|_| udid.clone())),
            (PhonePlatform::Ios, None) => Ok(None),
        }
    }

    /// Whether somebody deleted it with its own tools.
    async fn deleted(&self, name: &str, record: &Record) -> bool {
        match (record.template.platform, &record.udid) {
            (_, _) if record.pristine.is_none() => false,
            (PhonePlatform::Android, _) => !self.avds().join(format!("{name}.avd")).exists(),
            (PhonePlatform::Ios, Some(udid)) => simulators::state(udid).await == Ok(None),
            (PhonePlatform::Ios, None) => false,
        }
    }

    async fn boot(&self, name: &str, record: &Record, wipe: bool) -> Result<String, String> {
        match record.template.platform {
            PhonePlatform::Android => emulators::boot(name, &self.avds(), wipe).await,
            PhonePlatform::Ios => {
                let udid = record.udid.clone().ok_or("the simulator was never finished")?;
                simulators::boot(&udid).await.map(|()| udid)
            }
        }
    }

    async fn finish(&self, name: &str, mut record: Record) -> Result<String, String> {
        match record.template.platform {
            PhonePlatform::Android => emulators::create(name, &record.template, &self.avds()).await?,
            PhonePlatform::Ios => {
                if let Some(half) = simulators::named(name).await {
                    simulators::delete(&half).await?;
                }
                record.udid = Some(simulators::create(name, &record.template).await?);
                self.write(name, &record)?;
            }
        }
        let address = self.boot(name, &record, true).await?;
        if record.template.platform == PhonePlatform::Ios {
            self.runners.warm(&address).await;
        }
        record.pristine = Some(match record.template.platform {
            PhonePlatform::Android => emulators::pristine(&address).await?,
            PhonePlatform::Ios => simulators::pristine(&address, &self.media(name)).await?,
        });
        self.write(name, &record)?;
        Ok(address)
    }

    async fn delete(&self, name: &str, record: &Record) -> Result<(), String> {
        match (record.template.platform, &record.udid) {
            (PhonePlatform::Android, _) => emulators::delete(name, &self.avds()).await?,
            (PhonePlatform::Ios, udid) => {
                let half = if udid.is_none() { simulators::named(name).await } else { None };
                if let Some(udid) = udid.as_ref().or(half.as_ref()) {
                    simulators::delete(udid).await?;
                    self.runners.forget(udid);
                }
            }
        }
        self.forget(name).await;
        Ok(())
    }

    async fn forget(&self, name: &str) {
        let _ = tokio::fs::remove_dir_all(self.media(name)).await;
        let _ = tokio::fs::remove_file(self.file(name)).await;
        lock(&self.devices).remove(name);
    }

    /// Notes how a start went.
    fn note(&self, name: &str, went: &Result<String, String>) {
        if let Some(device) = lock(&self.devices).get_mut(name) {
            (device.tried, device.used) = (Some(Instant::now()), Instant::now());
            match went {
                Ok(address) => (device.address, device.problem, device.failures) = (Some(address.clone()), None, 0),
                Err(problem) => {
                    device.address = None;
                    device.problem = Some(format!("It does not start: {problem}."));
                    device.failures += 1;
                }
            }
        }
    }
}

impl Phones {
    /// Turns it on when it is off, and gives what `adb` or `simctl` calls it.
    pub(super) async fn start(&self, name: &str) -> Result<String, String> {
        let _turn = self.made.turn(name).ok_or("it is no longer there")?.lock_owned().await;
        if let Some(problem) = lock(&self.made.devices).get(name).filter(|device| !device.due()).and_then(|device| device.problem.clone()) {
            return Err(problem);
        }
        self.start_now(name).await
    }

    async fn start_now(&self, name: &str) -> Result<String, String> {
        let record = self.made.record(name).ok_or("it is no longer there")?;
        let old = self.made.address(name);
        if let (Some(address), Ok(Some(now))) = (&old, self.made.running(name, &record).await) {
            if *address == now {
                return Ok(now);
            }
        }
        let went = if record.pristine.is_some() { self.made.boot(name, &record, false).await } else { self.made.finish(name, record).await };
        if let Err(problem) = &went {
            crate::logfile::line(&format!("could not start {name}: {problem}"));
        }
        self.made.note(name, &went);
        self.moved(old, went.as_ref().ok());
        went
    }

    /// Cuts tools off from an address that is no longer this device's, and has the control plane told.
    fn moved(&self, old: Option<String>, now: Option<&String>) {
        if old.as_ref() != now {
            if let Some(old) = old {
                self.holds.hide(&old);
            }
        }
        self.changed.notify_one();
    }

    fn off(&self, name: &str) {
        let old = lock(&self.made.devices).get_mut(name).and_then(|device| device.address.take());
        if old.is_some() {
            self.moved(old, None);
        }
    }

    async fn stop(&self, name: &str, record: &Record) {
        self.off(name);
        match (record.template.platform, &record.udid) {
            (PhonePlatform::Android, _) => emulators::stop(name).await,
            (PhonePlatform::Ios, Some(udid)) => simulators::stop(udid).await,
            (PhonePlatform::Ios, None) => {}
        }
    }

    /// Makes it as it was before any run had it.
    pub(super) async fn clean_made(&self, name: &str) -> Result<(), String> {
        let _turn = self.made.turn(name).ok_or("it is no longer there")?.lock_owned().await;
        let address = self.start_now(name).await.map_err(|problem| format!("It does not start: {problem}."))?;
        let record = self.made.record(name).ok_or("it is no longer there")?;
        let before = record.pristine.ok_or("it was never finished")?;
        match record.template.platform {
            PhonePlatform::Android => emulators::clean(&address, &before).await,
            PhonePlatform::Ios => simulators::clean(&address, &before, &self.made.media(name)).await,
        }
    }

    /// Makes it as new, with everything in it gone, also what cleaning leaves.
    pub(super) async fn erase(&self, name: &str) -> Result<(), String> {
        let _turn = self.made.turn(name).ok_or("only an emulator or simulator that Autopilot made can be erased")?.lock_owned().await;
        let record = self.made.record(name).ok_or("it is no longer there")?;
        self.stop(name, &record).await;
        if let (PhonePlatform::Ios, Some(udid)) = (record.template.platform, &record.udid) {
            simulators::erase(udid).await?;
            self.made.runners.forget(udid);
        }
        let went = self.made.boot(name, &record, true).await;
        self.made.note(name, &went);
        self.moved(None, went.as_ref().ok());
        went.map(drop)
    }

    /// Takes the list of what is to exist here, and does what is new in it.
    pub(super) fn want(self: &Arc<Self>, wanted: Vec<MadeDevice>) {
        for device in wanted.iter().filter(|device| proper(&device.name)) {
            let record = Record { template: device.template.clone(), udid: None, pristine: None };
            lock(&self.made.devices).entry(device.name.clone()).or_insert_with(|| Device::of(record));
        }
        *lock(&self.made.wanted) = Some(wanted);
        self.work();
    }

    /// Makes what is wanted and not finished, and deletes what is no longer wanted.
    fn work(self: &Arc<Self>) {
        let busy = |device: &Device| device.turn.try_lock().is_err();
        let due: Vec<(String, bool)> = lock(&self.made.devices)
            .iter()
            .map(|(name, device)| (name, device, self.made.wants(name)))
            .filter(|(_, device, wants)| !busy(device) && if *wants { device.record.pristine.is_none() && device.due() } else { true })
            .map(|(name, _, wants)| (name.clone(), wants))
            .collect();
        for (name, wants) in due {
            let phones = self.clone();
            tokio::spawn(async move { if wants { phones.make(&name).await } else { phones.unmake(&name).await } });
        }
    }

    async fn make(&self, name: &str) {
        let Some(turn) = self.made.turn(name) else { return };
        let Ok(_turn) = turn.try_lock_owned() else { return };
        let Some(record) = self.made.record(name).filter(|record| record.pristine.is_none() && self.made.wants(name)) else { return };
        // What is not written down could not be found again after a crash.
        match self.made.write(name, &record) {
            Ok(()) => drop(self.start_now(name).await),
            Err(problem) => self.made.note(name, &Err(problem)),
        }
        self.changed.notify_one();
    }

    async fn unmake(&self, name: &str) {
        let Some(turn) = self.made.turn(name) else { return };
        let Ok(_turn) = turn.try_lock_owned() else { return };
        let Some(record) = self.made.record(name).filter(|_| !self.made.wants(name)) else { return };
        self.off(name);
        if let Err(problem) = self.made.delete(name, &record).await {
            crate::logfile::line(&format!("could not delete {name}; it is tried again: {problem}"));
        }
        self.changed.notify_one();
    }

    /// Sees which are on, and turns off what no run had for a while.
    async fn look_after(self: &Arc<Self>, name: &str) {
        let Some(Ok(_turn)) = self.made.turn(name).map(|turn| turn.try_lock_owned()) else { return };
        let Some(record) = self.made.record(name).filter(|record| record.pristine.is_some()) else { return };
        if self.made.deleted(name, &record).await {
            self.off(name);
            self.made.forget(name).await;
            self.changed.notify_one();
            return;
        }
        let Ok(now) = self.made.running(name, &record).await else { return };
        let old = self.made.address(name);
        if old != now {
            if let Some(device) = lock(&self.made.devices).get_mut(name) {
                device.address = now.clone();
            }
            self.moved(old, now.as_ref());
        }
        let Some(address) = now else { return };
        let had = self.holds.has(name);
        if had && record.template.platform == PhonePlatform::Ios && simulators::in_use(&address).await {
            self.holds.uses(name);
        }
        let idle = lock(&self.made.devices).get_mut(name).is_some_and(|device| {
            if had {
                device.used = Instant::now();
            }
            device.used.elapsed() > IDLE
        });
        if idle {
            self.stop(name, &record).await;
        }
    }
}

/// Looks after the emulators and simulators for as long as the worker runs.
pub(super) async fn watch(phones: Arc<Phones>) {
    let mut looked: Option<Instant> = None;
    loop {
        if looked.is_none_or(|looked| looked.elapsed() > LOOK_FOR_TEMPLATES) {
            let (simulators, emulators) = tokio::join!(simulators::templates(), emulators::templates());
            let found: Vec<DeviceTemplate> = simulators.into_iter().chain(emulators).collect();
            let old = std::mem::replace(&mut *lock(&phones.made.makes), found.clone());
            if old != found {
                phones.changed.notify_one();
            }
            looked = Some(Instant::now());
        }
        let names: Vec<String> = lock(&phones.made.devices).keys().cloned().collect();
        for name in names {
            phones.look_after(&name).await;
        }
        phones.work();
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template() -> DeviceTemplate {
        DeviceTemplate { platform: PhonePlatform::Android, name: "Android phone emulator".into(), facts: Vec::new() }
    }

    #[tokio::test]
    async fn one_that_an_earlier_worker_finished_is_reported_at_once_and_a_half_made_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let made = Made::new(dir.path().into());
        made.write("ap-1", &Record { template: template(), udid: None, pristine: Some(Pristine::default()) }).unwrap();
        made.write("ap-2", &Record { template: template(), udid: None, pristine: None }).unwrap();
        let again = Made::new(dir.path().into());
        assert!(again.has("ap-1") && again.has("ap-2"));
        let reports = again.reports();
        assert_eq!(reports.iter().map(|report| (report.hardware_id.as_str(), report.physical, report.attention.as_deref())).collect::<Vec<_>>(), [("ap-1", false, None)]);
        assert!(again.wants("ap-1"), "nothing is deleted before the control plane said what it wants");
    }

    #[test]
    fn one_that_does_not_start_is_reported_with_the_reason_and_tried_less_and_less_often() {
        let made = Made::default();
        lock(&made.devices).insert("ap-1".into(), Device::of(Record { template: template(), udid: None, pristine: None }));
        assert!(lock(&made.devices)["ap-1"].due() && made.reports().is_empty());
        made.note("ap-1", &Err("no space left".into()));
        assert_eq!(made.reports()[0].attention.as_deref(), Some("It does not start: no space left."));
        let mut devices = lock(&made.devices);
        let device = devices.get_mut("ap-1").unwrap();
        assert!(!device.due());
        device.tried = Instant::now().checked_sub(TRY_AGAIN);
        assert!(device.due());
        device.failures = 2;
        assert!(!device.due());
    }

    #[test]
    fn a_name_that_is_not_ours_never_becomes_a_file() {
        assert!(proper("ap-1f2e3d"));
        for bad in ["Pixel_9", "ap-../../x", "ap-a b", ""] {
            assert!(!proper(bad), "{bad}");
        }
    }
}
