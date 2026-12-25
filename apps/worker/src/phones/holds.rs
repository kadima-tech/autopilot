use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use autopilot_contracts::phones::{AccessState, PhoneAccess, PhoneOrder, PhonePlatform};
use autopilot_contracts::reach::FarPhone;
use autopilot_worker_kit::tools::ap::Platform;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::apple::Devicectl;
use super::far::Name;
use super::relay::{Relay, Watching};
use super::way::LinkWay;
use super::{android, Phones};

const CLEAN_AGAIN: Duration = Duration::from_secs(20);
/// An install that was cut off can still finish on the phone.
const CUT_OFF: Duration = Duration::from_secs(3);

/// What a run left on a phone. It is written down before anything is installed, so a worker that restarts can still clean.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Ledger {
    pub installed: BTreeSet<String>,
    pub updated: BTreeSet<String>,
    /// The apps and their files on the phone, from before an install that has not finished.
    pub before: Option<BTreeMap<String, String>>,
    /// The forwarded ports that were there before the run had the phone.
    pub forwards: Vec<String>,
}

impl Ledger {
    /// Notes what changed on the phone since `before`.
    fn compare(&mut self, before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) {
        for (app, files) in after {
            match before.get(app) {
                None => {
                    self.installed.insert(app.clone());
                }
                Some(old) if old != files && !self.installed.contains(app) => {
                    self.updated.insert(app.clone());
                }
                Some(_) => {}
            }
        }
    }
}

struct Access {
    platform: PhonePlatform,
    hardware_id: String,
    lease_id: String,
    state: AccessState,
    ledger: Ledger,
    used: Instant,
    /// Tools that use the phone right now, and installs among them.
    busy: usize,
    installing: usize,
    rebooting: bool,
    failures: i64,
    problem: Option<String>,
    tried: Option<Instant>,
    cleaning: bool,
    /// Ends what still runs on the phone for this hold.
    ended: CancellationToken,
}

#[derive(Default)]
pub(super) struct Holds {
    folder: PathBuf,
    accesses: Mutex<HashMap<String, Access>>,
    relays: Mutex<HashMap<String, Joined>>,
    /// The phones that runs here hold on other computers.
    far: Mutex<Vec<FarPhone>>,
    /// The last orders from the control plane, until they are followed.
    orders: Mutex<Option<Vec<PhoneOrder>>>,
    /// The holds that are to be open by the last orders.
    wanted: Mutex<HashSet<String>>,
    /// Orders are followed one at a time.
    turn: tokio::sync::Mutex<()>,
}

/// A run's own adb address, for its harness and for the links other computers have to it.
struct Joined {
    relay: Relay,
    users: usize,
    /// Asks the control plane for links; only where the run itself is.
    platform: Option<Platform>,
}

/// Keeps a run's own adb address open until its turn or link ends.
pub struct RunPhones {
    phones: Arc<Phones>,
    lease_id: String,
    pub port: u16,
    pub env: Vec<(String, String)>,
}

impl Drop for RunPhones {
    fn drop(&mut self) {
        let mut relays = lock(&self.phones.holds.relays);
        let last = relays.get_mut(&self.lease_id).is_some_and(|joined| {
            joined.users -= 1;
            joined.users == 0
        });
        if last {
            relays.remove(&self.lease_id);
        }
    }
}

fn lock<T>(place: &Mutex<T>) -> MutexGuard<'_, T> {
    place.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A tool that only listens, which is no reason to keep the phone from a run that waits.
fn listens(service: &str) -> bool {
    service.contains("logcat") || service.starts_with("track-") || service.starts_with("jdwp")
}

/// Whether a service on the phone may install an app: it says so, or it is a shell or script that may do anything.
fn may_install(service: &str) -> bool {
    let command = service.split_once(':').map_or("", |(_, command)| command).trim_end_matches('\0').trim();
    service.contains("install") || (service.starts_with("shell") && (command.is_empty() || command.ends_with(".sh")))
}

impl Holds {
    pub fn new(folder: PathBuf) -> Holds {
        Holds { folder, ..Holds::default() }
    }

