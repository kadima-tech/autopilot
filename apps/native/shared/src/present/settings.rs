use crate::harness_credentials::{
    ComputerView, HarnessCredentialView, VaultAuditEntry, VaultDeviceView,
};
use crate::present::{plural, relative_time};
use autopilot_contracts::computers::os_label;
use autopilot_contracts::devices::{fact_text, DeviceView, FactSource};
use autopilot_contracts::made_devices::{Driver, MadeDeviceView, MadeState};
use autopilot_contracts::phones::{AttachedDeviceView, PhonePermission, PhoneState};
use crate::runtime_identity::RuntimeApprovalState;

pub fn profiles_label(profiles: &[crate::harness_credentials::CredentialProfileRef]) -> String {
    if profiles.is_empty() {
        "No profile".to_owned()
    } else {
        profiles
            .iter()
            .map(|profile| profile.name.clone())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

pub fn credential_profiles_line(
    profiles: &[crate::harness_credentials::CredentialProfileRef],
) -> String {
    match profiles.len() {
        0 => "Not attached to a profile".to_owned(),
        1 => format!("Used by {}", profiles[0].name),
        count => format!(
            "Used by {} and {} other profile{}",
            profiles[0].name,
            count - 1,
            plural(count - 1)
        ),
    }
}

pub fn credential_used_line(credential: &HarnessCredentialView, now: i64) -> String {
    match credential.last_used_at.as_deref() {
        Some(at) if !at.is_empty() => format!("Last used {}", relative_time(at, now)),
        _ => "Never used".to_owned(),
    }
}

pub fn credential_created_line(credential: &HarnessCredentialView, now: i64) -> String {
    format!("Created {}", relative_time(&credential.created_at, now))
}

pub const WRITE_ONLY_HINT: &str =
    "A stored value can never be read back. Replacing it re-encrypts it once; the next lease on every approved device uses the new value, while runs already in flight finish on the old one.";

pub fn replace_credential_hint(profile: &str, env_var: &str) -> String {
    format!(
        "Replacing the value for {profile} re-encrypts it once and delivers it to every approved device from its next lease. {env_var} already handed to an in-flight run stays with that run."
    )
}

pub fn device_kind_label(device: &VaultDeviceView) -> &'static str {
    if device.kind == crate::harness_credentials::VaultRecipientKind::Device {
        "Client device"
    } else {
        "Runtime"
    }
}

pub fn device_approval_label(device: &VaultDeviceView) -> &'static str {
    device.approval_state.label()
}

pub fn device_detail(device: &VaultDeviceView, now: i64) -> String {
    let mut parts = Vec::new();
    if let Some(os) = os_label(device.os.as_deref()) {
        parts.push(os);
    }
    if let Some(arch) = device.arch.as_deref().filter(|value| !value.is_empty()) {
        parts.push(arch.to_owned());
    }
    if let Some(host) = device.host.as_deref().filter(|value| !value.is_empty()) {
        parts.push(host.to_owned());
    }
    if device.online {
        parts.push("online".to_owned());
    } else if let Some(last) = device
        .last_seen
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        parts.push(format!("seen {}", relative_time(last, now)));
    } else {
        parts.push("never seen".to_owned());
    }
    parts.join(" · ")
}

pub fn device_fingerprint(device: &VaultDeviceView) -> &str {
    device
        .fingerprint
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or("No key presented")
}

pub fn device_approval_line(device: &VaultDeviceView, now: i64) -> String {
    let state = device.approval_state;
    match state {
        RuntimeApprovalState::Approved => match device.approved_at.as_deref() {
            Some(at) if !at.is_empty() => {
                let by = device.approved_by.as_deref().unwrap_or("operator");
                format!("Approved by {by} {}", relative_time(at, now))
            }
            _ => "Approved".to_owned(),
        },
        RuntimeApprovalState::Pending => "Waiting for approval; receives no vault key".to_owned(),
        RuntimeApprovalState::Rejected => "Rejected; receives no vault key".to_owned(),
        RuntimeApprovalState::Removed => "Revoked; its wrapped vault key was deleted".to_owned(),
    }
}

