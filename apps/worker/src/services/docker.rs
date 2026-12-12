//! The Docker commands a project service needs: its network, its container
//! (started from what the compose file declares), where Docker published its
//! port, and SQL run in it. Values that may be secret reach `docker` through
//! its own environment (`-e NAME` with no value), never its arguments.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use autopilot_contracts::project_services::ComposeService;
use autopilot_worker_kit::command::{self, CommandOptions, CommandOutput};
use indexmap::IndexMap;

use super::engine::{volume_name, LABEL};
use crate::desktop::linux::{inspect_running, last_line, parse_published, Engine as ContainerEngine, Runtime};

/// How long a container may take to answer after it starts (a first start initialises its database).
pub const READY_LIMIT: Duration = Duration::from_secs(120);

/// A command and its environment, run in a container until it succeeds.
pub type ReadyCheck<'a> = (&'a [String], &'a [(&'a str, &'a str)]);

#[derive(Clone)]
pub struct Docker {
    bin: PathBuf,
}

/// What to start a container from.
pub struct ContainerSpec<'a> {
    pub name: &'a str,
    pub network: &'a str,
    /// The name other services on the network reach it by.
    pub alias: Option<&'a str>,
    pub project_id: &'a str,
    pub workstream: Option<&'a str>,
    pub service: &'a ComposeService,
    pub environment: &'a IndexMap<String, String>,
}

impl Docker {
    /// Docker, running, or why it cannot run a service here.
    pub async fn find() -> Result<Docker, String> {
        let runtime = Runtime::find(ContainerEngine::Docker).await.map_err(|error| error.replace("cannot start a Linux container desktop", "cannot run the project's services"))?;
        Ok(Docker { bin: runtime.bin().to_path_buf() })
    }

    /// Docker when it is installed, without asking whether it runs (for the sweep).
    pub fn installed() -> Option<Docker> {
        Runtime::installed(ContainerEngine::Docker).map(|runtime| Docker { bin: runtime.bin().to_path_buf() })
    }

    async fn run(&self, args: &[String], env: Vec<(String, String)>, stdin: Option<&[u8]>, timeout: Duration) -> CommandOutput {
        command::output(&self.bin.display().to_string(), args, CommandOptions { env, stdin, timeout: Some(timeout), ..Default::default() }).await
    }

    async fn cli(&self, args: &[&str]) -> CommandOutput {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        self.run(&args, Vec::new(), None, Duration::from_secs(60)).await
    }

    /// The project's own network; services on it reach each other by name and nothing else's.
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

    /// Whether the container exists, and whether it runs.
    pub async fn state(&self, name: &str) -> Option<bool> {
        let out = self.cli(&["container", "inspect", name]).await;
        out.ok().then(|| inspect_running(&out.stdout))
    }

    /// Start the container: an existing one again (its data is kept), else a new one.
    pub async fn start(&self, spec: &ContainerSpec<'_>) -> Result<(), String> {
        match self.state(spec.name).await {
            Some(true) => return Ok(()),
            Some(false) => {
                let out = self.cli(&["start", spec.name]).await;
                return if out.ok() { Ok(()) } else { Err(format!("Docker could not start {}: {}", spec.service.name, last_line(&out))) };
            }
            None => {}
        }
        let image = spec.service.image.as_deref().unwrap_or_default();
        self.ensure_image(image).await?;
        let (args, env) = run_args(spec);
        let out = self.run(&args, env, None, Duration::from_secs(120)).await;
        if out.ok() {
            Ok(())
        } else {
            Err(format!("Docker could not start {} from {image}: {}", spec.service.name, last_line(&out)))
        }
    }

    /// The image, pulled when this computer does not have it yet.
    pub async fn ensure_image(&self, image: &str) -> Result<(), String> {
        if self.cli(&["image", "inspect", image]).await.ok() {
            return Ok(());
        }
        let pulled = self.run(&["pull".to_owned(), image.to_owned()], Vec::new(), None, Duration::from_secs(15 * 60)).await;
        if pulled.ok() {
            Ok(())
        } else {
            Err(format!("Docker could not pull {image}: {}", last_line(&pulled)))
        }
    }

    /// The engine's version, or why it does not answer.
    pub async fn server_version(&self) -> Result<String, String> {
        let out = self.run(&["info".to_owned(), "--format".to_owned(), "{{.ServerVersion}}".to_owned()], Vec::new(), None, Duration::from_secs(20)).await;
        if out.ok() {
            Ok(out.stdout.trim().to_owned())
        } else {
            Err(last_line(&out))
        }
    }