    fn file(&self, hold_id: &str) -> PathBuf {
        let name: String = hold_id.chars().filter(|letter| letter.is_ascii_alphanumeric() || *letter == '_').collect();
        self.folder.join(format!("{name}.json"))
    }

    fn write(&self, hold_id: &str) {
        let Some(ledger) = lock(&self.accesses).get(hold_id).map(|access| access.ledger.clone()) else { return };
        if let Err(err) = autopilot_worker_kit::private_file::write(&self.file(hold_id), &serde_json::to_vec(&ledger).unwrap_or_default()) {
            crate::logfile::line(&format!("could not write down what a run installs on its phone: {err}"));
        }
    }

    async fn read(&self, hold_id: &str) -> Ledger {
        tokio::fs::read(self.file(hold_id)).await.ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
    }

    fn open_on(&self, hardware_id: &str) -> Option<String> {
        lock(&self.accesses).iter().find(|(_, access)| access.state == AccessState::Open && access.hardware_id == hardware_id).map(|(id, _)| id.clone())
    }

    pub fn report(&self, platform: PhonePlatform, hardware_id: &str) -> Option<PhoneAccess> {
        let accesses = lock(&self.accesses);
        let (hold_id, access) = accesses.iter().find(|(_, access)| access.platform == platform && access.hardware_id == hardware_id)?;
        Some(PhoneAccess {
            hold_id: hold_id.clone(),
            state: access.state,
            installed: access.ledger.installed.iter().cloned().collect(),
            updated: access.ledger.updated.iter().cloned().collect(),
            idle_seconds: if access.busy > 0 { 0 } else { access.used.elapsed().as_secs() as i64 },
            rebooting: access.rebooting,
            failures: access.failures,
            problem: access.problem.clone(),
        })
    }

    /// Whether a run has this phone, or it is still to be cleaned after one.
    pub fn has(&self, hardware_id: &str) -> bool {
        lock(&self.accesses).values().any(|access| access.hardware_id == hardware_id && access.state != AccessState::Cleaned)
    }

    /// Notes that the run uses its phone through a tool that does not pass here.
    pub fn uses(&self, hardware_id: &str) {
        for access in lock(&self.accesses).values_mut().filter(|access| access.hardware_id == hardware_id) {
            access.used = Instant::now();
        }
    }

    /// Cuts every tool off from a phone that is gone. Its run reaches it again once the control plane says it may.
    pub fn hide(&self, address: &str) {
        for joined in lock(&self.relays).values() {
            joined.relay.hide(address);
        }
    }
}

impl Phones {
    /// Opens a run's own adb address, or shares the one it has here. It shows the phones the run holds, and the emulators it
    /// starts itself. With the run's `platform` it also shows those it holds on other computers.
    pub async fn join_run(self: &Arc<Self>, lease_id: &str, platform: Option<Platform>) -> Option<RunPhones> {
        if let Some(joined) = self.share(lease_id, None) {
            return Some(joined);
        }
        let relay = Relay::open(super::relay::server_address(), android::program()?, Arc::new(Keeper(self.clone()))).await.ok()?;
        let joined = self.share(lease_id, Some(Joined { relay, users: 0, platform }));
        let open: Vec<String> = lock(&self.holds.accesses)
            .values()
            .filter(|access| access.state == AccessState::Open && access.lease_id == lease_id)
            .map(|access| access.hardware_id.clone())
            .collect();
        for hardware_id in open {
            self.show(lease_id, &hardware_id);
        }
        self.show_far();
        joined
    }

    fn share(self: &Arc<Self>, lease_id: &str, new: Option<Joined>) -> Option<RunPhones> {
        let mut relays = lock(&self.holds.relays);
        if let Some(new) = new {
            relays.entry(lease_id.to_owned()).or_insert(new);
        }
        let joined = relays.get_mut(lease_id)?;
        joined.users += 1;
        Some(RunPhones { phones: self.clone(), lease_id: lease_id.to_owned(), port: joined.relay.port, env: joined.relay.env() })
    }

    pub fn take_far(&self, phones: Vec<FarPhone>) {
        *lock(&self.holds.far) = phones;
        self.show_far();
    }

