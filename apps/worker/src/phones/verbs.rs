use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use autopilot_contracts::phones::{PhoneExec, PhoneFile, PhoneOp, PhonePlatform, PHONE_FILE_MISSING};
use autopilot_contracts::worker::WorkspaceExecResult;
use autopilot_worker_kit::http::client;

use super::apple::{self, Devicectl};
use super::screen::{from_uiautomator, lines};
use super::{android, simulators, Phones};
use crate::state::Shared;

const TRANSFER_LIMIT: Duration = Duration::from_secs(8 * 60);
const OVER: &str = "This run no longer has the phone; run autopilot device attach again.";

/// What a step answers: a sentence, and its output if it has one.
pub(super) type Done = Result<(String, Option<String>), String>;

/// A file on this computer that stands for one of the run, which may be on another computer.
struct Local {
    path: PathBuf,
    _folder: Option<tempfile::TempDir>,
}

impl Local {
    fn of(file: &PhoneFile) -> Result<Local, String> {
        if let Some(path) = &file.path {
            return Ok(Local { path: path.into(), _folder: None });
        }
        let folder = tempfile::Builder::new().prefix("autopilot-phone-").tempdir().map_err(|err| err.to_string())?;
        let name = Path::new(&file.name).file_name().ok_or("the file has no name")?;
        Ok(Local { path: folder.path().join(name), _folder: Some(folder) })
    }
}

fn address(shared: &Shared, file: &PhoneFile) -> Option<(String, String)> {
    Some((format!("{}{}", shared.git.control_base.trim_end_matches('/'), file.url.as_ref()?), file.token.clone()?))
}

async fn download(shared: &Shared, file: &PhoneFile, to: &Path) -> Result<(), String> {
    let Some((url, token)) = address(shared, file) else { return Ok(()) };
    let failed = |err: reqwest::Error| format!("could not fetch the app: {}", err.without_url());
    let mut response = client().get(url).bearer_auth(token).timeout(TRANSFER_LIMIT).send().await.and_then(|response| response.error_for_status()).map_err(failed)?;
    let mut out = tokio::fs::File::create(to).await.map_err(|err| err.to_string())?;
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        tokio::io::AsyncWriteExt::write_all(&mut out, &chunk).await.map_err(|err| err.to_string())?;
    }
    tokio::io::AsyncWriteExt::flush(&mut out).await.map_err(|err| err.to_string())
}

async fn upload(shared: &Shared, file: &PhoneFile, from: &Path) -> Result<(), String> {
    let Some((url, token)) = address(shared, file) else { return Ok(()) };
    let bytes = tokio::fs::read(from).await.map_err(|err| err.to_string())?;
    let sent = client().put(url).bearer_auth(token).timeout(TRANSFER_LIMIT).body(bytes).send().await.and_then(|response| response.error_for_status());
    sent.map(drop).map_err(|err| format!("could not send the file: {}", err.without_url()))
}

/// Package names, components and bundle ids; nothing a shell could read as more.
fn app_name(app: Option<&str>) -> Result<&str, String> {
    let app = app.ok_or("say which app")?;
    let plain = |letter: char| letter.is_ascii_alphanumeric() || "._-/$".contains(letter);
    if app.is_empty() || app.starts_with('-') || !app.chars().all(plain) || app.contains('$') && !app.contains('/') {
        return Err(format!("{app:?} is not a package name or bundle id"));
    }
    Ok(app)
}

