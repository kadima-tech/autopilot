//! A project's supporting services (a database, first of all), declared in
//! the regular docker-compose file committed in its repository.
//!
//! The file stays a plain compose file: it works unchanged with
//! `docker compose`, which ignores every `x-` key. What Autopilot needs to
//! know is kept in that same file, in one extension key on a service:
//!
//! ```yaml
//! services:
//!   db:
//!     image: postgres:17-alpine
//!     environment:
//!       POSTGRES_PASSWORD: dev
//!     ports: ["5432:5432"]
//!     x-autopilot:
//!       share: true        # one container for every workstream (the default for postgres, mysql and mariadb)
//!       env: DATABASE_URL  # the variable a run's connection URL is put in (the default)
//! ```
//!
//! A service without the key is listed but not run by Autopilot. A shared
//! service runs once per project on a runner; each workstream gets its own
//! assignment in it (a database and a login of its own), so workstreams
//! running at once never see each other's data. `share: false` gives each
//! workstream a container of its own instead, for any image.
//!
//! This module is pure: it reads the file and says what it declares. The
//! worker runs the services (`apps/worker/src/services`), the control plane
//! shows them (`GET /api/projects/{id}/services`). See
//! `docs/architecture/08-project-services.md`.

use indexmap::IndexMap;
use serde_json::Value;

use crate::view;

/// The compose file names, in the order `docker compose` looks for them.
pub const COMPOSE_FILES: [&str; 4] = ["compose.yaml", "compose.yml", "docker-compose.yaml", "docker-compose.yml"];

/// The service key that holds Autopilot's settings; plain `docker compose` ignores it.
pub const EXTENSION_KEY: &str = "x-autopilot";

/// The variable a database's connection URL is put in when the service names none.
pub const DEFAULT_URL_ENV: &str = "DATABASE_URL";

/// How long a service no run uses keeps running before it is stopped, so back-to-back runs reuse it.
pub const IDLE_STOP_SECONDS: u64 = 60;

/// The host a service the run cannot have is pointed at: `.invalid` never resolves
/// (RFC 2606), so a tool that reads the variable fails instead of reaching
/// anything else, such as the user's own database.
pub const UNAVAILABLE_HOST: &str = "service-unavailable.invalid";

/// A database engine Autopilot can give each workstream its own database in.
#[crate::contract]
pub enum Engine {
    Postgres,
    Mysql,
}

impl Engine {
    pub fn parse(value: &str) -> Option<Engine> {
        match value.trim().to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" => Some(Engine::Postgres),
            "mysql" | "mariadb" => Some(Engine::Mysql),
            _ => None,
        }
    }

    /// The engine an image runs, from its name: `postgres:17`, `docker.io/library/mariadb`,
    /// `pgvector/pgvector:pg17`, `postgis/postgis`. `None` for anything else.
    pub fn from_image(image: &str) -> Option<Engine> {
        let without_tag = image.rsplit_once('@').map_or(image, |(name, _)| name);
        let last = without_tag.rsplit('/').next().unwrap_or(without_tag);
        let name = last.split(':').next().unwrap_or(last).to_ascii_lowercase();
        match name.as_str() {
            "postgres" | "postgresql" | "postgis" | "pgvector" | "timescaledb" | "timescaledb-ha" => Some(Engine::Postgres),
            "mysql" | "mariadb" | "mysql-server" => Some(Engine::Mysql),
            _ => None,
        }
    }

    /// The port the engine listens on in its container.
    pub fn port(self) -> u16 {
        match self {
            Engine::Postgres => 5432,
            Engine::Mysql => 3306,
        }
    }

    /// The URL scheme of a connection to it.
    pub fn scheme(self) -> &'static str {
        match self {
            Engine::Postgres => "postgres",
            Engine::Mysql => "mysql",
        }
    }

    /// A connection URL. Names and passwords are generated from `[a-z0-9_]`, so nothing needs escaping.
    pub fn url(self, user: &str, password: &str, host: &str, port: u16, database: &str) -> String {
        format!("{}://{user}:{password}@{host}:{port}/{database}", self.scheme())
    }

    /// The URL a run gets when the service could not start: it names a host that never resolves.
    pub fn unavailable_url(self) -> String {
        format!("{}://unavailable@{UNAVAILABLE_HOST}:{}/unavailable", self.scheme(), self.port())
    }
}

/// Autopilot's settings for one service, read from its `x-autopilot` key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSettings {
    /// One running container for every workstream, each with its own database in it.
    pub share: bool,
    /// The database engine, named by `engine:` or read from the image.
    pub engine: Option<Engine>,
    /// The variable a database's connection URL is put in.
    pub env: String,
}

/// A named volume a service mounts, or a path from the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceVolume {
    pub source: String,
    pub target: String,
    /// A compose named volume (Autopilot gives it a name of its own); otherwise a bind mount, which Autopilot does not use.
    pub named: bool,
}