    fn show_far(&self) {
        let phones = lock(&self.holds.far).clone();
        for (lease_id, joined) in lock(&self.holds.relays).iter() {
            let Some(platform) = &joined.platform else { continue };
            let mut computers: BTreeMap<String, Vec<Name>> = BTreeMap::new();
            for phone in phones.iter().filter(|phone| phone.lease_id == *lease_id) {
                computers.entry(phone.device_id.clone()).or_default().push(Name { serial: phone.hardware_id.clone(), address: phone.address.clone() });
            }
            joined.relay.show_far(computers, |device_id| Arc::new(LinkWay::new(platform.clone(), device_id)));
        }
    }

    fn show(&self, lease_id: &str, hardware_id: &str) {
        if let (Some(joined), Some(address)) = (lock(&self.holds.relays).get(lease_id), self.address(PhonePlatform::Android, hardware_id)) {
            joined.relay.show(&address);
        }
    }

    fn changed_access(&self, hold_id: &str, change: impl FnOnce(&mut Access)) {
        if let Some(access) = lock(&self.holds.accesses).get_mut(hold_id) {
            change(access);
        }
        self.changed.notify_one();
    }

    /// Cuts off what the control plane no longer wants open, and keeps the orders for `follow_orders`.
    pub fn take_orders(&self, orders: Vec<PhoneOrder>) {
        let stale: Vec<String> = {
            let mut wanted = lock(&self.holds.wanted);
            *wanted = orders.iter().filter(|order| order.open).map(|order| order.hold_id.clone()).collect();
            lock(&self.holds.accesses).iter().filter(|(id, access)| access.state == AccessState::Open && !wanted.contains(*id)).map(|(id, _)| id.clone()).collect()
        };
        *lock(&self.holds.orders) = Some(orders);
        for hold_id in &stale {
            self.close(hold_id);
        }
    }

    /// Brings the access to the phones on this computer in line with the last orders.
    pub async fn follow_orders(self: &Arc<Self>) {
        let _turn = self.holds.turn.lock().await;
        let Some(orders) = lock(&self.holds.orders).take() else { return };
        let over: Vec<(String, bool)> = lock(&self.holds.accesses)
            .iter()
            .filter(|(id, _)| !orders.iter().any(|order| &order.hold_id == *id))
            .map(|(id, access)| (id.clone(), access.state == AccessState::Cleaned || self.made.has(&access.hardware_id) || self.address(access.platform, &access.hardware_id).is_some()))
            .collect();
        for (hold_id, done) in over {
            lock(&self.holds.accesses).remove(&hold_id);
            // A phone that went to another computer may come back with what the run installed here.
            if done {
                let _ = tokio::fs::remove_file(self.holds.file(&hold_id)).await;
            }
        }
        for order in orders {
            if self.made.has(&order.hardware_id) {
                if !order.open {
                    self.enter_closed(&order).await;
                }
                let phones = self.clone();
                tokio::spawn(async move { phones.follow_made(&order).await });
                continue;
            }
            let Some(address) = self.address(order.platform, &order.hardware_id) else { continue };
            if order.open {
                self.open(&order, &address).await;
            } else {
                self.enter_closed(&order).await;
                let phones = self.clone();
                tokio::spawn(async move { phones.clean(&order, &address).await });
            }
        }
    }

    /// An emulator or simulator is turned on first. That takes a while, and its hold can end meanwhile.
    async fn follow_made(&self, order: &PhoneOrder) {
        if !order.open {
            return self.clean(order, &order.hardware_id).await;
        }
        // A run may turn its own simulator off for a moment.
        let left_off = order.platform == PhonePlatform::Ios && lock(&self.holds.accesses).contains_key(&order.hold_id);
        if left_off {
            return;
        }
        if let Ok(address) = self.start(&order.hardware_id).await {
            if order.platform == PhonePlatform::Ios {
                self.made.runners.warm(&address).await;
            }
            self.open(order, &address).await;
        }
    }

