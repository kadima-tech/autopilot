use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use autopilot_contracts::made_devices::Driver;
use autopilot_contracts::virtual_desktop::{DesktopKind, VIRTUAL_DESKTOP_LINUX_IMAGE};
use autopilot_worker_kit::binaries::which_all;
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::owner::{list_format, Listed, Owner};
use super::{guest, prepare, rfb, NAME_PREFIX};

pub const GUEST_SHARE: &str = "/workspace";

const LABEL: &str = "dev.autopilot.desktop";

pub const CPUS: &str = "2";
pub const MEMORY: &str = "4g";

const START_SERVICE: [&str; 3] = ["system", "start", "--enable-kernel-install"];
/// The first start downloads a Linux kernel.
const SERVICE_LIMIT: Duration = Duration::from_secs(300);

pub const REOPEN_FILE: &str = "$HOME/.autopilot-reopen";

const VNC_PORT: u16 = 5900;

const DOCKERFILE: &str = include_str!("linux-image/Dockerfile");
const START_SCRIPT: &str = include_str!("linux-image/start-desktop");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Docker,
    AppleContainer,
}

impl Engine {
    pub fn for_kind(kind: DesktopKind) -> Option<Self> {
        match kind {
            DesktopKind::Container => Some(Engine::Docker),
            DesktopKind::MicroVm => Some(Engine::AppleContainer),
            DesktopKind::MacOs => None,
        }
    }

