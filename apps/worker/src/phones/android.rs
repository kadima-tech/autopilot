use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use autopilot_contracts::devices::DeviceFact;
use autopilot_contracts::phones::{PhonePlatform, PhoneReport};
use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::probes::probe_program;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::process::Command;

use super::{Connected, Phones};

const LOOK_FOR_ADB: Duration = Duration::from_secs(300);
const RESTART: Duration = Duration::from_secs(2);
const LOOK_AGAIN: Duration = Duration::from_secs(15);
const SHELL_LIMIT: Duration = Duration::from_secs(10);
const MAX_LIST: usize = 0xffff;

/// One line of `adb track-devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listed {
    serial: String,
    state: String,
    usb: bool,
    /// A new number each time the phone connects.
    transport: String,
}

fn listed(text: &str) -> Vec<Listed> {
    text.lines()
        .filter_map(|line| {
            let (serial, rest) = line.trim().split_once(char::is_whitespace)?;
            let mut words = rest.split_whitespace();
            let state = if rest.trim_start().starts_with("no permissions") { "no permissions" } else { words.next()? };
            let field = |name: &str| rest.split_whitespace().find_map(|word| word.strip_prefix(name)).map(str::to_owned);
            Some(Listed { serial: serial.into(), state: state.into(), usb: field("usb:").is_some() || !serial.contains([':', '.']), transport: field("transport_id:").unwrap_or_default() })
        })
        .filter(|phone| !phone.serial.starts_with("emulator-"))
        .collect()
}

/// The next list from `adb track-devices`: four hex digits of length, then the lines.
async fn next_list(from: &mut (impl AsyncRead + Unpin)) -> Option<Vec<Listed>> {
    let mut length = [0; 4];
    from.read_exact(&mut length).await.ok()?;
    let length = usize::from_str_radix(std::str::from_utf8(&length).ok()?, 16).ok().filter(|length| *length <= MAX_LIST)?;
    let mut text = vec![0; length];
    from.read_exact(&mut text).await.ok()?;
    Some(listed(&String::from_utf8_lossy(&text)))
}

/// What a phone tells about itself; it stays the same while it is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Told {
    hardware_id: String,
    name: String,
    facts: Vec<DeviceFact>,
    emulated: bool,
}

fn told(properties: &str) -> Option<Told> {
    let all: HashMap<&str, &str> =
        properties.lines().filter_map(|line| line.trim().strip_prefix('[')?.strip_suffix(']')?.split_once("]: [")).collect();
    let get = |key: &str| all.get(key).copied().filter(|value| !value.is_empty());
    if get("sys.boot_completed") != Some("1") {
        return None;
    }
    let model = get("ro.product.model").unwrap_or("Android phone");
    let maker = get("ro.product.manufacturer").filter(|_| !model.contains(' '));
    let form = if get("ro.build.characteristics").is_some_and(|all| all.split(',').any(|one| one == "tablet")) { "tablet" } else { "phone" };
    let facts = [("os.version", get("ro.build.version.release")), ("model", Some(model)), ("form", Some(form)), ("abi", get("ro.product.cpu.abi"))];
    Some(Told {
        hardware_id: get("ro.serialno")?.to_owned(),
        name: maker.map_or_else(|| model.to_owned(), |maker| format!("{maker} {model}")),
        facts: facts.into_iter().filter_map(|(key, value)| Some(DeviceFact { key: key.into(), value: value?.into() })).collect(),
        emulated: ["ro.boot.qemu", "ro.kernel.qemu"].iter().any(|key| get(key) == Some("1")),
    })
}

/// Whether the person in front of the phone would have to unlock it, from `dumpsys trust`.
fn locked(trust: &str) -> bool {
    let users = || trust.lines().filter(|line| line.contains("deviceLocked="));
    users().find(|line| line.contains("(current)")).or_else(|| users().next()).is_some_and(|line| line.contains("deviceLocked=1"))
}

fn waiting_for(state: &str) -> Option<&'static str> {
    match state {
        "unauthorized" => Some("Unlock the phone and tap Allow on \"Allow USB debugging?\"."),
        "no permissions" => Some("This computer may not open the phone. Install the Android udev rules on it, then connect the phone again."),
        _ => None,
    }
}

