//! Docker and Apple's `container`: finding them, and what is the same for every container they run.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use autopilot_contracts::made_devices::Driver;
use autopilot_worker_kit::binaries::which_all;
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};
use serde_json::Value;

use super::{prepare, Power};

const START_SERVICE: [&str; 3] = ["system", "start", "--enable-kernel-install"];
/// The first start downloads a Linux kernel.
const SERVICE_LIMIT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Docker,
    AppleContainer,
}

impl Engine {
    pub fn program(self) -> &'static str {
        match self {
            Engine::Docker => "docker",
            Engine::AppleContainer => "container",
        }
    }

    pub fn driver(self) -> Driver {
        match self {
            Engine::Docker => Driver::Docker,
            Engine::AppleContainer => Driver::AppleContainer,
        }
    }

    pub fn label(self) -> &'static str {
        self.driver().label()
    }
}

#[derive(Debug, Clone)]
pub struct Runtime {
    pub engine: Engine,
    bin: PathBuf,
}

impl Runtime {
    pub fn installed(engine: Engine) -> Option<Self> {
        if engine == Engine::AppleContainer && !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return None;
        }
        which_all(engine.program(), &[]).into_iter().next().map(|bin| Runtime { engine, bin })
    }

    #[cfg(all(test, unix))]
    pub fn at(engine: Engine, bin: PathBuf) -> Self {
        Runtime { engine, bin }
    }

    fn present(engine: Engine) -> Result<Self, String> {
        if engine == Engine::AppleContainer && !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Err(format!(
                "Apple's container needs an Apple Silicon Mac; this computer runs {} on {}. Use Docker instead",
                std::env::consts::OS,
                std::env::consts::ARCH
            ));
        }
        Self::installed(engine).ok_or_else(|| {
            match engine {
                Engine::Docker => "Docker is not installed on this computer, so it cannot run Linux containers. Install Docker Desktop, \
                    OrbStack or Colima (`brew install colima docker && colima start`), then try again"
                    .to_owned(),
                Engine::AppleContainer => "Apple's container tool is not installed on this computer, so it cannot run Linux micro virtual machines. \
                    Install it from https://github.com/apple/container/releases (macOS 26 on Apple Silicon), then try again"
                    .to_owned(),
            }
        })
    }

    pub async fn find(engine: Engine) -> Result<Self, String> {
        let runtime = Self::present(engine)?;
        runtime.serve().await?;
        Ok(runtime)
    }

    /// Whether it works here. Apple's service need not run yet: [`Self::serve`] starts it when something needs it.
    pub async fn usable(engine: Engine) -> Result<(), String> {
        let runtime = Self::present(engine)?;
        match engine {
            Engine::Docker => runtime.answering().await,
            Engine::AppleContainer => Ok(()),
        }
    }

    /// Starts the service behind Apple's `container` when it is not running, such as after a restart of the Mac.
    pub async fn serve(&self) -> Result<(), String> {
        let answer = self.answering().await;
        if answer.is_ok() || self.engine == Engine::Docker {
            return answer;
        }
        let out = self.cli(&START_SERVICE, SERVICE_LIMIT).await;
        if !out.ok() {
            return Err(format!("{} could not start its service: {}", self.engine.label(), last_line(&out)));
        }
        self.answering().await
    }

    /// Before an image is made or fetched: a service that was stopped halfway its first start still lacks its Linux kernel.
    pub async fn complete(&self, progress: &prepare::Progress) -> Result<()> {
        match self.engine {
            Engine::Docker => Ok(()),
            Engine::AppleContainer => prepare::run_reporting(&self.bin, &START_SERVICE.map(str::to_owned), None, progress, "starting Apple's container").await,
        }
    }

    pub async fn answering(&self) -> Result<(), String> {
        let (args, fix): (&[&str], &str) = match self.engine {
            Engine::Docker => (&["info", "--format", "{{.ServerVersion}}"], "Start Docker Desktop, OrbStack or Colima (`colima start`), then try again"),
            Engine::AppleContainer => (&["system", "status"], "Run `container system start` once, then try again"),
        };
        let out = self.cli(args, Duration::from_secs(20)).await;
        if !out.ok() {
            return Err(format!("{} is installed but not running ({}). {fix}", self.engine.label(), last_line(&out)));
        }
        Ok(())
    }

    pub fn bin(&self) -> &std::path::Path {
        &self.bin
    }

    pub async fn cli(&self, args: &[&str], timeout: Duration) -> CommandOutput {
        command::output(&self.bin.display().to_string(), args, CommandOptions { timeout: Some(timeout), ..Default::default() }).await
    }

    pub async fn has_image(&self, tag: &str) -> bool {
        self.cli(&["image", "inspect", tag], Duration::from_secs(30)).await.ok()
    }

    pub async fn pull(&self, tag: &str, progress: &prepare::Progress) -> Result<()> {
        let args = ["image".to_owned(), "pull".to_owned(), tag.to_owned()];
        prepare::run_reporting(&self.bin, &args, None, progress, &format!("downloading {tag}")).await
    }

    /// The address on this computer that reaches this port inside a container.
    pub async fn published(&self, name: &str, port: u16) -> Result<(String, u16)> {
        let out = self.cli(&["port", name, &format!("{port}/tcp")], Duration::from_secs(30)).await;
        parse_published(&out.stdout).ok_or_else(|| anyhow!("{} published no port {port} of {name}: {}", self.engine.label(), last_line(&out)))
    }

    pub async fn running(&self, name: &str) -> bool {
        self.power(name).await != Power::Stopped
    }

    pub async fn power(&self, name: &str) -> Power {
        let out = self.cli(&["inspect", name], Duration::from_secs(20)).await;
        if out.ok() { inspect_power(&out.stdout) } else { Power::Stopped }
    }

    /// Apple's `container` cannot freeze processes, so its VM stops and keeps its disk.
    pub async fn suspend(&self, name: &str) -> Result<()> {
        let verb = match self.engine {
            Engine::Docker => "pause",
            Engine::AppleContainer => "stop",
        };
        let out = self.cli(&[verb, name], Duration::from_secs(90)).await;
        if !out.ok() {
            bail!("{} could not suspend {name}: {}", self.engine.label(), last_line(&out));
        }
        Ok(())
    }

    /// Says whether it had stopped, so that what ran in it has to be started again.
    pub async fn resume(&self, name: &str) -> Result<bool> {
        let (verb, stopped) = match self.power(name).await {
            Power::Running => return Ok(false),
            Power::Paused => ("unpause", false),
            Power::Stopped => ("start", true),
        };
        let out = self.cli(&[verb, name], Duration::from_secs(120)).await;
        if !out.ok() {
            bail!("{} could not resume {name}: {}", self.engine.label(), last_line(&out));
        }
        Ok(stopped)
    }

    pub async fn exec(&self, name: &str, script: &str, timeout: Duration) -> CommandOutput {
        self.cli(&["exec", name, "sh", "-c", script], timeout).await
    }

    pub async fn destroy(&self, name: &str) {
        let _ = self.cli(&["rm", "--force", name], Duration::from_secs(60)).await;
    }
}

