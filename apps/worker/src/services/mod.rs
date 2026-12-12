//! A project's supporting services (a database, first of all), run for its
//! workstreams from the compose file committed in the repository
//! (`autopilot_contracts::project_services` reads it).
//!
//! - A shareable service runs in one container per project on this computer,
//!   on the project's own Docker network. Each workstream gets its own
//!   assignment in it: a database and a login no other workstream can use.
//! - A service with `share: false` gets a container per workstream.
//! - A run holds the containers it uses; one no run holds is stopped after
//!   [`IDLE_STOP_SECONDS`]. Its data stays, so the workstream's next run
//!   finds it. A workstream that ends (merged, archived, discarded) loses its
//!   assignments and its own containers (`release_workstreams`).
//! - A service that cannot start fails the run's use of it clearly: its
//!   variable points at a host that never resolves, never at another database.
//!
//! What only this computer knows is kept here, in `services.json` (mode
//! 0600): the passwords Autopilot generated and which containers it made.
//! The control plane hears each service's state, never a credential
//! (`services.report`).

pub mod check;
pub mod docker;
pub mod engine;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use autopilot_contracts::project_services::{declaration, ComposeService, Engine, ProjectServicesView, ServiceState, COMPOSE_FILES, IDLE_STOP_SECONDS};
use serde::{Deserialize, Serialize};

use docker::{ContainerSpec, Docker};
use engine::{admin_environment, assignment_name, container_name, network_name, password, password_env, ready_command, run_env, scrub, sql_command, Assignment};

/// What a run was given: the variables for its harness, the secrets in them (to redact), and what to tell the agent.
#[derive(Debug, Default)]
pub struct RunServices {
    pub env: Vec<(String, String)>,
    pub secrets: Vec<String>,
    pub note: Option<String>,
}

type Report = Box<dyn Fn(ProjectServicesView) + Send + Sync>;

struct Services {
    state_file: PathBuf,
    report: Report,
    stored: Mutex<Stored>,
    projects: Mutex<HashMap<String, Arc<tokio::sync::Mutex<ProjectHost>>>>,
    /// The containers each run in flight holds, by run id.
    runs: Mutex<HashMap<String, (String, Vec<String>)>>,
}

static SERVICES: OnceLock<Services> = OnceLock::new();

/// What Autopilot made on this computer and the passwords it generated: what cannot live in the repository.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    projects: BTreeMap<String, StoredProject>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredProject {
    containers: BTreeMap<String, StoredContainer>,
    /// Each shared service's assignments, by service then workstream.
    assignments: BTreeMap<String, BTreeMap<String, Assignment>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredContainer {
    service: String,
    workstream: Option<String>,
    engine: Option<Engine>,
    admin_user: String,
    admin_password: String,
    /// The Docker volumes made for it, removed with it.
    volumes: Vec<String>,
}

#[derive(Default)]
struct ProjectHost {
    /// The declaration the latest run read, as the app shows it.
    view: Option<ProjectServicesView>,
    containers: HashMap<String, ContainerHost>,
    /// Bumped whenever a run takes a container, so an idle stop scheduled before it does nothing.
    generation: u64,
}

struct ContainerHost {
    service: String,
    workstream: Option<String>,
    state: ServiceState,
    detail: Option<String>,
    runs: HashSet<String>,
}

/// Start keeping services, reporting each project's to the control plane through `report`.
pub fn init(data_dir: &Path, report: impl Fn(ProjectServicesView) + Send + Sync + 'static) {
    let state_file = data_dir.join("services.json");
    let stored = std::fs::read(&state_file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    let _ = SERVICES.set(Services {
        state_file,
        report: Box::new(report),
        stored: Mutex::new(stored),
        projects: Mutex::default(),
        runs: Mutex::default(),
    });
}

fn services() -> Option<&'static Services> {
    SERVICES.get()
}

impl Services {
    fn project(&self, project_id: &str) -> Arc<tokio::sync::Mutex<ProjectHost>> {
        self.projects.lock().unwrap_or_else(|p| p.into_inner()).entry(project_id.to_owned()).or_default().clone()
    }

    fn with_stored<T>(&self, change: impl FnOnce(&mut Stored) -> T) -> T {
        let mut stored = self.stored.lock().unwrap_or_else(|p| p.into_inner());
        let result = change(&mut stored);
        if let Err(error) = write_private(&self.state_file, &serde_json::to_vec_pretty(&*stored).unwrap_or_default()) {
            eprintln!("[worker] could not save the services' state in {}: {error}", self.state_file.display());
        }
        result
    }

