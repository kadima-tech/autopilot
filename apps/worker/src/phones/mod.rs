mod android;
mod apple;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use autopilot_contracts::phones::{PhoneReport, PhonesReport};
use autopilot_contracts::worker::WorkerToControl;
use tokio::sync::Notify;

use crate::state::Shared;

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
    changed: Notify,
}

impl Phones {
    fn see(&self, place: &Mutex<Vec<Connected>>, found: Vec<Connected>) {
        let mut known = place.lock().unwrap_or_else(|p| p.into_inner());
        if *known != found {
            *known = found;
            self.changed.notify_one();
        }
    }

    fn connected(&self) -> Vec<Connected> {
        [&self.android, &self.apple].into_iter().flat_map(|place| place.lock().unwrap_or_else(|p| p.into_inner()).clone()).collect()
    }

    pub fn report(&self) -> WorkerToControl {
        WorkerToControl::PhonesReport(PhonesReport { phones: self.connected().into_iter().map(|phone| phone.report).collect() })
    }
}

/// Watches the phones on this computer for as long as the worker runs, and tells the control plane what is connected.
pub fn watch(shared: Arc<Shared>) {
    tokio::spawn(android::watch(shared.phones.clone()));
    if cfg!(target_os = "macos") {
        tokio::spawn(apple::watch(shared.phones.clone()));
    }
    tokio::spawn(async move {
        loop {
            let _ = tokio::time::timeout(REPORT_AGAIN, shared.phones.changed.notified()).await;
            if shared.connected() {
                crate::control::send(&shared, shared.phones.report());
            }
        }
    });
}
