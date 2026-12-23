use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use autopilot_contracts::devices::DeviceFact;
use autopilot_contracts::phones::{PhonePlatform, PhoneReport};
use autopilot_worker_kit::binaries::which_all;
use autopilot_worker_kit::command::{self, CommandOptions};
use serde_json::Value;

use super::{Connected, Phones};

const LOOK_FOR_XCODE: Duration = Duration::from_secs(300);
const LOOK_AGAIN: Duration = Duration::from_secs(10);
const COMMAND_LIMIT: Duration = Duration::from_secs(30);

/// `devicectl` moved its fields between releases, so each is looked for by name in every section that had it.
fn field<'a>(device: &'a Value, name: &str) -> Option<&'a Value> {
    let nested = ["connection", "hardware", "software", "state"].iter().map(|section| &device["properties"][section]);
    let flat = ["connectionProperties", "hardwareProperties", "deviceProperties"].iter().map(|section| &device[section]);
    nested.chain(flat).filter_map(|section| section.get(name)).find(|value| !value.is_null())
}

fn text<'a>(device: &'a Value, name: &str) -> Option<&'a str> {
    field(device, name).and_then(Value::as_str).filter(|value| !value.is_empty())
}

fn connected(device: &Value) -> Option<Connected> {
    let link = match text(device, "transportType")? {
        "wired" => "usb",
        "localNetwork" => "wifi",
        _ => return None,
    };
    if text(device, "tunnelState") == Some("unavailable") || text(device, "reality").is_some_and(|reality| reality != "physical") {
        return None;
    }
    let kind = text(device, "deviceType").unwrap_or_default();
    let form = match kind {
        "iPhone" | "iPod" => "phone",
        "iPad" => "tablet",
        _ => return None,
    };
    let udid = text(device, "udid")?;
    let attention = if text(device, "pairingState").is_some_and(|state| state != "paired") {
        Some("Unlock the phone, tap Trust and enter its passcode.")
    } else if text(device, "developerModeStatus") == Some("disabled") {
        Some("Turn on Developer Mode on the phone, in Settings under Privacy & Security. It restarts.")
    } else {
        None
    };
    let version = text(device, "osVersionNumber").or_else(|| field(device, "osVersionNumber")?["stringValue"].as_str());
    let model = text(device, "marketingName").unwrap_or(kind);
    let facts = [("os.version", version), ("model", Some(model)), ("form", Some(form)), ("abi", Some("arm64")), ("link", Some(link))];
    Some(Connected {
        address: udid.into(),
        report: PhoneReport {
            hardware_id: udid.into(),
            platform: PhonePlatform::Ios,
            physical: true,
            name: Some(text(device, "name").unwrap_or(model).into()),
            attention: attention.map(str::to_owned),
            facts: facts.into_iter().filter_map(|(key, value)| Some(DeviceFact { key: key.into(), value: value?.into() })).collect(),
        },
    })
}

struct Devicectl {
    xcrun: PathBuf,
}

impl Devicectl {
    async fn find() -> Option<Devicectl> {
        let find = |name: &str| which_all(name, &[]).into_iter().next();
        let options = || CommandOptions { timeout: Some(COMMAND_LIMIT), ..Default::default() };
        let selected = command::output(&find("xcode-select")?.display().to_string(), &["-p"], options()).await;
        let xcrun = find("xcrun").filter(|_| selected.ok())?;
        let found = command::output(&xcrun.display().to_string(), &["--find", "devicectl"], options()).await;
        found.ok().then_some(Devicectl { xcrun })
    }

    /// Runs one `devicectl` command and returns its `result`.
    async fn ask(&self, command: &[&str]) -> Option<Value> {
        let answer = tempfile::Builder::new().prefix("autopilot-devicectl-").suffix(".json").tempfile().ok()?;
        let path = answer.path().display().to_string();
        let args: Vec<&str> = ["devicectl"].into_iter().chain(command.iter().copied()).chain(["--quiet", "--json-output", &path]).collect();
        let options = CommandOptions { timeout: Some(COMMAND_LIMIT), ..Default::default() };
        let out = command::output(&self.xcrun.display().to_string(), &args, options).await;
        let mut answered: Value = serde_json::from_str(&read(answer.path()).await?).ok()?;
        out.ok().then(|| answered["result"].take())
    }

