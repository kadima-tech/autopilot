use std::collections::{BTreeMap, BTreeSet};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use autopilot_contracts::devices::DeviceFact;
use autopilot_contracts::phones::{DeviceTemplate, PhonePlatform};
use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::env::raw_var;

use super::android::{adb, program, quoted, SHELL_LIMIT};
use super::made::Pristine;

/// The first start, on a slow disk or a busy computer, takes minutes.
const BOOT_LIMIT: Duration = Duration::from_secs(6 * 60);
const STOP_LIMIT: Duration = Duration::from_secs(20);
const CHECK_LIMIT: Duration = Duration::from_secs(20);
const LOOK_AGAIN: Duration = Duration::from_millis(500);
/// The console ports from which adb finds an emulator again after its adb daemon restarts. An emulator started by hand takes
/// the lowest free one, so these are taken from the top.
const PORTS: std::ops::RangeInclusive<u16> = 5554..=5584;
const ABI: &str = if cfg!(target_arch = "aarch64") { "arm64-v8a" } else { "x86_64" };
const PHONE_IMAGES: [&str; 5] = ["google_apis", "google_apis_ps16k", "default", "google_apis_playstore", "google_apis_playstore_ps16k"];
const TABLET_IMAGES: [&str; 2] = ["google_apis_tablet", "google_apis_playstore_tablet"];
const LOCALE: &str = "locale";
const LOCALES: &str = "system system_locales";
const NIGHT: &str = "night mode";
/// Where a run may change something: the table and name for `settings`.
const SETTINGS: [(&str, &str); 14] = [
    ("system", "font_scale"),
    ("system", "accelerometer_rotation"),
    ("system", "user_rotation"),
    ("global", "window_animation_scale"),
    ("global", "transition_animation_scale"),
    ("global", "animator_duration_scale"),
    ("global", "http_proxy"),
    ("global", "global_http_proxy_host"),
    ("global", "global_http_proxy_port"),
    ("global", "global_http_proxy_exclusion_list"),
    ("global", "airplane_mode_on"),
    ("secure", "location_mode"),
    ("secure", "display_density_forced"),
    ("secure", "enabled_accessibility_services"),
];
const UNSET: &str = "null";
/// Where an emulator is until it is told otherwise.
const PLACE: [&str; 2] = ["-122.084", "37.422"];

struct Image {
    /// Relative to the SDK, as an AVD names it.
    folder: String,
    tag: String,
    api: u32,
    version: String,
}

/// The Android SDK, when it has the emulator.
fn sdk() -> Option<PathBuf> {
    let named = ["ANDROID_HOME", "ANDROID_SDK_ROOT"].into_iter().filter_map(raw_var).map(PathBuf::from);
    let around = program().and_then(|adb| Some(adb.parent()?.parent()?.to_owned()));
    named.chain(around).find(|sdk| emulator(sdk).exists())
}

fn emulator(sdk: &Path) -> PathBuf {
    sdk.join("emulator").join(if cfg!(windows) { "emulator.exe" } else { "emulator" })
}

fn property<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().find_map(|line| line.trim().strip_prefix(name)?.strip_prefix('=')).map(str::trim)
}

/// The system images on this computer that it can run at full speed, the newest Android first.
fn images(sdk: &Path) -> Vec<Image> {
    let folders = |path: PathBuf| std::fs::read_dir(path).into_iter().flatten().flatten().map(|entry| entry.path());
    let mut found: Vec<Image> = folders(sdk.join("system-images"))
        .flat_map(folders)
        .filter_map(|folder| {
            let folder = folder.join(ABI);
            let about = std::fs::read_to_string(folder.join("source.properties")).ok()?;
            let api: u32 = property(&about, "AndroidVersion.ApiLevel")?.split('.').next()?.parse().ok()?;
            if property(&about, "AndroidVersion.CodeName").is_some_and(|name| !name.is_empty() && name != "REL") {
                return None;
            }
            let built = std::fs::read_to_string(folder.join("build.prop")).unwrap_or_default();
            let version = property(&built, "ro.build.version.release").map_or_else(|| api.saturating_sub(20).to_string(), str::to_owned);
            Some(Image { folder: format!("{}/", folder.strip_prefix(sdk).ok()?.display()), tag: property(&about, "SystemImage.TagId")?.to_owned(), api, version })
        })
        .collect();
    found.sort_by_key(|image| std::cmp::Reverse(image.api));
    found
}

fn image<'a>(images: &'a [Image], version: &str, form: &str) -> Option<&'a Image> {
    let tags: Vec<&str> = if form == "tablet" { TABLET_IMAGES.iter().chain(&PHONE_IMAGES).copied().collect() } else { PHONE_IMAGES.to_vec() };
    tags.iter().find_map(|tag| images.iter().find(|image| image.version == version && image.tag == *tag))
}

