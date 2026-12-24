use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Result};
use async_trait::async_trait;
use autopilot_contracts::made_devices::{WantedDevice, BUILT_IN_IMAGE, DOCKER_DRIVER};
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};
use autopilot_worker_kit::env::raw_var;
use autopilot_worker_kit::git::git;

use super::{Boot, DeviceDriver, Found, TICKET_ENV};
use crate::desktop::linux::{last_line, Engine, Power, Runtime};
use crate::desktop::owner::Owner;
use crate::desktop::prepare;
use crate::services::engine::docker_part;

const LABEL: &str = "dev.autopilot.device";
const IMAGE_LABEL: &str = "dev.autopilot.device-image=1";
/// Uses this image instead of building one, for the built-in template.
const IMAGE_ENV: &str = "AUTOPILOT_DEVICE_IMAGE";
/// The checkout this worker was built from.
const SOURCE_ENV: &str = "AUTOPILOT_WORKER_SOURCE";
const REPOSITORY: &str = "https://github.com/kadima-tech/autopilot.git";
const DOCKERFILE: &str = "deploy/docker/Dockerfile";
const HOME: &str = "/home/node";
const DATA: &str = "/data";
const WORKER: &str = "autopilot-worker";

const QUICK: Duration = Duration::from_secs(30);
const SLOW: Duration = Duration::from_secs(180);

pub struct Docker {
    owner: Owner,
    engine: Option<Runtime>,
}

/// How the image of a device gets here.
#[derive(Debug, PartialEq, Eq)]
struct Recipe {
    tag: String,
    /// What to build it from; it is pulled when there is nothing.
    source: Option<String>,
}

impl Recipe {
    fn of(image: &str, given: Option<String>, commit: Option<String>, checkout: Option<String>) -> Result<Recipe, String> {
        if image != BUILT_IN_IMAGE {
            return Ok(Recipe { tag: image.to_owned(), source: None });
        }
        if let Some(tag) = given {
            return Ok(Recipe { tag, source: None });
        }
        let commit = commit.filter(|commit| commit.len() >= 12 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()));
        match (commit, checkout) {
            (Some(commit), checkout) => Ok(Recipe { tag: format!("{BUILT_IN_IMAGE}:{}", &commit[..12]), source: Some(checkout.unwrap_or_else(|| format!("{REPOSITORY}#{commit}"))) }),
            (None, Some(checkout)) => Ok(Recipe { tag: format!("{BUILT_IN_IMAGE}:local"), source: Some(checkout) }),
            (None, None) => Err(format!("this worker does not know which version it is, so it cannot build the image of a device. Set {IMAGE_ENV} to an image that has it, or start the worker with `pnpm dev`")),
        }
    }

    fn build(&self, source: &str) -> Vec<String> {
        let file = if source.contains("://") { DOCKERFILE.to_owned() } else { Path::new(source).join(DOCKERFILE).display().to_string() };
        ["build", "--progress", "plain", "--target", "device", "--build-arg", "RUST_BINARIES=autopilot-worker", "--label", IMAGE_LABEL, "--tag", &self.tag, "--file", &file, source].map(str::to_owned).to_vec()
    }
}

