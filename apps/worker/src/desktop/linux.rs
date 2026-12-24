use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use autopilot_contracts::virtual_desktop::{DesktopKind, VIRTUAL_DESKTOP_LINUX_IMAGE};
use sha2::{Digest, Sha256};

use super::{guest, rfb, NAME_PREFIX};
use crate::engines::containers::{last_line, parse_vm_address, Engine, Runtime};
use crate::engines::owner::{list_format, Listed, Owner};
use crate::engines::{prepare, quote};

pub const GUEST_SHARE: &str = "/workspace";

const LABEL: &str = "dev.autopilot.desktop";

pub const CPUS: &str = "2";
pub const MEMORY: &str = "4g";

pub const REOPEN_FILE: &str = "$HOME/.autopilot-reopen";

const VNC_PORT: u16 = 5900;

const DOCKERFILE: &str = include_str!("linux-image/Dockerfile");
const START_SCRIPT: &str = include_str!("linux-image/start-desktop");

/// The engine that runs a Linux desktop of this kind.
pub fn engine_for(kind: DesktopKind) -> Option<Engine> {
    match kind {
        DesktopKind::Container => Some(Engine::Docker),
        DesktopKind::MicroVm => Some(Engine::AppleContainer),
        DesktopKind::MacOs => None,
    }
}

/// What only a desktop asks of an engine.
impl Runtime {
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
            let built = prepare::run_reporting(runtime.bin(), &args, None, &progress, "building the Linux desktop image").await;
            let _ = std::fs::remove_dir_all(&context);
            built
        });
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
                let (host, port) = self.published(name, VNC_PORT).await?;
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
            Engine::AppleContainer => Some(Listed::named(NAME_PREFIX, line.trim())),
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

pub fn open_script(path: &str, args: &[String]) -> String {
    let target = quote(path);
    let mut command = format!("setsid nohup {target}");
    for arg in args {
        command += " ";
        command += &quote(arg);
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