pub fn device_vault_label(device: &VaultDeviceView) -> String {
    if device.wrapped {
        "Vault key wrapped".to_owned()
    } else if device.public_key.is_none() {
        "No device key yet".to_owned()
    } else if device.approval_state != RuntimeApprovalState::Approved {
        "Not shared until approved".to_owned()
    } else {
        "Vault key not wrapped".to_owned()
    }
}

pub fn computer_roles_label(computer: &ComputerView) -> &'static str {
    let worker = computer
        .roles
        .contains(&crate::harness_credentials::ComputerRole::Worker);
    let app = computer
        .roles
        .contains(&crate::harness_credentials::ComputerRole::App);
    match (app, worker) {
        (true, true) => "App and worker",
        (false, true) => "Worker",
        _ => "App",
    }
}

pub fn computer_detail(computer: &ComputerView, now: i64) -> String {
    let mut parts: Vec<String> = [
        os_label(computer.os.as_deref()),
        computer.arch.clone().filter(|value| !value.is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect();
    if computer.online {
        parts.push("online".to_owned());
    } else if let Some(last) = computer
        .last_seen
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        parts.push(format!("seen {}", relative_time(last, now)));
    } else {
        parts.push("never seen".to_owned());
    }
    parts.join(" · ")
}

pub fn worker_version_line(capabilities: &serde_json::Map<String, serde_json::Value>) -> String {
    let text = |key: &str| capabilities.get(key).and_then(|value| value.as_str()).map(str::trim).filter(|value| !value.is_empty());
    let version = match text("commit") {
        Some(commit) => format!("Worker at {}", &commit[..commit.len().min(7)]),
        None => "Worker version unknown: it predates version reporting or was not started by `pnpm dev`".to_owned(),
    };
    match text("updateNote") {
        Some(note) => format!("{version}. {note}"),
        None => version,
    }
}

pub fn computer_work_line(computer: &ComputerView) -> String {
    if !computer
        .roles
        .contains(&crate::harness_credentials::ComputerRole::Worker)
    {
        return "Runs the Autopilot app; takes no work.".to_owned();
    }
    if computer.harnesses.is_empty() {
        return if computer.sign_in.is_empty() {
            "Takes work, but no harness is installed and ready yet.".to_owned()
        } else {
            "Takes work, but no harness here is signed in yet.".to_owned()
        };
    }
    format!("Takes work with {}.", computer.harnesses.join(", "))
}

pub const COMPUTER_SIGN_IN_HEADING: &str = "Installed, not signed in:";

pub fn computer_unavailable_heading(computer: &ComputerView) -> Option<String> {
    if computer.unavailable.is_empty() {
        return None;
    }
    Some(match os_label(computer.os.as_deref()) {
        Some(os) => format!("Not available on {os}"),
        None => "Not available on this computer".to_owned(),
    })
}

pub const PHONE_HINT: &str =
    "Agents install apps on it, start them and take screenshots. Use a test phone without personal accounts or a passcode.";

/// What a phone's row says under its name.
pub fn phone_line(phone: &AttachedDeviceView, now: i64) -> String {
    if !phone.physical {
        return made_line(phone);
    }
    match (phone.allowed, phone.state) {
        (_, PhoneState::Absent) => format!("Not connected; last seen {}.", relative_time(&phone.seen_at, now)),
        (PhonePermission::No, _) => "Connected. Agents leave it alone.".to_owned(),
        (_, PhoneState::Attention) => phone.attention.clone().unwrap_or_else(|| "It needs you.".to_owned()),
        (PhonePermission::Ask, _) => "Connected. Agents leave it alone until you allow it.".to_owned(),
        (PhonePermission::Yes, _) => phone.holder.as_ref().map_or_else(|| "Ready for agents.".to_owned(), |holder| format!("In use by \"{}\".", holder.title)),
    }
}

/// The same for an emulator or simulator that Autopilot made.
fn made_line(device: &AttachedDeviceView) -> String {
    match (device.state, &device.holder) {
        (PhoneState::Making, _) => "Being made for a run. The first start takes a few minutes.".to_owned(),
        (PhoneState::Removing, _) => "Being deleted.".to_owned(),
        (PhoneState::Absent, _) => "Its computer is offline.".to_owned(),
        (PhoneState::Attention, _) => format!("{} Reset it, and the next run that needs one gets a fresh one.", device.attention.as_deref().unwrap_or("It cannot be used.")),
        (PhoneState::Ready, Some(holder)) => format!("In use by \"{}\".", holder.title),
        (PhoneState::Ready, None) => "Made by Autopilot. Ready for agents.".to_owned(),
    }
}

/// What the row of a device that a computer made says under its name.
pub fn made_device_line(made: &MadeDeviceView, online: bool) -> String {
    let title = made.workstream.as_deref().filter(|title| !title.is_empty());
    let work = title.map_or_else(|| "a run".to_owned(), |title| format!("\"{title}\""));
    let because = made.detail.as_ref().map(|detail| format!(": {detail}")).unwrap_or_default();
    match (made.state, made.awake, online) {
        (MadeState::Creating, ..) => format!("Being made for {work}{because}."),
        (MadeState::Ready, false, _) => format!("Asleep until {work} needs it."),
        (MadeState::Ready, true, true) => format!("Works for {work}."),
        (MadeState::Ready, true, false) => format!("Starting for {work}{because}."),
        (MadeState::Draining, ..) => "Being deleted, after its work is saved.".to_owned(),
        (MadeState::Gone, ..) => "Deleted.".to_owned(),
    }
}

fn engines(device: &DeviceView, ready: bool) -> impl Iterator<Item = (&'static str, Option<&str>)> {
    let drivers = device.host.iter().flat_map(|host| &host.drivers).filter(move |driver| driver.ready == ready);
    drivers.filter_map(|driver| Some((Driver::parse(&driver.driver)?.label(), driver.problem.as_deref())))
}

/// What a computer makes containers and virtual machines with; `None` when its worker reports nothing about it.
pub fn engines_line(device: &DeviceView) -> Option<String> {
    let ready: Vec<&str> = engines(device, true).map(|(label, _)| label).collect();
    match ready.split_last() {
        Some((only, [])) => Some(format!("Makes devices with {only}.")),
        Some((last, others)) => Some(format!("Makes devices with {} and {last}.", others.join(", "))),
        None => engines(device, false).next().map(|_| "Makes no devices: nothing here can make one yet.".to_owned()),
    }
}

pub fn engine_problems(device: &DeviceView) -> Vec<String> {
    engines(device, false).map(|(label, problem)| format!("{label}: {}", problem.unwrap_or("not ready"))).collect()
}

/// Whether the user can have an emulator or simulator deleted now.
pub fn can_reset(device: &AttachedDeviceView) -> bool {
    !device.physical && device.holder.is_none() && matches!(device.state, PhoneState::Ready | PhoneState::Attention)
}

/// What a person still has to do about a connected phone; `None` when nothing is asked.
pub fn phone_needs_you(phone: &AttachedDeviceView, computer: &str) -> Option<String> {
    match (phone.allowed, phone.state) {
        (_, PhoneState::Absent | PhoneState::Making | PhoneState::Removing) | (PhonePermission::No, _) | (PhonePermission::Yes, PhoneState::Ready) => None,
        (PhonePermission::Ask, _) => Some(format!("{} is connected to {computer}. Say whether agents may use it.", phone.name)),
        (PhonePermission::Yes, PhoneState::Attention) => Some(format!("{} on {computer}: {}", phone.name, phone.attention.as_deref().unwrap_or("it needs you."))),
    }
}

pub const DECLARE_FACT_HINT: &str =
    "What Autopilot cannot check itself, such as access.gcloud=my-project or net.vpn. With shared or production, agents ask before they use this computer from another. Say that the access exists; never paste a secret.";

pub fn measured_facts(device: &DeviceView) -> Vec<String> {
    device
        .facts
        .iter()
        .filter(|fact| fact.source != FactSource::Declared)
        .map(|fact| fact_text(&fact.key, &fact.value))
        .collect()
}

/// Each declared fact's key, with the text it shows.
pub fn declared_facts(device: &DeviceView) -> Vec<(String, String)> {
    device
        .facts
        .iter()
        .filter(|fact| fact.source == FactSource::Declared)
        .map(|fact| (fact.key.clone(), fact_text(&fact.key, &fact.value)))
        .collect()
}

pub fn typed_fact(text: &str) -> (String, Option<String>) {
    match text.split_once('=') {
        Some((key, value)) => (key.trim().to_owned(), Some(value.trim().to_owned())),
        None => (text.trim().to_owned(), None),
    }
}

pub fn computer_state_label(computer: &ComputerView) -> Option<&'static str> {
    match computer.approval_state {
        RuntimeApprovalState::Approved => None,
        RuntimeApprovalState::Pending => Some("Waiting for approval"),
        RuntimeApprovalState::Rejected => Some("Rejected"),
        RuntimeApprovalState::Removed => Some("Removed"),
    }
}

