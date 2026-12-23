use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use autopilot_contracts::devices::DeviceFact;
use autopilot_contracts::phones::{DeviceTemplate, PhonePlatform};
use autopilot_worker_kit::binaries::which_all;
use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::paths::home_dir;
use serde_json::Value;

use super::android::last_part;
use super::made::Pristine;
use super::verbs::Done;

const COMMAND_LIMIT: Duration = Duration::from_secs(30);
const INSTALL_LIMIT: Duration = Duration::from_secs(5 * 60);
/// The first start on a busy Mac took almost two minutes.
const BOOT_LIMIT: Duration = Duration::from_secs(5 * 60);
const XCRUN: &str = "/usr/bin/xcrun";
/// The settings `simctl ui` reads and writes.
const LOOKS: [&str; 3] = ["appearance", "increase_contrast", "content_size"];
/// Preferences a run may change: their domain and name.
const PREFERENCES: [(&str, &str); 6] = [
    ("NSGlobalDomain", "AppleLanguages"),
    ("NSGlobalDomain", "AppleLocale"),
    ("com.apple.Accessibility", "ReduceMotionEnabled"),
    ("com.apple.Accessibility", "ReduceTransparencyEnabled"),
    ("com.apple.Accessibility", "EnhancedTextLegibilityEnabled"),
    ("com.apple.Accessibility", "VoiceOverTouchEnabled"),
];
const PHOTOS: &str = "Media/DCIM/";

pub(super) async fn simctl(args: &[&str], limit: Duration) -> Result<String, String> {
    let args: Vec<&str> = ["simctl"].into_iter().chain(args.iter().copied()).collect();
    let out = command::output(XCRUN, &args, CommandOptions { timeout: Some(limit), ..Default::default() }).await;
    if out.timed_out {
        return Err(format!("the simulator did not answer within {} seconds", limit.as_secs()));
    }
    let said = out.stderr.lines().map(str::trim).rfind(|line| !line.is_empty() && !line.starts_with("An error was encountered")).unwrap_or("simctl failed");
    if out.ok() { Ok(out.stdout) } else { Err(said.to_owned()) }
}

async fn list(what: &str) -> Option<Value> {
    serde_json::from_str(&simctl(&["list", "-j", what], COMMAND_LIMIT).await.ok()?).ok()
}

fn number(name: &str) -> Option<u64> {
    name.strip_prefix("iPhone ")?.parse().ok()
}

