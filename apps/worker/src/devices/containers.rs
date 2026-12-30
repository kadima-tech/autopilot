//! Linux devices: a container with Docker, or a virtual machine of its own with Apple's `container`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use async_trait::async_trait;
use autopilot_contracts::made_devices::{Driver, WantedDevice};
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};
use serde_json::Value;

use super::image::Recipe;
use super::{Boot, DeviceDriver, Found, PREFIX, QUICK, SLOW, TICKET_ENV};
use crate::engines::containers::{last_line, state_power, Engine, Runtime};
use crate::engines::owner::Owner;
use crate::engines::{prepare, Power};

const LABEL: &str = "dev.autopilot.device";
pub const HOME: &str = "/home/node";
pub const DATA: &str = "/data";
const WORKER: &str = "autopilot-worker";
const ALIAS_ENV: &str = "AUTOPILOT_DEVICE_ALIAS";

/// What Docker does from outside: every port is free to use, and the control plane's name leads to the device itself. The
/// worker waits for the user's configuration, which only a machine that runs can take.
const START: &str = r#"if [ -n "${AUTOPILOT_DEVICE_ALIAS:-}" ] && ! grep -q " $AUTOPILOT_DEVICE_ALIAS\$" /etc/hosts; then
  echo "127.0.0.1 $AUTOPILOT_DEVICE_ALIAS" | sudo -n tee -a /etc/hosts >/dev/null
fi
until [ -e /data/.home ]; do sleep 0.1; done
exec sudo -n -E env "PATH=$PATH" setpriv --reuid=node --regid=node --init-groups --inh-caps=+net_bind_service --ambient-caps=+net_bind_service autopilot-worker device"#;
const TAKE_HOME: &str = "tar -xf - -C /home/node && touch /data/.home";

pub struct Containers {
    owner: Owner,
    engine: Engine,
    runtime: Option<Runtime>,
}

impl Containers {
    pub fn of(data_dir: &Path, engine: Engine) -> Self {
        Containers { owner: Owner::of(data_dir), engine, runtime: Runtime::installed(engine) }
    }

    fn name(&self, device_id: &str) -> String {
        self.owner.name(PREFIX, device_id)
    }

    fn runtime(&self) -> Result<&Runtime> {
        self.runtime.as_ref().ok_or_else(|| anyhow::anyhow!("{} is not installed on this computer", self.engine.label()))
    }

    async fn run(&self, what: &str, args: &[&str], options: CommandOptions<'_>) -> Result<CommandOutput> {
        let out = command::output(&self.runtime()?.bin().display().to_string(), args, options).await;
        if !out.ok() {
            bail!("{} could not {what}: {}", self.engine.label(), last_line(&out));
        }
        Ok(out)
    }

    fn create_args(&self, device: &WantedDevice, boot: &Boot, tag: &str) -> Vec<String> {
        let mut args: Vec<String> = vec![
            "create".into(),
            "--name".into(),
            self.name(&device.device_id),
            "--label".into(),
            format!("{LABEL}={}", device.device_id),
            "--label".into(),
            self.owner.label(LABEL),
            "--cpus".into(),
            device.cpus.to_string(),
            "--memory".into(),
            format!("{}m", device.memory_mb),
            "--shm-size".into(),
            "1g".into(),
        ];
        if self.engine == Engine::Docker {
            args.extend(["--hostname".into(), "autopilot-device".into()]);
        }
        match &boot.alias {
            Some(alias) if self.engine == Engine::Docker => args.extend(["--add-host".into(), format!("{alias}:127.0.0.1")]),
            Some(alias) => args.extend(["--env".into(), format!("{ALIAS_ENV}={alias}")]),
            None => {}
        }
        for (name, value) in boot.settings(device, DATA) {
            args.extend(["--env".into(), format!("{name}={value}")]);
        }
        // Without a value it is taken from the command's own environment, which other programs cannot list.
        args.extend(["--env", TICKET_ENV, tag].map(str::to_owned));
        match self.engine {
            Engine::Docker => args.extend([WORKER, "device"].map(str::to_owned)),
            Engine::AppleContainer => args.extend(["sh", "-c", START].map(str::to_owned)),
        }
        args
    }