    async fn look(&self) -> Option<Vec<Connected>> {
        let list = self.ask(&["list", "devices"]).await?;
        let mut found: Vec<Connected> = list["devices"].as_array()?.iter().filter_map(connected).collect();
        for phone in found.iter_mut().filter(|phone| phone.report.attention.is_none()) {
            let state = self.ask(&["device", "info", "lockState", "--device", &phone.address]).await.unwrap_or(Value::Null);
            if state["passcodeRequired"] == true {
                phone.report.attention = Some("Unlock the phone.".into());
            }
        }
        Some(found)
    }
}

async fn read(path: &Path) -> Option<String> {
    tokio::fs::read_to_string(path).await.ok()
}

pub(super) async fn watch(phones: Arc<Phones>) {
    loop {
        let Some(devicectl) = Devicectl::find().await else {
            phones.see(&phones.apple, Vec::new());
            tokio::time::sleep(LOOK_FOR_XCODE).await;
            continue;
        };
        let mut failed = 0;
        while failed < 3 {
            match devicectl.look().await {
                Some(found) => {
                    failed = 0;
                    phones.see(&phones.apple, found);
                }
                None => failed += 1,
            }
            tokio::time::sleep(LOOK_AGAIN).await;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt as _;

    fn iphone(transport: Value, pairing: &str) -> Value {
        json!({
            "identifier": "ID-1",
            "connectionProperties": { "pairingState": pairing, "transportType": transport, "tunnelState": "disconnected" },
            "deviceProperties": { "name": "Test iPhone", "osVersionNumber": "18.6", "developerModeStatus": "enabled" },
            "hardwareProperties": { "udid": "UDID-1", "platform": "iOS", "deviceType": "iPhone", "marketingName": "iPhone 16", "reality": "physical" },
        })
    }

    #[test]
    fn only_a_real_connected_phone_is_offered_and_says_what_it_needs() {
        let ready = connected(&iphone(json!("wired"), "paired")).unwrap();
        assert_eq!((ready.address.as_str(), ready.report.name.as_deref(), &ready.report.attention), ("UDID-1", Some("Test iPhone"), &None));
        let facts: Vec<_> = ready.report.facts.iter().map(|fact| format!("{}={}", fact.key, fact.value)).collect();
        assert_eq!(facts, ["os.version=18.6", "model=iPhone 16", "form=phone", "abi=arm64", "link=usb"]);
        assert!(connected(&iphone(json!("wired"), "unpaired")).unwrap().report.attention.unwrap().contains("tap Trust"));
        let mut off = iphone(json!("wired"), "paired");
        off["deviceProperties"]["developerModeStatus"] = json!("disabled");
        assert!(connected(&off).unwrap().report.attention.unwrap().contains("Developer Mode"));

        assert_eq!(connected(&iphone(Value::Null, "paired")), None, "known to this Mac, but not connected");
        assert_eq!(connected(&iphone(json!("sameMachine"), "paired")), None, "a simulator");
        let mut gone = iphone(json!("localNetwork"), "paired");
        assert_eq!(connected(&gone).unwrap().report.facts.last().unwrap().value, "wifi");
        gone["connectionProperties"]["tunnelState"] = json!("unavailable");
        assert_eq!(connected(&gone), None);
    }

    #[test]
    fn the_newer_layout_of_the_list_reads_the_same() {
        let newer = json!({ "properties": {
            "connection": { "pairingState": "paired", "transportType": "wired", "state": "disconnected" },
            "hardware": { "udid": "UDID-1", "platform": "iOS", "deviceType": "iPhone", "marketingName": "iPhone 16", "reality": "physical" },
            "software": { "osVersionNumber": { "stringValue": "18.6" } },
            "state": { "name": "Test iPhone" },
        }});
        assert_eq!(connected(&newer), connected(&iphone(json!("wired"), "paired")));
    }

    #[tokio::test]
    async fn a_locked_iphone_needs_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let xcrun = dir.path().join("xcrun");
        let list = json!({ "result": { "devices": [iphone(json!("wired"), "paired")] } });
        let script = format!(
            "#!/bin/sh\nfor last; do :; done\ncase \"$2 $3 $4\" in\n'list devices '*) echo '{list}' > \"$last\";;\n'device info lockState') echo '{{\"result\":{{\"passcodeRequired\":true}}}}' > \"$last\";;\n*) exit 1;;\nesac\n"
        );
        std::fs::write(&xcrun, script).unwrap();
        std::fs::set_permissions(&xcrun, std::fs::Permissions::from_mode(0o755)).unwrap();
        let found = Devicectl { xcrun }.look().await.unwrap();
        assert_eq!(found[0].report.attention.as_deref(), Some("Unlock the phone."));
    }
}