pub fn revoke_warning(device_name: &str) -> String {
    format!(
        "{device_name} is revoked: its wrapped vault key is deleted and it receives no new leases or credentials. Rotate the vault key to re-wrap it for the remaining devices. A revoked device may still hold credentials it fetched before revocation until you replace those credentials too."
    )
}

pub fn rotate_vault_offer(remaining_devices: usize, credentials: usize) -> String {
    format!(
        "Rotate the vault key to re-encrypt {credentials} credential{} and re-wrap the new key for {remaining_devices} remaining device{}. The revoked device cannot decrypt anything stored or rotated after this; rotate the credential values too to retire what it already held.",
        plural(credentials),
        plural(remaining_devices)
    )
}

pub fn audit_action_label(action: &str) -> &'static str {
    match action {
        "runtime.approve" => "Approved runtime",
        "runtime.reject" => "Rejected runtime",
        "runtime.revoke" => "Revoked runtime",
        "device.approve" => "Approved client device",
        "device.reject" => "Rejected client device",
        "device.revoke" => "Revoked client device",
        "credential.create" => "Stored credential",
        "credential.rotate" => "Rotated credential",
        "vault.rotate" => "Rotated vault key",
        "project_vault.create" => "Created project vault",
        "project_vault.file.save" => "Stored project file",
        "project_vault.file.replace" => "Replaced project file",
        "project_vault.file.remove" => "Removed project file",
        "broker.account.create" => "Connected subscription account",
        "broker.account.reconnect" => "Reconnected subscription account",
        "broker.account.revoke" => "Revoked subscription account",
        "broker.account.billing-evidence" => "Recorded live billing test",
        "broker.refresh" => "Refreshed subscription token",
        "broker.mint" => "Issued a subscription token",
        "broker.vault.seal" => "Sealed vault key to broker",
        "credential.file.write" => "Wrote credential into a run's file",
        "credential.file.decline" => "Declined credential file write",
        "credential.file.fail" => "Credential file write failed",
        _ => "Settings change",
    }
}