fn offered(images: &[Image]) -> Vec<DeviceTemplate> {
    let mut versions: Vec<&str> = images.iter().map(|image| image.version.as_str()).collect();
    versions.dedup();
    let forms = versions.iter().flat_map(|version| ["phone", "tablet"].map(|form| (*version, form)));
    forms
        .filter(|(version, form)| image(images, version, form).is_some())
        .map(|(version, form)| DeviceTemplate {
            platform: PhonePlatform::Android,
            name: format!("Android {form} emulator"),
            facts: [("os.version", version), ("form", form), ("abi", ABI), ("link", "local")].map(|(key, value)| DeviceFact { key: key.into(), value: value.into() }).into(),
        })
        .collect()
}

pub(super) async fn templates() -> Vec<DeviceTemplate> {
    let Some(sdk) = sdk() else { return Vec::new() };
    let check = command::output(&emulator(&sdk).display().to_string(), &["-accel-check"], CommandOptions { timeout: Some(CHECK_LIMIT), ..Default::default() }).await;
    if check.ok() { offered(&images(&sdk)) } else { Vec::new() }
}

fn fact<'a>(template: &'a DeviceTemplate, key: &str) -> &'a str {
    template.facts.iter().find(|fact| fact.key == key).map(|fact| fact.value.as_str()).unwrap_or_default()
}

/// Writes the AVD itself: `avdmanager` needs a Java that not every computer has.
pub(super) async fn create(name: &str, template: &DeviceTemplate, avds: &Path) -> Result<(), String> {
    let sdk = sdk().ok_or("the Android emulator is not installed here")?;
    let images = images(&sdk);
    let form = fact(template, "form");
    let image = image(&images, fact(template, "os.version"), form).ok_or("its Android system image is no longer installed")?;
    let folder = avds.join(format!("{name}.avd"));
    let (width, height, density) = if form == "tablet" { (2560, 1600, 320) } else { (1080, 2400, 420) };
    let about = format!("avd.ini.encoding=UTF-8\npath={}\ntarget=android-{}\n", folder.display(), image.api);
    let config = format!(
        "avd.ini.encoding=UTF-8\nAvdId={name}\navd.ini.displayname={name}\nabi.type={ABI}\nhw.cpu.arch={arch}\nhw.cpu.ncore=4\nhw.ramSize=2G\nvm.heapSize=256M\nhw.lcd.width={width}\nhw.lcd.height={height}\nhw.lcd.density={density}\n\
         hw.keyboard=yes\nhw.mainKeys=no\nhw.gpu.enabled=yes\nhw.gpu.mode=auto\nhw.sdCard=no\ndisk.dataPartition.size=6G\nimage.sysdir.1={image}\ntag.id={tag}\nPlayStore.enabled={store}\n",
        arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" },
        image = image.folder,
        tag = image.tag,
        store = image.tag.contains("playstore"),
    );
    let written = async {
        tokio::fs::create_dir_all(&folder).await?;
        tokio::fs::write(folder.join("config.ini"), config).await?;
        tokio::fs::write(avds.join(format!("{name}.ini")), about).await
    };
    written.await.map_err(|err| format!("could not write the emulator down: {err}"))
}

/// The serial number of this emulator, when it runs.
pub(super) async fn running(name: &str) -> Option<String> {
    let program = program()?;
    let list = command::output(&program.display().to_string(), &["devices"], CommandOptions { timeout: Some(SHELL_LIMIT), ..Default::default() }).await;
    for serial in list.stdout.lines().filter_map(|line| line.split_whitespace().next()).filter(|serial| serial.starts_with("emulator-")) {
        let known = adb(serial, &["emu", "avd", "name"], SHELL_LIMIT).await.ok();
        if known.is_some_and(|known| known.lines().next().map(str::trim) == Some(name)) {
            return Some(serial.to_owned());
        }
    }
    None
}

fn free_port() -> Option<u16> {
    let free = |port: u16| TcpListener::bind(("127.0.0.1", port)).is_ok();
    PORTS.rev().step_by(2).find(|port| free(*port) && free(port + 1))
}

async fn answers(serial: &str) -> bool {
    adb(serial, &["shell", "getprop sys.boot_completed; pm path android"], SHELL_LIMIT).await.is_ok_and(|said| said.trim_start().starts_with('1') && said.contains("package:"))
}

