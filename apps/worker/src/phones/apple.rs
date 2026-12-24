use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use autopilot_contracts::devices::DeviceFact;
use autopilot_contracts::phones::{PhonePlatform, PhoneReport};
use autopilot_worker_kit::binaries::which_all;
use autopilot_worker_kit::command::{self, CommandOptions};
use serde_json::Value;

use super::holds::Ledger;
use super::verbs::Done;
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
            access: None,
            address: None,
        },
    })
}

pub(super) struct Devicectl {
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
        self.run(command, COMMAND_LIMIT).await.ok()
    }

    async fn run(&self, command: &[&str], limit: Duration) -> Result<Value, String> {
        let answer = tempfile::Builder::new().prefix("autopilot-devicectl-").suffix(".json").tempfile().map_err(|err| err.to_string())?;
        let path = answer.path().display().to_string();
        let args: Vec<&str> = ["devicectl"].into_iter().chain(command.iter().copied()).chain(["--quiet", "--json-output", &path]).collect();
        let options = CommandOptions { timeout: Some(limit), ..Default::default() };
        let out = command::output(&self.xcrun.display().to_string(), &args, options).await;
        let mut answered: Value = read(answer.path()).await.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
        if out.ok() && !answered.is_null() {
            return Ok(answered["result"].take());
        }
        let said = answered["error"]["userInfo"]["NSLocalizedDescription"]["string"].as_str().map(str::to_owned);
        Err(said.unwrap_or_else(|| out.stderr.trim().lines().next().filter(|line| !line.is_empty()).unwrap_or("devicectl failed").to_owned()))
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

const INSTALL_LIMIT: Duration = Duration::from_secs(5 * 60);
/// `idevicesyslog` prints until it is stopped.
const LISTEN: Duration = Duration::from_secs(5);

impl Devicectl {
    pub(super) async fn here() -> Result<Devicectl, String> {
        Devicectl::find().await.ok_or_else(|| "Xcode's devicectl is not on this Mac".into())
    }

    async fn on(&self, phone: &str, command: &[&str], limit: Duration) -> Result<Value, String> {
        self.run(&[command, &["--device", phone]].concat(), limit).await
    }

    async fn has(&self, phone: &str, app: &str) -> Result<bool, String> {
        let found = self.on(phone, &["device", "info", "apps", "--bundle-id", app], COMMAND_LIMIT).await?;
        Ok(found["apps"].as_array().is_some_and(|apps| apps.iter().any(|one| one["bundleIdentifier"] == app)))
    }

    /// Installs an app signed with what is on this Mac, and notes it before it is on the phone.
    pub(super) async fn install(&self, phones: &Phones, hold_id: &str, phone: &str, file: &Path) -> Done {
        let app = bundle_id(file).await?;
        let was_there = self.has(phone, &app).await?;
        phones.installed(hold_id, &app, was_there).await;
        self.on(phone, &["device", "install", "app", &file.display().to_string()], INSTALL_LIMIT).await.map_err(|problem| {
            format!("{problem} If it is about signing: use a certificate and profile that are on this Mac already, and ask the user before registering a phone or creating a certificate.")
        })?;
        Ok((format!("Installed {app}.{}", if was_there { "" } else { " It is removed again when this run gives the phone back." }), None))
    }

    pub(super) async fn clean(&self, phone: &str, ledger: &Ledger) -> Result<(), String> {
        for app in &ledger.installed {
            if self.has(phone, app).await? {
                let removed = self.on(phone, &["device", "uninstall", "app", app], INSTALL_LIMIT).await;
                removed.map_err(|problem| format!("Could not remove {app}: {problem} Remove it on the phone."))?;
            }
        }
        Ok(())
    }

    pub(super) async fn launch(&self, phone: &str, app: &str) -> Done {
        self.on(phone, &["device", "process", "launch", "--terminate-existing", app], COMMAND_LIMIT).await?;
        Ok((format!("Launched {app}."), None))
    }

    pub(super) async fn capture(&self, phone: &str, seconds: Option<i64>, to: &Path) -> Result<(), String> {
        let to = to.display().to_string();
        let taken = match seconds {
            Some(seconds) => {
                let length = seconds.to_string();
                self.on(phone, &["device", "capture", "screen-record", "--duration", &length, "--destination", &to], Duration::from_secs(seconds as u64 + 60)).await
            }
            None => self.on(phone, &["device", "capture", "screenshot", "--destination", &to], COMMAND_LIMIT).await,
        };
        taken.map(drop)
    }
}

/// The bundle id of an `.app` or `.ipa`.
async fn bundle_id(file: &Path) -> Result<String, String> {
    let options = || CommandOptions { timeout: Some(COMMAND_LIMIT), ..Default::default() };
    let unreadable = || format!("{} has no Info.plist with a bundle id", file.display());
    let folder = tempfile::tempdir().map_err(|err| err.to_string())?;
    let plist = if file.is_dir() {
        file.join("Info.plist")
    } else {
        let (from, to) = (file.display().to_string(), folder.path().display().to_string());
        command::output("/usr/bin/unzip", &["-q", "-j", &from, "Payload/*.app/Info.plist", "-d", &to], options()).await;
        folder.path().join("Info.plist")
    };
    let out = command::output("/usr/bin/plutil", &["-extract", "CFBundleIdentifier", "raw", &plist.display().to_string()], options()).await;
    Some(out.stdout.trim().to_owned()).filter(|id| out.ok() && !id.is_empty()).ok_or_else(unreadable)
}

pub(super) async fn logs(phone: &str, app: Option<&str>) -> Done {
    let Some(program) = which_all("idevicesyslog", &[]).into_iter().next() else {
        return Err("Reading an iPhone's log needs idevicesyslog on its Mac: brew install libimobiledevice".into());
    };
    let options = CommandOptions { timeout: Some(LISTEN), ..Default::default() };
    let out = command::output(&program.display().to_string(), &["-u", phone], options).await;
    let name = app.and_then(|app| app.rsplit('.').next());
    let lines: Vec<&str> = out.stdout.lines().filter(|line| name.is_none_or(|name| line.contains(name))).collect();
    Ok(("Read the log.".into(), Some(format!("\n{}", super::android::last_part(&lines.join("\n"))))))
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

    /// Stands in for `xcrun devicectl`: answers from files and writes down what it was told. No iPhone was at hand.
    fn stand_in(dir: &Path, cases: &str) -> Devicectl {
        let xcrun = dir.join("xcrun");
        let here = dir.display();
        std::fs::write(&xcrun, format!("#!/bin/sh\nfor last; do :; done\necho \"$*\" | sed 's/ --quiet.*//' >> '{here}/told'\nanswer() {{ echo \"$1\" > \"$last\"; }}\ncase \"$2 $3 $4\" in\n{cases}\n*) exit 1;;\nesac\n")).unwrap();
        std::fs::set_permissions(&xcrun, std::fs::Permissions::from_mode(0o755)).unwrap();
        Devicectl { xcrun }
    }

    #[tokio::test]
    async fn a_locked_iphone_needs_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let list = json!({ "result": { "devices": [iphone(json!("wired"), "paired")] } });
        std::fs::write(dir.path().join("list"), list.to_string()).unwrap();
        let cases = format!("'list devices '*) answer \"$(cat '{}/list')\";;\n'device info lockState') answer '{{\"result\":{{\"passcodeRequired\":true}}}}';;", dir.path().display());
        let found = stand_in(dir.path(), &cases).look().await.unwrap();
        assert_eq!(found[0].report.attention.as_deref(), Some("Unlock the phone."));
    }

    #[tokio::test]
    async fn an_app_a_run_puts_on_an_iphone_is_noted_first_and_is_all_that_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let there = r#"answer "{\"result\":{\"apps\":[{\"bundleIdentifier\":\"$6\"}]}}""#;
        let cases = format!(
            "'device info apps') if [ -e '{0}/there' ]; then {there}; else answer '{{\"result\":{{\"apps\":[]}}}}'; fi;;\n\
             'device install app') answer '{{\"error\":{{\"userInfo\":{{\"NSLocalizedDescription\":{{\"string\":\"No profile.\"}}}}}}}}'; exit 1;;\n\
             'device uninstall app') answer '{{\"result\":{{}}}}';;",
            dir.path().display()
        );
        let devicectl = stand_in(dir.path(), &cases);
        let app = dir.path().join("Test.app");
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("Info.plist"), r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>com.example.test</string></dict></plist>"#).unwrap();
        if !Path::new("/usr/bin/plutil").exists() {
            return;
        }
        let refused = devicectl.install(&Phones::default(), "hold", "UDID-1", &app).await.unwrap_err();
        assert!(refused.starts_with("No profile.") && refused.contains("ask the user before registering a phone"), "{refused}");

        std::fs::write(dir.path().join("there"), "").unwrap();
        let ledger = Ledger { installed: ["com.example.test".into()].into(), updated: ["com.example.kept".into()].into(), ..Default::default() };
        devicectl.clean("UDID-1", &ledger).await.unwrap();
        let told = std::fs::read_to_string(dir.path().join("told")).unwrap();
        assert!(told.contains("devicectl device uninstall app com.example.test --device UDID-1") && !told.contains("kept"), "{told}");
    }
}