    async fn open(&self, order: &PhoneOrder, address: &str) {
        let state = lock(&self.holds.accesses).get(&order.hold_id).map(|access| access.state);
        if state.is_some_and(|state| state != AccessState::Open) {
            return;
        }
        let known = state.is_some();
        if !known {
            let mut ledger = self.holds.read(&order.hold_id).await;
            ledger.installed.extend(order.installed.iter().cloned());
            if order.platform == PhonePlatform::Android {
                ledger.forwards = android::forwards(address).await;
            }
            if !self.enter_open(order, ledger) {
                return;
            }
            self.holds.write(&order.hold_id);
        }
        if let Some(access) = lock(&self.holds.accesses).get_mut(&order.hold_id) {
            access.rebooting = false;
        }
        self.show(&order.lease_id, &order.hardware_id);
        if !known {
            self.changed.notify_one();
        }
    }

    /// False when newer orders no longer want it open.
    fn enter_open(&self, order: &PhoneOrder, ledger: Ledger) -> bool {
        let wanted = lock(&self.holds.wanted);
        let still = wanted.contains(&order.hold_id);
        if still {
            self.enter(order, ledger, AccessState::Open);
        }
        still
    }

    fn enter(&self, order: &PhoneOrder, ledger: Ledger, state: AccessState) {
        let access = Access {
            platform: order.platform,
            hardware_id: order.hardware_id.clone(),
            lease_id: order.lease_id.clone(),
            state,
            ledger,
            used: Instant::now(),
            busy: 0,
            installing: 0,
            rebooting: false,
            failures: 0,
            problem: None,
            tried: None,
            cleaning: false,
            ended: CancellationToken::new(),
        };
        lock(&self.holds.accesses).insert(order.hold_id.clone(), access);
    }

    fn close(&self, hold_id: &str) {
        let Some((hardware_id, platform)) = lock(&self.holds.accesses).get(hold_id).map(|access| (access.hardware_id.clone(), access.platform)) else { return };
        if let Some(address) = self.address(platform, &hardware_id) {
            self.holds.hide(&address);
        }
        self.changed_access(hold_id, |access| {
            access.ended.cancel();
            access.state = AccessState::Closed;
        });
    }

    async fn enter_closed(&self, order: &PhoneOrder) {
        if !lock(&self.holds.accesses).contains_key(&order.hold_id) {
            let ledger = self.holds.read(&order.hold_id).await;
            self.enter(order, ledger, AccessState::Closed);
            self.changed.notify_one();
        }
    }

    async fn clean(&self, order: &PhoneOrder, address: &str) {
        let ready = lock(&self.holds.accesses).get_mut(&order.hold_id).and_then(|access| {
            let due = access.state == AccessState::Closed && !access.cleaning && access.tried.is_none_or(|tried| tried.elapsed() > CLEAN_AGAIN);
            due.then(|| {
                (access.tried, access.cleaning) = (Some(Instant::now()), true);
                access.ledger.installed.extend(order.installed.iter().cloned());
                access.ledger.clone()
            })
        });
        let Some(mut ledger) = ready else { return };
        if let Some(before) = ledger.before.take() {
            tokio::time::sleep(CUT_OFF).await;
            if let Some(after) = android::apps(address).await {
                ledger.compare(&before, &after);
            }
        }
        let cleaned = match order.platform {
            _ if self.made.has(&order.hardware_id) => {
                tokio::time::sleep(CUT_OFF).await;
                self.clean_made(&order.hardware_id).await
            }
            PhonePlatform::Android => android::clean(address, &ledger).await,
            PhonePlatform::Ios => match Devicectl::here().await {
                Ok(devicectl) => devicectl.clean(address, &ledger).await,
                Err(problem) => Err(problem),
            },
        };
        if let Err(problem) = &cleaned {
            crate::logfile::line(&format!("could not clean a phone after a run: {problem}"));
        }
        self.changed_access(&order.hold_id, |access| {
            (access.tried, access.cleaning) = (Some(Instant::now()), false);
            access.ledger.installed.extend(ledger.installed);
            access.ledger.updated.extend(ledger.updated);
            match cleaned {
                Ok(()) => (access.state, access.problem) = (AccessState::Cleaned, None),
                Err(problem) => {
                    access.failures += 1;
                    access.problem = Some(problem);
                }
            }
        });
    }

