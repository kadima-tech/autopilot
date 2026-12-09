//! Computers: what Settings shows instead of keys (`computers.ts`).
//!
//! One machine can hold several identities (the app's device key, a worker's
//! runtime key). Settings groups them by the machine id both report, falling
//! back to the short host name for older clients.

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use crate::vault_settings::{ClientDeviceApprovalState, VaultDeviceView};
use crate::harness_credentials::VaultRecipientKind;
use crate::view;

/// What a computer does for this install.
#[crate::contract]
pub enum ComputerRole {
    App,
    Worker,
}

/// Lists default to empty so an older control plane that omits one still reads.
#[view(derive(Eq))]
pub struct ComputerView {
    /// Stable grouping key: `machine:<id>`, `host:<name>` or `key:<kind>:<id>`.
    pub id: String,
    pub name: String,
    pub host: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    #[contract(default)]
    pub roles: Vec<ComputerRole>,
    pub online: bool,
    pub last_seen: Option<String>,
    /// Pending if any key waits, approved if any key is approved, else rejected or removed.
    pub approval_state: ClientDeviceApprovalState,
    /// Harness names a worker on this computer can run right now: installed,
    /// and signed in here or through an account.
    #[contract(default)]
    pub harnesses: Vec<String>,
    /// Harnesses a worker here lacks but can install itself.
    #[contract(default)]
    pub installable: Vec<InstallableHarness>,
    /// Harnesses installed here that cannot run yet: no sign-in on this
    /// computer and no account covers them. Never in `harnesses`.
    #[contract(default)]
    pub sign_in: Vec<InstallableHarness>,
    /// Features this install offers that do not work on this computer's OS, with the reason.
    #[contract(default)]
    pub unavailable: Vec<PlatformLimit>,
    #[contract(default)]
    pub keys: Vec<VaultDeviceView>,
}

/// Something that does not work on an operating system, and why.
#[view(derive(Eq))]
pub struct PlatformLimit {
    /// Stable key the worker looks a reason up by.
    pub id: String,
    /// What Settings calls it.
    pub feature: String,
    pub reason: String,
}

/// Rust's OS names that differ from `process.platform` (`macos`, `windows`).
pub fn platform_aliases() -> &'static BTreeMap<String, String> {
    crate::constant_table!("PLATFORM_ALIASES", BTreeMap<String, String>)
}

/// `process.platform` for an OS name in either spelling: what a worker
/// reports for `std::env::consts::OS`, and the key of the tables below.
pub fn process_platform(os: &str) -> String {
    let value = os.trim();
    platform_aliases().get(value).cloned().unwrap_or_else(|| value.to_owned())
}

/// `process.arch` for this build: Node's name for `std::env::consts::ARCH`.
pub fn process_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// What Settings calls each `process.platform` a computer reports.
pub fn os_labels() -> &'static BTreeMap<String, String> {
    crate::constant_table!("OS_LABELS", BTreeMap<String, String>)
}

/// What does not work on each OS, keyed by `process.platform`; the table is
/// `PLATFORM_LIMITS` in the generated constants.
pub fn platform_limit_table() -> &'static BTreeMap<String, Vec<PlatformLimit>> {
    crate::constant_table!("PLATFORM_LIMITS", BTreeMap<String, Vec<PlatformLimit>>)
}

/// `Windows` for `win32`; an unknown platform is shown as reported.
pub fn os_label(os: Option<&str>) -> Option<String> {
    let value = process_platform(os.unwrap_or_default());
    if value.is_empty() {
        return None;
    }
    Some(os_labels().get(&value).cloned().unwrap_or(value))
}

/// The limits of a `process.platform`; none for an unknown or absent one.
pub fn platform_limits(os: Option<&str>) -> Vec<PlatformLimit> {
    platform_limit_table().get(&process_platform(os.unwrap_or_default())).cloned().unwrap_or_default()
}

/// The reason one feature does not work on `os`, when it does not.
pub fn platform_limit_reason(os: &str, id: &str) -> Option<String> {
    platform_limit_table().get(&process_platform(os)).and_then(|limits| limits.iter().find(|limit| limit.id == id)).map(|limit| limit.reason.clone())
}

#[view(derive(Eq))]
pub struct InstallableHarness {
    pub harness_id: String,
    pub name: String,
    /// The worker that would install it.
    pub runtime_id: String,
}

#[view(derive(Eq))]
pub struct InstallableHarnessRef {
    pub harness_id: String,
    pub name: String,
}

