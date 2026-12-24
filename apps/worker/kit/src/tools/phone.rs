use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use super::ap::{call, pretty, Phone, Platform};
use super::{json_text, ToolOutcome};

/// Installing is the slowest step, and the file may have to travel first.
const STEP_LIMIT: Duration = Duration::from_secs(12 * 60);
const FOLLOW_AGAIN: Duration = Duration::from_secs(1);
const MAX_RECORD: i64 = 180;

/// `20`, `20s` or `2m` in seconds.
fn seconds(text: &str) -> Option<i64> {
    let (number, unit) = match text.strip_suffix('m') {
        Some(minutes) => (minutes, 60),
        None => (text.strip_suffix('s').unwrap_or(text), 1),
    };
    number.parse::<i64>().ok().map(|number| number * unit).filter(|seconds| (1..=MAX_RECORD).contains(seconds))
}

fn absolute(path: &str) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|err| format!("{path}: {err}"))
}

fn place(phone: &Phone<'_>, extension: &str) -> Result<PathBuf, String> {
    match phone.get("--out") {
        Some(out) => absolute(out),
        None => {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|since| since.as_millis()).unwrap_or_default();
            Ok(std::env::temp_dir().join(format!("phone-{now}.{extension}")))
        }
    }
}

async fn upload(platform: &Platform, slot: &Value, file: &Path) -> Result<(), String> {
    let bytes = tokio::fs::read(file).await.map_err(|err| format!("could not read {} as one file: {err}. Pack an .app as an .ipa first.", file.display()))?;
    let sent = crate::http::client().put(platform.at(&json_text(slot, "url"))).bearer_auth(json_text(slot, "fileToken")).timeout(STEP_LIMIT).body(bytes).send().await;
    sent.and_then(|response| response.error_for_status()).map(drop).map_err(|err| format!("could not send the app: {}", err.without_url()))
}

async fn download(platform: &Platform, slot: &Value, to: &Path) -> Result<(), String> {
    let failed = |err: reqwest::Error| format!("could not fetch the file: {}", err.without_url());
    let request = crate::http::client().get(platform.at(&json_text(slot, "url"))).bearer_auth(json_text(slot, "fileToken")).timeout(STEP_LIMIT);
    let bytes = request.send().await.and_then(|response| response.error_for_status()).map_err(failed)?.bytes().await.map_err(failed)?;
    tokio::fs::write(to, &bytes).await.map_err(|err| format!("could not write {}: {err}", to.display()))
}

async fn install(platform: &Platform, mut arguments: Value, file: &Path) -> Result<Value, String> {
    if !file.exists() {
        return Err(format!("{} is not there", file.display()));
    }
    let answer = call(platform, "use_device", arguments.clone()).await?;
    if answer["status"] != "upload" {
        return Ok(answer);
    }
    upload(platform, &answer, file).await?;
    arguments["fileId"] = answer["fileId"].clone();
    call(platform, "use_device", arguments).await
}

async fn logs(platform: &Platform, mut arguments: Value, follow: bool) -> Result<Value, String> {
    loop {
        let answer = call(platform, "use_device", arguments.clone()).await?;
        if !follow {
            return Ok(answer);
        }
        let new = json_text(&answer, "output");
        if !new.trim().is_empty() {
            println!("{}", new.trim_end());
        }
        arguments["since"] = answer["since"].clone();
        tokio::time::sleep(FOLLOW_AGAIN).await;
    }
}

pub(super) async fn run(platform: &Platform, verb: &str, phone: Phone<'_>) -> ToolOutcome {
    let platform = &platform.patient(STEP_LIMIT);
    let mut arguments = json!({});
    for (flag, name) in [("--run", "runId"), ("--on", "device"), ("--app", "app")] {
        if let Some(value) = phone.get(flag) {
            arguments[name] = json!(value);
        }
    }
    let step = |op: &str| {
        let mut step = arguments.clone();
        step["op"] = json!(op);
        step
    };
    let answer = match verb {
        "attach" | "detach" => {
            let mut asked = json!({});
            for (flag, name) in [("--run", "runId"), ("--needs", "needs")] {
                if let Some(value) = phone.get(flag) {
                    asked[name] = json!(value);
                }
            }
            call(platform, if verb == "attach" { "attach_device" } else { "detach_device" }, asked).await
        }
        "install" => {
            let Some(file) = phone.given.first() else { return ToolOutcome::usage("device install needs the app's file") };
            match absolute(file) {
                Ok(file) => {
                    let mut step = step("install");
                    step["path"] = json!(file);
                    install(platform, step, &file).await
                }
                Err(problem) => Err(problem),
            }
        }
        "launch" => {
            let Some(app) = phone.given.first() else { return ToolOutcome::usage("device launch needs the app's package name or bundle id") };
            let mut step = step("launch");
            step["app"] = json!(app);
            call(platform, "use_device", step).await
        }
        "tap" => {
            let [Ok(x), Ok(y)] = [0, 1].map(|at| phone.given.get(at).map_or("", String::as_str).trim_end_matches(',').parse::<u32>()) else {
                return ToolOutcome::usage("device tap needs x and y, in pixels of a screenshot; device ui lists where things are");
            };
            let mut step = step("tap");
            (step["x"], step["y"]) = (json!(x), json!(y));
            call(platform, "use_device", step).await
        }
        "type" => {
            if phone.given.is_empty() {
                return ToolOutcome::usage("device type needs the text");
            }
            let mut step = step("type");
            step["text"] = json!(phone.given.join(" "));
            call(platform, "use_device", step).await
        }
        "ui" | "erase" => call(platform, "use_device", step(verb)).await,
        "screenshot" | "record" => {
            let mut step = step(verb);
            if verb == "record" {
                let Some(length) = seconds(phone.get("--for").unwrap_or("10s")) else { return ToolOutcome::usage("--for takes 1s to 3m") };
                step["seconds"] = json!(length);
            }
            let to = match place(&phone, if verb == "record" { "mp4" } else { "png" }) {
                Ok(to) => to,
                Err(problem) => return ToolOutcome::fail(problem),
            };
            match call(platform, "use_device", step).await {
                Ok(mut answer) => {
                    if let Err(problem) = download(platform, &answer, &to).await {
                        return ToolOutcome::fail(problem);
                    }
                    answer["message"] = json!(to);
                    answer["path"] = json!(to);
                    Ok(answer)
                }
                Err(problem) => Err(problem),
            }
        }
        "logs" => logs(platform, step("logs"), phone.follow).await,
        _ => return ToolOutcome::usage("device takes list, attach, install, launch, ui, tap, type, screenshot, record, logs, erase, detach, exec, shell, cp or forward"),
    };
    match answer {
        Ok(answer) if phone.json => pretty(&answer),
        Ok(answer) => ToolOutcome::print(vec![json_text(&answer, if matches!(verb, "logs" | "ui") { "output" } else { "message" })]),
        Err(problem) => ToolOutcome::fail(problem),
    }
}