struct Adb {
    program: PathBuf,
    told: HashMap<(String, String), Told>,
}

impl Adb {
    fn new(program: &Path) -> Adb {
        Adb { program: program.into(), told: HashMap::new() }
    }

    async fn shell(&self, serial: &str, line: &str) -> Option<String> {
        let options = CommandOptions { timeout: Some(SHELL_LIMIT), ..Default::default() };
        let out = command::output(&self.program.display().to_string(), &["-s", serial, "shell", line], options).await;
        out.ok().then_some(out.stdout)
    }

    async fn look(&mut self, listed: &[Listed]) -> Vec<Connected> {
        self.told.retain(|(serial, transport), _| listed.iter().any(|phone| (&phone.serial, &phone.transport) == (serial, transport)));
        let mut found: Vec<Connected> = Vec::new();
        for phone in listed {
            let link = DeviceFact { key: "link".into(), value: if phone.usb { "usb" } else { "wifi" }.into() };
            let report = |hardware_id: &str, name: Option<String>, attention: Option<&str>, facts: Vec<DeviceFact>| PhoneReport {
                hardware_id: hardware_id.into(),
                platform: PhonePlatform::Android,
                physical: true,
                name,
                attention: attention.map(str::to_owned),
                facts,
            };
            let report = if let Some(attention) = waiting_for(&phone.state).filter(|_| phone.usb) {
                report(&phone.serial, None, Some(attention), Vec::new())
            } else if phone.state == "device" {
                let key = (phone.serial.clone(), phone.transport.clone());
                if !self.told.contains_key(&key) {
                    let Some(new) = self.shell(&phone.serial, "getprop").await.as_deref().and_then(told) else { continue };
                    self.told.insert(key.clone(), new);
                }
                let Some(told) = self.told.get(&key).filter(|told| !told.emulated) else { continue };
                let locked = self.shell(&phone.serial, "dumpsys trust").await.is_some_and(|trust| locked(&trust));
                let facts = told.facts.iter().cloned().chain([link]).collect();
                report(&told.hardware_id, Some(told.name.clone()), locked.then_some("Unlock the phone."), facts)
            } else {
                continue;
            };
            let twin = found.iter_mut().find(|other| other.report.hardware_id == report.hardware_id);
            let connected = Connected { address: phone.serial.clone(), report };
            match twin {
                Some(twin) if phone.usb => *twin = connected,
                Some(_) => {}
                None => found.push(connected),
            }
        }
        found
    }