    fn program(self) -> &'static str {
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
                "a micro virtual machine desktop needs an Apple Silicon Mac (Apple's container); this computer runs {} on {}. \
                 Set the project's desktop to Linux container instead",
                std::env::consts::OS,
                std::env::consts::ARCH
            ));
        }
        Self::installed(engine).ok_or_else(|| {
            match engine {
                Engine::Docker => "Docker is not installed on this computer, so it cannot start a Linux container desktop. Install Docker Desktop, \
                    OrbStack or Colima (`brew install colima docker && colima start`), then try again"
                    .to_owned(),
                Engine::AppleContainer => "Apple's container tool is not installed on this computer, so it cannot start a micro virtual machine desktop. \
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
    pub(crate) async fn complete(&self, progress: &prepare::Progress) -> Result<()> {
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

    pub(crate) fn bin(&self) -> &std::path::Path {
        &self.bin
    }

    pub(crate) async fn cli(&self, args: &[&str], timeout: Duration) -> CommandOutput {
        command::output(&self.bin.display().to_string(), args, CommandOptions { timeout: Some(timeout), ..Default::default() }).await
    }

    pub async fn has_image(&self, tag: &str) -> bool {
        self.cli(&["image", "inspect", tag], Duration::from_secs(30)).await.ok()
    }

    pub fn start_prepare(&self, image: &str) {
        let (runtime, image) = (self.clone(), image.to_owned());
        prepare::start(&self.prepare_key(&image), move |progress| async move {
            let tag = image_tag(&image);
            runtime.complete(&progress).await?;
            if image != VIRTUAL_DESKTOP_LINUX_IMAGE {
                return runtime.pull(&tag, &progress).await;
            }
            let context = write_build_context()?;
            let mut args = vec!["build".to_owned(), "--tag".to_owned(), tag.clone()];
            if runtime.engine == Engine::Docker {
                args.extend(["--progress".to_owned(), "plain".to_owned()]);
            }
            args.push(context.display().to_string());
            let built = prepare::run_reporting(&runtime.bin, &args, None, &progress, "building the Linux desktop image").await;
            let _ = std::fs::remove_dir_all(&context);
            built
        });
    }

    pub(crate) async fn pull(&self, tag: &str, progress: &prepare::Progress) -> Result<()> {
        let args = ["image".to_owned(), "pull".to_owned(), tag.to_owned()];
        prepare::run_reporting(&self.bin, &args, None, progress, &format!("downloading {tag}")).await
    }

    fn prepare_key(&self, image: &str) -> String {
        format!("{}:{}", self.engine.program(), image_tag(image))
    }

    pub fn prepare_status(&self, image: &str) -> Option<Result<String, String>> {
        prepare::status(&self.prepare_key(image))
    }

    pub fn forget_failed_prepare(&self, image: &str) {
        prepare::forget_failed(&self.prepare_key(image))
    }

    pub async fn run(&self, name: &str, owner: &Owner, image: &str, password: &str, share: Option<&Path>) -> Result<()> {
        let tag = image_tag(image);
        let label = format!("{LABEL}=1");
        let owner = owner.label(LABEL);
        let env = format!("VNC_PASSWORD={password}");
        let mount = share.map(|share| format!("type=bind,source={},target={GUEST_SHARE},readonly", share.display()));
        let mut args: Vec<&str> = vec!["run", "--detach", "--name", name, "--label", &label, "--label", &owner, "--cpus", CPUS, "--memory", MEMORY, "--env", &env];
        if let Some(mount) = mount.as_deref() {
            args.extend(["--mount", mount]);
        }
        if self.engine == Engine::Docker {
            args.extend(["--publish", "127.0.0.1::5900", "--shm-size", "1g", "--add-host", "host.docker.internal:host-gateway", "--hostname", "autopilot-desktop"]);
        }
        args.push(&tag);
        let out = self.cli(&args, Duration::from_secs(180)).await;
        if !out.ok() {
            bail!("{} could not start the desktop: {}", self.engine.label(), last_line(&out));
        }
        Ok(())
    }

    pub async fn endpoint(&self, name: &str, password: &str) -> Result<(rfb::Endpoint, String)> {
        match self.engine {
            Engine::Docker => {
                let out = self.cli(&["port", name, "5900/tcp"], Duration::from_secs(30)).await;
                let (host, port) = parse_published(&out.stdout).ok_or_else(|| anyhow!("the desktop's screen was not published: {}", last_line(&out)))?;
                Ok((rfb::Endpoint { host, port, password: password.to_owned() }, "host.docker.internal".to_owned()))
            }
            Engine::AppleContainer => {
                let out = self.cli(&["inspect", name], Duration::from_secs(30)).await;
                let (address, gateway) = parse_vm_address(&out.stdout).ok_or_else(|| anyhow!("the desktop did not get a network address: {}", last_line(&out)))?;
                Ok((rfb::Endpoint { host: address, port: VNC_PORT, password: password.to_owned() }, gateway))
            }
        }
    }

    pub async fn wait_ready(&self, name: &str, endpoint: &rfb::Endpoint, within: Duration) -> Result<()> {
        let deadline = Instant::now() + within;
        let mut last = String::from("no answer yet");
        while Instant::now() < deadline {
            match rfb::Vnc::connect(endpoint).await {
                Ok(_) => return Ok(()),
                Err(err) => last = err.to_string(),
            }
            if !self.running(name).await {
                let logs = self.cli(&["logs", name], Duration::from_secs(20)).await;
                bail!("the desktop stopped while starting: {}", guest::command_output(&logs, 2048).trim());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        bail!("the desktop's screen did not come up within {} seconds ({last})", within.as_secs())
    }

    pub async fn running(&self, name: &str) -> bool {
        self.power(name).await != Power::Stopped
    }

    pub async fn power(&self, name: &str) -> Power {
        let out = self.cli(&["inspect", name], Duration::from_secs(20)).await;
        if out.ok() { inspect_power(&out.stdout) } else { Power::Stopped }
    }

    /// Apple's `container` cannot freeze processes, so its VM stops (disk kept, [`REOPEN_FILE`] says what to start again).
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

    /// Says whether the desktop had stopped, so that what ran in it has to be opened again.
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

    /// None when the engine does not answer, which says nothing about its desktops.
    pub async fn list(&self) -> Option<Vec<Listed>> {
        let out = match self.engine {
            Engine::Docker => self.cli(&["ps", "--all", "--filter", &format!("label={LABEL}"), "--format", &list_format(LABEL)], Duration::from_secs(20)).await,
            Engine::AppleContainer => self.cli(&["list", "--all", "--quiet"], Duration::from_secs(20)).await,
        };
        if !out.ok() {
            return None;
        }
        let read = |line: &str| match self.engine {
            Engine::Docker => Listed::labelled(line),
            Engine::AppleContainer => Some(Listed::named(line.trim())),
        };
        Some(out.stdout.lines().filter_map(read).filter(|desktop| desktop.name.starts_with(NAME_PREFIX)).collect())
    }
}

pub fn image_tag(image: &str) -> String {
    if image != VIRTUAL_DESKTOP_LINUX_IMAGE {
        return image.to_owned();
    }
    let digest = Sha256::new().chain_update(DOCKERFILE).chain_update([0u8]).chain_update(START_SCRIPT).finalize();
    let hex: String = digest.iter().take(6).map(|byte| format!("{byte:02x}")).collect();
    format!("{VIRTUAL_DESKTOP_LINUX_IMAGE}:{hex}")
}

fn write_build_context() -> Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!("autopilot-desktop-image-{}-{}", std::process::id(), image_tag(VIRTUAL_DESKTOP_LINUX_IMAGE).rsplit(':').next().unwrap_or("x")));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("Dockerfile"), DOCKERFILE)?;
    std::fs::write(dir.join("start-desktop"), START_SCRIPT)?;
    Ok(dir)
}

/// VNC reads only eight characters.
pub fn screen_password() -> String {
    let digest = Sha256::new().chain_update(format!("{:?}{:?}{}", Instant::now(), std::time::SystemTime::now(), std::process::id())).finalize();
    digest.iter().take(4).map(|byte| format!("{byte:02x}")).collect()
}

pub fn parse_published(text: &str) -> Option<(String, u16)> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Running,
    Paused,
    Stopped,
}

/// Docker reports a paused container as running too.
pub fn inspect_power(text: &str) -> Power {
    let Ok(value) = serde_json::from_str::<Value>(text) else { return Power::Stopped };
    state_power(value.as_array().and_then(|items| items.first()).unwrap_or(&value))
}

pub(crate) fn state_power(entry: &Value) -> Power {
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

pub fn open_script(path: &str, args: &[String]) -> String {
    let target = guest::quote(path);
    let mut command = format!("setsid nohup {target}");
    for arg in args {
        command += " ";
        command += &guest::quote(arg);
    }
    let launch = format!("mkdir -p \"$HOME/logs\"; log=\"$HOME/logs/$(basename {target}).log\"; cd \"$(dirname {target})\"; {command} >\"$log\" 2>&1 </dev/null &");
    format!(
        "if [ -d {target} ]; then \
           case {target} in *.app) echo 'this is a macOS app bundle; a Linux desktop cannot run it (set the project desktop to macOS)' >&2;; \
           *) echo 'this is a folder; name the executable inside it' >&2;; esac; exit 2; fi; \
         if [ ! -x {target} ]; then echo 'this file is not executable; make it executable in the checkout (chmod +x) or run it with exec' >&2; exit 2; fi; \
         cat > \"{REOPEN_FILE}\" <<'AUTOPILOT_REOPEN'\n{launch}\nAUTOPILOT_REOPEN\n\
         {launch} pid=$!; sleep 2; \
         if kill -0 $pid 2>/dev/null; then echo opened; else echo 'it exited at once:' >&2; tail -n 20 \"$log\" >&2; exit 1; fi"
    )
}

pub(crate) fn last_line(out: &CommandOutput) -> String {
    let text = if out.stderr.trim().is_empty() { &out.stdout } else { &out.stderr };
    text.lines().rfind(|line| !line.trim().is_empty()).unwrap_or("no output").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_image_is_tagged_by_its_recipe() {
        let tag = image_tag(VIRTUAL_DESKTOP_LINUX_IMAGE);
        assert!(tag.starts_with("autopilot-desktop-linux:") && tag.len() == "autopilot-desktop-linux:".len() + 12, "{tag}");
        assert_eq!(image_tag("ghcr.io/me/desk:1"), "ghcr.io/me/desk:1");
    }

    #[test]
    fn reads_where_docker_published_the_screen() {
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

    #[test]
    fn opens_an_executable_in_place_and_refuses_a_mac_bundle() {
        let script = open_script("/workspace/dist/my app", &["--port".into(), "3001".into()]);
        assert!(script.contains("setsid nohup '/workspace/dist/my app' '--port' '3001'"), "{script}");
        assert!(script.contains("*.app) echo 'this is a macOS app bundle"));
        assert!(script.contains("echo opened"));
    }

    #[test]
    fn a_screen_password_is_eight_characters_and_changes() {
        let first = screen_password();
        assert_eq!(first.len(), 8);
        std::thread::sleep(Duration::from_millis(2));
        assert_ne!(first, screen_password());
    }
}
