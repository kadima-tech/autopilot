use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use autopilot_contracts::devices::{device_probes, fact_os, DeviceFact, DeviceProbe};

use crate::binaries::which_all;
use crate::command::{self, CommandOptions};
use crate::paths::{expand_home, home_dir};

const PROBE_LIMIT: Duration = Duration::from_secs(20);
const FRESH_FOR: Duration = Duration::from_secs(10 * 60);
/// A virtual machine on a slow disk reads every program for the first time after it starts.
const PATIENT_LIMIT: Duration = Duration::from_secs(120);

static PATIENT: OnceLock<()> = OnceLock::new();

/// Gives programs longer to answer, on a device that is of no use without them.
pub fn be_patient() {
    let _ = PATIENT.set(());
}

pub fn patient(limit: Duration) -> Duration {
    if PATIENT.get().is_some() { PATIENT_LIMIT } else { limit }
}

#[derive(Debug, Clone)]
pub struct Probed {
    pub facts: Vec<DeviceFact>,
    pub checked_at: String,
}

static LAST: tokio::sync::Mutex<Option<(Instant, Probed)>> = tokio::sync::Mutex::const_new(None);

/// What this computer has, measured again once the last answer is ten minutes old.
pub async fn probed() -> Probed {
    let mut last = LAST.lock().await;
    if let Some((at, probed)) = last.as_ref() {
        if at.elapsed() < FRESH_FOR {
            return probed.clone();
        }
    }
    let facts = run_probes(device_probes(), &fact_os(std::env::consts::OS)).await;
    let probed = Probed { facts, checked_at: autopilot_contracts::js::now_iso() };
    *last = Some((Instant::now(), probed.clone()));
    probed
}

pub async fn run_probes(probes: &[DeviceProbe], os: &str) -> Vec<DeviceFact> {
    let mut by_key: Vec<(&str, Vec<&DeviceProbe>)> = Vec::new();
    for probe in probes.iter().filter(|probe| probe.runs_on(os)) {
        match by_key.iter_mut().find(|(key, _)| *key == probe.key) {
            Some((_, alternatives)) => alternatives.push(probe),
            None => by_key.push((&probe.key, vec![probe])),
        }
    }
    let answers = by_key.into_iter().map(|(key, alternatives)| async move {
        for probe in alternatives {
            if let Some(value) = answer(probe).await {
                return Some(DeviceFact { key: key.to_owned(), value });
            }
        }
        None
    });
    futures::future::join_all(answers).await.into_iter().flatten().collect()
}

async fn answer(probe: &DeviceProbe) -> Option<String> {
    if let Some(after) = &probe.after {
        succeed(after).await?;
    }
    probe.read(&succeed(&probe.run).await?)
}

fn program(name: &str) -> Option<PathBuf> {
    which_all(&expand_home(name).display().to_string(), &[]).into_iter().next()
}

/// The program that answers this probe here, such as `adb` for `toolchain.android-sdk`.
pub fn probe_program(key: &str) -> Option<PathBuf> {
    let here = fact_os(std::env::consts::OS);
    device_probes().iter().filter(|probe| probe.key == key && probe.runs_on(&here)).find_map(|probe| program(probe.run.split_whitespace().next()?))
}

async fn succeed(line: &str) -> Option<String> {
    let mut words = line.split_whitespace();
    let program = program(words.next()?)?.display().to_string();
    let args: Vec<&str> = words.collect();
    let home = home_dir();
    let cwd = home.is_dir().then_some(home.as_path());
    let out = command::output(&program, &args, CommandOptions { cwd, timeout: Some(patient(PROBE_LIMIT)), ..Default::default() }).await;
    out.ok().then(|| format!("{}\n{}", out.stdout, out.stderr))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    fn probes(entries: serde_json::Value) -> Vec<DeviceProbe> {
        serde_json::from_value(entries).unwrap()
    }

    fn pairs(facts: &[DeviceFact]) -> Vec<(&str, &str)> {
        facts.iter().map(|fact| (fact.key.as_str(), fact.value.as_str())).collect()
    }

    #[tokio::test]
    async fn a_fact_is_what_the_check_found_and_nothing_when_it_fails() {
        let found = run_probes(
            &probes(json!([
                { "key": "tool.echo", "run": "echo version 4.2", "match": "version ([\\d.]+)" },
                { "key": "tool.absent", "run": "autopilot-no-such-tool --version" },
                { "key": "tool.fails", "run": "false" },
                { "key": "tool.other-output", "run": "echo nothing", "match": "version ([\\d.]+)" },
                { "key": "tool.present", "run": "true" },
                { "key": "tool.elsewhere", "os": ["plan9"], "run": "true" },
            ])),
            "linux",
        )
        .await;
        assert_eq!(pairs(&found), [("tool.echo", "4.2"), ("tool.present", "true")]);
    }

    #[tokio::test]
    async fn alternatives_are_tried_in_order_and_a_failed_condition_skips_the_check() {
        let found = run_probes(
            &probes(json!([
                { "key": "kind", "run": "false", "value": "container" },
                { "key": "kind", "run": "true", "value": "vm" },
                { "key": "kind", "run": "true", "value": "microvm" },
                { "key": "tool.guarded", "after": "false", "run": "true" },
            ])),
            "linux",
        )
        .await;
        assert_eq!(pairs(&found), [("kind", "vm")]);
    }

    #[tokio::test]
    async fn this_computers_facts_are_measured_once_and_kept() {
        let first = probed().await;
        assert!(first.facts.iter().any(|fact| fact.key == "os.version"), "{first:?}");
        assert_eq!(probed().await.checked_at, first.checked_at);
    }
}