    /// Follows the list until adb's server stops.
    async fn follow(&mut self, phones: &Phones) -> std::io::Result<()> {
        let mut tracking =
            Command::new(&self.program).args(["track-devices", "-l"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true).spawn()?;
        let Some(output) = tracking.stdout.take() else { return Ok(()) };
        let (lists, mut incoming) = tokio::sync::mpsc::channel(8);
        let reading = tokio::spawn(async move {
            let mut output = output;
            while let Some(list) = next_list(&mut output).await {
                if lists.send(list).await.is_err() {
                    return;
                }
            }
        });
        let mut list = Vec::new();
        loop {
            match tokio::time::timeout(LOOK_AGAIN, incoming.recv()).await {
                Ok(Some(next)) => list = next,
                Ok(None) => break,
                Err(_) if list.is_empty() => continue,
                Err(_) => {}
            }
            let found = self.look(&list).await;
            phones.see(&phones.android, found);
        }
        reading.abort();
        Ok(())
    }
}

pub(super) async fn watch(phones: Arc<Phones>) {
    loop {
        let Some(program) = probe_program("toolchain.android-sdk") else {
            phones.see(&phones.android, Vec::new());
            tokio::time::sleep(LOOK_FOR_ADB).await;
            continue;
        };
        let started = tokio::time::Instant::now();
        let ended = Adb::new(&program).follow(&phones).await;
        if ended.is_err() || started.elapsed() < RESTART {
            phones.see(&phones.android, Vec::new());
            tokio::time::sleep(LOOK_AGAIN).await;
        }
        tokio::time::sleep(RESTART).await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    const PROPERTIES: &str = "[ro.build.characteristics]: [nosdcard]\n[ro.build.version.release]: [17]\n[ro.product.cpu.abi]: [arm64-v8a]\n\
        [ro.product.manufacturer]: [Google]\n[ro.product.model]: [Pixel 9a]\n[ro.serialno]: [SERIAL1]\n[sys.boot_completed]: [1]\n";
    const LIST: &str = "SERIAL1                device usb:1-1 product:tegu model:Pixel_9a device:tegu transport_id:4\n\
        192.168.1.9:5555       device product:tegu model:Pixel_9a device:tegu transport_id:5\n\
        emulator-5554          device product:sdk transport_id:6\n\
        SERIAL2                unauthorized usb:1-2 transport_id:7\n\
        SERIAL3                offline usb:1-3 transport_id:8\n\
        SERIAL4                no permissions (missing udev rules? user is in the plugdev group); see [http://developer.android.com] usb:1-4 transport_id:9\n";

    fn adb(dir: &Path, trust: &str) -> Adb {
        let program = dir.join("adb");
        std::fs::write(dir.join("getprop"), PROPERTIES).unwrap();
        std::fs::write(dir.join("trust"), trust).unwrap();
        let here = dir.display();
        let script = format!("#!/bin/sh\ncase \"$1 $4\" in\n'-s getprop') cat '{here}/getprop';;\n'-s dumpsys trust') cat '{here}/trust';;\n\
            'track-devices '*) printf '%04x%s' $(wc -c < '{here}/list') \"$(cat '{here}/list')\n\"; printf 0000;;\nesac\n");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Adb::new(&program)
    }

    #[tokio::test]
    async fn a_phone_is_one_phone_however_it_is_connected_and_says_what_it_needs() {
        let dir = tempfile::tempdir().unwrap();
        let mut adb = adb(dir.path(), " User \"Owner\" (id=0, flags=0x4c13) (current): trusted=0, deviceLocked=0\n User \"Work\" (id=10): deviceLocked=1\n");
        let found = adb.look(&listed(LIST)).await;
        let seen: Vec<_> = found.iter().map(|phone| (phone.address.as_str(), phone.report.name.as_deref(), phone.report.attention.is_some())).collect();
        assert_eq!(seen, [("SERIAL1", Some("Pixel 9a"), false), ("SERIAL2", None, true), ("SERIAL4", None, true)]);
        assert!(found[1].report.attention.as_deref().unwrap().contains("tap Allow"));
        let facts: Vec<_> = found[0].report.facts.iter().map(|fact| format!("{}={}", fact.key, fact.value)).collect();
        assert_eq!(facts, ["os.version=17", "model=Pixel 9a", "form=phone", "abi=arm64-v8a", "link=usb"]);

        std::fs::write(dir.path().join("trust"), " User \"Owner\" (id=0) (current): deviceLocked=1\n").unwrap();
        let found = adb.look(&listed(LIST)[1..2]).await;
        assert_eq!((found[0].report.hardware_id.as_str(), found[0].report.attention.as_deref()), ("SERIAL1", Some("Unlock the phone.")));
        assert_eq!(found[0].report.facts.last().unwrap().value, "wifi");
    }

    #[tokio::test]
    async fn plugging_in_and_out_is_followed_as_adb_tells_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut adb = adb(dir.path(), "");
        std::fs::write(dir.path().join("list"), LIST).unwrap();
        let phones = Phones::default();
        adb.follow(&phones).await.unwrap();
        assert_eq!(phones.connected(), [], "the second list is empty");
        phones.changed.notified().await;
    }

    #[test]
    fn a_phone_that_is_still_starting_or_emulated_is_not_offered() {
        assert_eq!(told(&PROPERTIES.replace("[sys.boot_completed]: [1]", "")), None);
        assert!(told(&format!("{PROPERTIES}[ro.boot.qemu]: [1]\n")).unwrap().emulated);
        let samsung = told(&PROPERTIES.replace("Pixel 9a", "SM-X910").replace("Google", "samsung").replace("nosdcard", "tablet")).unwrap();
        assert_eq!((samsung.name.as_str(), samsung.facts[2].value.as_str()), ("samsung SM-X910", "tablet"));
    }
}