pub fn audit_subject(entry: &VaultAuditEntry) -> String {
    let label = if entry.subject_label.is_empty() {
        &entry.subject_id
    } else {
        &entry.subject_label
    };
    match entry.action.as_str() {
        "vault.rotate" => {
            let credentials = entry
                .detail
                .get("credentials")
                .and_then(|value| value.as_u64())
                .unwrap_or(0);
            let recipients = entry
                .detail
                .get("recipients")
                .and_then(|value| value.as_u64())
                .unwrap_or(0);
            let broker = entry
                .detail
                .get("brokerAccounts")
                .and_then(|value| value.as_u64())
                .unwrap_or(0);
            if broker > 0 {
                format!("{label} · {credentials} credential{}, {broker} subscription account{}, {recipients} device{}", plural(credentials as usize), plural(broker as usize), plural(recipients as usize))
            } else {
                format!(
                    "{label} · {credentials} credential{}, {recipients} device{}",
                    plural(credentials as usize),
                    plural(recipients as usize)
                )
            }
        }
        action if action.starts_with("credential.file.") => match entry.detail.get("runId").and_then(|run| run.as_str()) {
            Some(run) if !run.is_empty() => format!("{label} · {run}"),
            _ => label.to_owned(),
        },
        _ => label.to_owned(),
    }
}

