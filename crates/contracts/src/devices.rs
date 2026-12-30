use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use crate::computers::process_platform;
use crate::harness::{DetectedHarness, HarnessStatus};
use crate::made_devices::MadeDeviceView;
use crate::phones::{AttachedDeviceView, DeviceTemplate};
use crate::project_services::DockerCheck;
use crate::redaction::{is_secret_field, redact_secrets};
use crate::runtime_identity::RuntimeApprovalState;
use crate::view;
use crate::virtual_desktop::DesktopKind;

/// What a device is made of.
#[crate::contract(derive(Default))]
pub enum DeviceKind {
    #[default]
    Physical,
    Container,
    Vm,
    Microvm,
}

/// Who says a device has something: a check that ran on it, a person, or the template it was made from.
#[crate::contract]
pub enum FactSource {
    Probed,
    Declared,
    Template,
}

/// One thing a device has, as its worker measured it.
#[view(derive(Eq))]
pub struct DeviceFact {
    /// A dotted name, such as `toolchain.xcode`.
    pub key: String,
    /// A version or name, or `true` when having it is all there is to say.
    pub value: String,
}

/// One thing a device has, and how Autopilot knows.
#[view(derive(Eq))]
pub struct DeviceFactView {
    /// A dotted name, such as `toolchain.xcode`.
    pub key: String,
    /// A version or name, or `true` when having it is all there is to say.
    pub value: String,
    pub source: FactSource,
    /// When it was last measured or declared.
    pub checked_at: String,
}

/// A way a host can make devices, and whether it works there now.
#[view(derive(Eq))]
pub struct HostDriver {
    /// `docker`, `apple-container`, `tart` or `firecracker`.
    pub driver: String,
    pub ready: bool,
    /// Why it cannot be used and how to fix it; null when it is ready.
    pub problem: Option<String>,
}

/// The machine that offers a device.
#[view(derive(Eq))]
pub struct DeviceHostView {
    pub id: String,
    pub name: String,
    /// What the host can make devices with, as last checked; empty for a worker that does not report it.
    pub drivers: Vec<HostDriver>,
}

/// A place a harness runs. Its id is the runtime's id.
#[view(derive(Eq))]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub online: bool,
    pub last_seen: Option<String>,
    pub approval_state: RuntimeApprovalState,
    /// Null until its worker has connected once.
    pub host: Option<DeviceHostView>,
    /// Everything it has, by key. A measured fact wins over a declared one with the same key.
    pub facts: Vec<DeviceFactView>,
    /// The phones and tablets last connected to it, ready or not.
    #[contract(default)]
    pub attached: Vec<AttachedDeviceView>,
    /// The emulators and simulators Autopilot can make on it.
    #[contract(default)]
    pub makes: Vec<DeviceTemplate>,
    /// Null for a computer that its user connected.
    #[contract(default)]
    pub made: Option<MadeDeviceView>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceProbe {
    pub key: String,
    #[serde(default)]
    pub os: Vec<String>,
    #[serde(default)]
    pub after: Option<String>,
    pub run: String,
    #[serde(default, rename = "match")]
    pub pattern: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
}

impl DeviceProbe {
    pub fn runs_on(&self, os: &str) -> bool {
        self.os.is_empty() || self.os.iter().any(|known| known == os)
    }

    pub fn read(&self, output: &str) -> Option<String> {
        let found = match &self.pattern {
            Some(pattern) => {
                let groups = Regex::new(pattern).ok()?.captures(output)?;
                groups.get(1).map(|group| group.as_str().to_owned())
            }
            None => None,
        };
        Some(self.value.clone().or(found).unwrap_or_else(|| PRESENT.to_owned()))
    }
}

#[derive(Deserialize)]
struct ProbeManifest {
    probes: Vec<DeviceProbe>,
}

pub fn device_probes() -> &'static [DeviceProbe] {
    static PROBES: LazyLock<Vec<DeviceProbe>> = LazyLock::new(|| {
        serde_json::from_str::<ProbeManifest>(include_str!("../data/device-probes.json")).expect("device-probes.json parses").probes
    });
    &PROBES
}

/// The value of a fact that is only there or not.
pub const PRESENT: &str = "true";

/// The probe whose answer is the device's kind, not a fact.
pub const KIND_KEY: &str = "kind";

const MAX_KEY: usize = 80;
const MAX_VALUE: usize = 200;

static FACT_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]+(?:[._-][a-z0-9]+)*$").expect("static pattern"));
static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)+").expect("static pattern"));

/// The name a fact gives an operating system: `macos`, `windows`, `linux`.
pub fn fact_os(os: &str) -> String {
    match process_platform(os).as_str() {
        "darwin" => "macos".to_owned(),
        "win32" => "windows".to_owned(),
        other => other.to_owned(),
    }
}