/// One service of a compose file, as Autopilot reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposeService {
    pub name: String,
    pub image: Option<String>,
    /// The ports the service listens on inside its container.
    pub ports: Vec<u16>,
    /// The environment the file gives it, interpolated.
    pub environment: IndexMap<String, String>,
    pub command: Option<Vec<String>>,
    pub entrypoint: Option<Vec<String>>,
    pub volumes: Vec<ServiceVolume>,
    /// Autopilot's settings; `None` when the service has no `x-autopilot` key (Autopilot does not run it).
    pub settings: Option<ServiceSettings>,
    /// Why Autopilot cannot run a service whose settings ask it to.
    pub problem: Option<String>,
}

impl ComposeService {
    /// Autopilot runs this service for the project's workstreams.
    pub fn managed(&self) -> bool {
        self.settings.is_some() && self.problem.is_none()
    }

    /// The port a run connects to, inside the container: the first the file publishes, else the engine's.
    pub fn port(&self) -> Option<u16> {
        self.ports.first().copied().or_else(|| self.settings.as_ref().and_then(|settings| settings.engine).map(Engine::port))
    }

    /// The service's name as an environment variable prefix: `my-cache` is `MY_CACHE`.
    pub fn env_prefix(&self) -> String {
        env_name(&self.name)
    }
}

/// A name as an environment variable: upper case, anything but letters and digits an underscore.
pub fn env_name(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect()
}

/// The state of a service, as the app shows it.
#[crate::contract(derive(Default))]
pub enum ServiceState {
    Starting,
    Running,
    #[default]
    Stopped,
    Failed,
    /// Declared in the file without `x-autopilot`: Autopilot does not run it.
    Unused,
}

impl ServiceState {
    /// Which of two computers' states the app shows: one that runs the
    /// service says more than one that stopped it.
    fn rank(self) -> u8 {
        match self {
            ServiceState::Running => 4,
            ServiceState::Starting => 3,
            ServiceState::Failed => 2,
            ServiceState::Stopped => 1,
            ServiceState::Unused => 0,
        }
    }
}

/// One service of a project, as the app shows it. Never holds a credential:
/// workstreams are named, their assignments are not.
#[view]
pub struct ProjectServiceView {
    pub name: String,
    pub image: Option<String>,
    /// Autopilot runs it for the project's workstreams (its `x-autopilot` key asks it to and nothing is wrong).
    pub managed: bool,
    /// One container for every workstream, each with its own database in it.
    pub shared: bool,
    pub engine: Option<Engine>,
    /// The variable a run finds the service's connection URL in.
    pub env: Option<String>,
    pub state: ServiceState,
    /// Why it is not run, or why it failed to start.
    pub detail: Option<String>,
    /// The workstreams that hold an assignment in it.
    pub workstreams: Vec<String>,
    /// The containers running it: at most one per computer when shared.
    pub containers: u32,
    /// The computers it runs on, by name; empty until one ran it.
    pub runtimes: Vec<String>,
}

/// `GET /api/projects/{id}/services`, and what a worker reports for one project (`services.report`).
#[view]
pub struct ProjectServicesView {
    pub project_id: String,
    /// The compose file the services are declared in, relative to the repository root.
    pub file: Option<String>,
    /// What is wrong with the file itself.
    pub problem: Option<String>,
    pub services: Vec<ProjectServiceView>,
    /// The approved computers that take workstreams, and whether each can run the services; empty in a worker's report.
    #[contract(default)]
    pub computers: Vec<ServiceComputerView>,
}

impl ProjectServicesView {
    /// Autopilot runs at least one of the services, so the project's workstreams need a computer with working Docker.
    pub fn declares_services(&self) -> bool {
        self.services.iter().any(|service| service.managed)
    }
}

/// A computer that takes workstreams, as the services panel shows it.
#[view]
pub struct ServiceComputerView {
    pub name: String,
    pub online: bool,
    /// Docker works there, so it can run the project's services and is leased its workstreams.
    pub ready: bool,
    /// Why it cannot, and how to fix it.
    pub problem: Option<String>,
}

/// What a worker found when it checked Docker on its computer (`capabilities.docker`).
#[view]
pub struct DockerCheck {
    /// The `docker` command is on the computer.
    pub installed: bool,
    /// The Docker engine answered.
    pub running: bool,
    /// A port Docker published on the computer's loopback answered the worker; null when Docker does not run.
    pub loopback: Option<bool>,
    /// The engine's version, as `docker info` reports it.
    pub version: Option<String>,
    /// What does not work and how to fix it; null when Docker works.
    pub problem: Option<String>,
    pub checked_at: String,
}

impl DockerCheck {
    pub fn ready(&self) -> bool {
        self.installed && self.running && self.loopback == Some(true)
    }