/// What one runtime reported about its harnesses, reduced for Settings.
#[view(derive(Eq))]
pub struct RuntimeHarnessSummary {
    pub ready: Vec<String>,
    pub installable: Vec<InstallableHarnessRef>,
    /// Installed but signed in neither here nor through an account.
    #[contract(optional)]
    pub sign_in: Option<Vec<InstallableHarnessRef>>,
}

/// Version prefix so the derivation can change without colliding with old ids.
const MACHINE_ID_DOMAIN: &str = "autopilot-machine-v1:";

/// `mach_` + the first 20 hex digits of SHA-256 over the normalised raw OS id
/// (macOS `IOPlatformUUID`, Windows `MachineGuid`, Linux `/etc/machine-id`). The raw id never leaves
/// the machine.
pub fn machine_id_from_raw(raw: &str) -> Option<String> {
    let normalized = raw.trim().to_lowercase();
    if normalized.is_empty() {
        return None;
    }
    let digest = Sha256::digest(format!("{MACHINE_ID_DOMAIN}{normalized}").as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Some(format!("mach_{}", &hex[..20]))
}

/// `Sams-MacBook-Pro-2.home` and `sams-macbook-pro-2.local` are one host.
pub fn short_host_name(host: Option<&str>) -> Option<String> {
    let value = host.unwrap_or_default().trim().to_lowercase();
    if value.is_empty() || value == "localhost" {
        return None;
    }
    value.split('.').next().filter(|part| !part.is_empty()).map(str::to_string)
}

/// Names a worker or app chose for itself rather than a person.
fn generated_name(name: &str, key: &VaultDeviceView) -> bool {
    let value = name.trim();
    value.is_empty() || value == key.id || value == "This device" || value.to_lowercase().starts_with("runtime-")
}

fn computer_key(key: &VaultDeviceView) -> String {
    if let Some(machine) = &key.machine_id {
        return format!("machine:{machine}");
    }
    if let Some(host) = short_host_name(key.host.as_deref()) {
        return format!("host:{host}");
    }
    format!("key:{}:{}", key.kind.as_str(), key.id)
}

fn summary_state(keys: &[VaultDeviceView]) -> ClientDeviceApprovalState {
    for state in [ClientDeviceApprovalState::Pending, ClientDeviceApprovalState::Approved, ClientDeviceApprovalState::Rejected] {
        if keys.iter().any(|key| key.approval_state == state) {
            return state;
        }
    }
    ClientDeviceApprovalState::Removed
}

/// Group keys into computers. A key without a machine id joins a computer
/// that has one when their short host names match. Workers come first, then
/// computers by name.
pub fn group_computers(keys: &[VaultDeviceView], harnesses_by_runtime: &BTreeMap<String, RuntimeHarnessSummary>) -> Vec<ComputerView> {
    let mut machine_by_host = BTreeMap::new();
    for key in keys {
        if let (Some(machine), Some(host)) = (&key.machine_id, short_host_name(key.host.as_deref())) {
            machine_by_host.insert(host, format!("machine:{machine}"));
        }
    }
    // Insertion order matters: groups keep the order their first key appeared.
    let mut groups: Vec<(String, Vec<VaultDeviceView>)> = Vec::new();
    for key in keys {
        let mut id = computer_key(key);
        if key.machine_id.is_none() {
            if let Some(machine) = short_host_name(key.host.as_deref()).and_then(|host| machine_by_host.get(&host)) {
                id = machine.clone();
            }
        }
        match groups.iter_mut().find(|(group, _)| *group == id) {
            Some((_, members)) => members.push(key.clone()),
            None => groups.push((id, vec![key.clone()])),
        }
    }

    let mut computers: Vec<ComputerView> = groups
        .into_iter()
        .map(|(id, members)| {
            let runtimes: Vec<_> = members.iter().filter(|key| key.kind == VaultRecipientKind::Runtime).collect();
            let apps: Vec<_> = members.iter().filter(|key| key.kind == VaultRecipientKind::Device).collect();
            let chosen = runtimes.iter().chain(apps.iter()).find(|key| !generated_name(&key.name, key));
            let any_host = members.iter().find_map(|key| key.host.clone().filter(|host| !host.is_empty()));
            let name = chosen
                .map(|key| key.name.trim().to_string())
                .filter(|name| !name.is_empty())
                .or_else(|| short_host_name(any_host.as_deref()))
                .or_else(|| Some(members[0].name.clone()).filter(|name| !name.is_empty()))
                .unwrap_or_else(|| id.clone());
            let describe = members.iter().find(|key| key.os.as_deref().is_some_and(|os| !os.is_empty())).unwrap_or(&members[0]);
            // A removed or rejected worker key takes no work, so it offers nothing.
            let working: Vec<_> = runtimes
                .iter()
                .filter(|key| matches!(key.approval_state, ClientDeviceApprovalState::Approved | ClientDeviceApprovalState::Pending))
                .collect();
            let mut harnesses: Vec<String> = Vec::new();
            for key in &working {
                for name in harnesses_by_runtime.get(&key.id).map(|summary| summary.ready.as_slice()).unwrap_or_default() {
                    if !harnesses.contains(name) {
                        harnesses.push(name.clone());
                    }
                }
            }
            harnesses.sort_by(|a, b| crate::js::locale_compare(a, b));
            let per_runtime = |pick: fn(&RuntimeHarnessSummary) -> &[InstallableHarnessRef]| {
                let mut out: Vec<InstallableHarness> = Vec::new();
                for key in &working {
                    for harness in harnesses_by_runtime.get(&key.id).map(pick).unwrap_or_default() {
                        if harnesses.contains(&harness.name) || out.iter().any(|item| item.harness_id == harness.harness_id) {
                            continue;
                        }
                        out.push(InstallableHarness { harness_id: harness.harness_id.clone(), name: harness.name.clone(), runtime_id: key.id.clone() });
                    }
                }
                out
            };
            let sign_in = per_runtime(|summary| summary.sign_in.as_deref().unwrap_or_default());
            let installable: Vec<InstallableHarness> = per_runtime(|summary| summary.installable.as_slice())
                .into_iter()
                .filter(|harness| !sign_in.iter().any(|item| item.harness_id == harness.harness_id))
                .collect();
            let mut roles = Vec::new();
            if !runtimes.is_empty() {
                roles.push(ComputerRole::Worker);
            }
            if !apps.is_empty() {
                roles.push(ComputerRole::App);
            }
            ComputerView {
                id,
                name,
                host: any_host,
                os: describe.os.clone(),
                arch: describe.arch.clone(),
                roles,
                online: members.iter().any(|key| key.online),
                last_seen: members.iter().filter_map(|key| key.last_seen.clone()).filter(|seen| !seen.is_empty()).max(),
                approval_state: summary_state(&members),
                harnesses,
                installable,
                sign_in,
                unavailable: platform_limits(describe.os.as_deref()),
                keys: members,
            }
        })
        .collect();
    computers.sort_by(|a, b| {
        let worker = |computer: &ComputerView| computer.roles.contains(&ComputerRole::Worker);
        worker(b).cmp(&worker(a)).then_with(|| crate::js::locale_compare(&a.name, &b.name))
    });
    computers
}

/// How many agents a computer runs at once when nothing says otherwise.
pub const DEFAULT_AGENTS_PER_COMPUTER: i64 = 4;
/// The most a computer may be set to run at once.
pub const MAX_AGENTS_PER_COMPUTER: i64 = 64;

/// How many agents a computer runs at once: the limit set for it in the app,
/// else what its worker asks for, else the deployment's default, else
/// [`DEFAULT_AGENTS_PER_COMPUTER`]. There is no limit per account or harness.
pub fn agents_per_computer(setting: Option<&serde_json::Value>, capabilities: Option<&serde_json::Value>, deployment_default: Option<&serde_json::Value>) -> i64 {
    let whole = |value: Option<&serde_json::Value>| {
        let value = value.filter(|value| !value.is_null() && value.as_str() != Some(""))?;
        let number = crate::schema::js_to_number(Some(value));
        (number.is_finite() && number > 0.0).then(|| (number.floor() as i64).min(MAX_AGENTS_PER_COMPUTER))
    };
    let advertised = capabilities.and_then(|capabilities| capabilities.as_object()).and_then(|capabilities| capabilities.get("maxConcurrent"));
    whole(setting).or_else(|| whole(advertised)).or_else(|| whole(deployment_default)).unwrap_or(DEFAULT_AGENTS_PER_COMPUTER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_computer_names_its_os_and_what_does_not_work_there() {
        assert_eq!(os_label(Some("win32")).as_deref(), Some("Windows"));
        assert_eq!(os_label(Some("darwin")).as_deref(), Some("macOS"));
        assert_eq!(os_label(Some("macos")).as_deref(), Some("macOS"));
        assert_eq!(process_platform("windows"), "win32");
        assert_eq!(process_platform("linux"), "linux");
        assert_eq!(platform_limits(Some("windows")).len(), 2);
        assert_eq!(os_label(Some("freebsd")).as_deref(), Some("freebsd"));
        assert_eq!(os_label(Some(" ")), None);
        let ids: Vec<String> = platform_limits(Some("win32")).into_iter().map(|limit| limit.id).collect();
        assert_eq!(ids, ["workspace-encryption", "openshell"]);
        assert!(platform_limit_reason("win32", "openshell").is_some_and(|reason| reason.contains("no Windows build")));
        assert!(platform_limits(Some("darwin")).is_empty());
        assert_eq!(platform_limit_reason("darwin", "openshell"), None);
    }

    #[test]
    fn machine_ids_match_the_contract_vector() {
        // Same vector as `machine_id_from_raw` in apps/native/shared/src/machine.rs.
        let raw = "6F1C2A5E-0B9D-4C8E-9F3A-2D7E1B4C5A60";
        assert_eq!(machine_id_from_raw(raw).as_deref(), Some("mach_822afc3128d4558f09f2"));
        assert_eq!(machine_id_from_raw(&format!(" {}\n", raw.to_lowercase())).as_deref(), Some("mach_822afc3128d4558f09f2"));
        assert_eq!(machine_id_from_raw("   "), None);
        assert_eq!(short_host_name(Some("Sams-MacBook-Pro-2.home")), Some("sams-macbook-pro-2".into()));
        assert_eq!(short_host_name(Some("sams-macbook-pro-2.local")), Some("sams-macbook-pro-2".into()));
        assert_eq!(short_host_name(Some("localhost")), None);
        assert_eq!(short_host_name(None), None);
    }

    #[test]
    fn a_harness_signed_in_nowhere_is_offered_a_sign_in_not_an_install() {
        let key = key(serde_json::json!({ "id": "rt_mac_studio", "name": "Mac Studio", "machineId": "mach_b", "online": true }));
        let grok = || InstallableHarnessRef { harness_id: "grok".into(), name: "Grok Build".into() };
        let summary = RuntimeHarnessSummary { ready: vec!["Claude Code".into()], installable: vec![grok()], sign_in: Some(vec![grok()]) };
        let computers = group_computers(&[key], &BTreeMap::from([("rt_mac_studio".to_owned(), summary)]));
        assert_eq!(computers[0].harnesses, ["Claude Code"]);
        assert_eq!(computers[0].sign_in, [InstallableHarness { harness_id: "grok".into(), name: "Grok Build".into(), runtime_id: "rt_mac_studio".into() }]);
        assert!(computers[0].installable.is_empty());
    }

    #[test]
    fn agents_per_computer_prefers_the_setting_then_the_worker() {
        use serde_json::json;
        assert_eq!(agents_per_computer(Some(&json!(8)), Some(&json!({ "maxConcurrent": 2 })), None), 8);
        assert_eq!(agents_per_computer(None, Some(&json!({ "maxConcurrent": "3.7" })), None), 3);
        assert_eq!(agents_per_computer(Some(&json!("")), None, Some(&json!(500))), 64);
        assert_eq!(agents_per_computer(Some(&json!(0)), None, None), DEFAULT_AGENTS_PER_COMPUTER);
    }

    /// A vault key with defaults, overridden by `overrides`.
    fn key(overrides: serde_json::Value) -> VaultDeviceView {
        let mut value = serde_json::json!({
            "kind": "runtime", "id": "rt_x", "name": "x", "host": null, "os": "darwin", "arch": "arm64",
            "machineId": null, "publicKey": null, "fingerprint": null, "approvalState": "approved", "approvedBy": null,
            "approvedAt": null, "removedAt": null, "online": false, "lastSeen": null, "createdAt": "2026-11-15T00:00:00.000Z", "wrapped": false
        });
        value.as_object_mut().unwrap().extend(overrides.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    fn group(keys: Vec<serde_json::Value>) -> Vec<ComputerView> {
        group_computers(&keys.into_iter().map(key).collect::<Vec<_>>(), &BTreeMap::new())
    }

    #[test]
    fn the_app_and_the_worker_on_one_machine_are_one_computer_named_by_the_person() {
        use serde_json::json;
        let keys = [
            key(json!({ "id": "rt_local", "name": "runtime-sams-macbook-pro-2.home", "host": "sams-macbook-pro-2.home", "machineId": "mach_a", "online": true, "lastSeen": "2026-11-15T10:00:00.000Z" })),
            key(json!({ "kind": "device", "id": "cdev_1", "name": "Sam's MacBook Pro", "host": "Sams-MacBook-Pro-2.local", "machineId": "mach_a", "approvalState": "pending", "lastSeen": "2026-11-15T11:00:00.000Z" })),
            key(json!({ "id": "rt_mac_studio", "name": "Mac Studio", "host": "macstudistartor.home", "machineId": "mach_b", "online": true })),
        ];
        let summary = |ready: &[&str], installable: Vec<InstallableHarnessRef>| RuntimeHarnessSummary { ready: ready.iter().map(|name| name.to_string()).collect(), installable, sign_in: None };
        let harnesses = BTreeMap::from([
            ("rt_local".to_owned(), summary(&["Codex CLI", "Claude Code"], vec![])),
            ("rt_mac_studio".to_owned(), summary(&["Claude Code"], vec![InstallableHarnessRef { harness_id: "codex".into(), name: "Codex CLI".into() }])),
        ]);
        let computers = group_computers(&keys, &harnesses);
        let shape: Vec<(String, Vec<ComputerRole>, usize)> = computers.iter().map(|computer| (computer.name.clone(), computer.roles.clone(), computer.keys.len())).collect();
        assert_eq!(shape, vec![("Mac Studio".into(), vec![ComputerRole::Worker], 1), ("Sam's MacBook Pro".into(), vec![ComputerRole::Worker, ComputerRole::App], 2)]);
        let macbook = &computers[1];
        assert_eq!(macbook.id, "machine:mach_a");
        assert_eq!(macbook.approval_state, ClientDeviceApprovalState::Pending, "a key waiting for approval puts the whole computer in front of the user");
        assert!(macbook.online);
        assert_eq!(macbook.last_seen.as_deref(), Some("2026-11-15T11:00:00.000Z"));
        assert_eq!(macbook.harnesses, ["Claude Code", "Codex CLI"]);
        assert!(macbook.installable.is_empty());
        assert_eq!(computers[0].installable, [InstallableHarness { harness_id: "codex".into(), name: "Codex CLI".into(), runtime_id: "rt_mac_studio".into() }]);
        let windows = group(vec![json!({ "id": "rt_pc", "name": "Gaming PC", "os": "win32", "machineId": "mach_w" })]);
        assert!(windows[0].unavailable.iter().all(|limit| limit.reason.len() > 20));
        assert!(group(vec![json!({ "os": "darwin" })])[0].unavailable.is_empty());
    }

    #[test]
    fn keys_join_by_host_name_without_a_machine_id_and_stay_apart_without_either() {
        use serde_json::json;
        let joined = group(vec![
            json!({ "id": "rt_local", "name": "runtime-sams-macbook-pro-2.home", "host": "sams-macbook-pro-2.home", "machineId": "mach_a" }),
            json!({ "kind": "device", "id": "cdev_1", "name": "This device", "host": "Sams-MacBook-Pro-2.local" }),
        ]);
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0].id, "machine:mach_a");
        assert_eq!(joined[0].name, "sams-macbook-pro-2", "generated names fall back to the host");
        let apart = group(vec![json!({ "kind": "device", "id": "cdev_1", "name": "This device" }), json!({ "kind": "device", "id": "cdev_2", "name": "This device" })]);
        assert_eq!(apart.iter().map(|computer| computer.id.as_str()).collect::<Vec<_>>(), ["key:device:cdev_1", "key:device:cdev_2"]);
    }

    #[test]
    fn a_computer_with_every_key_removed_reads_removed_and_any_approved_key_reads_approved() {
        use serde_json::json;
        assert_eq!(group(vec![json!({ "approvalState": "removed" })])[0].approval_state, ClientDeviceApprovalState::Removed);
        let mixed = group(vec![
            json!({ "id": "a", "machineId": "m", "approvalState": "removed" }),
            json!({ "id": "b", "kind": "device", "machineId": "m", "approvalState": "approved" }),
        ]);
        assert_eq!(mixed[0].approval_state, ClientDeviceApprovalState::Approved);
    }

    #[test]
    fn agents_per_computer_falls_back_to_the_deployment_then_the_default_and_is_capped() {
        use serde_json::json;
        assert_eq!(agents_per_computer(None, Some(&json!({})), None), DEFAULT_AGENTS_PER_COMPUTER);
        assert_eq!(agents_per_computer(None, Some(&json!({})), Some(&json!("6"))), 6, "the deployment's default applies when the worker asks for nothing");
        assert_eq!(agents_per_computer(None, Some(&json!({ "maxConcurrent": 2 })), Some(&json!("6"))), 2);
        assert_eq!(agents_per_computer(Some(&json!(12)), Some(&json!({ "maxConcurrent": 2 })), Some(&json!("6"))), 12);
        assert_eq!(agents_per_computer(Some(&json!(0)), Some(&json!({ "maxConcurrent": 0 })), Some(&json!(""))), DEFAULT_AGENTS_PER_COMPUTER);
        assert_eq!(agents_per_computer(Some(&json!(10_000)), None, None), MAX_AGENTS_PER_COMPUTER);
    }
}