pub(crate) fn fact(key: &str, value: &str) -> Option<DeviceFact> {
    let value = value.trim();
    let fits = key.len() <= MAX_KEY && FACT_KEY.is_match(key) && !value.is_empty() && value.chars().count() <= MAX_VALUE && !value.contains(char::is_control);
    fits.then(|| DeviceFact { key: key.to_owned(), value: value.to_owned() })
}

/// What a person says a device has: `key`, or `key=value`.
pub fn declared_fact(key: &str, value: Option<&str>) -> Result<DeviceFact, String> {
    let key = key.trim().to_lowercase();
    let value = value.map(str::trim).filter(|value| !value.is_empty()).unwrap_or(PRESENT);
    if key == KIND_KEY {
        return Err("Autopilot works out the kind of device itself.".into());
    }
    let fact = fact(&key, value)
        .ok_or("Name it in lowercase with dots or dashes, such as access.gcloud or net.vpn, with a value of up to 200 characters on one line.")?;
    let line = format!("{}={}", fact.key, fact.value);
    if is_secret_field(&fact.key) || redact_secrets(&line, &[]) != line {
        return Err("That looks like a secret. Say only that the access exists, for example access.gcloud=my-project; keep the secret in the vault.".into());
    }
    Ok(fact)
}

pub struct DeviceReport {
    pub kind: DeviceKind,
    pub drivers: Vec<HostDriver>,
    pub facts: Vec<DeviceFact>,
}

/// What a worker's hello says its device has. A worker that sends no `facts` still tells its system, Docker and harnesses.
pub fn device_report(hello: &Value) -> DeviceReport {
    let text = |key: &str| hello.get(key).and_then(Value::as_str).unwrap_or_default();
    let capability = |key: &str| hello.get("capabilities").and_then(|capabilities| capabilities.get(key)).cloned().unwrap_or(Value::Null);
    let mut facts: Vec<DeviceFact> = Vec::new();
    let mut kind = DeviceKind::default();
    let sent: Vec<DeviceFact> = lenient(hello.get("facts"));
    let docker: Option<DockerCheck> = serde_json::from_value(capability("docker")).ok();
    let harnesses: Vec<DetectedHarness> = lenient(Some(&capability("harnesses")));
    let harnesses = harnesses.iter().filter(|harness| harness.status == HarnessStatus::Ready).map(|harness| {
        let version = harness.version.as_deref().and_then(|version| VERSION.find(version)).map_or(PRESENT, |version| version.as_str());
        (format!("harness.{}", harness.id), version.to_owned())
    });
    let told = [("os".to_owned(), fact_os(text("os"))), ("arch".to_owned(), text("arch").to_owned())]
        .into_iter()
        .chain(docker.filter(DockerCheck::ready).map(|_| ("docker.ready".to_owned(), PRESENT.to_owned())))
        .chain(harnesses)
        .chain(sent.into_iter().map(|fact| (fact.key, fact.value)));
    for (key, value) in told {
        if key == KIND_KEY {
            kind = DeviceKind::from_wire(&value).unwrap_or_default();
        } else if let Some(fact) = fact(&key, &value).filter(|fact| facts.iter().all(|known| known.key != fact.key)) {
            facts.push(fact);
        }
    }
    DeviceReport { kind, drivers: lenient(hello.get("drivers")), facts }
}

fn lenient<T: serde::de::DeserializeOwned>(items: Option<&Value>) -> Vec<T> {
    items.and_then(Value::as_array).into_iter().flatten().filter_map(|item| serde_json::from_value(item.clone()).ok()).collect()
}

/// The kinds of desktop a worker knows how to start, whether or not its computer can right now; the worker says why it cannot.
pub fn known_desktop_kinds(drivers: &[HostDriver]) -> Vec<DesktopKind> {
    DesktopKind::ALL.into_iter().filter(|kind| drivers.iter().any(|driver| driver.driver == kind.driver().as_str())).collect()
}