    /// Turns on the emulator or simulator of an open hold, if a run turned it off.
    pub(super) async fn wake(&self, hold_id: &str) {
        let held = lock(&self.holds.accesses).get(hold_id).filter(|access| access.state == AccessState::Open).map(|access| (access.hardware_id.clone(), access.lease_id.clone()));
        if let Some((hardware_id, lease_id)) = held.filter(|(hardware_id, _)| self.made.has(hardware_id)) {
            if self.start(&hardware_id).await.is_ok() {
                self.show(&lease_id, &hardware_id);
            }
        }
    }

    pub(super) fn held_name(&self, hold_id: &str) -> Option<String> {
        lock(&self.holds.accesses).get(hold_id).map(|access| access.hardware_id.clone())
    }

    /// The phone of an open hold and what ends its use, or `None` when the hold is over.
    pub(super) fn opened(&self, hold_id: &str) -> Option<(PhonePlatform, String, CancellationToken)> {
        let (platform, hardware_id, ended) =
            lock(&self.holds.accesses).get(hold_id).filter(|access| access.state == AccessState::Open).map(|access| (access.platform, access.hardware_id.clone(), access.ended.clone()))?;
        Some((platform, self.address(platform, &hardware_id)?, ended))
    }

    /// Notes that a tool starts on a phone. What it may install is told apart from what is there now.
    pub(super) async fn starts(&self, hold_id: &str, address: &str, service: &str) {
        let first = {
            let mut accesses = lock(&self.holds.accesses);
            let Some(access) = accesses.get_mut(hold_id) else { return };
            if !listens(service) {
                access.busy += 1;
            }
            access.rebooting |= service.starts_with("reboot:");
            let compares = may_install(service) && !self.made.has(&access.hardware_id);
            if compares {
                access.installing += 1;
            }
            compares && access.installing == 1
        };
        if first {
            let before = android::apps(address).await;
            self.changed_access(hold_id, |access| access.ledger.before = before);
            self.holds.write(hold_id);
        }
        if service.starts_with("reboot:") {
            self.changed.notify_one();
        }
    }

    pub(super) async fn ended(&self, hold_id: &str, address: &str, service: &str) {
        let before = {
            let mut accesses = lock(&self.holds.accesses);
            let Some(access) = accesses.get_mut(hold_id) else { return };
            if !listens(service) {
                access.busy = access.busy.saturating_sub(1);
                access.used = Instant::now();
            }
            if !may_install(service) || self.made.has(&access.hardware_id) {
                return;
            }
            access.installing = access.installing.saturating_sub(1);
            access.ledger.before.clone()
        };
        let (Some(before), Some(after)) = (before, android::apps(address).await) else { return };
        self.changed_access(hold_id, |access| {
            access.ledger.compare(&before, &after);
            if access.installing == 0 && access.state == AccessState::Open {
                access.ledger.before = None;
            }
        });
        self.holds.write(hold_id);
    }

    /// Notes an app that `ap` is about to put on, or put on, an iPhone.
    pub(super) async fn installed(&self, hold_id: &str, app: &str, was_there: bool) {
        self.changed_access(hold_id, |access| {
            let list = if was_there && !access.ledger.installed.contains(app) { &mut access.ledger.updated } else { &mut access.ledger.installed };
            list.insert(app.to_owned());
        });
        self.holds.write(hold_id);
    }
}

struct Keeper(Arc<Phones>);

impl Keeper {
    fn hold(&self, address: &str) -> Option<String> {
        self.0.holds.open_on(&self.0.hardware_id(address)?)
    }
}

#[async_trait::async_trait]
impl Watching for Keeper {
    fn emulated(&self, serial: &str) -> bool {
        self.0.is_emulator(serial)
    }

    async fn starts(&self, serial: &str, service: &str) {
        if let Some(hold_id) = self.hold(serial) {
            self.0.starts(&hold_id, serial, service).await;
        }
    }