pub fn audit_actor(entry: &VaultAuditEntry) -> String {
    format!(
        "by {} · {}",
        entry.actor_id,
        relative_time(&entry.created_at, crate::present::now_seconds())
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_made_device_says_what_it_is_for() {
        let made = |state, awake, detail: Option<&str>| MadeDeviceView {
            made_by: "rt_local".into(),
            template: "Linux container".into(),
            state,
            awake,
            workstream: Some("Fix the login".into()),
            detail: detail.map(str::to_owned),
        };
        assert_eq!(made_device_line(&made(MadeState::Creating, true, Some("downloading its image")), false), "Being made for \"Fix the login\": downloading its image.");
        assert_eq!(made_device_line(&made(MadeState::Ready, true, None), true), "Works for \"Fix the login\".");
        let full = "This Mac already runs 2 macOS virtual machines, the most Apple allows at once";
        assert_eq!(made_device_line(&made(MadeState::Ready, true, Some(full)), false), format!("Starting for \"Fix the login\": {full}."));
        assert_eq!(made_device_line(&made(MadeState::Ready, false, None), false), "Asleep until \"Fix the login\" needs it.");
        assert!(made_device_line(&made(MadeState::Draining, true, None), true).contains("its work is saved"));
    }

    #[test]
    fn a_computer_says_what_it_can_make_devices_with_and_why_not() {
        let device = |drivers: serde_json::Value| -> DeviceView {
            serde_json::from_value(serde_json::json!({
                "id": "rt_1", "name": "Studio", "kind": "physical", "online": true, "lastSeen": null, "approvalState": "approved", "facts": [],
                "host": { "id": "host_1", "name": "Studio", "drivers": drivers }
            }))
            .unwrap()
        };
        let driver = |driver: &str, problem: Option<&str>| serde_json::json!({ "driver": driver, "ready": problem.is_none(), "problem": problem });
        let mac = device(serde_json::json!([driver("docker", None), driver("apple-container", Some("it needs macOS 26")), driver("tart", None), driver("firecracker", None)]));
        assert_eq!(engines_line(&mac).as_deref(), Some("Makes devices with Docker and Tart."));
        assert_eq!(engine_problems(&mac), ["Apple's container: it needs macOS 26"]);
        assert_eq!(engines_line(&device(serde_json::json!([driver("docker", None)]))).as_deref(), Some("Makes devices with Docker."));
        assert!(engines_line(&device(serde_json::json!([driver("docker", Some("it does not answer"))]))).unwrap().starts_with("Makes no devices"));
        assert_eq!(engines_line(&device(serde_json::json!([]))), None);
    }

    #[test]
    fn an_emulator_autopilot_made_asks_for_nothing_until_it_cannot_be_used() {
        use autopilot_contracts::phones::{DeviceTemplate, PhonePlatform};
        let made = |state| AttachedDeviceView { state, ..DeviceTemplate { platform: PhonePlatform::Ios, name: "iPhone 17 simulator".into(), facts: Vec::new() }.made() };
        assert_eq!(phone_line(&made(PhoneState::Ready), 0), "Made by Autopilot. Ready for agents.");
        assert!(phone_line(&made(PhoneState::Making), 0).starts_with("Being made"));
        let stuck = AttachedDeviceView { attention: Some("Could not remove com.example.app: busy.".into()), ..made(PhoneState::Attention) };
        assert!(phone_line(&stuck, 0).starts_with("Could not remove com.example.app: busy. Reset it"));
        assert_eq!([PhoneState::Ready, PhoneState::Attention, PhoneState::Making, PhoneState::Removing].map(|state| can_reset(&made(state))), [true, true, false, false]);
        assert_eq!(phone_needs_you(&made(PhoneState::Making), "Mac Studio"), None);
    }

    #[test]
    fn a_phone_asks_once_and_then_only_when_it_needs_something() {
        use autopilot_contracts::phones::{example_phone, PhoneHolder, PhonePlatform};
        let phone = |allowed, state, attention: Option<&str>| AttachedDeviceView {
            allowed,
            state,
            attention: attention.map(str::to_owned),
            seen_at: "2026-12-23T10:00:00.000Z".into(),
            ..example_phone(PhonePlatform::Android, "Pixel 9a", &[])
        };
        let now = 1_798_020_000 + 7_200;
        let fresh = phone(PhonePermission::Ask, PhoneState::Ready, None);
        assert!(phone_line(&fresh, now).contains("until you allow it"));
        assert_eq!(phone_needs_you(&fresh, "Mac Studio").unwrap(), "Pixel 9a is connected to Mac Studio. Say whether agents may use it.");
        let locked = phone(PhonePermission::Yes, PhoneState::Attention, Some("Unlock the phone."));
        assert_eq!(phone_line(&locked, now), "Unlock the phone.");
        assert_eq!(phone_needs_you(&locked, "Mac Studio").unwrap(), "Pixel 9a on Mac Studio: Unlock the phone.");
        for quiet in [phone(PhonePermission::Yes, PhoneState::Ready, None), phone(PhonePermission::No, PhoneState::Attention, None), phone(PhonePermission::Ask, PhoneState::Absent, None)] {
            assert_eq!(phone_needs_you(&quiet, "Mac Studio"), None);
        }
        assert!(phone_line(&phone(PhonePermission::Yes, PhoneState::Absent, None), now).starts_with("Not connected; last seen "));
        let mut used = phone(PhonePermission::Yes, PhoneState::Ready, None);
        used.holder = Some(PhoneHolder { run_id: "run_1".into(), workstream_id: "ws_1".into(), title: "Fix the login".into() });
        assert_eq!(phone_line(&used, now), "In use by \"Fix the login\".");
    }

    #[test]
    fn a_worker_says_which_build_it_runs_and_why_it_stays_there() {
        let caps = |value: serde_json::Value| value.as_object().cloned().unwrap();
        assert_eq!(worker_version_line(&caps(serde_json::json!({ "commit": "0f298d40abc" }))), "Worker at 0f298d4");
        assert_eq!(
            worker_version_line(&caps(serde_json::json!({ "commit": "0f298d40abc", "updateNote": "The worker's checkout has uncommitted changes, so it does not update itself." }))),
            "Worker at 0f298d4. The worker's checkout has uncommitted changes, so it does not update itself."
        );
        assert!(worker_version_line(&caps(serde_json::json!({}))).starts_with("Worker version unknown"));
    }

    use super::*;
    use crate::harness_credentials::{
        ComputerView, CredentialProfileRef, HarnessCredentialView, VaultAuditEntry, VaultDeviceView,
    };

    fn computer(roles: &[&str], harnesses: &[&str], state: &str) -> ComputerView {
        ComputerView {
            id: "machine:m".into(),
            name: "Sam's MacBook Pro".into(),
            host: Some("mbp.home".into()),
            os: Some("darwin".into()),
            arch: Some("arm64".into()),
            roles: roles
                .iter()
                .map(|role| crate::harness_credentials::ComputerRole::from_wire(role).unwrap())
                .collect(),
            online: true,
            last_seen: None,
            approval_state: RuntimeApprovalState::from_wire(state).unwrap(),
            harnesses: harnesses.iter().map(|name| name.to_string()).collect(),
            installable: Vec::new(),
            sign_in: Vec::new(),
            unavailable: Vec::new(),
            keys: Vec::new(),
        }
    }

    #[test]
    fn a_windows_computer_says_what_does_not_work_there() {
        let mut pc = computer(&["worker"], &["Claude Code"], "approved");
        pc.os = Some("win32".into());
        pc.arch = Some("x64".into());
        pc.unavailable = autopilot_contracts::computers::platform_limits(pc.os.as_deref());
        assert_eq!(computer_detail(&pc, 0), "Windows · x64 · online");
        assert_eq!(computer_unavailable_heading(&pc).as_deref(), Some("Not available on Windows"));
        let mac = computer(&["worker"], &[], "approved");
        assert_eq!(computer_unavailable_heading(&mac), None);
    }

    #[test]
    fn measured_and_declared_facts_are_told_apart() {
        let fact = |key: &str, value: &str, source: &str| serde_json::json!({ "key": key, "value": value, "source": source, "checkedAt": "2026-12-23T00:00:00.000Z" });
        let device: DeviceView = serde_json::from_value(serde_json::json!({
            "id": "rt_1", "name": "Mac Studio", "kind": "physical", "online": true, "lastSeen": null, "approvalState": "approved", "host": null,
            "facts": [fact("access.gcloud", "proj-x", "declared"), fact("docker.ready", "true", "probed"), fact("toolchain.xcode", "16.2", "probed")],
        }))
        .unwrap();
        assert_eq!(measured_facts(&device), ["docker.ready", "toolchain.xcode=16.2"]);
        assert_eq!(declared_facts(&device), [("access.gcloud".to_owned(), "access.gcloud=proj-x".to_owned())]);
        assert_eq!(typed_fact(" access.gcloud = proj-x "), ("access.gcloud".to_owned(), Some("proj-x".to_owned())));
        assert_eq!(typed_fact("net.vpn"), ("net.vpn".to_owned(), None));
    }

    #[test]
    fn a_computer_says_what_it_does_in_plain_words() {
        let both = computer(
            &["worker", "app"],
            &["Claude Code", "Codex CLI"],
            "approved",
        );
        assert_eq!(computer_roles_label(&both), "App and worker");
        assert_eq!(
            computer_work_line(&both),
            "Takes work with Claude Code, Codex CLI."
        );
        assert_eq!(computer_state_label(&both), None);
        assert_eq!(computer_detail(&both, 0), "macOS · arm64 · online");
        let app = computer(&["app"], &[], "pending");
        assert_eq!(computer_roles_label(&app), "App");
        assert_eq!(
            computer_work_line(&app),
            "Runs the Autopilot app; takes no work."
        );
        assert_eq!(computer_state_label(&app), Some("Waiting for approval"));
        let idle = computer(&["worker"], &[], "removed");
        assert_eq!(
            computer_work_line(&idle),
            "Takes work, but no harness is installed and ready yet."
        );
        assert_eq!(computer_state_label(&idle), Some("Removed"));
        let mut unsigned = computer(&["worker"], &[], "approved");
        unsigned.sign_in.push(crate::harness_credentials::InstallableHarness {
            harness_id: "grok".into(),
            name: "Grok Build".into(),
            runtime_id: "rt_1".into(),
        });
        assert_eq!(
            computer_work_line(&unsigned),
            "Takes work, but no harness here is signed in yet."
        );
    }

    fn device(kind: &str, state: &str) -> VaultDeviceView {
        VaultDeviceView {
            kind: crate::harness_credentials::VaultRecipientKind::from_wire(kind).unwrap(),
            id: "rt_1".into(),
            name: "MacBook".into(),
            host: Some("mbp".into()),
            os: Some("darwin".into()),
            arch: Some("arm64".into()),
            machine_id: None,
            public_key: Some("x25519:key".into()),
            fingerprint: Some("rtfp-1111-2222-3333-4444-5555".into()),
            approval_state: RuntimeApprovalState::from_wire(state).unwrap(),
            approved_by: Some("local-user".into()),
            approved_at: Some("2026-01-01T00:00:00.000Z".into()),
            removed_at: None,
            online: false,
            last_seen: Some("2026-01-01T00:05:00.000Z".into()),
            created_at: "2026-01-01T00:00:00.000Z".into(),
            wrapped: state == "approved",
        }
    }

    fn credential(profiles: Vec<&str>) -> HarnessCredentialView {
        HarnessCredentialView {
            id: "cred_1".into(),
            kind: "claude_code_oauth_token".into(),
            env_var: "CLAUDE_CODE_OAUTH_TOKEN".into(),
            label: "Claude Code OAuth token".into(),
            harness_id: "claude".into(),
            harness_name: "Claude Code".into(),
            profiles: profiles
                .into_iter()
                .map(|name| CredentialProfileRef {
                    id: name.into(),
                    name: name.into(),
                })
                .collect(),
            created_at: "2026-01-01T00:00:00.000Z".into(),
            updated_at: "2026-01-01T00:00:00.000Z".into(),
            last_used_at: None,
        }
    }

    #[test]
    fn credential_lines_name_the_profiles_and_never_a_value() {
        let one = credential(vec!["work"]);
        assert_eq!(credential_profiles_line(&one.profiles), "Used by work");
        assert_eq!(credential_used_line(&one, 0), "Never used");
        assert!(WRITE_ONLY_HINT.contains("never be read back"));
        let three = credential(vec!["work", "personal", "review"]);
        assert_eq!(
            credential_profiles_line(&three.profiles),
            "Used by work and 2 other profiles"
        );
    }

    #[test]
    fn device_lines_read_like_the_approval_screen() {
        let approved = device("runtime", "approved");
        assert_eq!(device_kind_label(&approved), "Runtime");
        assert_eq!(device_approval_label(&approved), "Approved");
        assert_eq!(device_vault_label(&approved), "Vault key wrapped");
        assert!(device_detail(&approved, crate::present::now_seconds()).contains("macOS"));
        assert!(device_approval_line(&approved, 0).starts_with("Approved by local-user"));
        let pending = device("device", "pending");
        assert_eq!(device_kind_label(&pending), "Client device");
        assert_eq!(device_vault_label(&pending), "Not shared until approved");
        assert!(device_approval_line(&pending, 0).contains("no vault key"));
    }

    #[test]
    fn revoke_and_rotate_wording_explains_the_old_value_risk() {
        assert!(revoke_warning("MacBook").contains("may still hold credentials"));
        let offer = rotate_vault_offer(2, 3);
        assert!(offer.contains("3 credentials"));
        assert!(offer.contains("2 remaining devices"));
        assert!(offer.contains("rotate the credential values too"));
    }

    #[test]
    fn audit_rows_name_the_action_and_subject() {
        assert_eq!(audit_action_label("runtime.revoke"), "Revoked runtime");
        assert_eq!(audit_action_label("credential.file.write"), "Wrote credential into a run's file");
        assert_eq!(audit_action_label("credential.file.decline"), "Declined credential file write");
        let entry = VaultAuditEntry {
            id: "audit_1".into(),
            action: "vault.rotate".into(),
            subject_kind: crate::harness_credentials::VaultAuditSubjectKind::Vault,
            subject_id: "vault_install".into(),
            subject_label: "Credential vault".into(),
            actor_id: "local-user".into(),
            detail: serde_json::json!({ "credentials": 2, "recipients": 3 })
                .as_object()
                .unwrap()
                .clone(),
            created_at: "2026-01-01T00:00:00.000Z".into(),
        };
        assert!(audit_subject(&entry).contains("2 credentials, 3 devices"));
        assert!(audit_actor(&entry).starts_with("by local-user"));
        let write = VaultAuditEntry {
            action: "credential.file.write".into(),
            subject_kind: crate::harness_credentials::VaultAuditSubjectKind::Credential,
            subject_label: "CM_IDIN_MERCHANT_TOKEN → secrets/idin.token".into(),
            detail: serde_json::json!({ "runId": "run_1" }).as_object().unwrap().clone(),
            ..entry
        };
        assert_eq!(audit_subject(&write), "CM_IDIN_MERCHANT_TOKEN → secrets/idin.token · run_1");
    }
}