    async fn start(&self, name: &str, home: &[u8]) -> Result<()> {
        let slow = || CommandOptions { timeout: Some(SLOW), ..Default::default() };
        let give = |args: Vec<String>| async move {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            self.run("copy your configuration", &args, CommandOptions { stdin: Some(home), ..slow() }).await
        };
        match self.engine {
            Engine::Docker => {
                give(vec!["cp".into(), "-".into(), format!("{name}:{HOME}")]).await?;
                self.run("start the device", &["start", name], slow()).await?;
            }
            Engine::AppleContainer => {
                self.run("start the device", &["start", name], slow()).await?;
                give(["exec", "--interactive", name, "sh", "-c", TAKE_HOME].map(str::to_owned).to_vec()).await?;
            }
        }
        Ok(())
    }
}

fn listed(text: &str) -> Vec<Found> {
    let entries: Vec<Value> = serde_json::from_str(text).unwrap_or_default();
    let read = |entry: &Value| Some(Found { device_id: entry.pointer("/configuration/labels")?.get(LABEL)?.as_str()?.to_owned(), power: state_power(entry) });
    entries.iter().filter_map(read).collect()
}

fn docker_power(state: &str) -> Power {
    match state {
        "running" | "restarting" => Power::Running,
        "paused" => Power::Paused,
        _ => Power::Stopped,
    }
}

#[async_trait]
impl DeviceDriver for Containers {
    fn driver(&self) -> Driver {
        self.engine.driver()
    }

    async fn rouse(&self) {
        if let Some(runtime) = &self.runtime {
            if let Err(problem) = runtime.serve().await {
                crate::logfile::line(&problem);
            }
        }
    }

    async fn prepare(&self, image: &str) -> Option<Result<String, String>> {
        let recipe = match Recipe::find(image).await {
            Ok(recipe) => recipe,
            Err(problem) => return Some(Err(problem)),
        };
        let runtime = match self.runtime() {
            Ok(runtime) => runtime.clone(),
            Err(problem) => return Some(Err(problem.to_string())),
        };
        let key = format!("device:{}:{}", self.driver().as_str(), recipe.tag);
        let there = runtime.has_image(&recipe.tag).await;
        let doing = recipe.doing();
        prepare::ensure(&key, there, move |progress| async move { recipe.fetch(&runtime, &progress).await }).map(|made| made.map(|_| doing.to_owned()))
    }

    async fn create(&self, device: &WantedDevice, boot: &Boot) -> Result<()> {
        let tag = Recipe::find(&device.image).await.map_err(anyhow::Error::msg)?.tag;
        let ticket = vec![(TICKET_ENV.to_owned(), device.ticket.clone().unwrap_or_default())];
        let args = self.create_args(device, boot, &tag);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run("make the device", &args, CommandOptions { timeout: Some(SLOW), env: ticket, ..Default::default() }).await?;
        if let Err(err) = self.start(&self.name(&device.device_id), &boot.home).await {
            let _ = self.destroy(&device.device_id).await;
            return Err(err);
        }
        Ok(())
    }

    async fn list(&self) -> Option<Vec<Found>> {
        let own = self.owner.label(LABEL);
        let options = CommandOptions { timeout: Some(QUICK), ..Default::default() };
        if self.engine == Engine::AppleContainer {
            let out = self.run("list its machines", &["list", "--all", "--label", &own, "--format", "json"], options).await.ok()?;
            return Some(listed(&out.stdout));
        }
        let (filter, format) = (format!("label={own}"), format!("{{{{.Label \"{LABEL}\"}}}}\t{{{{.State}}}}"));
        let out = self.run("list its containers", &["ps", "--all", "--filter", &filter, "--format", &format], options).await.ok()?;
        let read = |line: &str| line.split_once('\t').map(|(id, state)| Found { device_id: id.to_owned(), power: docker_power(state.trim()) });
        Some(out.stdout.lines().filter_map(read).filter(|found| !found.device_id.is_empty()).collect())
    }