/// What a step works on, with its serial number or UDID.
enum Target<'a> {
    Android(&'a str),
    Simulator(&'a str),
    IPhone(&'a str),
}

const NO_FINGER: &str = "Autopilot cannot tap, type or read the screen on a real iPhone or iPad. Use a simulator (autopilot device attach --needs ios), or run the project's own UI tests with xcodebuild.";

async fn touch(phones: &Phones, target: &Target<'_>, exec: &PhoneExec) -> Done {
    let runners = &phones.made.runners;
    match exec.op {
        PhoneOp::Tap => {
            let (x, y) = exec.x.zip(exec.y).ok_or("say where to tap")?;
            match target {
                Target::Android(phone) => android::tap(phone, x, y).await?,
                Target::Simulator(udid) => runners.tap(udid, x, y).await?,
                Target::IPhone(_) => return Err(NO_FINGER.into()),
            }
            Ok((format!("Tapped at {x}, {y}."), None))
        }
        PhoneOp::Type => {
            let text = exec.text.as_deref().ok_or("say what to type")?;
            match target {
                Target::Android(phone) => android::write(phone, text).await?,
                Target::Simulator(udid) => runners.write(udid, text).await?,
                Target::IPhone(_) => return Err(NO_FINGER.into()),
            }
            Ok(("Typed it.".into(), None))
        }
        _ => {
            let elements = match target {
                Target::Android(phone) => from_uiautomator(&android::screen(phone).await?),
                Target::Simulator(udid) => runners.elements(udid).await?,
                Target::IPhone(_) => return Err(NO_FINGER.into()),
            };
            Ok(("Read the screen.".into(), Some(lines(&elements))))
        }
    }
}

async fn step(shared: &Shared, target: &Target<'_>, exec: &PhoneExec) -> Done {
    let phones = &shared.phones;
    let seconds = exec.seconds.unwrap_or(10);
    match exec.op {
        PhoneOp::Install => {
            let file = exec.source.as_ref().ok_or("say which file to install")?;
            let local = Local::of(file)?;
            download(shared, file, &local.path).await?;
            match target {
                Target::Simulator(udid) => simulators::install(udid, &local.path).await,
                Target::Android(phone) => {
                    phones.starts(&exec.hold_id, phone, "install").await;
                    let done = android::install(phone, &local.path).await;
                    phones.ended(&exec.hold_id, phone, "install").await;
                    done
                }
                Target::IPhone(phone) => Devicectl::here().await?.install(phones, &exec.hold_id, phone, &local.path).await,
            }
        }
        PhoneOp::Launch => {
            let app = app_name(exec.app.as_deref())?;
            match target {
                Target::Android(phone) => android::launch(phone, app).await,
                Target::Simulator(udid) => {
                    let done = simulators::launch(udid, app).await;
                    if done.is_ok() {
                        phones.made.runners.launched(udid, app).await;
                    }
                    done
                }
                Target::IPhone(phone) => Devicectl::here().await?.launch(phone, app).await,
            }
        }
        PhoneOp::Screenshot | PhoneOp::Record => {
            let file = exec.target.as_ref().ok_or("say where the file goes")?;
            let local = Local::of(file)?;
            let recorded = (exec.op == PhoneOp::Record).then_some(seconds);
            match target {
                Target::Android(phone) => android::capture(phone, recorded, &local.path).await?,
                Target::Simulator(udid) => simulators::capture(udid, recorded, &local.path).await?,
                Target::IPhone(phone) => Devicectl::here().await?.capture(phone, recorded, &local.path).await?,
            }
            upload(shared, file, &local.path).await?;
            Ok((format!("Saved the {}.", if recorded.is_some() { "recording" } else { "screenshot" }), None))
        }
        PhoneOp::Logs => {
            let app = exec.app.as_deref().map(|app| app_name(Some(app))).transpose()?;
            match target {
                Target::Android(phone) => android::logs(phone, app, exec.since.as_deref()).await,
                Target::Simulator(udid) => simulators::logs(udid, app, exec.since.as_deref()).await,
                Target::IPhone(phone) => apple::logs(phone, app).await,
            }
        }
        PhoneOp::Tap | PhoneOp::Type | PhoneOp::Ui => touch(phones, target, exec).await,
        PhoneOp::Erase => {
            let name = phones.held_name(&exec.hold_id).ok_or(OVER)?;
            phones.erase(&name).await?;
            phones.wake(&exec.hold_id).await;
            Ok(("It is as new.".into(), None))
        }
    }
}

/// Carries out one `ap device` command on a phone a run holds.
pub async fn handle(shared: Arc<Shared>, exec: PhoneExec) -> WorkspaceExecResult {
    let phones: &Arc<Phones> = &shared.phones;
    let missing = exec.source.as_ref().and_then(|file| file.path.as_ref()).filter(|path| !Path::new(path).exists());
    if let Some(path) = missing {
        let detail = format!("{path} is not on the computer the phone is connected to.");
        return WorkspaceExecResult { request_id: exec.request_id, ok: false, detail, output: None, screenshot: None, checkout: None, exit_code: Some(PHONE_FILE_MISSING) };
    }
    phones.wake(&exec.hold_id).await;
    let done = match phones.opened(&exec.hold_id) {
        None => Err(OVER.to_owned()),
        Some((platform, phone, ended)) => {
            let service = if exec.op == PhoneOp::Logs { "logcat" } else { "ap" };
            phones.starts(&exec.hold_id, &phone, service).await;
            let target = match platform {
                PhonePlatform::Android => Target::Android(&phone),
                PhonePlatform::Ios if phones.made.udid(&phone) => Target::Simulator(&phone),
                PhonePlatform::Ios => Target::IPhone(&phone),
            };
            let done = tokio::select! {
                done = step(&shared, &target, &exec) => done,
                () = ended.cancelled() => Err(OVER.to_owned()),
            };
            phones.ended(&exec.hold_id, &phone, service).await;
            done
        }
    };
    let ok = done.is_ok();
    let (detail, output) = done.unwrap_or_else(|problem| (problem, None));
    WorkspaceExecResult { request_id: exec.request_id, ok, detail, output, screenshot: None, checkout: None, exit_code: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_name_cannot_smuggle_a_command() {
        for good in ["com.example.app", "com.example/.MainActivity", "com.example.App-Dev"] {
            assert_eq!(app_name(Some(good)), Ok(good));
        }
        for bad in ["", "-n", "com.x;reboot", "a b", "$(id)", "`id`"] {
            assert!(app_name(Some(bad)).is_err(), "{bad}");
        }
    }
}
