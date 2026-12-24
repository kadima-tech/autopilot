use std::time::{Duration, Instant};

use autopilot_contracts::js::{now_ms, parse_date_ms};
use autopilot_contracts::project_services::ComposeService;
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};
use indexmap::IndexMap;
use serde::Deserialize;

use super::check;
use super::engine::{volume_name, LABEL};
use crate::engines::containers::{inspect_running, last_line, Engine as ContainerEngine, Runtime};
use crate::engines::owner::{list_format, Listed, Owner};

pub const READY_LIMIT: Duration = Duration::from_secs(120);
const COPY_LIMIT: Duration = Duration::from_secs(60 * 60);
const COPY: &str = "find /to -mindepth 1 -delete && cp -a /from/. /to/ && sync";

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Mount {
    #[serde(rename = "Type")]
    kind: String,
    #[serde(default)]
    name: String,
    destination: String,
}

pub type ReadyCheck<'a> = (&'a [String], &'a [(&'a str, &'a str)]);

#[derive(Clone)]
pub struct Docker {
    runtime: Runtime,
    owner: Owner,
}

#[derive(Clone)]
pub struct ContainerSpec {
    pub name: String,
    pub network: String,
    pub alias: Option<String>,
    pub project_id: String,
    pub workstream: Option<String>,
    pub service: ComposeService,
    pub environment: IndexMap<String, String>,
}

impl Docker {
    pub async fn find(owner: Owner) -> Result<Docker, String> {
        Ok(Docker { runtime: Runtime::find(ContainerEngine::Docker).await?, owner })
    }

    pub fn installed() -> Option<Docker> {
        Runtime::installed(ContainerEngine::Docker).map(|runtime| Docker { runtime, owner: super::owner() })
    }

    async fn run(&self, args: &[String], env: Vec<(String, String)>, stdin: Option<&[u8]>, timeout: Duration) -> CommandOutput {
        command::output(&self.runtime.bin().display().to_string(), args, CommandOptions { env, stdin, timeout: Some(timeout), ..Default::default() }).await
    }

    async fn cli(&self, args: &[&str]) -> CommandOutput {
        self.runtime.cli(args, Duration::from_secs(60)).await
    }

    pub async fn ensure_network(&self, network: &str, project_id: &str) -> Result<(), String> {
        if self.cli(&["network", "inspect", network]).await.ok() {
            return Ok(());
        }
        let label = format!("{LABEL}.project={project_id}");
        let out = self.cli(&["network", "create", "--label", LABEL, "--label", &label, network]).await;
        if out.ok() || self.cli(&["network", "inspect", network]).await.ok() {
            Ok(())
        } else {
            Err(format!("Docker could not create the network {network}: {}", last_line(&out)))
        }
    }

    pub async fn state(&self, name: &str) -> Option<bool> {
        let out = self.cli(&["container", "inspect", name]).await;
        out.ok().then(|| inspect_running(&out.stdout))
    }

    pub async fn start(&self, spec: &ContainerSpec) -> Result<(), String> {
        match self.state(&spec.name).await {
            Some(true) => return Ok(()),
            Some(false) => {
                let out = self.cli(&["start", &spec.name]).await;
                return if out.ok() { Ok(()) } else { Err(format!("Docker could not start {}: {}", spec.service.name, last_line(&out))) };
            }
            None => {}
        }
        self.make(&["run", "-d"], spec).await
    }

    pub async fn create(&self, spec: &ContainerSpec) -> Result<(), String> {
        self.make(&["create"], spec).await
    }

    async fn make(&self, verb: &[&str], spec: &ContainerSpec) -> Result<(), String> {
        let image = spec.service.image.as_deref().unwrap_or_default();
        self.ensure_image(image).await?;
        let (settings, env) = container_args(spec, &self.owner);
        let args: Vec<String> = verb.iter().map(|word| (*word).to_owned()).chain(settings).collect();
        let out = self.run(&args, env, None, Duration::from_secs(120)).await;
        if out.ok() {
            Ok(())
        } else {
            Err(format!("Docker could not start {} from {image}: {}", spec.service.name, last_line(&out)))
        }
    }

    async fn ask(&self, args: &[&str]) -> Result<String, String> {
        let out = self.cli(args).await;
        if out.ok() { Ok(out.stdout.trim().to_owned()) } else { Err(last_line(&out)) }
    }

