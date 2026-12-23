use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::http::client;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use super::screen::{from_webdriver, Element};
use super::simulators::simctl;

/// WebDriverAgent, the test app that taps and types on a simulator: its release, and the digest of the build for this Mac.
const RELEASE: &str = "v16.15.3";
#[cfg(target_arch = "aarch64")]
const BUILD: (&str, &str) = ("WebDriverAgentRunner-Build-Sim-arm64", "02f22b68338bd9c63b30626bb0c639f9e7d6fb260d3b9e30e72c3eb2dd710e1e");
#[cfg(not(target_arch = "aarch64"))]
const BUILD: (&str, &str) = ("WebDriverAgentRunner-Build-Sim-x86_64", "3afe526c18fdd3100228af60d8149edfcbb41feb1fd8f8a7e81738aabe54a50c");
const APP: &str = "WebDriverAgentRunner-Runner.app";
const BUNDLE: &str = "com.facebook.WebDriverAgentRunner.xctrunner";

const FETCH_LIMIT: Duration = Duration::from_secs(120);
const INSTALL_LIMIT: Duration = Duration::from_secs(90);
/// The first start on a busy Mac took almost two minutes.
const START_LIMIT: Duration = Duration::from_secs(150);
const ANSWER_LIMIT: Duration = Duration::from_secs(40);
const FRONT_LIMIT: Duration = Duration::from_secs(5);
const LOOK_AGAIN: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Runners {
    folder: PathBuf,
    ports: Mutex<HashMap<String, u16>>,
    /// The app a run started last on each simulator. The runner takes its place on the screen when it starts.
    front: Mutex<HashMap<String, String>>,
    starting: tokio::sync::Mutex<()>,
}

impl Runners {
    pub fn new(folder: PathBuf) -> Runners {
        Runners { folder, ..Runners::default() }
    }

    /// The app, fetched once and checked against its digest.
    async fn app(&self) -> Result<PathBuf, String> {
        let place = self.folder.join(RELEASE);
        if place.join(APP).exists() {
            return Ok(place.join(APP));
        }
        let failed = |err: String| format!("could not get WebDriverAgent, which taps and types on a simulator: {err}");
        let url = format!("https://github.com/appium/WebDriverAgent/releases/download/{RELEASE}/{}.zip", BUILD.0);
        let answer = client().get(url).timeout(FETCH_LIMIT).send().await.and_then(|answer| answer.error_for_status()).map_err(|err| failed(err.to_string()))?;
        let bytes = answer.bytes().await.map_err(|err| failed(err.to_string()))?;
        let digest: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        if digest != BUILD.1 {
            return Err(failed("the download is not the build this worker expects".into()));
        }
        tokio::fs::create_dir_all(&self.folder).await.map_err(|err| failed(err.to_string()))?;
        let unpacked = tempfile::tempdir_in(&self.folder).map_err(|err| failed(err.to_string()))?;
        let zip = unpacked.path().join("runner.zip");
        tokio::fs::write(&zip, &bytes).await.map_err(|err| failed(err.to_string()))?;
        let (from, to) = (zip.display().to_string(), unpacked.path().join("app").display().to_string());
        let out = command::output("/usr/bin/unzip", &["-q", &from, "-d", &to], CommandOptions { timeout: Some(INSTALL_LIMIT), ..Default::default() }).await;
        if !out.ok() {
            return Err(failed(out.stderr.trim().to_owned()));
        }
        tokio::fs::rename(unpacked.path().join("app"), &place).await.map_err(|err| failed(err.to_string()))?;
        Ok(place.join(APP))
    }

    fn port(&self, udid: &str) -> Option<u16> {
        self.ports.lock().unwrap_or_else(|p| p.into_inner()).get(udid).copied()
    }

    /// The port on which the runner of this simulator answers; starts it when it does not.
    async fn answering(&self, udid: &str) -> Result<u16, String> {
        let _turn = self.starting.lock().await;
        if let Some(port) = self.port(udid) {
            if ask(port, "GET", "/status", None, Duration::from_secs(5)).await.is_ok() {
                return Ok(port);
            }
        }
        let app = self.app().await?;
        simctl(&["install", udid, &app.display().to_string()], INSTALL_LIMIT).await?;
        let [port, video] = free_ports().map_err(|err| err.to_string())?;
        let env = [("USE_PORT", port.to_string()), ("MJPEG_SERVER_PORT", video.to_string()), ("USE_IP", "127.0.0.1".to_owned())];
        let env = env.map(|(name, value)| (format!("SIMCTL_CHILD_{name}"), value)).to_vec();
        let options = CommandOptions { timeout: Some(INSTALL_LIMIT), env, ..Default::default() };
        let out = command::output("/usr/bin/xcrun", &["simctl", "launch", "--terminate-running-process", udid, BUNDLE], options).await;
        if !out.ok() {
            return Err(format!("WebDriverAgent did not start: {}", out.stderr.trim()));
        }
        let until = tokio::time::Instant::now() + START_LIMIT;
        while ask(port, "GET", "/status", None, Duration::from_secs(2)).await.is_err() {
            if tokio::time::Instant::now() > until {
                return Err("WebDriverAgent did not answer on the simulator; try again".into());
            }
            tokio::time::sleep(LOOK_AGAIN).await;
        }
        self.ports.lock().unwrap_or_else(|p| p.into_inner()).insert(udid.to_owned(), port);
        let front = self.front.lock().unwrap_or_else(|p| p.into_inner()).get(udid).cloned();
        if let Some(app) = front {
            let _ = simctl(&["launch", udid, &app], INSTALL_LIMIT).await;
        }
        Ok(port)
    }