    fn reach(&self, device_id: &str) -> (PathBuf, Vec<String>) {
        let bin = self.runtime.as_ref().map(|runtime| runtime.bin().to_owned()).unwrap_or_default();
        (bin, ["exec", "--interactive", &self.name(device_id), WORKER, "device-link"].map(str::to_owned).to_vec())
    }

    async fn suspend(&self, device_id: &str) -> Result<()> {
        self.runtime()?.suspend(&self.name(device_id)).await
    }

    async fn resume(&self, device_id: &str) -> Result<()> {
        self.runtime()?.resume(&self.name(device_id)).await.map(drop)
    }

    async fn destroy(&self, device_id: &str) -> Result<()> {
        let mut args = vec!["rm", "--force"];
        if self.engine == Engine::Docker {
            args.push("--volumes");
        }
        let name = self.name(device_id);
        args.push(&name);
        self.run("remove the device", &args, CommandOptions { timeout: Some(SLOW), ..Default::default() }).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::made_devices::BUILT_IN_IMAGE;

    fn with(engine: Engine, dir: &Path) -> Containers {
        Containers { owner: Owner::of(dir), engine, runtime: None }
    }

    #[test]
    fn a_device_says_whose_it_is_and_never_shows_its_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let device = WantedDevice {
            device_id: "made_1".into(),
            name: "Linux 1".into(),
            driver: Driver::Docker.as_str().into(),
            image: BUILT_IN_IMAGE.into(),
            cpus: 2,
            memory_mb: 4096,
            awake: true,
            ticket: Some("the-ticket".into()),
            serves: None,
        };
        let boot = Boot { env: vec![("CONTROL_URL".into(), "wss://a.example/api/worker".into())], alias: Some("a.example".into()), home: Vec::new() };
        for engine in [Engine::Docker, Engine::AppleContainer] {
            let made = with(engine, dir.path());
            let args = made.create_args(&device, &boot, "autopilot-device:x").join(" ");
            assert!(args.contains("--label dev.autopilot.device=made_1") && args.contains(&made.owner.label(LABEL)), "{args}");
            assert!(args.contains("--memory 4096m") && args.contains("RUNTIME_NAME=Linux 1") && args.contains("CONTROL_URL=wss://a.example/api/worker"));
            assert!(args.contains("--env AUTOPILOT_DEVICE_TICKET autopilot-device:x ") && !args.contains("the-ticket"));
        }
        let docker = with(Engine::Docker, dir.path());
        assert!(docker.create_args(&device, &boot, "x").join(" ").contains("--add-host a.example:127.0.0.1"));
        assert!(with(Engine::AppleContainer, dir.path()).create_args(&device, &boot, "x").join(" ").contains("--env AUTOPILOT_DEVICE_ALIAS=a.example"));
        assert_ne!(docker.name("made_1"), Containers { owner: Owner::default(), engine: Engine::Docker, runtime: None }.name("made_1"));
    }

    #[test]
    fn reads_the_machines_that_apples_container_lists() {
        let text = r#"[{"configuration":{"id":"a","labels":{"dev.autopilot.device":"made_1"}},"status":{"state":"running"}},
            {"configuration":{"id":"b","labels":{"dev.autopilot.device":"made_2"}},"status":{"state":"stopped"}},
            {"configuration":{"id":"c","labels":{}},"status":{"state":"running"}}]"#;
        let found: Vec<(String, Power)> = listed(text).into_iter().map(|found| (found.device_id, found.power)).collect();
        assert_eq!(found, [("made_1".to_owned(), Power::Running), ("made_2".to_owned(), Power::Stopped)]);
    }
}