    fn stored_container(&self, project_id: &str, container: &str) -> Option<StoredContainer> {
        self.stored.lock().unwrap_or_else(|p| p.into_inner()).projects.get(project_id)?.containers.get(container).cloned()
    }

    fn send(&self, project_id: &str, host: &ProjectHost) {
        if let Some(view) = self.view(project_id, host) {
            (self.report)(view);
        }
    }

    /// The project's services as this computer runs them.
    fn view(&self, project_id: &str, host: &ProjectHost) -> Option<ProjectServicesView> {
        let mut view = host.view.clone()?;
        let stored = self.stored.lock().unwrap_or_else(|p| p.into_inner());
        let assignments = stored.projects.get(project_id).map(|project| &project.assignments);
        for service in &mut view.services {
            let containers: Vec<&ContainerHost> = host.containers.values().filter(|container| container.service == service.name).collect();
            if let Some(best) = containers.iter().max_by_key(|container| state_rank(container.state)) {
                service.state = best.state;
                service.detail = best.detail.clone();
            }
            service.containers = containers.iter().filter(|container| matches!(container.state, ServiceState::Running | ServiceState::Starting)).count() as u32;
            let mut workstreams: Vec<String> = assignments.and_then(|assignments| assignments.get(&service.name)).map(|by| by.keys().cloned().collect()).unwrap_or_default();
            workstreams.extend(containers.iter().filter_map(|container| container.workstream.clone()));
            workstreams.sort();
            workstreams.dedup();
            service.workstreams = workstreams;
        }
        Some(view)
    }
}

fn state_rank(state: ServiceState) -> u8 {
    match state {
        ServiceState::Running => 4,
        ServiceState::Starting => 3,
        ServiceState::Failed => 2,
        ServiceState::Stopped => 1,
        ServiceState::Unused => 0,
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("json.partial");
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&partial)?;
        file.write_all(bytes)?;
    }
    std::fs::rename(partial, path)
}

/// The compose file in a checkout, by the names `docker compose` looks for.
pub fn compose_file(worktree: &Path) -> Option<(&'static str, String)> {
    COMPOSE_FILES.iter().find_map(|name| std::fs::read_to_string(worktree.join(name)).ok().map(|text| (*name, text)))
}

