use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sqlx::PgPool;

use crate::domain::lease_fence::Fence;

const FIRST_RETRY: Duration = Duration::from_secs(5);
const LONGEST_RETRY: Duration = Duration::from_secs(5 * 60);
/// About a quarter of an hour. Then the run ends as failed, so its workstream does not wait for good.
const ATTEMPTS: u32 = 8;

/// Whether the turn of this lease has ended here, so its completion can add nothing. A stopped turn's is stale instead.
pub async fn has_ended(db: &PgPool, runtime_id: &str, fence: &Fence<'_>) -> sqlx::Result<bool> {
    let (Some(run_id), Some(lease_id), Some(epoch)) = (fence.run_id, fence.lease_id, fence.epoch) else { return Ok(false) };
    sqlx::query_scalar(
        "select exists (select 1 from leases where id = $1 and run_id = $2 and epoch = $3 and runtime_id = $4 and status = 'completed')
             or exists (select 1 from node_turns where lease_id = $1 and id = $2 and epoch = $3 and runtime_id = $4 and status in ('completed','failed'))
             or exists (select 1 from chat_turns where lease_id = $1 and id = $2 and epoch = $3 and runtime_id = $4 and status in ('completed','failed'))",
    )
    .bind(lease_id)
    .bind(run_id)
    .bind(epoch)
    .bind(runtime_id)
    .fetch_one(db)
    .await
}

enum Attempt {
    UnderWay { failed: u32 },
    Failed { failed: u32, next: Instant },
}

/// The taken completions, by lease id, whose runs this process is ending or could not end yet.
#[derive(Default)]
pub struct Finishing(Mutex<HashMap<String, Attempt>>);

impl Finishing {
    fn attempts(&self) -> MutexGuard<'_, HashMap<String, Attempt>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Forgets the failures of runs that have ended since.
    pub fn forget_all_but(&self, lease_ids: &HashSet<&str>) {
        self.attempts().retain(|lease_id, attempt| matches!(attempt, Attempt::UnderWay { .. }) || lease_ids.contains(lease_id.as_str()));
    }

    /// `None` while another attempt is under way, or the last one failed only just.
    pub fn begin(self: &Arc<Self>, lease_id: &str) -> Option<FinishAttempt> {
        let mut attempts = self.attempts();
        let failed = match attempts.get(lease_id) {
            Some(Attempt::UnderWay { .. }) => return None,
            Some(Attempt::Failed { next, .. }) if *next > Instant::now() => return None,
            Some(Attempt::Failed { failed, .. }) => *failed,
            None => 0,
        };
        attempts.insert(lease_id.to_string(), Attempt::UnderWay { failed });
        Some(FinishAttempt { all: self.clone(), lease_id: lease_id.to_string(), done: false })
    }
}

/// One attempt to end a run. Dropped without [`FinishAttempt::done`], also by a panic, it counts as failed.
pub struct FinishAttempt {
    all: Arc<Finishing>,
    lease_id: String,
    done: bool,
}

impl FinishAttempt {
    pub fn is_last(&self) -> bool {
        matches!(self.all.attempts().get(&self.lease_id), Some(Attempt::UnderWay { failed }) if failed + 1 >= ATTEMPTS)
    }

    pub fn done(mut self) {
        self.done = true;
    }
}

impl Drop for FinishAttempt {
    fn drop(&mut self) {
        let mut attempts = self.all.attempts();
        let failed = match attempts.remove(&self.lease_id) {
            Some(Attempt::UnderWay { failed } | Attempt::Failed { failed, .. }) => failed,
            None => 0,
        };
        if !self.done {
            let next = Instant::now() + (FIRST_RETRY * 2u32.pow(failed.min(ATTEMPTS))).min(LONGEST_RETRY);
            attempts.insert(self.lease_id.clone(), Attempt::Failed { failed: failed + 1, next });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn due(finishing: &Finishing) {
        for attempt in finishing.attempts().values_mut() {
            if let Attempt::Failed { next, .. } = attempt {
                *next = Instant::now();
            }
        }
    }

    #[test]
    fn a_run_is_ended_by_one_attempt_at_a_time_and_the_last_one_is_known() {
        let finishing = Arc::new(Finishing::default());
        let first = finishing.begin("lease").unwrap();
        assert!(finishing.begin("lease").is_none(), "one is under way");
        assert!(finishing.begin("another").is_some());
        drop(first);
        assert!(finishing.begin("lease").is_none(), "it failed only just");
        for attempt in 2..=ATTEMPTS {
            due(&finishing);
            let next = finishing.begin("lease").unwrap();
            assert_eq!(next.is_last(), attempt == ATTEMPTS, "{attempt}");
        }
        due(&finishing);
        assert!(finishing.begin("lease").unwrap().is_last(), "also when the failure itself could not be stored");
        due(&finishing);
        finishing.begin("lease").unwrap().done();
        assert!(!finishing.begin("lease").unwrap().is_last(), "a run that ended starts over");
    }
}