/// The simulators worth making from what `simctl list runtimes` says: of each iOS version, newest first, a phone and a tablet.
fn offered(runtimes: &Value) -> Vec<(DeviceTemplate, String, String)> {
    let mut usable: Vec<&Value> = runtimes["runtimes"].as_array().into_iter().flatten().filter(|runtime| runtime["isAvailable"] == true && runtime["platform"] == "iOS").collect();
    let version = |runtime: &Value| -> Vec<u64> { runtime["version"].as_str().unwrap_or_default().split('.').filter_map(|part| part.parse().ok()).collect() };
    usable.sort_by_key(|runtime| std::cmp::Reverse(version(runtime)));
    let mut found = Vec::new();
    for runtime in usable {
        let kinds = || runtime["supportedDeviceTypes"].as_array().into_iter().flatten().filter_map(|kind| Some((kind["name"].as_str()?, kind["identifier"].as_str()?)));
        let phone = kinds().filter_map(|(name, id)| Some((number(name)?, name, id))).max().map(|(_, name, id)| (name, id, "phone"));
        // Xcode lists the newest first.
        let tablet = kinds().find(|(name, _)| name.starts_with("iPad (")).or_else(|| kinds().find(|(name, _)| name.starts_with("iPad"))).map(|(name, id)| (name, id, "tablet"));
        for (name, kind, form) in phone.into_iter().chain(tablet) {
            let facts = [("os.version", runtime["version"].as_str()), ("model", Some(name)), ("form", Some(form)), ("abi", Some(if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" })), ("link", Some("local"))];
            let facts = facts.into_iter().filter_map(|(key, value)| Some(DeviceFact { key: key.into(), value: value?.into() })).collect();
            let Some(system) = runtime["identifier"].as_str() else { continue };
            found.push((DeviceTemplate { platform: PhonePlatform::Ios, name: format!("{name} simulator"), facts }, kind.to_owned(), system.to_owned()));
        }
    }
    found
}

pub(super) async fn templates() -> Vec<DeviceTemplate> {
    let Some(select) = which_all("xcode-select", &[]).into_iter().next().filter(|_| cfg!(target_os = "macos")) else { return Vec::new() };
    if !command::output(&select.display().to_string(), &["-p"], CommandOptions { timeout: Some(COMMAND_LIMIT), ..Default::default() }).await.ok() {
        return Vec::new();
    }
    list("runtimes").await.map(|runtimes| offered(&runtimes).into_iter().map(|(template, ..)| template).collect()).unwrap_or_default()
}

/// Makes the simulator and gives its UDID.
pub(super) async fn create(name: &str, template: &DeviceTemplate) -> Result<String, String> {
    let runtimes = list("runtimes").await.ok_or("Xcode did not say which simulators it can make")?;
    let (_, kind, system) = offered(&runtimes).into_iter().find(|(offered, ..)| offered == template).ok_or_else(|| format!("Xcode can no longer make an {}", template.name))?;
    simctl(&["create", name, &kind, &system], INSTALL_LIMIT).await.map(|udid| udid.trim().to_owned())
}

/// The state of a simulator, `Booted` or `Shutdown`; `None` when there is none with this name or UDID. An error says nothing.
pub(super) async fn state(udid: &str) -> Result<Option<String>, String> {
    let devices = list("devices").await.ok_or("Xcode did not list its simulators")?;
    let mut all = devices["devices"].as_object().into_iter().flatten().flat_map(|(_, devices)| devices.as_array().into_iter().flatten());
    Ok(all.find(|device| device["udid"] == udid).and_then(|device| device["state"].as_str()).map(str::to_owned))
}

/// The UDID of a simulator that was made under this name, by a worker that stopped before it wrote the UDID down.
pub(super) async fn named(name: &str) -> Option<String> {
    let devices = list("devices").await?;
    let mut all = devices["devices"].as_object()?.iter().flat_map(|(_, devices)| devices.as_array().into_iter().flatten());
    all.find(|device| device["name"] == name).and_then(|device| device["udid"].as_str()).map(str::to_owned)
}

pub(super) async fn boot(udid: &str) -> Result<(), String> {
    if state(udid).await? != Some("Booted".into()) {
        let _ = simctl(&["boot", udid], BOOT_LIMIT).await;
    }
    simctl(&["bootstatus", udid, "-b"], BOOT_LIMIT).await.map(drop)
}

pub(super) async fn stop(udid: &str) {
    let _ = simctl(&["shutdown", udid], COMMAND_LIMIT * 2).await;
}

pub(super) async fn delete(udid: &str) -> Result<(), String> {
    stop(udid).await;
    match simctl(&["delete", udid], INSTALL_LIMIT).await {
        Err(problem) if state(udid).await?.is_some() => Err(problem),
        _ => Ok(()),
    }
}

pub(super) async fn erase(udid: &str) -> Result<(), String> {
    stop(udid).await;
    simctl(&["erase", udid], INSTALL_LIMIT).await.map(drop)
}

fn data(udid: &str) -> PathBuf {
    home_dir().join("Library/Developer/CoreSimulator/Devices").join(udid).join("data")
}

/// The apps that did not come with iOS, with the names of their programs.
async fn apps(udid: &str) -> Result<BTreeMap<String, String>, String> {
    let list = simctl(&["listapps", udid], COMMAND_LIMIT).await?;
    let options = CommandOptions { timeout: Some(COMMAND_LIMIT), stdin: Some(list.as_bytes()), ..Default::default() };
    let out = command::output("/usr/bin/plutil", &["-convert", "json", "-o", "-", "-"], options).await;
    let all: BTreeMap<String, Value> = serde_json::from_str(&out.stdout).map_err(|_| "the simulator did not say which apps it has".to_owned())?;
    let program = |app: &Value| app["CFBundleExecutable"].as_str().unwrap_or_default().to_owned();
    Ok(all.iter().filter(|(_, app)| app["ApplicationType"] == "User").map(|(id, app)| (id.clone(), program(app))).collect())
}

/// Photos, and the documents in the Files app, by their place under the simulator's data.
async fn files(udid: &str) -> BTreeSet<String> {
    let root = data(udid);
    let walk = move || {
        let mut found = BTreeSet::new();
        let groups = std::fs::read_dir(root.join("Containers/Shared/AppGroup")).into_iter().flatten().flatten().map(|group| group.path().join("File Provider Storage"));
        let mut left: Vec<PathBuf> = groups.chain([root.join(PHOTOS)]).collect();
        while let Some(folder) = left.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => left.push(entry.path()),
                    _ => found.extend(entry.path().strip_prefix(&root).ok().map(|path| path.display().to_string())),
                }
            }
        }
        found
    };
    tokio::task::spawn_blocking(walk).await.unwrap_or_default()
}