    /// An error is Docker not answering, never the container not being there.
    pub async fn has_container(&self, name: &str) -> Result<bool, String> {
        let filter = format!("name={name}");
        Ok(self.ask(&["ps", "--all", "--filter", &filter, "--format", "{{.Names}}"]).await?.lines().any(|line| line == name))
    }

    pub async fn has_volume(&self, name: &str) -> Result<bool, String> {
        let filter = format!("name={name}");
        Ok(self.ask(&["volume", "ls", "--filter", &filter, "--format", "{{.Name}}"]).await?.lines().any(|line| line == name))
    }

    /// A container's volumes by where they are mounted.
    pub async fn volumes(&self, name: &str) -> Result<IndexMap<String, String>, String> {
        let mounts = self.ask(&["container", "inspect", "--format", "{{json .Mounts}}", name]).await?;
        let mounts: Vec<Mount> = serde_json::from_str(&mounts).map_err(|error| format!("Docker's list of the volumes of {name} is unreadable: {error}"))?;
        Ok(mounts.into_iter().filter(|mount| mount.kind == "volume").map(|mount| (mount.destination, mount.name)).collect())
    }

    pub async fn image_of(&self, name: &str) -> Result<String, String> {
        self.ask(&["container", "inspect", "--format", "{{.Image}}", name]).await
    }

    /// Differs once a container started, stopped, paused or went on.
    pub async fn activity(&self, name: &str) -> Result<String, String> {
        self.ask(&["container", "inspect", "--format", "{{.State.Status}} {{.State.StartedAt}}", name]).await
    }

    pub async fn freeze(&self, name: &str) -> Result<(), String> {
        self.runtime.suspend(name).await.map_err(|error| error.to_string())
    }

    pub async fn thaw(&self, name: &str) -> Result<(), String> {
        self.ask(&["unpause", name]).await.map(|_| ())
    }

    pub async fn copy_volume(&self, copier: &str, from: &str, to: &str) -> Result<(), String> {
        self.ensure_image(super::check::PROBE_IMAGE).await?;
        let (from, to) = (format!("{from}:/from:ro"), format!("{to}:/to"));
        let args = ["run", "--rm", "--name", copier, "--network", "none", "--volume", &from, "--volume", &to, super::check::PROBE_IMAGE, "sh", "-c", COPY];
        let out = self.runtime.cli(&args, COPY_LIMIT).await;
        if out.ok() { Ok(()) } else { Err(last_line(&out)) }
    }

    pub async fn ensure_image(&self, image: &str) -> Result<(), String> {
        if self.runtime.has_image(image).await {
            return Ok(());
        }
        let pulled = self.run(&["pull".to_owned(), image.to_owned()], Vec::new(), None, Duration::from_secs(15 * 60)).await;
        if pulled.ok() {
            Ok(())
        } else {
            Err(format!("Docker could not pull {image}: {}", last_line(&pulled)))
        }
    }

    pub async fn server_version(&self) -> Result<String, String> {
        let out = self.run(&["info".to_owned(), "--format".to_owned(), "{{.ServerVersion}}".to_owned()], Vec::new(), None, Duration::from_secs(20)).await;
        if out.ok() {
            Ok(out.stdout.trim().to_owned())
        } else {
            Err(last_line(&out))
        }
    }

    pub async fn run_throwaway(&self, name: &str, publish: &str, image: &str, command: &[&str]) -> Result<(), String> {
        let owner = self.owner.label(LABEL);
        let mut args: Vec<&str> = vec!["run", "-d", "--rm", "--name", name, "--label", LABEL, "--label", &owner, "--publish", publish, image];
        args.extend(command);
        let out = self.cli(&args).await;
        if out.ok() {
            Ok(())
        } else {
            Err(last_line(&out))
        }
    }

    pub async fn published(&self, name: &str, port: u16) -> Option<(String, u16)> {
        self.runtime.published(name, port).await.ok()
    }

    pub async fn exec(&self, name: &str, command: &[String], env: &[(&str, &str)], stdin: Option<&[u8]>) -> CommandOutput {
        let mut args = vec!["exec".to_owned()];
        if stdin.is_some() {
            args.push("-i".into());
        }
        for (key, _) in env {
            args.extend(["-e".to_owned(), key.to_string()]);
        }
        args.push(name.to_owned());
        args.extend(command.iter().cloned());
        let env = env.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
        self.run(&args, env, stdin, Duration::from_secs(60)).await
    }