    /// Why it is not ready; `Ok` when it is.
    pub fn readiness(&self) -> Result<(), String> {
        if self.ready() {
            Ok(())
        } else {
            Err(self.problem.clone().unwrap_or_else(|| format!("Docker does not work on this computer. {DOCKER_START_FIX}")))
        }
    }
}

/// How to get Docker onto a computer, for a check that found it missing.
pub const DOCKER_INSTALL_FIX: &str = "Install Docker Desktop, OrbStack or Colima (`brew install colima docker && colima start`) on macOS, \
     or Docker Engine on Linux (https://docs.docker.com/engine/install/), then restart the worker";

/// How to start Docker, for a check that found it installed but not answering.
pub const DOCKER_START_FIX: &str =
    "Start Docker Desktop, OrbStack or Colima (`colima start`), or the Docker service on Linux (`sudo systemctl enable --now docker`), and make sure the worker's user may use it";

/// Why a computer's worker reported no Docker check.
pub const DOCKER_NOT_REPORTED: &str = "Its worker does not check Docker yet; update the worker to the latest version";

/// Whether a computer can run project services, from the capabilities its worker reported: `Err` says why not and how to fix it.
pub fn docker_readiness(capabilities: &Value) -> Result<(), String> {
    match capabilities.get("docker").and_then(|value| serde_json::from_value::<DockerCheck>(value.clone()).ok()) {
        Some(check) => check.readiness(),
        None => Err(DOCKER_NOT_REPORTED.to_owned()),
    }
}

/// One line on a computer's Docker readiness, for the PM, discovery and the worker's log.
pub fn docker_line(readiness: &Result<(), String>) -> String {
    match readiness {
        Ok(()) => "Docker ready (project services can run)".to_owned(),
        Err(problem) => format!("Docker not ready: {problem}"),
    }
}

/// A service as declared, before any computer runs it.
pub fn declared_view(service: &ComposeService) -> ProjectServiceView {
    let settings = service.settings.as_ref();
    let managed = service.managed();
    ProjectServiceView {
        name: service.name.clone(),
        image: service.image.clone(),
        managed,
        shared: managed && settings.is_some_and(|settings| settings.share),
        engine: settings.and_then(|settings| settings.engine),
        env: settings.filter(|settings| settings.engine.is_some()).map(|settings| settings.env.clone()),
        state: if service.settings.is_none() {
            ServiceState::Unused
        } else if service.problem.is_some() {
            ServiceState::Failed
        } else {
            ServiceState::Stopped
        },
        detail: service.problem.clone().or_else(|| service.settings.is_none().then(|| NOT_RUN.to_owned())),
        workstreams: Vec::new(),
        containers: 0,
        runtimes: Vec::new(),
    }
}

/// A compose file's services as the app shows them before anything runs,
/// with the services read from it. A broken file is a `problem` and no services.
pub fn declaration(project_id: &str, file: &str, text: &str, dotenv: Option<&str>) -> (ProjectServicesView, Vec<ComposeService>) {
    let variables = dotenv.map(parse_dotenv).unwrap_or_default();
    let (services, problem) = match parse_compose(text, &variables) {
        Ok(services) => (services, None),
        Err(problem) => (Vec::new(), Some(problem)),
    };
    let view = ProjectServicesView {
        project_id: project_id.to_owned(),
        file: Some(file.to_owned()),
        problem,
        services: services.iter().map(declared_view).collect(),
        computers: Vec::new(),
    };
    (view, services)
}

/// What the app says about a service without the extension key.
pub const NOT_RUN: &str = "Not run by Autopilot: add `x-autopilot: true` to this service to run it for workstreams";

/// The project's services: the declaration read from its repository (when
/// the control plane holds a copy of it) with what each computer reported.
/// A service only a computer reported (declared on a branch) is listed too.
pub fn merge_reports(project_id: &str, declared: Option<ProjectServicesView>, reports: &[(String, ProjectServicesView)]) -> ProjectServicesView {
    let mut view = declared.unwrap_or_else(|| {
        // Without a copy of the repository, the declaration is the newest report's (the first).
        let newest = reports.first().map(|(_, report)| report);
        ProjectServicesView {
            project_id: project_id.to_owned(),
            file: newest.and_then(|report| report.file.clone()),
            problem: newest.and_then(|report| report.problem.clone()),
            services: newest
                .map(|report| report.services.iter().map(|service| ProjectServiceView { state: rest_state(service), detail: rest_detail(service), workstreams: Vec::new(), containers: 0, runtimes: Vec::new(), ..service.clone() }).collect())
                .unwrap_or_default(),
            computers: Vec::new(),
        }
    });
    view.project_id = project_id.to_owned();
    for (runtime, report) in reports {
        for reported in &report.services {
            let index = match view.services.iter().position(|service| service.name == reported.name) {
                Some(index) => index,
                None => {
                    view.services.push(ProjectServiceView { state: rest_state(reported), detail: rest_detail(reported), workstreams: Vec::new(), containers: 0, runtimes: Vec::new(), ..reported.clone() });
                    view.services.len() - 1
                }
            };
            let service = &mut view.services[index];
            if reported.state.rank() > service.state.rank() || (reported.state == service.state && service.detail.is_none()) {
                service.state = reported.state;
                service.detail = reported.detail.clone();
            }
            for workstream in &reported.workstreams {
                if !service.workstreams.contains(workstream) {
                    service.workstreams.push(workstream.clone());
                }
            }
            service.containers += reported.containers;
            if reported.containers > 0 && !service.runtimes.contains(runtime) {
                service.runtimes.push(runtime.clone());
            }
        }
    }
    view
}