/// Give a run the project's services: start what is not running, give the
/// workstream its assignment in each, and return the variables for its harness.
pub async fn acquire(project_id: &str, workstream_id: &str, run_id: &str, worktree: &Path, computer: &str, progress: &(dyn Fn(&str) + Sync)) -> RunServices {
    let Some(services) = services() else { return RunServices::default() };
    let Some((file, text)) = compose_file(worktree) else { return RunServices::default() };
    let dotenv = std::fs::read_to_string(worktree.join(".env")).ok();
    let (view, declared) = declaration(project_id, file, &text, dotenv.as_deref());
    let project = services.project(project_id);
    let mut host = project.lock().await;
    host.view = Some(view.clone());
    let managed: Vec<&ComposeService> = declared.iter().filter(|service| service.managed()).collect();
    if managed.is_empty() {
        services.send(project_id, &host);
        return RunServices::default();
    }
    host.generation += 1;
    let mut out = RunServices::default();
    let mut failures = Vec::new();
    let docker = match Docker::find().await {
        Ok(docker) => match docker.ensure_network(&network_name(project_id), project_id).await {
            Ok(()) => Ok(docker),
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    let mut held = Vec::new();
    for service in managed {
        let settings = service.settings.as_ref().expect("a managed service has settings");
        let workstream = (!settings.share).then_some(workstream_id);
        let container = container_name(project_id, &service.name, workstream);
        host.containers.insert(
            container.clone(),
            ContainerHost { service: service.name.clone(), workstream: workstream.map(str::to_owned), state: ServiceState::Starting, detail: None, runs: HashSet::new() },
        );
        if let Some(entry) = host.containers.get_mut(&container) {
            entry.runs.insert(run_id.to_owned());
        }
        held.push(container.clone());
        services.send(project_id, &host);
        progress(&format!("Starting the project's service {}", service.name));
        let started = match &docker {
            Ok(docker) => start_service(services, docker, project_id, workstream_id, service, &container, workstream).await,
            Err(error) => Err(error.clone()),
        };
        let entry = host.containers.get_mut(&container).expect("inserted above");
        match started {
            Ok(given) => {
                entry.state = ServiceState::Running;
                entry.detail = None;
                out.env.extend(given.env);
                out.secrets.extend(given.secrets);
                progress(&given.line);
            }
            Err(error) => {
                entry.state = ServiceState::Failed;
                entry.detail = Some(error.clone());
                if let Some(engine) = settings.engine {
                    // Never the user's own database: a host that never resolves.
                    out.env.push((settings.env.clone(), engine.unavailable_url()));
                }
                progress(&format!("The project's service {} could not start: {error}", service.name));
                failures.push(format!("- `{}`: {error}", service.name));
            }
        }
        services.send(project_id, &host);
    }
    drop(host);
    services.runs.lock().unwrap_or_else(|p| p.into_inner()).insert(run_id.to_owned(), (project_id.to_owned(), held));
    out.note = Some(note(file, &out.env, &failures, computer));
    out
}

/// What the agent is told about the services, without a credential.
fn note(file: &str, env: &[(String, String)], failures: &[String], computer: &str) -> String {
    let names: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
    let mut note = format!(
        "This project's services, declared in {file}, run for this workstream on {computer}. Your environment has {}. \
         They point at this workstream's own database and login; other workstreams cannot see its data. Use them as they are; \
         do not start the compose file's services yourself or point the project at another database.",
        if names.is_empty() { "no service variables".to_owned() } else { names.join(", ") }
    );
    if !failures.is_empty() {
        note.push_str(&format!(
            "\n\nThese services could not start, so their variables point at a host that never resolves:\n{}\n\
             Say so in your summary, and do not fall back to any other database.",
            failures.join("\n")
        ));
    }
    note
}

struct Given {
    env: Vec<(String, String)>,
    secrets: Vec<String>,
    line: String,
}

async fn start_service(services: &Services, docker: &Docker, project_id: &str, workstream_id: &str, service: &ComposeService, container: &str, workstream: Option<&str>) -> Result<Given, String> {
    let settings = service.settings.as_ref().expect("a managed service has settings");
    let engine = settings.engine;
    let stored = match services.stored_container(project_id, container) {
        Some(stored) => stored,
        None => {
            let admin_password = password();
            let admin_user = engine.map(|engine| admin_environment(engine, &service.environment, &admin_password).0).unwrap_or_default();
            let stored = StoredContainer {
                service: service.name.clone(),
                workstream: workstream.map(str::to_owned),
                engine,
                admin_user,
                admin_password,
                volumes: service.volumes.iter().filter(|volume| volume.named).map(|volume| engine::volume_name(container, &volume.source)).collect(),
            };
            services.with_stored(|all| all.projects.entry(project_id.to_owned()).or_default().containers.insert(container.to_owned(), stored.clone()));
            stored
        }
    };
    let secrets = vec![stored.admin_password.clone()];
    let fail = |error: String| scrub(&error, &[&stored.admin_password]);
    let environment = match engine {
        Some(engine) => admin_environment(engine, &service.environment, &stored.admin_password).1,
        None => service.environment.clone(),
    };
    let network = network_name(project_id);
    let spec = ContainerSpec {
        name: container,
        network: &network,
        alias: workstream.is_none().then_some(service.name.as_str()),
        project_id,
        workstream,
        service,
        environment: &environment,
    };
    docker.start(&spec).await.map_err(fail)?;
    let ready = engine.map(|engine| ready_command(engine, &stored.admin_user));
    let password_var = engine.map(password_env).unwrap_or("PGPASSWORD");
    let ready_env = [(password_var, stored.admin_password.as_str())];
    docker.wait_ready(container, ready.as_deref().map(|command| (command, &ready_env[..]))).await.map_err(|error| fail(format!("{} did not become ready: {error}", service.name)))?;
    let port = service.port().ok_or_else(|| format!("{} publishes no port", service.name))?;
    let (host, published) = docker.published(container, port).await.ok_or_else(|| format!("Docker published no port {port} for {}", service.name))?;
    let Some(engine) = engine else {
        return Ok(Given { env: run_env(service, None, &host, published), secrets, line: format!("The project's service {} is running at {host}:{published}", service.name) });
    };
    if workstream.is_some() {
        // A container of its own: the admin login and the file's own database are this workstream's alone.
        let database = default_database(engine, &service.environment, &stored.admin_user);
        let url = engine.url(&stored.admin_user, &stored.admin_password, &host, published, &database);
        return Ok(Given { env: run_env(service, Some(url), &host, published), secrets, line: format!("The project's service {} runs in a container of this workstream's own", service.name) });
    }
    let assignment = services
        .with_stored(|all| {
            all.projects
                .entry(project_id.to_owned())
                .or_default()
                .assignments
                .entry(service.name.clone())
                .or_default()
                .entry(workstream_id.to_owned())
                .or_insert_with(|| {
                    let name = assignment_name(workstream_id);
                    Assignment { user: name.clone(), password: password(), database: name }
                })
                .clone()
        });
    let sql = engine::create_sql(engine, &assignment);
    let out = docker.exec(container, &sql_command(engine, &stored.admin_user), &ready_env, Some(sql.as_bytes())).await;
    if !out.ok() {
        let detail = format!("{}\n{}", out.stderr.trim(), out.stdout.trim());
        return Err(scrub(&format!("could not give this workstream its database in {}: {}", service.name, detail.trim()), &[&stored.admin_password, &assignment.password]));
    }
    let url = engine.url(&assignment.user, &assignment.password, &host, published, &assignment.database);
    let mut secrets = secrets;
    secrets.push(assignment.password.clone());
    Ok(Given {
        env: run_env(service, Some(url), &host, published),
        secrets,
        line: format!("The project's service {} is shared; this workstream has its own database {} in it", service.name, assignment.database),
    })
}

/// The database a container of a workstream's own opens on: the one the file names, else the engine's.
fn default_database(engine: Engine, environment: &indexmap::IndexMap<String, String>, admin: &str) -> String {
    let named = |keys: &[&str]| keys.iter().find_map(|key| environment.get(*key).filter(|value| !value.is_empty()).cloned());
    match engine {
        Engine::Postgres => named(&["POSTGRES_DB"]).unwrap_or_else(|| admin.to_owned()),
        Engine::Mysql => named(&["MYSQL_DATABASE", "MARIADB_DATABASE"]).unwrap_or_else(|| "mysql".to_owned()),
    }
}

/// The run ended: the containers no run holds any more are stopped once they have been idle for a while.
pub async fn release_run(run_id: &str) {
    let Some(services) = services() else { return };
    let Some((project_id, held)) = services.runs.lock().unwrap_or_else(|p| p.into_inner()).remove(run_id) else { return };
    let project = services.project(&project_id);
    let generation = {
        let mut host = project.lock().await;
        for container in &held {
            if let Some(entry) = host.containers.get_mut(container) {
                entry.runs.remove(run_id);
            }
        }
        host.generation
    };
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(IDLE_STOP_SECONDS)).await;
        stop_idle(&project_id, Some(generation)).await;
    });
}

