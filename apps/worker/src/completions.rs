use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::state::Shared;

const REPEAT_AFTER: Duration = Duration::from_secs(5);

struct Kept {
    run_id: String,
    message: Value,
    sent: Option<Instant>,
}

/// How this worker's turns ended, by lease id. Each is kept, and sent again, until the control plane has it.
#[derive(Default)]
pub struct Completions(Mutex<BTreeMap<String, Kept>>);

impl Completions {
    fn kept(&self) -> MutexGuard<'_, BTreeMap<String, Kept>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn keep(&self, lease_id: &str, run_id: &str, message: Value) {
        self.kept().insert(lease_id.to_owned(), Kept { run_id: run_id.to_owned(), message, sent: None });
    }

    /// Forgets a completion that the control plane has, or wants no more. Without a lease id, those of the whole run.
    pub fn settle(&self, run_id: &str, lease_id: Option<&str>) {
        self.kept().retain(|id, kept| kept.run_id != run_id || lease_id.is_some_and(|lease_id| lease_id != id));
    }

    pub fn count(&self) -> usize {
        self.kept().len()
    }

    /// The lease and the run of each.
    pub fn turns(&self) -> Vec<(String, String)> {
        self.kept().iter().map(|(lease_id, kept)| (lease_id.clone(), kept.run_id.clone())).collect()
    }

    fn send(&self, shared: &Shared, due: impl Fn(&Kept) -> bool) {
        for kept in self.kept().values_mut().filter(|kept| due(kept)) {
            if shared.send(kept.message.clone()) {
                kept.sent = Some(Instant::now());
            }
        }
    }

    pub fn send_new(&self, shared: &Shared) {
        self.send(shared, |kept| kept.sent.is_none());
    }

    pub fn send_all(&self, shared: &Shared) {
        self.send(shared, |_| true);
    }

    fn send_unanswered(&self, shared: &Shared, waited: Duration) {
        self.send(shared, |kept| kept.sent.is_none_or(|sent| sent.elapsed() >= waited));
    }
}

pub async fn repeat(shared: Arc<Shared>) {
    loop {
        tokio::time::sleep(REPEAT_AFTER).await;
        shared.completions.send_unanswered(&shared, REPEAT_AFTER);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_unanswered_completion_is_sent_again_and_a_settled_one_is_not() {
        let root = tempfile::tempdir().unwrap();
        let (shared, mut outbox) = Shared::for_test(root.path().into());
        let mut sent = || std::iter::from_fn(|| outbox.try_recv().ok()).count();
        let completions = &shared.completions;
        completions.keep("lease_1", "run_1", json!({ "n": 1 }));
        completions.keep("lease_2", "run_1", json!({ "n": 2 }));
        completions.send_new(&shared);
        completions.send_new(&shared);
        assert_eq!(sent(), 2);
        completions.send_unanswered(&shared, Duration::from_secs(3600));
        assert_eq!(sent(), 0, "the answer may still be on its way");
        completions.send_unanswered(&shared, Duration::ZERO);
        assert_eq!(sent(), 2);

        completions.settle("run_2", None);
        completions.settle("run_1", Some("lease_1"));
        assert_eq!(completions.turns(), [("lease_2".to_owned(), "run_1".to_owned())]);
        completions.settle("run_1", None);
        completions.send_all(&shared);
        assert_eq!((sent(), completions.count()), (0, 0));
    }
}