/// The state a service declared in a report has before any computer's state is laid over it.
fn rest_state(service: &ProjectServiceView) -> ServiceState {
    if !service.managed {
        return if service.state == ServiceState::Unused { ServiceState::Unused } else { ServiceState::Failed };
    }
    ServiceState::Stopped
}

fn rest_detail(service: &ProjectServiceView) -> Option<String> {
    (!service.managed).then(|| service.detail.clone()).flatten()
}

/// Read a compose file. `variables` are the values `${NAME}` interpolates
/// (the `.env` file beside it); `${NAME:-default}` falls back as compose does.
/// An error names what is wrong with the file itself.
pub fn parse_compose(text: &str, variables: &IndexMap<String, String>) -> Result<Vec<ComposeService>, String> {
    let value: Value = serde_yaml::from_str(text).map_err(|error| format!("the compose file is not valid YAML: {error}"))?;
    let Some(services) = value.get("services") else { return Ok(Vec::new()) };
    let Some(services) = services.as_object() else { return Err("`services` in the compose file is not a map of services".into()) };
    Ok(services.iter().map(|(name, service)| read_service(name, service, variables)).collect())
}

/// The variables of a `.env` file: `NAME=value` lines; `#` comments, `export` and quotes are allowed.
pub fn parse_dotenv(text: &str) -> IndexMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let line = line.strip_prefix("export ").unwrap_or(line);
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (name, value) = line.split_once('=')?;
            let value = value.trim();
            let value = [('"', '"'), ('\'', '\'')]
                .iter()
                .find_map(|(open, close)| value.strip_prefix(*open).and_then(|v| v.strip_suffix(*close)))
                .unwrap_or_else(|| value.split(" #").next().unwrap_or(value).trim());
            Some((name.trim().to_owned(), value.to_owned()))
        })
        .collect()
}

/// Compose interpolation: `$NAME`, `${NAME}`, `${NAME:-default}`, `${NAME-default}`,
/// `${NAME:?error}` (empty when unset), and `$$` for a literal `$`.
pub fn interpolate(text: &str, variables: &IndexMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(tail) = after.strip_prefix('$') {
            out.push('$');
            rest = tail;
        } else if let Some(braced) = after.strip_prefix('{') {
            let Some(end) = closing_brace(braced) else {
                out.push_str(&rest[at..]);
                return out;
            };
            out.push_str(&expand(&braced[..end], variables));
            rest = &braced[end + 1..];
        } else {
            let len = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(after.len());
            if len == 0 {
                out.push('$');
            } else {
                out.push_str(variables.get(&after[..len]).map(String::as_str).unwrap_or_default());
            }
            rest = &after[len..];
        }
    }
    out.push_str(rest);
    out
}