/// Starts the emulator without a window and waits until Android answers. Gives its serial number.
pub(super) async fn boot(name: &str, avds: &Path, wipe: bool) -> Result<String, String> {
    let until = tokio::time::Instant::now() + BOOT_LIMIT;
    let mut started = None;
    let serial = match running(name).await {
        Some(serial) => serial,
        None => {
            let sdk = sdk().ok_or("the Android emulator is not installed here")?;
            let port = free_port().ok_or("too many emulators run on this computer")?;
            let log = avds.join(format!("{name}.log"));
            let said = std::fs::File::create(&log).and_then(|file| Ok((file.try_clone()?, file))).map_err(|err| err.to_string())?;
            let mut command = tokio::process::Command::new(emulator(&sdk));
            command.args(["-avd", name, "-port", &port.to_string(), "-no-window", "-no-audio", "-no-boot-anim", "-no-snapshot", "-gpu", if cfg!(target_os = "macos") { "host" } else { "auto" }]);
            command.args(wipe.then_some("-wipe-data"));
            command.env("ANDROID_AVD_HOME", avds).env("ANDROID_HOME", &sdk).env("ANDROID_SDK_ROOT", &sdk);
            command.stdin(Stdio::null()).stdout(said.0).stderr(said.1);
            // It outlives this worker, which finds it again by its name.
            #[cfg(unix)]
            command.process_group(0);
            started = Some((command.spawn().map_err(|err| format!("the emulator did not start: {err}"))?, log));
            format!("emulator-{port}")
        }
    };
    while !answers(&serial).await {
        if let Some((emulator, log)) = &mut started {
            if emulator.try_wait().is_ok_and(|ended| ended.is_some()) {
                let said = tokio::fs::read_to_string(log).await.unwrap_or_default();
                let why = said.lines().rev().find(|line| line.contains("ERROR") || line.contains("FATAL")).unwrap_or("it ended without saying why");
                return Err(format!("the emulator did not start: {}", why.trim()));
            }
        }
        if tokio::time::Instant::now() > until {
            let _ = adb(&serial, &["emu", "kill"], SHELL_LIMIT).await;
            return Err(format!("Android did not start within {} minutes", BOOT_LIMIT.as_secs() / 60));
        }
        tokio::time::sleep(LOOK_AGAIN).await;
    }
    Ok(serial)
}

pub(super) async fn stop(name: &str) {
    let Some(serial) = running(name).await else { return };
    let _ = adb(&serial, &["shell", "sync"], SHELL_LIMIT).await;
    let _ = adb(&serial, &["emu", "kill"], SHELL_LIMIT).await;
    let until = tokio::time::Instant::now() + STOP_LIMIT;
    while running(name).await.is_some() && tokio::time::Instant::now() < until {
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}

pub(super) async fn delete(name: &str, avds: &Path) -> Result<(), String> {
    stop(name).await;
    if running(name).await.is_some() {
        return Err("it does not stop".into());
    }
    for file in [avds.join(format!("{name}.ini")), avds.join(format!("{name}.log"))] {
        let _ = tokio::fs::remove_file(file).await;
    }
    match tokio::fs::remove_dir_all(avds.join(format!("{name}.avd"))).await {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.to_string()),
        _ => Ok(()),
    }
}

async fn apps(serial: &str) -> Result<BTreeSet<String>, String> {
    let list = adb(serial, &["shell", "pm list packages -3"], SHELL_LIMIT).await?;
    Ok(list.lines().filter_map(|line| line.trim().strip_prefix("package:")).map(str::to_owned).collect())
}

/// Everything in shared storage and the shell's folder, except what apps keep for themselves.
async fn files(serial: &str) -> Result<BTreeSet<String>, String> {
    let list = adb(serial, &["shell", "find /sdcard/ /data/local/tmp -mindepth 1 -path /sdcard/Android -prune -o -print 2>/dev/null; true"], SHELL_LIMIT * 2).await?;
    Ok(list.lines().map(str::trim).filter(|line| line.starts_with('/') && !line.contains("/.thumbnails")).map(str::to_owned).collect())
}

async fn settings(serial: &str) -> Result<BTreeMap<String, String>, String> {
    let names = SETTINGS.iter().map(|(table, name)| format!("{table} {name}")).chain([LOCALES.to_owned()]);
    let ask: Vec<String> = names.map(|name| format!("echo \"{name}=$(settings get {name})\"")).collect();
    let line = format!("{}; echo \"{NIGHT}=$(cmd uimode night)\"; echo \"{LOCALE}=$(am get-config | head -n 1 | grep -o -E '[a-z]{{2,3}}-r[A-Z]{{2}}')\"", ask.join("; "));
    let said = adb(serial, &["shell", &line], SHELL_LIMIT * 2).await?;
    Ok(said.lines().filter_map(|line| line.trim().split_once('=')).map(|(name, value)| (name.to_owned(), value.trim().trim_start_matches("Night mode: ").to_owned())).collect())
}

pub(super) async fn pristine(serial: &str) -> Result<Pristine, String> {
    Ok(Pristine { apps: apps(serial).await?, files: files(serial).await?, settings: settings(serial).await? })
}

