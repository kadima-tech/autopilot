//! Snapshot polling for the native attention surfaces.
//!
//! The control plane's snapshot is polled from the Rust shell rather than from
//! the webview so notifications and the tray keep working while the window is
//! hidden or still loading.

use crate::attention::{
    collect_attentions, diff_attention, AttentionChange, AttentionRecord, Snapshot,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub trait SnapshotSource {
    fn fetch(&self) -> Result<Snapshot, String>;
}

impl<F> SnapshotSource for F
where
    F: Fn() -> Result<Snapshot, String>,
{
    fn fetch(&self) -> Result<Snapshot, String> {
        self()
    }
}

#[derive(Debug, Default)]
pub struct PollOutcome {
    pub change: Option<AttentionChange>,
    pub error: Option<String>,
}

/// A monitor that keeps its previous set across polls.
///
/// Keeping the comparison in a struct (rather than in the poll loop) is what
/// lets the "baseline, no duplicate notification, keep state across an outage"
/// rules be tested with a plain closure.
pub struct Monitor<S: SnapshotSource> {
    source: S,
    previous: Option<Vec<AttentionRecord>>,
    last_error: Option<String>,
}

impl<S: SnapshotSource> Monitor<S> {
    pub fn new(source: S) -> Self {
        Self {
            source,
            previous: None,
            last_error: None,
        }
    }

    pub fn previous(&self) -> Option<&[AttentionRecord]> {
        self.previous.as_deref()
    }

    pub fn poll(&mut self) -> PollOutcome {
        match self.source.fetch() {
            Ok(snapshot) => {
                let current = collect_attentions(&snapshot);
                let change = diff_attention(self.previous.as_deref(), current.clone());
                self.previous = Some(current);
                self.last_error = None;
                PollOutcome {
                    change: Some(change),
                    error: None,
                }
            }
            Err(error) => {
                // A network blip must not look like "everything resolved": keep
                // the previous set, and report a repeated failure only once.
                if self.last_error.as_deref() == Some(error.as_str()) {
                    PollOutcome::default()
                } else {
                    self.last_error = Some(error.clone());
                    PollOutcome {
                        change: None,
                        error: Some(error),
                    }
                }
            }
        }
    }
}

/// Reads `/api/snapshot` from the control plane.
pub struct HttpSnapshotSource {
    base_url: String,
    agent: ureq::Agent,
    token: Option<String>,
}

impl HttpSnapshotSource {
    pub fn new(base_url: impl Into<String>, token: Option<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(5))
                .build(),
            token: token.filter(|value| !value.trim().is_empty()),
        }
    }

    pub fn authorization(&self) -> Option<String> {
        self.token
            .as_ref()
            .map(|token| format!("Bearer {}", token.trim()))
    }
}

impl SnapshotSource for HttpSnapshotSource {
    fn fetch(&self) -> Result<Snapshot, String> {
        let url = format!("{}/api/snapshot", self.base_url);
        let mut request = self.agent.get(&url);
        if let Some(value) = self.authorization() {
            request = request.set("Authorization", &value);
        }
        match request.call() {
            Ok(response) => response
                .into_json::<Snapshot>()
                .map_err(|error| format!("snapshot was not valid JSON: {error}")),
            Err(ureq::Error::Status(status, _)) => {
                Err(format!("snapshot request failed with HTTP {status}"))
            }
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Poll until `stop` is set, invoking `on_poll` for each completed pass.
///
/// The first poll runs immediately so the tray reflects reality as soon as the
/// backend is healthy; the interval is a floor, not a schedule.
pub fn spawn_poller<F>(
    source: HttpSnapshotSource,
    interval: Duration,
    stop: Arc<AtomicBool>,
    mut on_poll: F,
) -> thread::JoinHandle<()>
where
    F: FnMut(PollOutcome) + Send + 'static,
{
    thread::spawn(move || {
        let mut monitor = Monitor::new(source);
        while !stop.load(Ordering::Relaxed) {
            let outcome = monitor.poll();
            on_poll(outcome);
            // Sleep in short slices so quitting does not wait a whole interval.
            let deadline = std::time::Instant::now() + interval;
            while !stop.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
                thread::sleep(Duration::from_millis(100));
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn snapshot(extra: bool) -> Snapshot {
        let mut attentions = vec![json!({
            "id": "att_1",
            "workstreamId": "ws_1",
            "dedupeKey": "approval:ap_1",
            "kind": "approval",
            "severity": "normal",
            "title": "Approve execution",
            "detail": "High risk",
            "action": "approve",
            "createdAt": "2026-01-01T00:00:00.000Z"
        })];
        if extra {
            attentions.push(json!({
                "id": "att_2",
                "workstreamId": "ws_1",
                "dedupeKey": "run-failed:run_1",
                "kind": "failure",
                "severity": "urgent",
                "title": "Run failed",
                "detail": "tests failed",
                "action": "retry",
                "createdAt": "2026-01-01T00:01:00.000Z"
            }));
        }
        serde_json::from_value(json!({
            "workstreams": [{ "id": "ws_1", "title": "Notes API", "attentions": attentions }]
        }))
        .expect("snapshot")
    }

    #[test]
    fn a_configured_token_becomes_a_bearer_header() {
        let source =
            HttpSnapshotSource::new("https://autopilot.example/", Some(" secret ".to_owned()));
        assert_eq!(source.authorization().as_deref(), Some("Bearer secret"));
        assert_eq!(
            HttpSnapshotSource::new("http://127.0.0.1:3001", Some(String::new())).authorization(),
            None
        );
        assert_eq!(
            HttpSnapshotSource::new("http://127.0.0.1:3001", None).authorization(),
            None
        );
    }

    #[test]
    fn first_poll_is_a_baseline_then_only_additions_are_reported() {
        let extra = Rc::new(RefCell::new(false));
        let flag = extra.clone();
        let mut monitor = Monitor::new(move || Ok(snapshot(*flag.borrow())));

        let first = monitor.poll();
        let change = first.change.expect("first change");
        assert!(!change.initialized);
        assert!(change.added.is_empty());

        *extra.borrow_mut() = true;
        let second = monitor.poll();
        let change = second.change.expect("second change");
        assert!(change.initialized);
        assert_eq!(
            change
                .added
                .iter()
                .map(|item| item.key.as_str())
                .collect::<Vec<_>>(),
            vec!["ws_1:run-failed:run_1"]
        );
    }

    #[test]
    fn failed_poll_keeps_previous_set_instead_of_clearing_it() {
        let fail = Rc::new(RefCell::new(false));
        let flag = fail.clone();
        let mut monitor = Monitor::new(move || {
            if *flag.borrow() {
                Err("offline".to_owned())
            } else {
                Ok(snapshot(false))
            }
        });

        assert!(monitor.poll().change.is_some());
        *fail.borrow_mut() = true;
        let failed = monitor.poll();
        assert_eq!(failed.error.as_deref(), Some("offline"));
        assert!(failed.change.is_none());

        *fail.borrow_mut() = false;
        let recovered = monitor.poll();
        let change = recovered.change.expect("recovered change");
        assert!(change.initialized);
        assert!(change.added.is_empty());
    }

    #[test]
    fn a_lower_level_failure_is_reported_once() {
        let mut monitor = Monitor::new(|| Err("connection refused".to_owned()));
        let first = monitor.poll();
        assert_eq!(first.error.as_deref(), Some("connection refused"));
        let second = monitor.poll();
        assert!(second.error.is_none());
    }
}
