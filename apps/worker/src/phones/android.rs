use std::collections::{BTreeMap, HashMap, HashSet};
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

use super::holds::Ledger;
use super::verbs::Done;
use super::{Connected, Phones};

const LOOK_FOR_ADB: Duration = Duration::from_secs(300);
const RESTART: Duration = Duration::from_secs(2);
const LOOK_AGAIN: Duration = Duration::from_secs(15);
pub(super) const SHELL_LIMIT: Duration = Duration::from_secs(10);
const MAX_LIST: usize = 0xffff;

const INSTALL_LIMIT: Duration = Duration::from_secs(5 * 60);
/// As much of a log as an agent can use at once.
const MAX_LOG: usize = 60_000;
const LOG_LINES: &str = "300";
const STORE: &str = "com.android.vending";

pub(super) fn program() -> Option<PathBuf> {
    probe_program("toolchain.android-sdk")
}

/// Runs adb for one phone, on its own server and not through a run's relay.
pub(super) async fn adb(phone: &str, args: &[&str], limit: Duration) -> Result<String, String> {
    let program = program().ok_or("adb is not installed here")?;
    let args: Vec<&str> = ["-s", phone].into_iter().chain(args.iter().copied()).collect();
    let out = command::output(&program.display().to_string(), &args, CommandOptions { timeout: Some(limit), ..Default::default() }).await;
    if out.timed_out {
        return Err(format!("the phone did not answer within {} seconds", limit.as_secs()));
    }
    let said = [&out.stderr, &out.stdout].into_iter().map(|text| text.trim()).find(|text| !text.is_empty()).unwrap_or("adb failed");
    if out.ok() { Ok(out.stdout) } else { Err(said.lines().last().unwrap_or(said).to_owned()) }
}

/// The apps in `pm list packages -3 -f -i` with where their files are, which changes at every install. The store installs on
/// its own account.
fn listed_apps(list: &str) -> BTreeMap<String, String> {
    list.lines()
        .filter(|line| !line.contains(&format!("installer={STORE}")))
        .filter_map(|line| line.trim().strip_prefix("package:")?.split_whitespace().next()?.rsplit_once('='))
        .map(|(files, app)| (app.to_owned(), files.to_owned()))
        .collect()
}

pub(super) async fn apps(phone: &str) -> Option<BTreeMap<String, String>> {
    adb(phone, &["shell", "pm list packages -3 -f -i"], SHELL_LIMIT).await.ok().map(|list| listed_apps(&list))
}

/// Ports forwarded to and from this phone, as the arguments that remove them.
pub(super) async fn forwards(phone: &str) -> Vec<String> {
    let there = adb(phone, &["forward", "--list"], SHELL_LIMIT).await.unwrap_or_default();
    let back = adb(phone, &["reverse", "--list"], SHELL_LIMIT).await.unwrap_or_default();
    let port = |line: &str| line.split_whitespace().nth(1).map(str::to_owned);
    let there = there.lines().filter(|line| line.split_whitespace().next() == Some(phone)).filter_map(port).map(|port| format!("forward {port}"));
    there.chain(back.lines().filter_map(port).map(|port| format!("reverse {port}"))).collect()
}

/// Removes the apps a run installed and the ports it forwarded.
pub(super) async fn clean(phone: &str, ledger: &Ledger) -> Result<(), String> {
    for forward in forwards(phone).await.iter().filter(|forward| !ledger.forwards.contains(forward)) {
        let Some((way, port)) = forward.split_once(' ') else { continue };
        adb(phone, &[way, "--remove", port], SHELL_LIMIT).await?;
    }
    if ledger.installed.is_empty() {
        return Ok(());
    }
    let there = apps(phone).await.ok_or("the phone did not say which apps it has")?;
    for app in ledger.installed.iter().filter(|app| there.contains_key(*app)) {
        adb(phone, &["uninstall", app], INSTALL_LIMIT).await.map_err(|problem| format!("Could not remove {app}: {problem}. Remove it on the phone."))?;
    }
    Ok(())
}

pub(super) async fn install(phone: &str, file: &Path) -> Done {
    if file.extension().is_none_or(|extension| extension != "apk") {
        return Err("an Android phone takes an .apk file".into());
    }
    adb(phone, &["install", "-r", "-t", &file.display().to_string()], INSTALL_LIMIT).await?;
    Ok(("Installed. It is removed again when this run gives the phone back.".into(), None))
}

pub(super) async fn launch(phone: &str, app: &str) -> Done {
    let component = if app.contains('/') {
        app.to_owned()
    } else {
        let found = adb(phone, &["shell", &format!("cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {app}")], SHELL_LIMIT).await?;
        found.lines().last().map(str::trim).filter(|line| line.contains('/')).ok_or_else(|| format!("{app} is not installed, or has nothing to launch"))?.to_owned()
    };
    let said = adb(phone, &["shell", &format!("am start -W -n '{component}'")], LOOK_AGAIN).await?;
    match said.lines().find(|line| line.starts_with("Error")) {
        Some(problem) => Err(problem.to_owned()),
        None => Ok((format!("Launched {component}."), None)),
    }
}