async fn recipe(image: &str) -> Result<Recipe, String> {
    let set = |name: &str| raw_var(name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let (mut commit, checkout) = (set(crate::self_update::COMMIT_ENV), set(SOURCE_ENV));
    if let (None, Some(checkout)) = (&commit, &checkout) {
        commit = git(Path::new(checkout), &["rev-parse", "HEAD"]).await.ok();
    }
    Recipe::of(image, set(IMAGE_ENV), commit, checkout)
}

impl Docker {
    pub fn of(data_dir: &Path) -> Self {
        Docker { owner: Owner::of(data_dir), engine: Runtime::installed(Engine::Docker) }
    }

    fn name(&self, device_id: &str) -> String {
        format!("autopilot-device-{}-{}", self.owner.short(), docker_part(device_id))
    }

    fn engine(&self) -> Result<&Runtime> {
        self.engine.as_ref().ok_or_else(|| anyhow::anyhow!("Docker is not installed on this computer"))
    }

    async fn run(&self, what: &str, args: &[&str], options: CommandOptions<'_>) -> Result<CommandOutput> {
        let out = command::output(&self.engine()?.bin().display().to_string(), args, options).await;
        if !out.ok() {
            bail!("Docker could not {what}: {}", last_line(&out));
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
            "--hostname".into(),
            "autopilot-device".into(),
        ];
        if let Some(alias) = &boot.alias {
            args.extend(["--add-host".into(), format!("{alias}:127.0.0.1")]);
        }
        let own = [("RUNTIME_ID", device.device_id.as_str()), ("RUNTIME_NAME", &device.name), ("AUTOPILOT_WORKER_DATA_DIR", DATA)];
        for (name, value) in own.into_iter().chain(boot.env.iter().map(|(name, value)| (name.as_str(), value.as_str()))) {
            args.extend(["--env".into(), format!("{name}={value}")]);
        }
        // Without a value Docker takes it from its own environment, which other programs cannot list.
        args.extend(["--env", TICKET_ENV, tag, WORKER, "device"].map(str::to_owned));
        args
    }
}

fn power(state: &str) -> Power {
    match state {
        "running" | "restarting" => Power::Running,
        "paused" => Power::Paused,
        _ => Power::Stopped,
    }
}

#[async_trait]
impl DeviceDriver for Docker {
    fn id(&self) -> &'static str {
        DOCKER_DRIVER
    }

    async fn prepare(&self, image: &str) -> Option<Result<String, String>> {
        let recipe = match recipe(image).await {
            Ok(recipe) => recipe,
            Err(problem) => return Some(Err(problem)),
        };
        let Ok(engine) = self.engine().cloned() else { return Some(Err("Docker is not installed on this computer".into())) };
        let key = format!("device:{}", recipe.tag);
        match prepare::status(&key) {
            Some(Err(problem)) => {
                prepare::forget_failed(&key);
                return Some(Err(problem));
            }
            None if engine.has_image(&recipe.tag).await => return None,
            _ => {}
        }
        let doing = if recipe.source.is_some() { "building its image, which takes a while the first time" } else { "downloading its image" };
        prepare::start(&key, move |progress| async move {
            let Some(source) = &recipe.source else {
                return prepare::run_reporting(engine.bin(), &["pull".to_owned(), recipe.tag.clone()], None, &progress, &format!("downloading {}", recipe.tag)).await;
            };
            prepare::run_reporting(engine.bin(), &recipe.build(source), None, &progress, "building the image of the device").await?;
            // Every version of the worker has its own image.
            let old = ["image", "prune", "--all", "--force", "--filter", &format!("label={IMAGE_LABEL}"), "--filter", "until=336h"].map(str::to_owned);
            let _ = prepare::run_reporting(engine.bin(), &old, None, &progress, "removing old images").await;
            Ok(())
        });
        Some(Ok(doing.to_owned()))
    }

    async fn create(&self, device: &WantedDevice, boot: &Boot) -> Result<()> {
        let tag = recipe(&device.image).await.map_err(anyhow::Error::msg)?.tag;
        let ticket = vec![(TICKET_ENV.to_owned(), device.ticket.clone().unwrap_or_default())];
        let args = self.create_args(device, boot, &tag);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run("make the device", &args, CommandOptions { timeout: Some(SLOW), env: ticket, ..Default::default() }).await?;
        let name = self.name(&device.device_id);
        let ready = async {
            self.run("copy your configuration", &["cp", "-", &format!("{name}:{HOME}")], CommandOptions { timeout: Some(SLOW), stdin: Some(&boot.home), ..Default::default() }).await?;
            self.run("start the device", &["start", &name], CommandOptions { timeout: Some(SLOW), ..Default::default() }).await
        };
        if let Err(err) = ready.await {
            let _ = self.destroy(&device.device_id).await;
            return Err(err);
        }
        Ok(())
    }

    async fn list(&self) -> Option<Vec<Found>> {
        let (filter, format) = (format!("label={}", self.owner.label(LABEL)), format!("{{{{.Label \"{LABEL}\"}}}}\t{{{{.State}}}}"));
        let args = ["ps", "--all", "--filter", &filter, "--format", &format];
        let out = self.run("list its containers", &args, CommandOptions { timeout: Some(QUICK), ..Default::default() }).await.ok()?;
        let read = |line: &str| line.split_once('\t').map(|(id, state)| Found { device_id: id.to_owned(), power: power(state.trim()) });
        Some(out.stdout.lines().filter_map(read).filter(|found| !found.device_id.is_empty()).collect())
    }

    fn reach(&self, device_id: &str) -> (PathBuf, Vec<String>) {
        let bin = self.engine.as_ref().map(|engine| engine.bin().to_owned()).unwrap_or_default();
        (bin, ["exec", "--interactive", &self.name(device_id), WORKER, "device-link"].map(str::to_owned).to_vec())
    }

    async fn suspend(&self, device_id: &str) -> Result<()> {
        self.engine()?.suspend(&self.name(device_id)).await
    }

    async fn resume(&self, device_id: &str) -> Result<()> {
        self.engine()?.resume(&self.name(device_id)).await.map(drop)
    }

    async fn destroy(&self, device_id: &str) -> Result<()> {
        self.run("remove the device", &["rm", "--force", "--volumes", &self.name(device_id)], CommandOptions { timeout: Some(SLOW), ..Default::default() }).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_version_of_the_worker_has_its_own_image() {
        let commit = "0123456789abcdef0123456789abcdef01234567".to_owned();
        let built = Recipe::of(BUILT_IN_IMAGE, None, Some(commit.clone()), None).unwrap();
        assert_eq!(built, Recipe { tag: "autopilot-device:0123456789ab".into(), source: Some(format!("{REPOSITORY}#{commit}")) });
        assert!(built.build(built.source.as_deref().unwrap()).ends_with(&["--file".into(), DOCKERFILE.into(), format!("{REPOSITORY}#{commit}")]));
        let local = Recipe::of(BUILT_IN_IMAGE, None, Some(commit), Some("/src/autopilot".into())).unwrap();
        assert_eq!(local.source.as_deref(), Some("/src/autopilot"));
        let file = Path::new("/src/autopilot").join(DOCKERFILE).display().to_string();
        assert!(local.build("/src/autopilot").contains(&file));
        assert_eq!(Recipe::of(BUILT_IN_IMAGE, Some("mine:1".into()), None, None).unwrap(), Recipe { tag: "mine:1".into(), source: None });
        assert_eq!(Recipe::of("team/android:3", Some("mine:1".into()), None, None).unwrap().tag, "team/android:3");
        assert!(Recipe::of(BUILT_IN_IMAGE, None, Some("dirty".into()), None).unwrap_err().contains(IMAGE_ENV));
    }

    #[test]
    fn a_container_says_whose_it_is_and_never_shows_its_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let docker = Docker { owner: Owner::of(dir.path()), engine: None };
        let device = WantedDevice {
            device_id: "rt_made_1".into(),
            name: "Linux 1".into(),
            driver: DOCKER_DRIVER.into(),
            image: BUILT_IN_IMAGE.into(),
            cpus: 2,
            memory_mb: 4096,
            awake: true,
            ticket: Some("the-ticket".into()),
        };
        let boot = Boot { env: vec![("CONTROL_URL".into(), "wss://a.example/api/worker".into())], alias: Some("a.example".into()), home: Vec::new() };
        let args = docker.create_args(&device, &boot, "autopilot-device:x").join(" ");
        assert!(args.contains("--label dev.autopilot.device=rt_made_1") && args.contains(&docker.owner.label(LABEL)), "{args}");
        assert!(args.contains("--add-host a.example:127.0.0.1") && args.contains("--memory 4096m") && args.contains("RUNTIME_NAME=Linux 1"));
        assert!(args.ends_with("--env AUTOPILOT_DEVICE_TICKET autopilot-device:x autopilot-worker device") && !args.contains("the-ticket"));
        assert_ne!(docker.name("rt_made_1"), Docker { owner: Owner::default(), engine: None }.name("rt_made_1"));
    }
}