/// Where the `}` that closes an expression is, past any `${…}` nested in its default.
fn closing_brace(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => return Some(at),
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn expand(expression: &str, variables: &IndexMap<String, String>) -> String {
    let split = expression.find([':', '-', '?', '+']).unwrap_or(expression.len());
    let (name, operator) = expression.split_at(split);
    let value = variables.get(name);
    let set_and_non_empty = value.is_some_and(|value| !value.is_empty());
    if let Some(default) = operator.strip_prefix(":-") {
        return if set_and_non_empty { value.cloned().unwrap_or_default() } else { interpolate(default, variables) };
    }
    if let Some(default) = operator.strip_prefix('-') {
        return value.cloned().unwrap_or_else(|| interpolate(default, variables));
    }
    if let Some(alternative) = operator.strip_prefix(":+") {
        return if set_and_non_empty { interpolate(alternative, variables) } else { String::new() };
    }
    value.cloned().unwrap_or_default()
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// A command or entrypoint: a list, or a string split as compose splits it (on white space, honouring quotes).
fn command(value: Option<&Value>, variables: &IndexMap<String, String>) -> Option<Vec<String>> {
    match value? {
        Value::Array(items) => Some(items.iter().filter_map(scalar).map(|item| interpolate(&item, variables)).collect()),
        Value::String(text) => Some(crate::command_line::split_command_line(&interpolate(text, variables))),
        _ => None,
    }
}

/// `environment` as a map or a `NAME=value` list; a bare `NAME` takes the variable's value.
fn environment(value: Option<&Value>, variables: &IndexMap<String, String>) -> IndexMap<String, String> {
    match value {
        Some(Value::Object(map)) => map
            .iter()
            .map(|(name, value)| (name.clone(), scalar(value).map(|v| interpolate(&v, variables)).unwrap_or_else(|| variables.get(name).cloned().unwrap_or_default())))
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(scalar)
            .map(|item| match item.split_once('=') {
                Some((name, value)) => (name.to_owned(), interpolate(value, variables)),
                None => (item.clone(), variables.get(&item).cloned().unwrap_or_default()),
            })
            .collect(),
        _ => IndexMap::new(),
    }
}

/// The container side of each `ports` entry: `"5432"`, `"5432:5432"`, `"127.0.0.1:5432:5432/tcp"`, `{ target: 5432 }`.
fn ports(value: Option<&Value>, variables: &IndexMap<String, String>) -> Vec<u16> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| match item {
            Value::Object(map) => map.get("target").and_then(scalar),
            other => scalar(other).map(|text| interpolate(&text, variables)),
        })
        .filter_map(|text| {
            let text = text.split('/').next().unwrap_or_default();
            let container = text.rsplit(':').next().unwrap_or_default();
            // A range (`8000-8010`) publishes its first port here.
            container.split('-').next().unwrap_or_default().trim().parse::<u16>().ok()
        })
        .collect()
}

/// `volumes` entries: `name:/path`, `./dir:/path:ro`, or the long form.
fn volumes(value: Option<&Value>, variables: &IndexMap<String, String>) -> Vec<ServiceVolume> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| match item {
            Value::Object(map) => {
                let target = map.get("target").and_then(scalar)?;
                let source = map.get("source").and_then(scalar).unwrap_or_default();
                let named = map.get("type").and_then(Value::as_str).unwrap_or("volume") == "volume";
                Some(ServiceVolume { source: interpolate(&source, variables), target: interpolate(&target, variables), named })
            }
            other => {
                let text = interpolate(&scalar(other)?, variables);
                let mut parts = text.splitn(3, ':');
                let first = parts.next()?.to_owned();
                match parts.next() {
                    // An anonymous volume: only a path in the container.
                    None => Some(ServiceVolume { source: String::new(), target: first, named: true }),
                    Some(target) => {
                        let named = !(first.starts_with('.') || first.starts_with('/') || first.starts_with('~'));
                        Some(ServiceVolume { source: first, target: target.to_owned(), named })
                    }
                }
            }
        })
        .collect()
}

/// `x-autopilot`: absent or `false` is not run; `true` or a map is run with these settings.
fn settings(service: &Value, image: Option<&str>) -> Result<Option<ServiceSettings>, String> {
    let entry = match service.get(EXTENSION_KEY) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => return Ok(None),
        Some(Value::Bool(true)) => serde_json::Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => return Err(format!("`{EXTENSION_KEY}` must be true, false or a map of settings")),
    };
    let engine = match entry.get("engine") {
        Some(value) => {
            let named = value.as_str().unwrap_or_default();
            Some(Engine::parse(named).ok_or_else(|| format!("`{EXTENSION_KEY}.engine` must be postgres or mysql, not `{named}`"))?)
        }
        None => image.and_then(Engine::from_image),
    };
    let share = match entry.get("share") {
        None => engine.is_some(),
        Some(Value::Bool(share)) => *share,
        Some(_) => return Err(format!("`{EXTENSION_KEY}.share` must be true or false")),
    };
    let env = match entry.get("env") {
        None => DEFAULT_URL_ENV.to_owned(),
        Some(Value::String(name)) if is_env_name(name) => name.clone(),
        Some(other) => return Err(format!("`{EXTENSION_KEY}.env` must name an environment variable, such as DATABASE_URL (not {other})")),
    };
    if share && engine.is_none() {
        return Err(format!(
            "`{EXTENSION_KEY}.share` needs a database Autopilot can give each workstream its own part of (postgres, mysql or mariadb); set `engine:` for a custom image, or `share: false` to give each workstream its own container"
        ));
    }
    Ok(Some(ServiceSettings { share, engine, env }))
}