/// A preference as the property list that `defaults import` or `write` takes back; `None` when it is not set.
async fn preference(udid: &str, domain: &str, name: &str) -> Option<String> {
    let out = simctl(&["spawn", udid, "defaults", "read", domain, name], COMMAND_LIMIT).await.ok()?;
    Some(out.split_whitespace().collect::<Vec<_>>().join(" "))
}

async fn settings(udid: &str) -> Result<BTreeMap<String, String>, String> {
    let mut found = BTreeMap::new();
    for look in LOOKS {
        found.insert(look.to_owned(), simctl(&["ui", udid, look], COMMAND_LIMIT).await?.trim().to_owned());
    }
    for (domain, name) in PREFERENCES {
        if let Some(value) = preference(udid, domain, name).await {
            found.insert(format!("{domain} {name}"), value);
        }
    }
    Ok(found)
}

async fn copy_folder(from: &Path, to: &Path) -> Result<(), String> {
    let _ = tokio::fs::remove_dir_all(to).await;
    let (from, to) = (from.display().to_string(), to.display().to_string());
    let out = command::output("/bin/cp", &["-cRp", &from, &to], CommandOptions { timeout: Some(INSTALL_LIMIT), ..Default::default() }).await;
    if out.ok() { Ok(()) } else { Err(out.stderr.trim().to_owned()) }
}

/// Notes the simulator as it is before any run has it, and keeps its empty photo library in `media`.
pub(super) async fn pristine(udid: &str, media: &Path) -> Result<Pristine, String> {
    let settings = settings(udid).await?;
    stop(udid).await;
    copy_folder(&data(udid).join("Media"), media).await.map_err(|problem| format!("could not keep its empty photo library: {problem}"))?;
    boot(udid).await?;
    Ok(Pristine { apps: apps(udid).await?.into_keys().collect(), files: files(udid).await, settings })
}