    async fn ended(&self, serial: &str, service: &str) {
        if let Some(hold_id) = self.hold(serial) {
            self.0.ended(&hold_id, serial, service).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Connected;
    use super::*;
    use autopilot_contracts::phones::PhoneReport;

    #[test]
    fn what_a_run_installs_is_told_from_what_was_there() {
        let apps = |pairs: &[(&str, &str)]| pairs.iter().map(|(app, files)| ((*app).to_owned(), (*files).to_owned())).collect::<BTreeMap<_, _>>();
        let mut ledger = Ledger::default();
        ledger.compare(&apps(&[("com.mine", "/1"), ("com.same", "/1")]), &apps(&[("com.mine", "/2"), ("com.same", "/1"), ("com.new", "/1")]));
        ledger.compare(&apps(&[("com.new", "/1")]), &apps(&[("com.new", "/2")]));
        assert_eq!((ledger.installed, ledger.updated), (BTreeSet::from(["com.new".into()]), BTreeSet::from(["com.mine".into()])));
    }

    #[test]
    fn an_open_shell_may_install_and_a_log_only_listens() {
        for service in ["exec:cmd package 'install-create' -r", "abb_exec:package\0install\0-S", "shell,v2,TERM=xterm,raw:pm install /data/local/tmp/a.apk", "shell:", "shell,v2,TERM=xterm:", "shell:sh /data/local/tmp/run.sh"] {
            assert!(may_install(service), "{service}");
        }
        for service in ["shell,v2,raw:input tap 1 2", "sync:", "reboot:", "shell:getprop"] {
            assert!(!may_install(service) && !listens(service), "{service}");
        }
        assert!(listens("shell,v2,raw:exec logcat") && !may_install("shell,v2,raw:exec logcat"));
    }

    fn order(open: bool) -> PhoneOrder {
        PhoneOrder { hold_id: "hold_1".into(), platform: PhonePlatform::Android, hardware_id: "SERIAL1".into(), lease_id: "lease_1".into(), open, installed: vec!["com.told".into()] }
    }

    #[tokio::test]
    async fn a_hold_that_was_closed_is_not_opened_again_and_what_it_installed_outlives_the_worker() {
        let dir = tempfile::tempdir().unwrap();
        let phones = Arc::new(Phones::new(dir.path().into()));
        phones.enter(&order(true), Ledger { installed: ["com.new".into()].into(), ..Default::default() }, AccessState::Open);
        phones.holds.write("hold_1");
        let running = lock(&phones.holds.accesses)["hold_1"].ended.clone();
        phones.take_orders(vec![order(false)]);
        assert!(running.is_cancelled(), "what still runs on the phone is cut before anything else");
        phones.open(&order(true), "SERIAL1").await;
        assert_eq!(phones.holds.report(PhonePlatform::Android, "SERIAL1").unwrap().state, AccessState::Closed);

        let restarted = Arc::new(Phones::new(dir.path().into()));
        restarted.enter_closed(&order(false)).await;
        let report = restarted.holds.report(PhonePlatform::Android, "SERIAL1").unwrap();
        assert_eq!((report.state, report.installed), (AccessState::Closed, vec!["com.new".to_owned()]));
    }

    #[tokio::test]
    async fn a_run_reaches_its_phone_again_when_the_cable_is_back() {
        let dir = tempfile::tempdir().unwrap();
        let phones = Arc::new(Phones::new(dir.path().into()));
        let report = PhoneReport { hardware_id: "SERIAL1".into(), platform: PhonePlatform::Android, physical: true, name: None, attention: None, facts: Vec::new(), access: None, address: None };
        let there = || vec![Connected { address: "SERIAL1".into(), report: report.clone() }];
        let told = |orders: Vec<PhoneOrder>| {
            phones.take_orders(orders);
            phones.follow_orders()
        };
        phones.see(&phones.android, there());
        phones.enter(&order(true), Ledger::default(), AccessState::Open);
        phones.holds.write("hold_1");

        phones.see(&phones.android, Vec::new());
        told(vec![order(true)]).await;
        assert!(phones.opened("hold_1").is_none());
        phones.see(&phones.android, there());
        told(vec![order(true)]).await;
        assert!(phones.opened("hold_1").is_some());

        phones.see(&phones.android, Vec::new());
        told(Vec::new()).await;
        assert!(phones.holds.file("hold_1").exists(), "it is on another computer, with this run's apps");
        phones.see(&phones.android, there());
        told(vec![order(true)]).await;
        assert!(phones.opened("hold_1").is_some());
    }
}