    /// Starts the runner before a run has the simulator, so it does not push the run's app off the screen later.
    pub async fn warm(&self, udid: &str) {
        self.front.lock().unwrap_or_else(|p| p.into_inner()).remove(udid);
        if let Err(problem) = self.answering(udid).await {
            crate::logfile::line(&format!("a simulator cannot be tapped on yet: {problem}"));
        }
    }

    /// Waits until the app a run started is what a step would read; its predecessor is for a moment.
    pub async fn launched(&self, udid: &str, app: &str) {
        self.front.lock().unwrap_or_else(|p| p.into_inner()).insert(udid.to_owned(), app.to_owned());
        let Some(port) = self.port(udid) else { return };
        let until = tokio::time::Instant::now() + FRONT_LIMIT;
        while tokio::time::Instant::now() < until {
            match ask(port, "GET", "/wda/activeAppInfo", None, FRONT_LIMIT).await {
                Ok(shown) if shown["value"]["bundleId"] == app => return,
                Ok(_) => tokio::time::sleep(LOOK_AGAIN).await,
                Err(_) => return,
            }
        }
    }

    /// A step within the runner's session, which it opens itself.
    async fn step(&self, udid: &str, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        let port = self.answering(udid).await?;
        let status = ask(port, "GET", "/status", None, ANSWER_LIMIT).await?;
        let session = match status["sessionId"].as_str() {
            Some(session) => session.to_owned(),
            None => {
                let opened = ask(port, "POST", "/session", Some(json!({ "capabilities": {} })), ANSWER_LIMIT).await?;
                opened["sessionId"].as_str().ok_or("WebDriverAgent opened no session")?.to_owned()
            }
        };
        ask(port, method, &format!("/session/{session}{path}"), body, ANSWER_LIMIT).await.map(|mut answer| answer["value"].take())
    }

    async fn scale(&self, udid: &str) -> Result<f64, String> {
        self.step(udid, "GET", "/wda/screen", None).await?["scale"].as_f64().filter(|scale| *scale > 0.).ok_or_else(|| "WebDriverAgent did not say how large the screen is".into())
    }

    pub async fn tap(&self, udid: &str, x: i64, y: i64) -> Result<(), String> {
        let scale = self.scale(udid).await?;
        let at = json!({ "x": x as f64 / scale, "y": y as f64 / scale });
        self.step(udid, "POST", "/wda/tap", Some(at)).await.map(drop)
    }

    pub async fn write(&self, udid: &str, text: &str) -> Result<(), String> {
        let keys: Vec<String> = text.chars().map(String::from).collect();
        self.step(udid, "POST", "/wda/keys", Some(json!({ "value": keys }))).await.map(drop).map_err(|problem| format!("{problem} Tap a text field first."))
    }

    pub async fn elements(&self, udid: &str) -> Result<Vec<Element>, String> {
        let scale = self.scale(udid).await?;
        let source = self.step(udid, "GET", "/source?format=json", None).await?;
        Ok(from_webdriver(&source, scale))
    }

    pub fn forget(&self, udid: &str) {
        self.ports.lock().unwrap_or_else(|p| p.into_inner()).remove(udid);
        self.front.lock().unwrap_or_else(|p| p.into_inner()).remove(udid);
    }
}

fn free_ports() -> std::io::Result<[u16; 2]> {
    let free = [std::net::TcpListener::bind(("127.0.0.1", 0))?, std::net::TcpListener::bind(("127.0.0.1", 0))?];
    Ok([free[0].local_addr()?.port(), free[1].local_addr()?.port()])
}

async fn ask(port: u16, method: &str, path: &str, body: Option<Value>, limit: Duration) -> Result<Value, String> {
    let url = format!("http://127.0.0.1:{port}{path}");
    let request = if method == "GET" { client().get(url) } else { client().post(url) };
    let request = request.timeout(limit).header("content-type", "application/json");
    let answer = request.body(body.map(|body| body.to_string()).unwrap_or_default()).send().await.map_err(|err| format!("WebDriverAgent does not answer: {}", err.without_url()))?;
    let fine = answer.status().is_success();
    let text = answer.text().await.map_err(|err| err.without_url().to_string())?;
    let answer: Value = serde_json::from_str(&text).map_err(|_| "WebDriverAgent gave no readable answer".to_owned())?;
    if fine { Ok(answer) } else { Err(answer["value"]["message"].as_str().and_then(|message| message.lines().next()).unwrap_or("WebDriverAgent refused that").to_owned()) }
}