/// Stop the project's containers no run holds. With a generation, only when no run took one since.
async fn stop_idle(project_id: &str, generation: Option<u64>) {
    let Some(services) = services() else { return };
    let project = services.project(project_id);
    let mut host = project.lock().await;
    if generation.is_some_and(|generation| generation != host.generation) {
        return;
    }
    let idle: Vec<String> = host.containers.iter().filter(|(_, container)| container.runs.is_empty() && container.state != ServiceState::Stopped).map(|(name, _)| name.clone()).collect();
    if idle.is_empty() {
        return;
    }
    if let Some(docker) = Docker::installed() {
        for name in &idle {
            docker.stop(name).await;
        }
    }
    for name in idle {
        if let Some(container) = host.containers.get_mut(&name) {
            if container.state != ServiceState::Failed {
                container.state = ServiceState::Stopped;
            }
        }
    }
    services.send(project_id, &host);
}

/// Workstreams that ended: their assignments are dropped from the shared
/// services, and the containers of their own removed with their data.
pub async fn release_workstreams(workstream_ids: &[String]) -> Vec<String> {
    let Some(services) = services() else { return Vec::new() };
    let ids: HashSet<&str> = workstream_ids.iter().map(String::as_str).collect();
    let projects: Vec<String> = services.stored.lock().unwrap_or_else(|p| p.into_inner()).projects.keys().cloned().collect();
    let mut notes = Vec::new();
    let Some(docker) = Docker::installed() else { return notes };
    for project_id in projects {
        let project = services.project(&project_id);
        let mut host = project.lock().await;
        let (containers, assignments) = {
            let stored = services.stored.lock().unwrap_or_else(|p| p.into_inner());
            let Some(stored) = stored.projects.get(&project_id) else { continue };
            (stored.containers.clone(), stored.assignments.clone())
        };
        let mut changed = false;
        for (name, container) in containers.iter().filter(|(_, container)| container.workstream.as_deref().is_some_and(|ws| ids.contains(ws))) {
            if host.containers.get(name).is_some_and(|held| !held.runs.is_empty()) {
                continue;
            }
            docker.remove(name).await;
            for volume in &container.volumes {
                docker.remove_volume(volume).await;
            }
            host.containers.remove(name);
            services.with_stored(|all| all.projects.entry(project_id.clone()).or_default().containers.remove(name));
            notes.push(format!("removed {name}, the {} service of a finished workstream", container.service));
            changed = true;
        }
        for (service, by_workstream) in &assignments {
            let ending: Vec<(&String, &Assignment)> = by_workstream.iter().filter(|(ws, _)| ids.contains(ws.as_str())).collect();
            if ending.is_empty() {
                continue;
            }
            let name = container_name(&project_id, service, None);
            let Some(container) = containers.get(&name) else { continue };
            let Some(engine) = container.engine else { continue };
            let was_running = docker.state(&name).await == Some(true);
            if !was_running && !start_stopped(&docker, &name, engine, container).await {
                notes.push(format!("could not start {name} to remove the assignments of finished workstreams; they are removed when it next runs"));
                continue;
            }
            for (workstream, assignment) in ending {
                let ready_env = [(password_env(engine), container.admin_password.as_str())];
                let out = docker.exec(&name, &sql_command(engine, &container.admin_user), &ready_env, Some(engine::drop_sql(engine, assignment).as_bytes())).await;
                if out.ok() {
                    services.with_stored(|all| {
                        if let Some(by) = all.projects.entry(project_id.clone()).or_default().assignments.get_mut(service) {
                            by.remove(workstream);
                        }
                    });
                    notes.push(format!("removed the database {} of a finished workstream from {service}", assignment.database));
                    changed = true;
                } else {
                    notes.push(scrub(&format!("could not remove the database {} from {service}: {}", assignment.database, out.stderr.trim()), &[&container.admin_password, &assignment.password]));
                }
            }
            let held = host.containers.get(&name).is_some_and(|held| !held.runs.is_empty());
            if !was_running && !held {
                docker.stop(&name).await;
            }
        }
        if changed {
            services.send(&project_id, &host);
        }
    }
    notes
}