/// `key=value`, or just the key of a fact that is only there or not.
pub fn fact_text(key: &str, value: &str) -> String {
    if value == PRESENT { key.to_owned() } else { format!("{key}={value}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn probe(key: &str, os: &str) -> &'static DeviceProbe {
        device_probes().iter().find(|probe| probe.key == key && probe.runs_on(os)).unwrap()
    }

    fn pairs(report: &DeviceReport) -> Vec<(&str, &str)> {
        report.facts.iter().map(|fact| (fact.key.as_str(), fact.value.as_str())).collect()
    }

    #[test]
    fn every_probe_names_a_valid_fact_a_known_system_and_a_working_pattern() {
        for probe in device_probes() {
            assert!(probe.key == KIND_KEY || fact(&probe.key, "1").is_some(), "{}", probe.key);
            assert!(probe.os.iter().all(|os| ["macos", "linux", "windows"].contains(&os.as_str())), "{probe:?}");
            assert!(probe.pattern.as_deref().is_none_or(|pattern| Regex::new(pattern).is_ok()), "{probe:?}");
            if probe.key == KIND_KEY {
                assert!(DeviceKind::from_wire(probe.value.as_deref().unwrap()).is_some(), "{probe:?}");
            }
        }
    }

    #[test]
    fn probes_read_the_versions_real_tools_print() {
        assert_eq!(probe("toolchain.xcode", "macos").read("Xcode 16.2\nBuild version 16C5032a\n").as_deref(), Some("16.2"));
        assert_eq!(probe("toolchain.rust", "linux").read("rustc 1.92.0 (ded5c06cf 2025-12-08)").as_deref(), Some("1.92.0"));
        assert_eq!(probe("toolchain.java", "linux").read("openjdk version \"21.0.5\" 2024-10-15").as_deref(), Some("21.0.5"));
        assert_eq!(probe("toolchain.android-sdk", "linux").read("Android Debug Bridge version 1.0.41\nVersion 35.0.2-12147458\n").as_deref(), Some("35.0.2"));
        assert_eq!(probe("os.version", "linux").read("NAME=\"Debian\"\nVERSION_ID=\"13\"\nID=debian\n").as_deref(), Some("13"));
        assert_eq!(probe("os.version", "windows").read("\r\nMicrosoft Windows [Version 10.0.26100.2605]\r\n").as_deref(), Some("10.0.26100.2605"));
        assert_eq!(probe("gui", "macos").read("Aqua\n").as_deref(), Some("true"));
        assert_eq!(probe("gui", "macos").read("Background\n"), None);
        assert_eq!(probe("kvm", "linux").read("").as_deref(), Some("true"));
        assert_eq!(probe("gpu.cuda", "linux").read("| Driver Version: 550.54 CUDA Version: N/A |"), None);
        assert!(!probe("toolchain.xcode", "macos").runs_on("linux"));
    }

    #[test]
    fn an_older_worker_still_tells_its_system_docker_and_harnesses() {
        let harness = |id: &str, status: &str, version: Value| {
            json!({ "id": id, "name": id, "installed": true, "status": status, "path": null, "others": [], "version": version, "adapter": null,
                    "detail": "", "homepage": "", "checkedAt": "2026-12-23T00:00:00.000Z" })
        };
        let hello = json!({
            "os": "darwin", "arch": "arm64",
            "capabilities": {
                "docker": { "installed": true, "running": true, "loopback": true, "version": "27.1", "problem": null, "checkedAt": "2026-12-23T00:00:00.000Z" },
                "harnesses": [harness("claude", "ready", json!("2.1.4 (Claude Code)")), harness("codex", "broken", Value::Null), harness("grok", "ready", Value::Null)],
            },
        });
        let report = device_report(&hello);
        assert_eq!(pairs(&report), [("os", "macos"), ("arch", "arm64"), ("docker.ready", "true"), ("harness.claude", "2.1.4"), ("harness.grok", "true")]);
        assert_eq!((report.kind, report.drivers), (DeviceKind::Physical, Vec::new()));
        assert!(device_report(&json!({})).facts.is_empty());
    }

    #[test]
    fn a_report_takes_the_kind_and_drops_what_is_no_fact() {
        let hello = json!({
            "os": "linux", "arch": "x64",
            "facts": [
                { "key": "kind", "value": "container" }, { "key": "kvm", "value": "true" }, { "key": "os", "value": "macos" },
                { "key": "Not A Key", "value": "x" }, { "key": "empty", "value": " " }, { "key": "lines", "value": "a\nb" }, "nonsense",
            ],
            "drivers": [{ "driver": "docker", "ready": true, "problem": null }, { "driver": "tart", "ready": false, "problem": "needs a Mac" }, 4],
        });
        let report = device_report(&hello);
        assert_eq!(pairs(&report), [("os", "linux"), ("arch", "x64"), ("kvm", "true")]);
        assert_eq!(report.kind, DeviceKind::Container);
        assert_eq!(report.drivers.len(), 2);
        assert_eq!(known_desktop_kinds(&report.drivers), [DesktopKind::Container, DesktopKind::MacOs]);
    }

    #[test]
    fn a_person_declares_access_but_never_a_secret() {
        let declared = declared_fact(" Access.GCloud ", Some(" proj-x ")).unwrap();
        assert_eq!(fact_text(&declared.key, &declared.value), "access.gcloud=proj-x");
        let vpn = declared_fact("net.vpn", None).unwrap();
        assert_eq!(fact_text(&vpn.key, &vpn.value), "net.vpn");
        for (key, value) in [("access gcloud", "x"), ("", "x"), ("a..b", "x"), ("kind", "vm")] {
            assert!(declared_fact(key, Some(value)).is_err(), "{key}");
        }
        assert!(declared_fact("net.vpn", Some(&"x".repeat(201))).is_err());
        for (key, value) in [("api.token", "abc"), ("access.github", "ghp_abcdefghijklmnopqrstuvwxyz0123456789")] {
            assert!(declared_fact(key, Some(value)).unwrap_err().contains("secret"), "{key}");
        }
    }
}
