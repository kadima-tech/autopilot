mod android;
mod apple;
mod emulators;
mod far;
mod holds;
mod made;
mod relay;
mod runner;
mod screen;
mod simulators;
mod verbs;
mod way;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autopilot_contracts::phones::{PhonePlatform, PhoneReport, PhonesHolds, PhonesReport};
use autopilot_contracts::worker::WorkerToControl;
use tokio::sync::Notify;

use crate::state::Shared;

pub use holds::RunPhones;
pub use verbs::handle;

const REPORT_AGAIN: Duration = Duration::from_secs(60);

/// A connected phone, and the name its own tool calls it by, which changes with the way it is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Connected {
    address: String,
    report: PhoneReport,
}

#[derive(Default)]
pub struct Phones {
    android: Mutex<Vec<Connected>>,
    apple: Mutex<Vec<Connected>>,
    emulators: Mutex<HashSet<String>>,
    changed: Notify,
    holds: holds::Holds,
    made: made::Made,
}

impl Phones {
    /// `folder` keeps what runs put on their phones, and the emulators and simulators made here.
    pub fn new(folder: PathBuf) -> Phones {
        Phones { made: made::Made::new(folder.join("made")), holds: holds::Holds::new(folder), ..Phones::default() }
    }

    fn see(&self, place: &Mutex<Vec<Connected>>, found: Vec<Connected>) {
        let mut known = place.lock().unwrap_or_else(|p| p.into_inner());
        if *known != found {
            let gone: Vec<String> = known.iter().map(|phone| phone.address.clone()).filter(|address| !found.iter().any(|phone| phone.address == *address)).collect();
            *known = found;
            drop(known);
            for address in gone {
                self.holds.hide(&address);
            }
            self.changed.notify_one();
        }
    }

    fn address(&self, platform: PhonePlatform, hardware_id: &str) -> Option<String> {
        self.connected().into_iter().find(|phone| phone.report.platform == platform && phone.report.hardware_id == hardware_id).map(|phone| phone.address)
    }

    fn hardware_id(&self, address: &str) -> Option<String> {
        self.connected().into_iter().find(|phone| phone.address == address).map(|phone| phone.report.hardware_id)
    }

    fn is_emulator(&self, address: &str) -> bool {
        address.starts_with("emulator-") || self.emulators.lock().unwrap_or_else(|p| p.into_inner()).contains(address)
    }

    fn plugged_in(&self) -> Vec<Connected> {
        [&self.android, &self.apple].into_iter().flat_map(|place| place.lock().unwrap_or_else(|p| p.into_inner()).clone()).collect()
    }

    /// The phones, emulators and simulators a tool can reach now.
    fn connected(&self) -> Vec<Connected> {
        self.plugged_in().into_iter().chain(self.made.on()).collect()
    }

    fn with_access(&self, report: PhoneReport) -> PhoneReport {
        PhoneReport { access: self.holds.report(report.platform, &report.hardware_id), ..report }
    }

    pub fn report(&self) -> WorkerToControl {
        let phones = self.plugged_in().into_iter().map(|phone| phone.report).chain(self.made.reports());
        WorkerToControl::PhonesReport(PhonesReport { phones: phones.map(|phone| self.with_access(phone)).collect(), makes: self.made.makes() })
    }
}

/// Does what the control plane wants with the holds on the phones here.
pub fn follow(shared: &Arc<Shared>, orders: PhonesHolds) {
    shared.phones.take_far(orders.far);
    shared.phones.take_orders(orders.holds);
    if let Some(made) = orders.made {
        shared.phones.want(made);
    }
    let phones = shared.phones.clone();
    tokio::spawn(async move { phones.follow_orders().await });
}

/// Watches the phones on this computer for as long as the worker runs, and tells the control plane what is connected.
pub fn watch(shared: Arc<Shared>) {
    tokio::spawn(android::watch(shared.phones.clone()));
    if cfg!(target_os = "macos") {
        tokio::spawn(apple::watch(shared.phones.clone()));
    }
    tokio::spawn(made::watch(shared.phones.clone()));
    tokio::spawn(async move {
        loop {
            let _ = tokio::time::timeout(REPORT_AGAIN, shared.phones.changed.notified()).await;
            if shared.connected() {
                crate::control::send(&shared, shared.phones.report());
            }
        }
    });
}