/// Start a stopped shared container only to change its assignments.
async fn start_stopped(docker: &Docker, name: &str, engine: Engine, container: &StoredContainer) -> bool {
    if !docker.start_existing(name).await {
        return false;
    }
    let ready = ready_command(engine, &container.admin_user);
    let env = [(password_env(engine), container.admin_password.as_str())];
    docker.wait_ready(name, Some((&ready, &env))).await.is_ok()
}

/// Stop every service container Autopilot left running: at start no run holds one, and at shutdown none will.
pub async fn sweep() -> Vec<String> {
    let Some(docker) = Docker::installed() else { return Vec::new() };
    let mut stopped = Vec::new();
    for name in docker.running_services().await {
        if docker.stop(&name).await {
            stopped.push(name);
        }
    }
    stopped
}

/// Send every project's services again, as after a reconnect.
pub async fn report_all() {
    let Some(services) = services() else { return };
    let projects: Vec<(String, Arc<tokio::sync::Mutex<ProjectHost>>)> = services.projects.lock().unwrap_or_else(|p| p.into_inner()).iter().map(|(id, host)| (id.clone(), host.clone())).collect();
    for (project_id, project) in projects {
        let host = project.lock().await;
        services.send(&project_id, &host);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_hears_which_variables_it_has_and_never_their_values() {
        let env = vec![("DATABASE_URL".to_owned(), "postgres://u:secretpw@127.0.0.1:1/d".to_owned())];
        let text = note("docker-compose.yml", &env, &[], "Mac Studio");
        assert!(text.contains("DATABASE_URL") && !text.contains("secretpw"));
        let failed = note("compose.yaml", &[], &["- `db`: Docker is not running".into()], "Mac");
        assert!(failed.contains("never resolves") && failed.contains("do not fall back"));
    }

    #[test]
    fn the_secrets_file_is_private() {
        let dir = std::env::temp_dir().join(format!("autopilot-services-test-{}", std::process::id()));
        let path = dir.join("services.json");
        write_private(&path, b"{}").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Against the real Docker: `AUTOPILOT_DOCKER_TESTS=1 cargo test -p autopilot-worker services::tests::docker -- --nocapture`.
    #[tokio::test]
    async fn docker_two_workstreams_share_one_container_and_cannot_see_each_others_data() {
        if std::env::var("AUTOPILOT_DOCKER_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set AUTOPILOT_DOCKER_TESTS=1 to run against Docker");
            return;
        }
        let root = std::env::temp_dir().join(format!("autopilot-services-docker-{}", std::process::id()));
        let checkout = root.join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(
            checkout.join("docker-compose.yml"),
            "services:\n  db:\n    image: postgres:17-alpine\n    environment:\n      POSTGRES_PASSWORD: dev\n    ports: ['5432:5432']\n    volumes: ['pgdata:/var/lib/postgresql/data']\n    x-autopilot: true\nvolumes:\n  pgdata: {}\n",
        )
        .unwrap();
        let reports: Arc<Mutex<Vec<ProjectServicesView>>> = Arc::default();
        let seen = reports.clone();
        init(&root, move |view| seen.lock().unwrap().push(view));
        let project = format!("proj_test{}", std::process::id());
        let quiet = |_: &str| {};
        let a = acquire(&project, "ws_a", "run_a", &checkout, "this computer", &quiet).await;
        let b = acquire(&project, "ws_b", "run_b", &checkout, "this computer", &quiet).await;
        let url = |run: &RunServices| run.env.iter().find(|(name, _)| name == "DATABASE_URL").map(|(_, url)| url.clone()).unwrap();
        let (url_a, url_b) = (url(&a), url(&b));
        assert!(url_a.contains("/ap_ws_a") && url_b.contains("/ap_ws_b") && url_a != url_b, "{:?}", a.note);
        let docker = Docker::installed().unwrap();
        let container = container_name(&project, "db", None);
        assert_eq!(docker.running_services().await.iter().filter(|name| name.contains(&docker::tests_project_part(&project))).count(), 1, "one container for both");
        let psql = |url: String, sql: &str| {
            let inside = url.rsplit_once('@').map(|(creds, rest)| format!("{creds}@127.0.0.1:5432/{}", rest.rsplit_once('/').unwrap().1)).unwrap();
            vec!["psql".to_owned(), inside, "-v".into(), "ON_ERROR_STOP=1".into(), "-c".into(), sql.to_owned()]
        };
        assert!(docker.exec(&container, &psql(url_a.clone(), "create table t(x int); insert into t values (1)"), &[], None).await.ok());
        let into_b = format!("{}/ap_ws_b", url_a.rsplit_once('/').unwrap().0);
        let crossed = docker.exec(&container, &psql(into_b, "select 1"), &[], None).await;
        assert!(!crossed.ok() && crossed.stderr.contains("permission denied"), "{}", crossed.stderr);
        let report = reports.lock().unwrap().last().cloned().unwrap();
        let db = &report.services[0];
        assert_eq!((db.state, db.shared, db.containers, db.workstreams.clone()), (ServiceState::Running, true, 1, vec!["ws_a".to_owned(), "ws_b".to_owned()]));
        let serialized = serde_json::to_string(&*reports.lock().unwrap()).unwrap();
        for secret in a.secrets.iter().chain(&b.secrets) {
            assert!(!serialized.contains(secret.as_str()), "a report carries a credential");
        }
        release_run("run_a").await;
        release_run("run_b").await;
        release_workstreams(&["ws_a".to_owned()]).await;
        let gone = docker.exec(&container, &psql(url_a, "select 1"), &[], None).await;
        assert!(!gone.ok(), "the finished workstream's login is removed");
        stop_idle(&project, None).await;
        assert_eq!(docker.state(&container).await, Some(false), "stopped once no run holds it");
        assert_eq!(reports.lock().unwrap().last().unwrap().services[0].state, ServiceState::Stopped);
        docker.remove(&container).await;
        docker.remove_volume(&engine::volume_name(&container, "pgdata")).await;
        docker.cli_for_tests(&["network", "rm", &network_name(&project)]).await;
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_workstreams_own_container_opens_on_the_files_database() {
        let mut env = indexmap::IndexMap::new();
        assert_eq!(default_database(Engine::Postgres, &env, "postgres"), "postgres");
        env.insert("POSTGRES_DB".to_owned(), "app".to_owned());
        assert_eq!(default_database(Engine::Postgres, &env, "postgres"), "app");
        assert_eq!(default_database(Engine::Mysql, &indexmap::IndexMap::new(), "root"), "mysql");
    }
}