/// Makes the simulator as it was before any run had it.
pub(super) async fn clean(udid: &str, before: &Pristine, media: &Path) -> Result<(), String> {
    for app in apps(udid).await?.into_keys().filter(|app| !before.apps.contains(app)) {
        let _ = simctl(&["terminate", udid, &app], COMMAND_LIMIT).await;
        simctl(&["uninstall", udid, &app], INSTALL_LIMIT).await.map_err(|problem| format!("Could not remove {app}: {problem}."))?;
    }
    for always in [&["keychain", udid, "reset"][..], &["privacy", udid, "reset", "all"], &["location", udid, "clear"], &["status_bar", udid, "clear"]] {
        let _ = simctl(always, COMMAND_LIMIT).await;
    }
    let now = settings(udid).await?;
    let mut restart = false;
    for look in LOOKS.iter().filter(|look| now.get(**look) != before.settings.get(**look)) {
        if let Some(value) = before.settings.get(*look) {
            simctl(&["ui", udid, look, value], COMMAND_LIMIT).await.map_err(|problem| format!("Could not put back {look}: {problem}."))?;
        }
    }
    for (domain, name) in PREFERENCES {
        let key = format!("{domain} {name}");
        if now.get(&key) == before.settings.get(&key) {
            continue;
        }
        let put = match before.settings.get(&key) {
            Some(value) => simctl(&["spawn", udid, "defaults", "write", domain, name, value], COMMAND_LIMIT).await,
            None => simctl(&["spawn", udid, "defaults", "delete", domain, name], COMMAND_LIMIT).await,
        };
        put.map_err(|problem| format!("Could not put back {name}: {problem}."))?;
        restart = true;
    }
    let added: Vec<String> = files(udid).await.into_iter().filter(|file| !before.files.contains(file)).collect();
    let photos = added.iter().any(|file| file.starts_with(PHOTOS));
    for file in added.iter().filter(|file| !file.starts_with(PHOTOS)) {
        tokio::fs::remove_file(data(udid).join(file)).await.map_err(|err| format!("Could not remove {file}: {err}."))?;
    }
    if restart || photos {
        stop(udid).await;
        if photos {
            copy_folder(media, &data(udid).join("Media")).await.map_err(|problem| format!("Could not empty the photo library: {problem}."))?;
        }
        boot(udid).await?;
    }
    Ok(())
}

/// The `.app` in a zip or `.ipa`, unpacked into `folder`.
async fn unpacked(file: &Path, folder: &Path) -> Result<PathBuf, String> {
    let (from, to) = (file.display().to_string(), folder.display().to_string());
    command::output("/usr/bin/unzip", &["-q", &from, "-d", &to], CommandOptions { timeout: Some(INSTALL_LIMIT), ..Default::default() }).await;
    let app = |folder: PathBuf| std::fs::read_dir(folder).ok()?.flatten().map(|entry| entry.path()).find(|path| path.extension().is_some_and(|extension| extension == "app"));
    app(folder.join("Payload")).or_else(|| app(folder.to_owned())).ok_or_else(|| format!("{} has no app in it", file.display()))
}

pub(super) async fn install(udid: &str, file: &Path) -> Done {
    let folder = tempfile::tempdir().map_err(|err| err.to_string())?;
    let app = if file.is_dir() { file.to_owned() } else { unpacked(file, folder.path()).await? };
    simctl(&["install", udid, &app.display().to_string()], INSTALL_LIMIT).await.map_err(|problem| format!("{problem} A simulator takes an app built for the simulator, not for a phone."))?;
    Ok(("Installed. It is removed again when this run gives the simulator back.".into(), None))
}

pub(super) async fn launch(udid: &str, app: &str) -> Done {
    simctl(&["launch", "--terminate-running-process", udid, app], COMMAND_LIMIT * 2).await?;
    Ok((format!("Launched {app}."), None))
}

pub(super) async fn capture(udid: &str, seconds: Option<i64>, to: &Path) -> Result<(), String> {
    let to = to.display().to_string();
    let Some(seconds) = seconds else { return simctl(&["io", udid, "screenshot", "--type=png", &to], COMMAND_LIMIT * 2).await.map(drop) };
    // `recordVideo` finishes its file when it is interrupted.
    let line = "xcrun simctl io \"$1\" recordVideo --codec=h264 --force \"$2\" & recording=$!; sleep \"$3\"; kill -INT $recording; wait $recording";
    let limit = Duration::from_secs(seconds as u64 + 60);
    let out = command::output("/bin/sh", &["-c", line, "sh", udid, &to, &seconds.to_string()], CommandOptions { timeout: Some(limit), ..Default::default() }).await;
    if Path::new(&to).exists() { Ok(()) } else { Err(out.stderr.lines().last().unwrap_or("nothing was recorded").to_owned()) }
}