fn parse_published(text: &str) -> Option<(String, u16)> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let (host, port) = line.rsplit_once(':')?;
    let host = match host.trim_matches(['[', ']']) {
        "0.0.0.0" | "::" | "" => "127.0.0.1",
        host => host,
    };
    Some((host.to_owned(), port.parse().ok()?))
}

/// The gateway is this computer, as seen from inside.
pub fn parse_vm_address(text: &str) -> Option<(String, String)> {
    let value: Value = serde_json::from_str(text).ok()?;
    let entry = value.as_array().and_then(|items| items.first()).unwrap_or(&value);
    let network = entry.get("networks").or_else(|| entry.pointer("/status/networks"))?.as_array()?.first()?;
    let strip = |field: &str| network.get(field).and_then(Value::as_str).map(|value| value.split('/').next().unwrap_or(value).to_owned());
    let address = strip("address").or_else(|| strip("ipv4Address"))?;
    let gateway = strip("gateway").or_else(|| strip("ipv4Gateway")).unwrap_or_else(|| address.rsplit_once('.').map(|(net, _)| format!("{net}.1")).unwrap_or_default());
    Some((address, gateway))
}

/// Docker reports a paused container as running too.
fn inspect_power(text: &str) -> Power {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return Power::Stopped };
    state_power(value.as_array().and_then(|items| items.first()).unwrap_or(&value))
}

pub fn state_power(entry: &Value) -> Power {
    let state = ["/status", "/status/state"].iter().find_map(|path| entry.pointer(path)?.as_str());
    let flag = |path: &str| entry.pointer(path).and_then(Value::as_bool) == Some(true);
    if flag("/State/Paused") {
        Power::Paused
    } else if flag("/State/Running") || state == Some("running") {
        Power::Running
    } else {
        Power::Stopped
    }
}

pub fn inspect_running(text: &str) -> bool {
    inspect_power(text) != Power::Stopped
}

pub fn last_line(out: &CommandOutput) -> String {
    let text = if out.stderr.trim().is_empty() { &out.stdout } else { &out.stderr };
    text.lines().rfind(|line| !line.trim().is_empty()).unwrap_or("no output").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_where_docker_published_a_port() {
        assert_eq!(parse_published("127.0.0.1:55001\n"), Some(("127.0.0.1".into(), 55001)));
        assert_eq!(parse_published("0.0.0.0:49153\n[::]:49153\n"), Some(("127.0.0.1".into(), 49153)));
        assert_eq!(parse_published(""), None);
    }

    #[test]
    fn reads_the_micro_vm_address() {
        let inspect = r#"[{"status":"running","networks":[{"network":"default","hostname":"d","address":"192.168.64.7/24","gateway":"192.168.64.1"}],"configuration":{"id":"autopilot-desktop-run_1"}}]"#;
        assert_eq!(parse_vm_address(inspect), Some(("192.168.64.7".into(), "192.168.64.1".into())));
        assert!(inspect_running(inspect));
        assert_eq!(parse_vm_address(r#"[{"networks":[{"ipv4Address":"192.168.64.9/24"}]}]"#), Some(("192.168.64.9".into(), "192.168.64.1".into())));
        let newer = r#"[{"id":"d","status":{"state":"running","networks":[{"ipv4Address":"192.168.64.2/24","ipv4Gateway":"192.168.64.1"}]}}]"#;
        assert_eq!(parse_vm_address(newer), Some(("192.168.64.2".into(), "192.168.64.1".into())));
        assert!(inspect_running(newer));
        assert_eq!(parse_vm_address("[]"), None);
    }

    #[test]
    fn reads_whether_either_engine_runs_it() {
        assert!(inspect_running(r#"[{"State":{"Running":true,"Status":"running"}}]"#));
        assert!(!inspect_running(r#"[{"State":{"Running":false}}]"#));
        assert!(!inspect_running(r#"[{"status":"stopped"}]"#));
        assert!(!inspect_running("Error: No such object"));
        let paused = r#"[{"State":{"Running":true,"Paused":true,"Status":"paused"}}]"#;
        assert_eq!(inspect_power(paused), Power::Paused);
        assert!(inspect_running(paused));
    }
}