#[cfg(test)]
mod tests {
    use super::super::ap;
    use super::super::tests::serving;
    use super::*;

    #[test]
    fn a_recording_lasts_seconds_or_minutes_within_reason() {
        assert_eq!(["20s", "20", "2m", "0s", "4m", "soon"].map(seconds), [Some(20), Some(20), Some(120), None, None, None]);
    }

    fn answer(content: Value) -> String {
        json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": content, "isError": false } }).to_string()
    }

    #[tokio::test]
    async fn an_app_travels_only_when_the_phone_is_on_another_computer() {
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join("app.apk");
        std::fs::write(&app, b"APK").unwrap();
        let answers = vec![
            answer(json!({ "status": "upload", "fileId": "f1", "url": "/api/agent/tools/device-files/f1", "fileToken": "secret" })),
            String::new(),
            answer(json!({ "status": "done", "message": "Installed." })),
        ];
        let (url, server) = serving("", answers);
        let words = ["device", "install", app.to_str().unwrap()].map(str::to_owned);
        let outcome = ap::run(&words, ap::platform(None, &url, "run-token"), &mut std::io::empty()).await;
        assert_eq!((outcome.code, outcome.stdout), (0, vec!["Installed.".to_owned()]));
        let requests = server.join().unwrap();
        assert!(requests[0].contains(r#""op":"install""#) && !requests[0].contains("fileId"), "{}", requests[0]);
        assert!(requests[1].contains("PUT /api/agent/tools/device-files/f1") && requests[1].contains("Bearer secret"), "{}", requests[1]);
        assert!(requests[2].contains(r#""fileId":"f1""#), "{}", requests[2]);
    }

    #[tokio::test]
    async fn a_tap_and_a_text_go_as_they_were_written() {
        let done = || answer(json!({ "status": "done", "message": "Done.", "output": "Button \"OK\" 1,2" }));
        let (url, server) = serving("", vec![done(), done(), done()]);
        let mut said = Vec::new();
        for words in [&["device", "tap", "540,", "1200"][..], &["device", "type", "--", "--force", "it's"], &["device", "ui"]] {
            let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
            said.extend(ap::run(&words, ap::platform(None, &url, "run-token"), &mut std::io::empty()).await.stdout);
        }
        assert_eq!(said, ["Done.", "Done.", "Button \"OK\" 1,2"]);
        let requests = server.join().unwrap();
        assert!(requests[0].contains(r#""x":540"#) && requests[0].contains(r#""y":1200"#), "{}", requests[0]);
        assert!(requests[1].contains(r#""text":"--force it's""#), "{}", requests[1]);
        let missing = ap::run(&["device", "tap", "540"].map(str::to_owned), ap::platform(None, &url, "run-token"), &mut std::io::empty()).await;
        assert_ne!(missing.code, 0);
    }

    #[tokio::test]
    async fn a_phone_is_asked_for_by_what_it_must_be() {
        let (url, server) = serving("", vec![answer(json!({ "status": "attached", "message": "Pixel 9a (Android 17) is yours." }))]);
        let words = ["device", "attach", "--needs", "android-device"].map(str::to_owned);
        let outcome = ap::run(&words, ap::platform(None, &url, "run-token"), &mut std::io::empty()).await;
        assert_eq!(outcome.stdout, ["Pixel 9a (Android 17) is yours."]);
        let requests = server.join().unwrap();
        assert!(requests[0].contains(r#""name":"attach_device""#) && requests[0].contains(r#""needs":"android-device""#), "{}", requests[0]);
    }
}