fn is_env_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn read_service(name: &str, service: &Value, variables: &IndexMap<String, String>) -> ComposeService {
    let image = service.get("image").and_then(scalar).map(|image| interpolate(&image, variables)).filter(|image| !image.trim().is_empty());
    let (settings, mut problem) = match settings(service, image.as_deref()) {
        Ok(settings) => (settings, None),
        Err(problem) => (Some(ServiceSettings { share: false, engine: None, env: DEFAULT_URL_ENV.into() }), Some(problem)),
    };
    if settings.is_some() && problem.is_none() && image.is_none() {
        problem = Some("Autopilot runs services from an `image`; this one is only built (`build:`), so give it an image to run".into());
    }
    let service = ComposeService {
        name: name.to_owned(),
        ports: ports(service.get("ports"), variables),
        environment: environment(service.get("environment"), variables),
        command: command(service.get("command"), variables),
        entrypoint: command(service.get("entrypoint"), variables),
        volumes: volumes(service.get("volumes"), variables),
        image,
        settings,
        problem,
    };
    if service.problem.is_none() && service.settings.is_some() && service.port().is_none() {
        return ComposeService { problem: Some("the service publishes no port, so a run has nothing to connect to; add one under `ports`".into()), ..service };
    }
    service
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Vec<ComposeService> {
        parse_compose(text, &IndexMap::new()).unwrap()
    }

    #[test]
    fn only_services_with_the_extension_key_are_run() {
        let services = read(
            "services:\n  db:\n    image: postgres:17-alpine\n    ports: ['5432:5432']\n    x-autopilot: {}\n  cache:\n    image: redis:7\n  off:\n    image: mysql:8\n    x-autopilot: false\n",
        );
        assert_eq!(services.iter().map(|s| (s.name.as_str(), s.managed())).collect::<Vec<_>>(), [("db", true), ("cache", false), ("off", false)]);
        let db = &services[0];
        assert_eq!(db.settings, Some(ServiceSettings { share: true, engine: Some(Engine::Postgres), env: "DATABASE_URL".into() }));
        assert_eq!(db.port(), Some(5432));
    }

    #[test]
    fn a_database_shares_by_default_and_anything_else_gets_a_container_per_workstream() {
        let services = read(
            "services:\n  db:\n    image: docker.io/library/mariadb:11\n    x-autopilot: true\n  search:\n    image: getmeili/meilisearch:v1\n    ports: ['7700']\n    x-autopilot:\n      share: false\n  own:\n    image: postgres:16\n    x-autopilot:\n      share: false\n      env: TEST_DB\n",
        );
        assert_eq!(services[0].settings.as_ref().map(|s| (s.share, s.engine)), Some((true, Some(Engine::Mysql))));
        assert_eq!(services[0].port(), Some(3306), "the engine's port when the file publishes none");
        assert_eq!(services[1].settings.as_ref().map(|s| (s.share, s.engine)), Some((false, None)));
        assert_eq!(services[2].settings.as_ref().map(|s| (s.share, s.env.as_str())), Some((false, "TEST_DB")));
    }

    #[test]
    fn settings_autopilot_cannot_honour_are_a_problem_not_a_guess() {
        let services = read(
            "services:\n  cache:\n    image: redis:7\n    ports: ['6379']\n    x-autopilot:\n      share: true\n  built:\n    build: .\n    x-autopilot: { share: false }\n  bad:\n    image: postgres\n    x-autopilot:\n      env: 'not a var'\n  odd:\n    image: x/custom-pg\n    x-autopilot:\n      engine: oracle\n  noport:\n    image: alpine\n    x-autopilot: { share: false }\n",
        );
        for service in &services {
            assert!(!service.managed(), "{} must not run", service.name);
            assert!(service.settings.is_some(), "{} still asked to run", service.name);
        }
        assert!(services[0].problem.as_deref().unwrap().contains("share: false"));
        assert!(services[1].problem.as_deref().unwrap().contains("image"));
        assert!(services[2].problem.as_deref().unwrap().contains("environment variable"));
        assert!(services[3].problem.as_deref().unwrap().contains("oracle"));
        assert!(services[4].problem.as_deref().unwrap().contains("port"));
        let custom = read("services:\n  db:\n    image: x/custom-pg\n    x-autopilot:\n      engine: postgres\n");
        assert_eq!(custom[0].settings.as_ref().and_then(|s| s.engine), Some(Engine::Postgres));
        assert!(custom[0].managed());
    }

    #[test]
    fn engines_are_read_from_the_image_name() {
        for (image, engine) in [
            ("postgres", Some(Engine::Postgres)),
            ("postgres:17-alpine", Some(Engine::Postgres)),
            ("pgvector/pgvector:pg17", Some(Engine::Postgres)),
            ("postgis/postgis:16-3.4", Some(Engine::Postgres)),
            ("mysql:8.4@sha256:abc", Some(Engine::Mysql)),
            ("registry.local:5000/team/mariadb:11", Some(Engine::Mysql)),
            ("redis:7", None),
            ("myorg/postgres-exporter", None),
        ] {
            assert_eq!(Engine::from_image(image), engine, "{image}");
        }
    }

    #[test]
    fn environment_ports_volumes_and_commands_take_either_compose_form() {
        let mut variables = IndexMap::new();
        variables.insert("PW".to_owned(), "from-env-file".to_owned());
        let services = parse_compose(
            r#"
services:
  a:
    image: postgres
    environment:
      POSTGRES_PASSWORD: ${PW}
      POSTGRES_DB: ${DB:-app}
      PORT: 5432
    ports:
      - "127.0.0.1:15432:5432/tcp"
      - target: 9187
    volumes:
      - data:/var/lib/postgresql/data
      - ./init.sql:/docker-entrypoint-initdb.d/init.sql:ro
      - type: bind
        source: ./x
        target: /x
    command: postgres -c 'log_statement=all'
    x-autopilot: {}
  b:
    image: mysql
    environment:
      - MYSQL_DATABASE=app
      - PW
    entrypoint: ["docker-entrypoint.sh", "mysqld"]
    x-autopilot: {}
"#,
            &variables,
        )
        .unwrap();
        let a = &services[0];
        assert_eq!(a.environment.get("POSTGRES_PASSWORD").map(String::as_str), Some("from-env-file"));
        assert_eq!(a.environment.get("POSTGRES_DB").map(String::as_str), Some("app"));
        assert_eq!(a.environment.get("PORT").map(String::as_str), Some("5432"));
        assert_eq!(a.ports, [5432, 9187]);
        assert_eq!(a.volumes.iter().map(|v| (v.source.as_str(), v.named)).collect::<Vec<_>>(), [("data", true), ("./init.sql", false), ("./x", false)]);
        assert_eq!(a.command.as_deref(), Some(&["postgres".to_owned(), "-c".into(), "log_statement=all".into()][..]));
        let b = &services[1];
        assert_eq!(b.environment.get("MYSQL_DATABASE").map(String::as_str), Some("app"));
        assert_eq!(b.environment.get("PW").map(String::as_str), Some("from-env-file"));
        assert_eq!(b.entrypoint.as_ref().map(Vec::len), Some(2));
    }

    #[test]
    fn interpolation_follows_compose() {
        let mut variables = IndexMap::new();
        variables.insert("SET".to_owned(), "yes".to_owned());
        variables.insert("EMPTY".to_owned(), String::new());
        for (text, expected) in [
            ("$SET", "yes"),
            ("${SET}", "yes"),
            ("${UNSET}", ""),
            ("${UNSET:-fallback}", "fallback"),
            ("${EMPTY:-fallback}", "fallback"),
            ("${EMPTY-fallback}", ""),
            ("${UNSET-fallback}", "fallback"),
            ("${SET:+alt}", "alt"),
            ("${UNSET:?must be set}", ""),
            ("$$literal", "$literal"),
            ("a-$SET-b", "a-yes-b"),
            ("${UNSET:-${SET}}", "yes"),
            ("price: 5$", "price: 5$"),
        ] {
            assert_eq!(interpolate(text, &variables), expected, "{text}");
        }
    }

    #[test]
    fn dotenv_lines() {
        let vars = parse_dotenv("# comment\nexport A=1\nB = \"two words\"\nC='x' \nD=plain # trailing\n\nnot a line\n");
        assert_eq!(vars.get("A").map(String::as_str), Some("1"));
        assert_eq!(vars.get("B").map(String::as_str), Some("two words"));
        assert_eq!(vars.get("C").map(String::as_str), Some("x"));
        assert_eq!(vars.get("D").map(String::as_str), Some("plain"));
        assert_eq!(vars.len(), 4);
    }

    #[test]
    fn a_broken_file_says_so() {
        assert!(parse_compose("services: [", &IndexMap::new()).unwrap_err().contains("not valid YAML"));
        assert!(parse_compose("services: 3", &IndexMap::new()).unwrap_err().contains("map of services"));
        assert!(read("name: nothing-here\n").is_empty());
    }

    fn running(name: &str, workstreams: &[&str]) -> ProjectServiceView {
        ProjectServiceView {
            name: name.into(),
            image: Some("postgres:17".into()),
            managed: true,
            shared: true,
            engine: Some(Engine::Postgres),
            env: Some("DATABASE_URL".into()),
            state: ServiceState::Running,
            detail: None,
            workstreams: workstreams.iter().map(|id| id.to_string()).collect(),
            containers: 1,
            runtimes: Vec::new(),
        }
    }

    #[test]
    fn the_declaration_shows_every_service_and_why_one_is_not_run() {
        let (view, services) = declaration(
            "proj_a",
            "docker-compose.yml",
            "services:\n  db:\n    image: postgres:${PG:-16}\n    x-autopilot: true\n  cache:\n    image: redis:7\n  broken:\n    image: redis\n    x-autopilot: { share: true }\n",
            Some("PG=17\n"),
        );
        assert_eq!(services.len(), 3);
        assert_eq!(view.file.as_deref(), Some("docker-compose.yml"));
        let states: Vec<_> = view.services.iter().map(|s| (s.name.as_str(), s.state, s.shared)).collect();
        assert_eq!(states, [("db", ServiceState::Stopped, true), ("cache", ServiceState::Unused, false), ("broken", ServiceState::Failed, false)]);
        assert_eq!(view.services[0].image.as_deref(), Some("postgres:17"));
        assert_eq!(view.services[0].env.as_deref(), Some("DATABASE_URL"));
        assert!(view.services[1].detail.as_deref().unwrap().contains("x-autopilot"));
        let (broken, _) = declaration("proj_a", "compose.yaml", "services: [", None);
        assert!(broken.problem.unwrap().contains("YAML") && broken.services.is_empty());
    }

    #[test]
    fn reports_lay_each_computers_state_over_the_declaration() {
        let (declared, _) = declaration("proj_a", "compose.yaml", "services:\n  db:\n    image: postgres:17\n    x-autopilot: true\n", None);
        let mac = ProjectServicesView { services: vec![running("db", &["ws_1", "ws_2"])], ..declared.clone() };
        let mut stopped = running("db", &["ws_3"]);
        stopped.state = ServiceState::Stopped;
        stopped.containers = 0;
        let linux = ProjectServicesView { services: vec![stopped, running("search", &["ws_3"])], ..declared.clone() };
        let view = merge_reports("proj_a", Some(declared), &[("Mac".into(), mac), ("Linux".into(), linux)]);
        let db = &view.services[0];
        assert_eq!((db.state, db.containers, db.runtimes.clone()), (ServiceState::Running, 1, vec!["Mac".to_owned()]));
        assert_eq!(db.workstreams, ["ws_1", "ws_2", "ws_3"]);
        assert_eq!(view.services[1].name, "search", "a service only a computer reported is listed too");
        let alone = merge_reports("proj_a", None, &[]);
        assert!(alone.services.is_empty() && alone.file.is_none());
    }

    #[test]
    fn a_failure_is_shown_with_its_reason() {
        let mut failed = running("db", &["ws_1"]);
        failed.state = ServiceState::Failed;
        failed.containers = 0;
        failed.detail = Some("Docker is not running".into());
        let report = ProjectServicesView { project_id: "proj_a".into(), file: Some("compose.yaml".into()), problem: None, services: vec![failed], computers: Vec::new() };
        let view = merge_reports("proj_a", None, &[("Mac".into(), report)]);
        assert_eq!(view.services[0].state, ServiceState::Failed);
        assert_eq!(view.services[0].detail.as_deref(), Some("Docker is not running"));
        assert_eq!(view.file.as_deref(), Some("compose.yaml"));
    }

    #[test]
    fn urls_and_the_unreachable_fallback() {
        assert_eq!(Engine::Postgres.url("ws_a", "pw", "127.0.0.1", 55001, "ws_a"), "postgres://ws_a:pw@127.0.0.1:55001/ws_a");
        assert_eq!(Engine::Mysql.unavailable_url(), "mysql://unavailable@service-unavailable.invalid:3306/unavailable");
        assert_eq!(env_name("my-cache.v2"), "MY_CACHE_V2");
    }

    #[test]
    fn a_computer_runs_services_only_when_its_docker_check_passed() {
        let check = |installed: bool, running: bool, loopback: Option<bool>, problem: Option<&str>| {
            serde_json::json!({ "docker": { "installed": installed, "running": running, "loopback": loopback, "version": "27.1", "problem": problem, "checkedAt": "2026-12-12T00:00:00Z" } })
        };
        assert_eq!(docker_readiness(&check(true, true, Some(true), None)), Ok(()));
        assert_eq!(docker_readiness(&serde_json::json!({ "adapters": [] })), Err(DOCKER_NOT_REPORTED.to_owned()));
        assert_eq!(docker_readiness(&check(true, false, None, Some("Docker is installed but not running"))), Err("Docker is installed but not running".to_owned()));
        assert!(docker_readiness(&check(true, true, Some(false), None)).unwrap_err().contains(DOCKER_START_FIX));
        assert!(docker_line(&docker_readiness(&check(false, false, None, Some("Docker is not installed")))).starts_with("Docker not ready: Docker is not installed"));
        let (view, _) = declaration("p", "compose.yaml", "services:\n  db:\n    image: postgres:17\n    ports: ['5432']\n    x-autopilot: true\n", None);
        assert!(view.declares_services());
        let (unused, _) = declaration("p", "compose.yaml", "services:\n  cache:\n    image: redis:7\n", None);
        assert!(!unused.declares_services());
        let ready = ServiceComputerView { name: "Mac Studio".into(), online: true, ready: true, problem: None };
        assert_eq!(serde_json::to_value(&ready).unwrap(), serde_json::json!({ "name": "Mac Studio", "online": true, "ready": true, "problem": null }));
    }
}
