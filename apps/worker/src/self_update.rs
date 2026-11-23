//! Restarting for an update the worker's supervisor (`scripts/dev.mjs`)
//! prepared. The supervisor names a file; once it exists, the worker takes the
//! first moment it has no run in flight to exit with `UPDATE_EXIT_CODE`, and
//! the supervisor pulls, rebuilds and starts it again. A run is never cut short
//! for an update.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::state::Shared;

/// The exit code that asks the supervisor to update and restart the worker.
pub const UPDATE_EXIT_CODE: i32 = 75;
/// The file whose presence means an update is waiting.
pub const FILE_ENV: &str = "AUTOPILOT_WORKER_UPDATE_FILE";
pub const COMMIT_ENV: &str = "AUTOPILOT_WORKER_COMMIT";
pub const NOTE_ENV: &str = "AUTOPILOT_WORKER_UPDATE_NOTE";

const CHECK_EVERY: Duration = Duration::from_secs(15);

/// The update file the supervisor named; none when the worker runs unsupervised.
pub fn update_file() -> Option<PathBuf> {
    autopilot_worker_kit::env::raw_var(FILE_ENV).filter(|path| !path.trim().is_empty()).map(PathBuf::from)
}

/// Resolves once an update is waiting and no run is in flight.
pub async fn idle_with_update(shared: Arc<Shared>, file: PathBuf) {
    let mut announced = false;
    loop {
        tokio::time::sleep(CHECK_EVERY).await;
        if !file.exists() {
            announced = false;
            continue;
        }
        let active = shared.active.lock().unwrap_or_else(|p| p.into_inner()).len();
        if active == 0 {
            shared.log("an update is waiting and no run is in flight; exiting so the supervisor can update this worker");
            return;
        }
        if !announced {
            shared.log(&format!("an update is waiting; restarting once the {active} run(s) in flight finish"));
            announced = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_supervisor_means_no_update_file() {
        std::env::remove_var(FILE_ENV);
        assert!(update_file().is_none());
    }
}