    pub async fn wait_ready(&self, name: &str, ready: Option<ReadyCheck<'_>>) -> Result<(), String> {
        let started = Instant::now();
        loop {
            match self.state(name).await {
                Some(true) => {}
                _ => return Err(format!("the container stopped while starting: {}", self.logs_tail(name).await)),
            }
            let Some((command, env)) = ready else { return Ok(()) };
            let out = self.exec(name, command, env, None).await;
            if out.ok() {
                return Ok(());
            }
            if started.elapsed() > READY_LIMIT {
                return Err(format!("it did not answer within {} seconds: {}", READY_LIMIT.as_secs(), last_line(&out)));
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
    }

    async fn logs_tail(&self, name: &str) -> String {
        let out = self.cli(&["logs", "--tail", "5", name]).await;
        let text = format!("{}\n{}", out.stdout, out.stderr);
        text.lines().rfind(|line| !line.trim().is_empty()).unwrap_or("no output").trim().to_owned()
    }

    pub async fn stop(&self, name: &str) -> bool {
        self.cli(&["stop", "--time", "10", name]).await.ok()
    }

    pub async fn remove(&self, name: &str) -> bool {
        self.cli(&["rm", "-f", "-v", name]).await.ok()
    }

    pub async fn remove_volume(&self, volume: &str) {
        self.cli(&["volume", "rm", "-f", volume]).await;
    }

    pub async fn start_existing(&self, name: &str) -> bool {
        self.cli(&["start", name]).await.ok()
    }

    pub async fn running_services(&self) -> Vec<Listed> {
        let filter = format!("label={LABEL}");
        let out = self.cli(&["ps", "--filter", &filter, "--format", &list_format(LABEL)]).await;
        out.stdout.lines().filter_map(Listed::labelled).filter(|listed| !listed.name.starts_with(check::NAME_PREFIX)).collect()
    }

    pub fn own_name(&self, prefix: &str, id: &str) -> String {
        self.owner.name(prefix, id)
    }

    pub fn is_own_name(&self, prefix: &str, name: &str) -> bool {
        self.owner.id_in(prefix, name).is_some()
    }

    /// Autopilot's containers whose name starts with this, stopped ones too.
    pub async fn all_named(&self, prefix: &str) -> Vec<String> {
        let label = format!("label={LABEL}");
        let out = self.cli(&["ps", "--all", "--filter", &label, "--format", "{{.Names}}"]).await;
        out.stdout.lines().map(str::trim).filter(|name| name.starts_with(prefix)).map(str::to_owned).collect()
    }

    pub async fn older_than(&self, name: &str, age: Duration) -> bool {
        let out = self.cli(&["container", "inspect", "--format", "{{.Created}}", name]).await;
        parse_date_ms(&out.stdout).is_some_and(|made| now_ms() - made > age.as_millis() as f64)
    }

    pub async fn stop_left_running(&self) -> Vec<String> {
        let mut stopped = Vec::new();
        for name in self.owner.own("project services", self.running_services().await) {
            if self.stop(&name).await {
                stopped.push(name);
            }
        }
        stopped
    }
}

pub fn container_args(spec: &ContainerSpec, owner: &Owner) -> (Vec<String>, Vec<(String, String)>) {
    let service = &spec.service;
    let mut args: Vec<String> = vec!["--name".into(), spec.name.clone(), "--network".into(), spec.network.clone()];
    if let Some(alias) = &spec.alias {
        args.extend(["--network-alias".into(), alias.clone()]);
    }
    args.extend(["--label".into(), LABEL.into(), "--label".into(), owner.label(LABEL), "--label".into(), format!("{LABEL}.project={}", spec.project_id), "--label".into(), format!("{LABEL}.service={}", service.name)]);
    if let Some(workstream) = &spec.workstream {
        args.extend(["--label".into(), format!("{LABEL}.workstream={workstream}")]);
    }
    let port = service.port();
    for published in service.ports.iter().copied().chain(port.filter(|port| !service.ports.contains(port))) {
        args.extend(["--publish".into(), format!("127.0.0.1::{published}")]);
    }
    let mut env = Vec::new();
    for (key, value) in &spec.environment {
        args.extend(["-e".into(), key.clone()]);
        env.push((key.clone(), value.clone()));
    }
    for volume in service.volumes.iter().filter(|volume| volume.named) {
        args.extend(["--volume".into(), format!("{}:{}", volume_name(&spec.name, &volume.source), volume.target)]);
    }
    if let Some(entrypoint) = service.entrypoint.as_ref().and_then(|entrypoint| entrypoint.first()) {
        args.extend(["--entrypoint".into(), entrypoint.clone()]);
    }
    args.push(service.image.clone().unwrap_or_default());
    // `--entrypoint` takes one program; the rest of the file's entrypoint goes before the command.
    if let Some(rest) = service.entrypoint.as_ref().map(|entrypoint| entrypoint.iter().skip(1).cloned().collect::<Vec<_>>()) {
        args.extend(rest);
    }
    if let Some(command) = &service.command {
        args.extend(command.iter().cloned());
    }
    (args, env)
}

#[cfg(test)]
impl Docker {
    #[cfg(unix)]
    pub fn of_worker(bin: std::path::PathBuf, data_dir: &std::path::Path) -> Docker {
        Docker { runtime: Runtime::at(ContainerEngine::Docker, bin), owner: Owner::of(data_dir) }
    }

    pub fn of_another_worker(&self) -> Docker {
        Docker { runtime: self.runtime.clone(), owner: Owner::default() }
    }

    pub async fn cli_for_tests(&self, args: &[&str]) -> CommandOutput {
        self.cli(args).await
    }
}

#[cfg(test)]
pub fn tests_project_part(project_id: &str) -> String {
    super::engine::docker_part(project_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::project_services::parse_compose;

    #[test]
    fn a_service_runs_on_its_project_network_with_its_secrets_outside_the_arguments() {
        let services = parse_compose(
            "services:\n  db:\n    image: postgres:17\n    ports: ['5432:5432']\n    volumes: ['data:/var/lib/postgresql/data', './init.sql:/docker-entrypoint-initdb.d/x.sql']\n    command: postgres -c fsync=off\n    x-autopilot: true\n",
            &IndexMap::new(),
        )
        .unwrap();
        let mut environment = IndexMap::new();
        environment.insert("POSTGRES_PASSWORD".to_owned(), "s3cret-admin".to_owned());
        let spec = ContainerSpec {
            name: "autopilot-svc-p-db".into(),
            network: "autopilot-svc-p".into(),
            alias: Some("db".into()),
            project_id: "p".into(),
            workstream: None,
            service: services[0].clone(),
            environment,
        };
        let owner = Owner::default();
        let (args, env) = container_args(&spec, &owner);
        let line = args.join(" ");
        assert!(line.contains(&format!("--label {}", owner.label(LABEL))), "{line}");
        assert!(line.contains("--network autopilot-svc-p --network-alias db"));
        assert!(line.contains("--publish 127.0.0.1::5432"), "loopback only, never the file's fixed host port: {line}");
        assert!(line.contains("--volume autopilot-svc-p-db-data:/var/lib/postgresql/data"));
        assert!(!line.contains("init.sql"), "a path from one checkout is not mounted into a shared container");
        assert!(line.ends_with("postgres:17 postgres -c fsync=off"));
        assert!(!line.contains("s3cret-admin"), "{line}");
        assert_eq!(env, [("POSTGRES_PASSWORD".to_owned(), "s3cret-admin".to_owned())]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_workers_sweep_leaves_another_workers_services_running() {
        let fake = crate::engines::fake_engine::FakeEngine::new();
        let worker = |data_dir: &str| Docker::of_worker(fake.bin(), &fake.dir().join(data_dir));
        worker("first").run_throwaway("autopilot-svc-p-first", "127.0.0.1::1", "img", &[]).await.unwrap();
        worker("second").run_throwaway("autopilot-svc-p-second", "127.0.0.1::1", "img", &[]).await.unwrap();
        fake.put("autopilot-svc-p-old", "running", "autopilot.services\n");

        assert_eq!(worker("second").stop_left_running().await, ["autopilot-svc-p-second"], "a worker stops only its own");
        assert_eq!(fake.state("autopilot-svc-p-first").as_deref(), Some("running"));
        assert_eq!(worker("first").stop_left_running().await, ["autopilot-svc-p-first"], "a restarted worker still knows its own");
        assert_eq!(fake.state("autopilot-svc-p-old").as_deref(), Some("running"), "nobody's is left alone");
    }
}