    /// Start a throwaway container that is removed when it stops.
    pub async fn run_throwaway(&self, name: &str, publish: &str, image: &str, command: &[&str]) -> Result<(), String> {
        let mut args: Vec<&str> = vec!["run", "-d", "--rm", "--name", name, "--label", LABEL, "--publish", publish, image];
        args.extend(command);
        let out = self.cli(&args).await;
        if out.ok() {
            Ok(())
        } else {
            Err(last_line(&out))
        }
    }

    /// Where Docker published the container's `port` on this computer.
    pub async fn published(&self, name: &str, port: u16) -> Option<(String, u16)> {
        let out = self.cli(&["port", name, &format!("{port}/tcp")]).await;
        out.ok().then(|| parse_published(&out.stdout)).flatten()
    }

    /// Run a command in the container, with `env` given by name and `stdin` fed to it.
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

    /// Poll `ready` (a command in the container) until it succeeds, the container stops, or the limit passes.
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

    /// Remove the container (and its anonymous volumes).
    pub async fn remove(&self, name: &str) {
        self.cli(&["rm", "-f", "-v", name]).await;
    }

    pub async fn remove_volume(&self, volume: &str) {
        self.cli(&["volume", "rm", "-f", volume]).await;
    }

    /// Start a container that exists but stopped.
    pub async fn start_existing(&self, name: &str) -> bool {
        self.cli(&["start", name]).await.ok()
    }

    /// The running containers Autopilot started for project services.
    pub async fn running_services(&self) -> Vec<String> {
        let filter = format!("label={LABEL}");
        let out = self.cli(&["ps", "--filter", &filter, "--format", "{{.Names}}"]).await;
        out.stdout.lines().map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect()
    }
}

/// `docker run` for a service, and the environment that carries its values.
/// Ports are published on this computer's loopback only, at a port Docker picks.
pub fn run_args(spec: &ContainerSpec<'_>) -> (Vec<String>, Vec<(String, String)>) {
    let service = spec.service;
    let mut args: Vec<String> = vec!["run".into(), "-d".into(), "--name".into(), spec.name.into(), "--network".into(), spec.network.into()];
    if let Some(alias) = spec.alias {
        args.extend(["--network-alias".into(), alias.into()]);
    }
    args.extend(["--label".into(), LABEL.into(), "--label".into(), format!("{LABEL}.project={}", spec.project_id), "--label".into(), format!("{LABEL}.service={}", service.name)]);
    if let Some(workstream) = spec.workstream {
        args.extend(["--label".into(), format!("{LABEL}.workstream={workstream}")]);
    }
    let port = service.port();
    for published in service.ports.iter().copied().chain(port.filter(|port| !service.ports.contains(port))) {
        args.extend(["--publish".into(), format!("127.0.0.1::{published}")]);
    }
    let mut env = Vec::new();
    for (key, value) in spec.environment {
        args.extend(["-e".into(), key.clone()]);
        env.push((key.clone(), value.clone()));
    }
    for volume in service.volumes.iter().filter(|volume| volume.named) {
        args.extend(["--volume".into(), format!("{}:{}", volume_name(spec.name, &volume.source), volume.target)]);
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
    pub async fn cli_for_tests(&self, args: &[&str]) -> CommandOutput {
        self.cli(args).await
    }
}

/// How a project id appears in its containers' names.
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
            name: "autopilot-svc-p-db",
            network: "autopilot-svc-p",
            alias: Some("db"),
            project_id: "p",
            workstream: None,
            service: &services[0],
            environment: &environment,
        };
        let (args, env) = run_args(&spec);
        let line = args.join(" ");
        assert!(line.contains("--network autopilot-svc-p --network-alias db"));
        assert!(line.contains("--publish 127.0.0.1::5432"), "loopback only, never the file's fixed host port: {line}");
        assert!(line.contains("--volume autopilot-svc-p-db-data:/var/lib/postgresql/data"));
        assert!(!line.contains("init.sql"), "a path from one checkout is not mounted into a shared container");
        assert!(line.ends_with("postgres:17 postgres -c fsync=off"));
        assert!(!line.contains("s3cret-admin"), "{line}");
        assert_eq!(env, [("POSTGRES_PASSWORD".to_owned(), "s3cret-admin".to_owned())]);
    }
}