/// Makes the emulator as it was before any run had it.
pub(super) async fn clean(serial: &str, before: &Pristine) -> Result<(), String> {
    for app in apps(serial).await?.iter().filter(|app| !before.apps.contains(*app)) {
        let _ = adb(serial, &["shell", &format!("dpm remove-active-admin --user 0 {app} 2>/dev/null")], SHELL_LIMIT).await;
        adb(serial, &["uninstall", app], SHELL_LIMIT * 6).await.map_err(|problem| format!("Could not remove {app}: {problem}."))?;
    }
    let added: Vec<String> = files(serial).await?.iter().filter(|file| !before.files.contains(*file)).map(|file| quoted(file)).collect();
    for some in added.chunks(50) {
        adb(serial, &["shell", &format!("rm -rf {}", some.join(" "))], SHELL_LIMIT).await.map_err(|problem| format!("Could not remove files: {problem}."))?;
    }
    for all in [&["forward", "--remove-all"][..], &["reverse", "--remove-all"]] {
        let _ = adb(serial, all, SHELL_LIMIT).await;
    }
    let now = settings(serial).await?;
    let changed = |name: &str| now.get(name) != before.settings.get(name);
    let old = |name: &str| before.settings.get(name).map(String::as_str).unwrap_or(UNSET);
    if changed("global http_proxy") {
        // Android keeps using a proxy whose setting is only deleted.
        adb(serial, &["shell", "settings put global http_proxy :0"], SHELL_LIMIT).await?;
    }
    for (table, name) in SETTINGS {
        let key = format!("{table} {name}");
        if !changed(&key) && !(table == "global" && name.contains("proxy")) {
            continue;
        }
        let line = if old(&key) == UNSET { format!("settings delete {table} {name}") } else { format!("settings put {table} {name} {}", quoted(old(&key))) };
        adb(serial, &["shell", &line], SHELL_LIMIT).await.map_err(|problem| format!("Could not put back {name}: {problem}."))?;
    }
    if changed(NIGHT) {
        adb(serial, &["shell", &format!("cmd uimode night {}", quoted(old(NIGHT)))], SHELL_LIMIT).await.map_err(|problem| format!("Could not put back dark mode: {problem}."))?;
    }
    adb(serial, &["emu", "geo", "fix", PLACE[0], PLACE[1]], SHELL_LIMIT).await?;
    // A language that was only set shows at the next start.
    let set = now.get(LOCALES).filter(|set| *set != UNSET && set.split(',').next() != Some(&old(LOCALE).replace("-r", "-")));
    if changed(LOCALE) || set.is_some() {
        adb(serial, &["shell", &format!("settings put {LOCALES} {}", old(LOCALE).replace("-r", "-"))], SHELL_LIMIT).await?;
        if changed(LOCALE) {
            restart(serial).await?;
            if settings(serial).await?.get(LOCALE) != before.settings.get(LOCALE) {
                return Err("Could not put back the language.".into());
            }
        }
    }
    Ok(())
}

async fn restart(serial: &str) -> Result<(), String> {
    let start = || async { adb(serial, &["shell", "cat /proc/sys/kernel/random/boot_id"], SHELL_LIMIT).await.ok() };
    let old = start().await;
    adb(serial, &["reboot"], SHELL_LIMIT).await?;
    let until = tokio::time::Instant::now() + BOOT_LIMIT;
    loop {
        tokio::time::sleep(LOOK_AGAIN).await;
        if start().await.is_some_and(|now| old.as_ref() != Some(&now)) && answers(serial).await {
            return Ok(());
        }
        if tokio::time::Instant::now() > until {
            return Err("Android did not start again".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_installed_android_offers_a_phone_and_a_tablet_from_the_image_that_suits() {
        let dir = tempfile::tempdir().unwrap();
        for (api, tag, about) in [("android-35", "google_apis_playstore", ""), ("android-35", "google_apis_tablet", ""), ("android-37.0", "google_apis", ""), ("android-38", "google_apis", "AndroidVersion.CodeName=Next\n"), ("android-36", "android-wear", "")] {
            let folder = dir.path().join("system-images").join(api).join(tag).join(ABI);
            std::fs::create_dir_all(&folder).unwrap();
            let level = api.trim_start_matches("android-");
            std::fs::write(folder.join("source.properties"), format!("AndroidVersion.ApiLevel={level}\nSystemImage.TagId={tag}\n{about}")).unwrap();
        }
        let images = images(dir.path());
        let titles: Vec<String> = offered(&images).iter().map(|template| template.made().title()).collect();
        assert_eq!(titles, ["Android phone emulator (Android 17)", "Android tablet emulator (Android 17)", "Android phone emulator (Android 15)", "Android tablet emulator (Android 15)"]);
        assert_eq!(image(&images, "15", "tablet").unwrap().tag, "google_apis_tablet");
        assert_eq!(image(&images, "15", "phone").unwrap().tag, "google_apis_playstore");
    }
}