/// Saves a screenshot, or a recording of so many seconds.
pub(super) async fn capture(phone: &str, seconds: Option<i64>, to: &Path) -> Result<(), String> {
    let there = format!("/data/local/tmp/ap-{}.{}", std::process::id(), if seconds.is_some() { "mp4" } else { "png" });
    let (line, limit) = match seconds {
        Some(seconds) => (format!("screenrecord --time-limit {seconds} {there}"), Duration::from_secs(seconds as u64 + 30)),
        None => (format!("screencap -p {there}"), SHELL_LIMIT * 3),
    };
    let taken = match adb(phone, &["shell", &line], limit).await {
        Ok(_) => adb(phone, &["pull", &there, &to.display().to_string()], INSTALL_LIMIT).await,
        Err(problem) => Err(problem),
    };
    let _ = adb(phone, &["shell", &format!("rm -f {there}")], SHELL_LIMIT).await;
    taken.map(drop)
}

pub(super) async fn tap(phone: &str, x: i64, y: i64) -> Result<(), String> {
    adb(phone, &["shell", &format!("input tap {x} {y}")], SHELL_LIMIT).await.map(drop)
}

/// The shell lines that type this text into the field that has the focus.
fn typing(text: &str) -> Result<Vec<String>, String> {
    if let Some(letter) = text.chars().find(|letter| !matches!(letter, ' '..='~' | '\n')) {
        return Err(format!("Android's own tool cannot type {letter:?}, only plain letters, digits and signs"));
    }
    let mut steps = Vec::new();
    for (at, line) in text.split('\n').enumerate() {
        if at > 0 {
            steps.push("input keyevent KEYCODE_ENTER".to_owned());
        }
        // `input text` types a space for `%s`, so a written `%s` goes in two parts.
        for (part, words) in line.split("%s").enumerate() {
            let words = if part > 0 { format!("s{words}") } else { words.to_owned() };
            let words = if part < line.matches("%s").count() { words + "%" } else { words };
            if !words.is_empty() {
                steps.push(format!("input text {}", quoted(&words.replace(' ', "%s"))));
            }
        }
    }
    Ok(steps)
}

pub(super) async fn write(phone: &str, text: &str) -> Result<(), String> {
    adb(phone, &["shell", &typing(text)?.join(" && ")], LOOK_AGAIN * 2).await.map(drop)
}

/// What is on the screen, as `uiautomator` writes it.
pub(super) async fn screen(phone: &str) -> Result<String, String> {
    let there = format!("/data/local/tmp/ap-{}.xml", std::process::id());
    let said = adb(phone, &["shell", &format!("uiautomator dump {there} >/dev/null && cat {there}; rm -f {there}")], LOOK_AGAIN * 2).await?;
    if said.contains("<hierarchy") { Ok(said) } else { Err("the screen could not be read; it may still be moving, so try again".into()) }
}

/// Text as one word for the shell on the phone.
pub(super) fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The first line of the output is the moment to continue from.
pub(super) async fn logs(phone: &str, app: Option<&str>, since: Option<&str>) -> Done {
    let now = adb(phone, &["shell", "date +%s.%N"], SHELL_LIMIT).await?;
    let now: String = now.trim().chars().take_while(|letter| letter.is_ascii_digit() || *letter == '.').take(14).collect();
    let since = since.filter(|since| since.chars().all(|letter| letter.is_ascii_digit() || letter == '.')).unwrap_or(LOG_LINES);
    let of_app = app.map(|app| format!(" --pid=$(pidof -s {app})")).unwrap_or_default();
    let text = adb(phone, &["shell", &format!("logcat -d -v time -T {since}{of_app}")], LOOK_AGAIN).await.map_err(|problem| match app {
        Some(app) => format!("{app} is not running, or its log could not be read: {problem}"),
        None => problem,
    })?;
    Ok(("Read the log.".into(), Some(format!("{now}\n{}", last_part(&text)))))
}

pub(super) fn last_part(text: &str) -> &str {
    let mut from = text.len().saturating_sub(MAX_LOG);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    &text[from..]
}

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
                access: None,
                address: None,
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

    fn emulators(&self) -> HashSet<String> {
        self.told.iter().filter(|(_, told)| told.emulated).map(|((serial, _), _)| serial.clone()).collect()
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
            *phones.emulators.lock().unwrap_or_else(|p| p.into_inner()) = self.emulators();
            phones.see(&phones.android, found);
        }
        reading.abort();
        Ok(())
    }
}

pub(super) async fn watch(phones: Arc<Phones>) {
    loop {
        let Some(program) = program() else {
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

    #[test]
    fn typed_text_arrives_as_it_was_given() {
        assert_eq!(typing("it's 5%\nok").unwrap(), ["input text 'it'\\''s%s5%'", "input keyevent KEYCODE_ENTER", "input text 'ok'"]);
        assert_eq!(typing("a%sb").unwrap(), ["input text 'a%'", "input text 'sb'"]);
        assert!(typing("caf\u{e9}").unwrap_err().contains('\u{e9}'));
    }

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