/// The first line of the output is the moment to continue from.
pub(super) async fn logs(udid: &str, app: Option<&str>, since: Option<&str>) -> Done {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|since| since.as_secs()).unwrap_or_default();
    let program = match app {
        Some(app) => Some(apps(udid).await?.remove(app).ok_or_else(|| format!("{app} is not installed"))?),
        None => None,
    };
    let start = since.filter(|since| since.chars().all(|letter| letter.is_ascii_digit())).map_or_else(|| now.saturating_sub(60).to_string(), str::to_owned);
    let start = format!("@{start}");
    let only = program.map(|program| format!("process == \"{}\"", program.replace(['"', '\\'], "")));
    let mut args = vec!["spawn", udid, "log", "show", "--style", "compact", "--start", &start];
    args.extend(only.iter().flat_map(|only| ["--predicate", only.as_str()]));
    let text = simctl(&args, COMMAND_LIMIT * 2).await?;
    Ok(("Read the log.".into(), Some(format!("{now}\n{}", last_part(&text)))))
}

/// Whether one of these command lines uses the simulator from outside: `simctl` or `xcodebuild` with its UDID.
fn used_by(commands: &str, udid: &str) -> bool {
    commands.lines().any(|line| line.contains(udid) && !line.contains("/CoreSimulator/Devices/") && !line.contains("launchd_sim"))
}

pub(super) async fn in_use(udid: &str) -> bool {
    let out = command::output("/bin/ps", &["-Axo", "command="], CommandOptions { timeout: Some(COMMAND_LIMIT), ..Default::default() }).await;
    used_by(&out.stdout, udid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_ios_version_offers_its_newest_plain_phone_and_a_tablet() {
        let kinds = |names: &[&str]| names.iter().map(|name| json!({ "name": name, "identifier": format!("type.{name}") })).collect::<Vec<_>>();
        let runtimes = json!({ "runtimes": [
            { "identifier": "ios-26", "platform": "iOS", "version": "26.1", "isAvailable": true, "supportedDeviceTypes": kinds(&["iPhone 16", "iPhone 17", "iPhone 17 Pro", "iPad mini", "iPad (A16)", "iPad (8th generation)"]) },
            { "identifier": "ios-27", "platform": "iOS", "version": "27.0", "isAvailable": true, "supportedDeviceTypes": kinds(&["iPhone 9", "iPhone 18 Pro", "iPhone 17"]) },
            { "identifier": "ios-28", "platform": "iOS", "version": "28.0", "isAvailable": false, "supportedDeviceTypes": kinds(&["iPhone 19"]) },
            { "identifier": "watch", "platform": "watchOS", "version": "13.0", "isAvailable": true, "supportedDeviceTypes": kinds(&["iPhone 17"]) } ] });
        let offered = offered(&runtimes);
        let seen: Vec<_> = offered.iter().map(|(template, kind, system)| (template.made().title(), kind.as_str(), system.as_str())).collect();
        assert_eq!(
            seen,
            [
                ("iPhone 17 simulator (iOS 27.0)".to_owned(), "type.iPhone 17", "ios-27"),
                ("iPhone 17 simulator (iOS 26.1)".to_owned(), "type.iPhone 17", "ios-26"),
                ("iPad (A16) simulator (iOS 26.1)".to_owned(), "type.iPad (A16)", "ios-26"),
            ]
        );
    }

    #[test]
    fn a_tool_on_the_mac_uses_the_simulator_and_its_own_processes_do_not() {
        let own = "/Applications/Xcode.app/launchd_sim /Users/me/Library/Developer/CoreSimulator/Devices/UDID-1/data/var/run/launchd_bootstrap.plist\n/Users/me/Library/Developer/CoreSimulator/Devices/UDID-1/data/Containers/Bundle/Application/X/App.app/App\n";
        assert!(!used_by(own, "UDID-1"));
        assert!(used_by(&format!("{own}xcodebuild test -destination id=UDID-1\n"), "UDID-1"));
        assert!(!used_by("xcodebuild test -destination id=UDID-2\n", "UDID-1"));
    }
}
