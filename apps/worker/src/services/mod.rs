pub mod check;
pub mod docker;
pub mod engine;
mod takeover;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use autopilot_contracts::project_services::{declaration, ComposeService, Engine, ProjectServicesView, ServiceState, COMPOSE_FILES, IDLE_STOP_SECONDS};
use serde::{Deserialize, Serialize};

use crate::engines::owner::Owner;
use crate::state::Shared;
use docker::{ContainerSpec, Docker};
use engine::{admin_environment, assignment_name, container_name, network_name, password, password_env, ready_command, run_env, scrub, sql_command, Assignment};

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunServices {
    pub env: Vec<(String, String)>,
    pub secrets: Vec<String>,
    pub note: Option<String>,
    pub ports: Vec<ServicePort>,
}

/// Where a service that runs answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicePort {
    pub service: String,
    pub host: String,
    pub port: u16,
}

/// The services a checkout declares.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Declared {
    file: String,
    text: String,
    dotenv: Option<String>,
}

impl Declared {
    pub fn read(worktree: &Path) -> Option<Self> {
        let (file, text) = COMPOSE_FILES.iter().find_map(|name| std::fs::read_to_string(worktree.join(name)).ok().map(|text| (*name, text)))?;
        Some(Declared { file: file.to_owned(), text, dotenv: std::fs::read_to_string(worktree.join(".env")).ok() })
    }

    fn parse(&self, project_id: &str) -> (ProjectServicesView, Vec<ComposeService>) {
        let (view, mut declared) = declaration(project_id, &self.file, &self.text, self.dotenv.as_deref());
        declared.retain(ComposeService::managed);
        (view, declared)
    }
}

/// Which run wants services, and for whom.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Wanted {
    pub project_id: String,
    pub workstream_id: String,
    pub run_id: String,
    pub declared: Declared,
}

type Report = Box<dyn Fn(ProjectServicesView) + Send + Sync>;

struct Services {
    owner: Owner,
    state_file: PathBuf,
    report: Report,
    stored: Mutex<Stored>,
    projects: Mutex<HashMap<String, Arc<tokio::sync::Mutex<ProjectHost>>>>,
    runs: Mutex<HashMap<String, (String, Vec<String>)>>,
}

static SERVICES: OnceLock<Services> = OnceLock::new();

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    projects: BTreeMap<String, StoredProject>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredProject {
    containers: BTreeMap<String, StoredContainer>,
    assignments: BTreeMap<String, BTreeMap<String, Assignment>>,
    /// Containers whose data is still being copied: nothing ran on them yet.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    copies: BTreeMap<String, StoredContainer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredContainer {
    service: String,
    workstream: Option<String>,
    engine: Option<Engine>,
    admin_user: String,
    admin_password: String,
    volumes: Vec<String>,
    /// The container this one's data was copied from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copied_from: Option<String>,
}

impl StoredProject {
    /// The container with this worker's data of a service: `own`, or until its data is copied there the one it had before.
    fn holding(&self, own: &str, service: &str, workstream: Option<&str>) -> Option<(&str, &StoredContainer)> {
        if let Some((name, container)) = self.containers.get_key_value(own) {
            return Some((name, container));
        }
        let copied: HashSet<&str> = self.containers.values().filter_map(|container| container.copied_from.as_deref()).collect();
        let mut others = self.containers.iter().filter(|(name, container)| container.service == service && container.workstream.as_deref() == workstream && !copied.contains(name.as_str()));
        others.next().map(|(name, container)| (name.as_str(), container))
    }
}

#[derive(Default)]
struct ProjectHost {
    view: Option<ProjectServicesView>,
    containers: HashMap<String, ContainerHost>,
    generation: u64,
}

struct ContainerHost {
    service: String,
    workstream: Option<String>,
    state: ServiceState,
    detail: Option<String>,
    runs: HashSet<String>,
}

pub fn init(data_dir: &Path, report: impl Fn(ProjectServicesView) + Send + Sync + 'static) {
    let _ = SERVICES.set(Services::of(data_dir, Box::new(report)));
}

pub fn owner() -> Owner {
    services().map(|services| services.owner.clone()).unwrap_or_default()
}

fn services() -> Option<&'static Services> {
    SERVICES.get()
}

impl Services {
    fn of(data_dir: &Path, report: Report) -> Self {
        let state_file = data_dir.join("services.json");
        let stored = std::fs::read(&state_file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Services { owner: Owner::of(data_dir), state_file, report, stored: Mutex::new(stored), projects: Mutex::default(), runs: Mutex::default() }
    }

    fn project(&self, project_id: &str) -> Arc<tokio::sync::Mutex<ProjectHost>> {
        self.projects.lock().unwrap_or_else(|p| p.into_inner()).entry(project_id.to_owned()).or_default().clone()
    }

    fn with_stored<T>(&self, change: impl FnOnce(&mut Stored) -> T) -> T {
        let mut stored = self.stored.lock().unwrap_or_else(|p| p.into_inner());
        let result = change(&mut stored);
        if let Err(error) = autopilot_worker_kit::private_file::write(&self.state_file, &serde_json::to_vec_pretty(&*stored).unwrap_or_default()) {
            eprintln!("[worker] could not save the services' state in {}: {error}", self.state_file.display());
        }
        result
    }

    fn stored_container(&self, project_id: &str, container: &str) -> Option<StoredContainer> {
        self.stored.lock().unwrap_or_else(|p| p.into_inner()).projects.get(project_id)?.containers.get(container).cloned()
    }

    fn holding(&self, project_id: &str, own: &str, service: &str, workstream: Option<&str>) -> Option<(String, StoredContainer)> {
        let stored = self.stored.lock().unwrap_or_else(|p| p.into_inner());
        stored.projects.get(project_id)?.holding(own, service, workstream).map(|(name, container)| (name.to_owned(), container.clone()))
    }

    fn change_project<T>(&self, project_id: &str, change: impl FnOnce(&mut StoredProject) -> T) -> T {
        self.with_stored(|all| change(all.projects.entry(project_id.to_owned()).or_default()))
    }

    fn is_copying(&self, project_id: &str, name: &str) -> bool {
        self.stored.lock().unwrap_or_else(|p| p.into_inner()).projects.get(project_id).is_some_and(|project| project.copies.contains_key(name))
    }

    fn finish_copy(&self, project_id: &str, name: &str) {
        self.change_project(project_id, |project| {
            if let Some(copy) = project.copies.remove(name) {
                project.containers.insert(name.to_owned(), copy);
            }
        });
    }

    fn unfinished_copies(&self) -> Vec<String> {
        let stored = self.stored.lock().unwrap_or_else(|p| p.into_inner());
        stored.projects.values().flat_map(|project| project.copies.values()).filter_map(|copy| copy.copied_from.clone()).collect()
    }

    fn send(&self, project_id: &str, host: &ProjectHost) {
        if let Some(view) = self.view(project_id, host) {
            (self.report)(view);
        }
    }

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

/// The services a run gets. The host of a made device runs them for it.
pub async fn for_run(shared: &Shared, wanted: Wanted, progress: &(dyn Fn(&str) + Send + Sync)) -> RunServices {
    let Some(device) = &shared.host else { return acquire(&wanted, &shared.name, progress).await };
    let (_, managed) = wanted.declared.parse(&wanted.project_id);
    if managed.is_empty() {
        return RunServices::default();
    }
    match device.services(&wanted, progress).await {
        Ok(given) => given,
        Err(error) => {
            progress(&format!("The project's services could not start: {error:#}"));
            let env: Vec<(String, String)> = managed.iter().filter_map(unavailable).collect();
            let failures: Vec<String> = managed.iter().map(|service| format!("- `{}`: {error:#}", service.name)).collect();
            RunServices { note: Some(note(&wanted.declared.file, &env, &failures, &shared.name)), env, ..Default::default() }
        }
    }
}

/// What the address of a database is when it could not start.
fn unavailable(service: &ComposeService) -> Option<(String, String)> {
    let settings = service.settings.as_ref()?;
    Some((settings.env.clone(), settings.engine?.unavailable_url()))
}

pub async fn acquire(wanted: &Wanted, computer: &str, progress: &(dyn Fn(&str) + Send + Sync)) -> RunServices {
    match services() {
        Some(services) => acquire_from(services, wanted, computer, progress).await,
        None => RunServices::default(),
    }
}

async fn acquire_from(services: &'static Services, wanted: &Wanted, computer: &str, progress: &(dyn Fn(&str) + Send + Sync)) -> RunServices {
    let Wanted { project_id, workstream_id, run_id, declared } = wanted;
    let (view, managed) = declared.parse(project_id);
    let project = services.project(project_id);
    let mut host = project.lock().await;
    host.view = Some(view);
    if managed.is_empty() {
        services.send(project_id, &host);
        return RunServices::default();
    }
    host.generation += 1;
    let mut out = RunServices::default();
    let mut failures = Vec::new();
    let docker = match Docker::find(services.owner.clone()).await {
        Ok(docker) => match docker.ensure_network(&network_name(&services.owner, project_id), project_id).await {
            Ok(()) => Ok(docker),
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    let mut held = Vec::new();
    for service in &managed {
        let settings = service.settings.as_ref().expect("a managed service has settings");
        let workstream = (!settings.share).then_some(workstream_id.as_str());
        let container = container_name(&services.owner, project_id, &service.name, workstream);
        let entry = host.containers.entry(container.clone()).or_insert_with(|| ContainerHost {
            service: service.name.clone(),
            workstream: workstream.map(str::to_owned),
            state: ServiceState::Starting,
            detail: None,
            runs: HashSet::new(),
        });
        entry.state = ServiceState::Starting;
        entry.detail = None;
        entry.runs.insert(run_id.to_owned());
        held.push(container.clone());
        services.send(project_id, &host);
        progress(&format!("Starting the project's service {}", service.name));
        let started = match &docker {
            Ok(docker) => start_service(services, docker, project_id, workstream_id, service, &container, workstream, progress).await,
            Err(error) => Err(error.clone()),
        };
        let entry = host.containers.get_mut(&container).expect("inserted above");
        match started {
            Ok(given) => {
                entry.state = ServiceState::Running;
                entry.detail = None;
                out.env.extend(given.env);
                out.secrets.extend(given.secrets);
                out.ports.push(given.at);
                progress(&given.line);
            }
            Err(error) => {
                entry.state = ServiceState::Failed;
                entry.detail = Some(error.clone());
                out.env.extend(unavailable(service));
                progress(&format!("The project's service {} could not start: {error}", service.name));
                failures.push(format!("- `{}`: {error}", service.name));
            }
        }
        services.send(project_id, &host);
    }
    drop(host);
    services.runs.lock().unwrap_or_else(|p| p.into_inner()).insert(run_id.to_owned(), (project_id.to_owned(), held));
    out.note = Some(note(&declared.file, &out.env, &failures, computer));
    out
}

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
    at: ServicePort,
    line: String,
}

#[expect(clippy::too_many_arguments, reason = "one caller, which has them all at hand")]
async fn start_service(
    services: &'static Services,
    docker: &Docker,
    project_id: &str,
    workstream_id: &str,
    service: &ComposeService,
    container: &str,
    workstream: Option<&str>,
    progress: &(dyn Fn(&str) + Send + Sync),
) -> Result<Given, String> {
    let settings = service.settings.as_ref().expect("a managed service has settings");
    let engine = settings.engine;
    let volumes = || service.volumes.iter().filter(|volume| volume.named).map(|volume| engine::volume_name(container, &volume.source)).collect();
    let (from, stored) = match services.holding(project_id, container, &service.name, workstream) {
        Some((name, stored)) if name == container => (None, stored),
        Some((name, stored)) => (Some(name.clone()), StoredContainer { volumes: volumes(), copied_from: Some(name), ..stored }),
        None => {
            let admin_password = password();
            let admin_user = engine.map(|engine| admin_environment(engine, &service.environment, &admin_password).0).unwrap_or_default();
            let stored = StoredContainer { service: service.name.clone(), workstream: workstream.map(str::to_owned), engine, admin_user, admin_password, volumes: volumes(), copied_from: None };
            takeover::name_unowned(docker, project_id, service, workstream, container).await;
            services.change_project(project_id, |project| project.containers.insert(container.to_owned(), stored.clone()));
            (None, stored)
        }
    };
    let secrets = vec![stored.admin_password.clone()];
    let fail = |error: String| scrub(&error, &[&stored.admin_password]);
    let environment = match engine {
        Some(engine) => admin_environment(engine, &service.environment, &stored.admin_password).1,
        None => service.environment.clone(),
    };
    let spec = ContainerSpec {
        name: container.to_owned(),
        network: network_name(&services.owner, project_id),
        alias: workstream.is_none().then(|| service.name.clone()),
        project_id: project_id.to_owned(),
        workstream: workstream.map(str::to_owned),
        service: service.clone(),
        environment,
    };
    if let Some(from) = from {
        progress(&format!("Copying the data of the project's service {} to a container of this worker's own; this happens once", service.name));
        let (docker, spec, stored) = (docker.clone(), spec.clone(), stored.clone());
        // Its own task: a run that is cancelled meanwhile must not leave the old container paused.
        let copy = tokio::spawn(async move { takeover::take_over(services, &docker, &spec, &from, stored).await });
        copy.await.map_err(|error| error.to_string())?.map_err(fail)?;
    }
    docker.start(&spec).await.map_err(fail)?;
    let ready = engine.map(|engine| ready_command(engine, &stored.admin_user));
    let password_var = engine.map(password_env).unwrap_or("PGPASSWORD");
    let ready_env = [(password_var, stored.admin_password.as_str())];
    docker.wait_ready(container, ready.as_deref().map(|command| (command, &ready_env[..]))).await.map_err(|error| fail(format!("{} did not become ready: {error}", service.name)))?;
    let port = service.port().ok_or_else(|| format!("{} publishes no port", service.name))?;
    let (host, published) = docker.published(container, port).await.ok_or_else(|| format!("Docker published no port {port} for {}", service.name))?;
    let at = ServicePort { service: service.name.clone(), host: host.clone(), port: published };
    let Some(engine) = engine else {
        return Ok(Given { env: run_env(service, None, &host, published), secrets, at, line: format!("The project's service {} is running at {host}:{published}", service.name) });
    };
    if workstream.is_some() {
        let database = default_database(engine, &service.environment, &stored.admin_user);
        let url = engine.url(&stored.admin_user, &stored.admin_password, &host, published, &database);
        return Ok(Given { env: run_env(service, Some(url), &host, published), secrets, at, line: format!("The project's service {} runs in a container of this workstream's own", service.name) });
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
        at,
        line: format!("The project's service {} is shared; this workstream has its own database {} in it", service.name, assignment.database),
    })
}

fn default_database(engine: Engine, environment: &indexmap::IndexMap<String, String>, admin: &str) -> String {
    let named = |keys: &[&str]| keys.iter().find_map(|key| environment.get(*key).filter(|value| !value.is_empty()).cloned());
    match engine {
        Engine::Postgres => named(&["POSTGRES_DB"]).unwrap_or_else(|| admin.to_owned()),
        Engine::Mysql => named(&["MYSQL_DATABASE", "MARIADB_DATABASE"]).unwrap_or_else(|| "mysql".to_owned()),
    }
}

pub async fn release_run(run_id: &str) {
    let Some(services) = services() else { return };
    let Some((project_id, generation)) = let_go(services, run_id).await else { return };
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(IDLE_STOP_SECONDS)).await;
        stop_idle(services, &project_id, Some(generation)).await;
    });
}

async fn let_go(services: &Services, run_id: &str) -> Option<(String, u64)> {
    let (project_id, held) = services.runs.lock().unwrap_or_else(|p| p.into_inner()).remove(run_id)?;
    let project = services.project(&project_id);
    let mut host = project.lock().await;
    for container in &held {
        if let Some(entry) = host.containers.get_mut(container) {
            entry.runs.remove(run_id);
        }
    }
    Some((project_id, host.generation))
}

async fn stop_idle(services: &Services, project_id: &str, generation: Option<u64>) {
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
            (stored.containers.iter().chain(&stored.copies).map(|(name, container)| (name.clone(), container.clone())).collect::<BTreeMap<_, _>>(), stored.assignments.clone())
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
            services.change_project(&project_id, |project| (project.containers.remove(name), project.copies.remove(name)));
            notes.push(format!("removed {name}, the {} service of a finished workstream", container.service));
            changed = true;
        }
        for (service, by_workstream) in &assignments {
            let ending: Vec<(&String, &Assignment)> = by_workstream.iter().filter(|(ws, _)| ids.contains(ws.as_str())).collect();
            if ending.is_empty() {
                continue;
            }
            let own = container_name(&services.owner, &project_id, service, None);
            let Some((name, container)) = services.holding(&project_id, &own, service, None) else { continue };
            let container = &container;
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

async fn start_stopped(docker: &Docker, name: &str, engine: Engine, container: &StoredContainer) -> bool {
    if !docker.start_existing(name).await {
        return false;
    }
    let ready = ready_command(engine, &container.admin_user);
    let env = [(password_env(engine), container.admin_password.as_str())];
    docker.wait_ready(name, Some((&ready, &env))).await.is_ok()
}

pub async fn sweep() -> Vec<String> {
    if let (Some(services), Some(docker)) = (services(), Docker::installed()) {
        takeover::thaw_left_frozen(services, &docker).await;
    }
    match Docker::installed() {
        Some(docker) => tokio::join!(docker.stop_left_running(), check::finished()).0,
        None => Vec::new(),
    }
}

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

    #[tokio::test]
    async fn docker_two_workstreams_share_this_repositorys_postgres_and_cannot_see_each_others_data() {
        if !docker_tests() {
            return;
        }
        let root = std::env::temp_dir().join(format!("autopilot-services-docker-{}", std::process::id()));
        let checkout = root.join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(checkout.join("docker-compose.yml"), include_str!("../../../../docker-compose.yml")).unwrap();
        let reports: Arc<Mutex<Vec<ProjectServicesView>>> = Arc::default();
        let seen = reports.clone();
        init(&root, move |view| seen.lock().unwrap().push(view));
        let project = format!("proj_test{}", std::process::id());
        let quiet = |_: &str| {};
        let wanted = |workstream: &str, run: &str| Wanted { project_id: project.clone(), workstream_id: workstream.into(), run_id: run.into(), declared: Declared::read(&checkout).unwrap() };
        let a = acquire(&wanted("ws_a", "run_a"), "this computer", &quiet).await;
        let b = acquire(&wanted("ws_b", "run_b"), "this computer", &quiet).await;
        let url = |run: &RunServices| run.env.iter().find(|(name, _)| name == "DATABASE_URL").map(|(_, url)| url.clone()).unwrap();
        let (url_a, url_b) = (url(&a), url(&b));
        assert!(url_a.contains("/ap_ws_a") && url_b.contains("/ap_ws_b") && url_a != url_b, "{:?}", a.note);
        let docker = Docker::installed().unwrap();
        let container = container_name(&owner(), &project, "postgres", None);
        assert_eq!(docker.running_services().await.iter().filter(|service| service.name.contains(&docker::tests_project_part(&project))).count(), 1, "one container for both");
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
        assert!(docker.of_another_worker().stop_left_running().await.is_empty(), "another worker's sweep stops nothing");
        assert_eq!(docker.state(&container).await, Some(true));
        release_run("run_a").await;
        release_run("run_b").await;
        release_workstreams(&["ws_a".to_owned()]).await;
        let gone = docker.exec(&container, &psql(url_a, "select 1"), &[], None).await;
        assert!(!gone.ok(), "the finished workstream's login is removed");
        stop_idle(services().unwrap(), &project, None).await;
        assert_eq!(docker.state(&container).await, Some(false), "stopped once no run holds it");
        assert_eq!(reports.lock().unwrap().last().unwrap().services[0].state, ServiceState::Stopped);
        docker.remove(&container).await;
        docker.remove_volume(&engine::volume_name(&container, "autopilot-pgdata")).await;
        docker.cli_for_tests(&["network", "rm", &network_name(&owner(), &project)]).await;
        let _ = std::fs::remove_dir_all(root);
    }

    fn docker_tests() -> bool {
        let on = std::env::var("AUTOPILOT_DOCKER_TESTS").as_deref() == Ok("1");
        if !on {
            eprintln!("skipped: set AUTOPILOT_DOCKER_TESTS=1 to run against Docker");
        }
        on
    }

    struct Worker(&'static Services);

    impl Worker {
        fn at(data_dir: &Path) -> Self {
            std::fs::create_dir_all(data_dir).unwrap();
            Worker(Box::leak(Box::new(Services::of(data_dir, Box::new(|_| {})))))
        }

        async fn starts(&self, project: &str, workstream: &str, compose: &str) -> Db {
            let declared = Declared { file: "compose.yaml".into(), text: compose.to_owned(), dotenv: None };
            let wanted = Wanted { project_id: project.into(), workstream_id: workstream.into(), run_id: format!("run_{workstream}"), declared };
            let given = acquire_from(self.0, &wanted, "this computer", &|_| {}).await;
            let url = given.env.iter().find(|(name, _)| name == "DATABASE_URL").map(|(_, url)| url.clone()).unwrap();
            assert!(!url.contains("invalid"), "{:?}", given.note);
            Db(url)
        }

        async fn ends(&self, project: &str, workstream: &str) {
            let_go(self.0, &format!("run_{workstream}")).await.unwrap();
            stop_idle(self.0, project, None).await;
        }
    }

    /// Reached over the published port, as a run does.
    struct Db(String);

    impl Db {
        async fn sql(&self, sql: &str) -> Result<String, String> {
            let url = self.0.replace("127.0.0.1", "host.docker.internal");
            let out = docker(&["run", "--rm", "postgres:17-alpine", "psql", &url, "-tAc", sql]).await;
            if out.ok() { Ok(out.stdout.trim().to_owned()) } else { Err(out.stderr) }
        }
    }

    async fn docker(args: &[&str]) -> autopilot_worker_kit::command::CommandOutput {
        Docker::installed().unwrap().cli_for_tests(args).await
    }

    /// Removes what a test's project left in Docker, and only that.
    async fn clear(project: &str) {
        let label = format!("label={}.project={project}", engine::LABEL);
        for id in docker(&["ps", "-aq", "--filter", &label]).await.stdout.lines() {
            docker(&["rm", "-f", "-v", id]).await;
        }
        for name in docker(&["volume", "ls", "-q"]).await.stdout.lines().filter(|name| name.contains(&engine::docker_part(project))) {
            docker(&["volume", "rm", "-f", name]).await;
        }
        for id in docker(&["network", "ls", "-q", "--filter", &label]).await.stdout.lines() {
            docker(&["network", "rm", id]).await;
        }
    }

    const POSTGRES: &str = "services:\n  db:\n    image: postgres:17-alpine\n    ports: ['5432']\n    volumes: ['data:/var/lib/postgresql/data']\n    x-autopilot: true\n";

    #[tokio::test]
    async fn docker_a_workers_last_run_leaves_another_workers_service_running() {
        if !docker_tests() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let project = format!("proj_two{}", std::process::id());
        let (first, second) = (Worker::at(&root.path().join("first")), Worker::at(&root.path().join("second")));
        let db = first.starts(&project, "ws_first", POSTGRES).await;
        db.sql("create table t as select 41 + 1 as x").await.unwrap();
        second.starts(&project, "ws_second", POSTGRES).await;
        second.ends(&project, "ws_second").await;
        let answer = db.sql("select x from t").await;
        clear(&project).await;
        assert_eq!(answer.as_deref(), Ok("42"), "the first worker's run still uses its database");
    }

    #[tokio::test]
    async fn docker_a_run_that_ends_leaves_a_service_that_another_run_uses() {
        if !docker_tests() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let project = format!("proj_one{}", std::process::id());
        let worker = Worker::at(root.path());
        let db = worker.starts(&project, "ws_first", POSTGRES).await;
        worker.starts(&project, "ws_second", POSTGRES).await;
        worker.ends(&project, "ws_second").await;
        let answer = db.sql("select 42").await;
        clear(&project).await;
        assert_eq!(answer.as_deref(), Ok("42"));
    }

    const ANONYMOUS: &str = "services:\n  db:\n    image: postgres:17-alpine\n    ports: ['5432']\n    x-autopilot: true\n";

    /// A project's database as every worker named it before, with 42 in the workstream's table.
    struct Old {
        root: tempfile::TempDir,
        project: String,
        container: String,
        compose: &'static str,
    }

    impl Old {
        async fn made(test: &str, compose: &'static str) -> Old {
            let project = format!("proj_{test}{}", std::process::id());
            let container = engine::unowned_container_name(&project, "db", None);
            let label = format!("{}.project={project}", engine::LABEL);
            let volume = format!("{}:/var/lib/postgresql/data", engine::volume_name(&container, "data"));
            let mut args = vec!["run", "-d", "--name", &container, "--label", engine::LABEL, "--label", &label, "-e", "POSTGRES_PASSWORD=old-admin", "--publish", "127.0.0.1::5432"];
            if compose == POSTGRES {
                args.extend(["--volume", &volume]);
            }
            args.push("postgres:17-alpine");
            let made = docker(&args).await;
            assert!(made.ok(), "{}", made.stderr);
            let old = Old { root: tempfile::tempdir().unwrap(), project, container, compose };
            old.ready().await;
            let assignment = Assignment { user: "ap_ws_old".into(), password: "old-login".into(), database: "ap_ws_old".into() };
            let admin = [("PGPASSWORD", "old-admin")];
            let made = Docker::installed().unwrap().exec(&old.container, &sql_command(Engine::Postgres, "postgres"), &admin, Some(engine::create_sql(Engine::Postgres, &assignment).as_bytes())).await;
            assert!(made.ok(), "{}", made.stderr);
            assert_eq!(old.sql("set role ap_ws_old; create table t as select 42 as x; select x from t").await.lines().last(), Some("42"));
            old
        }

        async fn ready(&self) {
            Docker::installed().unwrap().wait_ready(&self.container, Some((&ready_command(Engine::Postgres, "postgres"), &[]))).await.unwrap();
        }

        async fn sql(&self, sql: &str) -> String {
            docker(&["exec", &self.container, "psql", "-U", "postgres", "-d", "ap_ws_old", "-qtAc", sql]).await.stdout.trim().to_owned()
        }

        /// A worker that used the old container, as an older version recorded it.
        fn worker(&self, name: &str) -> Worker {
            let dir = self.root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let volumes: Vec<String> = if self.compose == POSTGRES { vec![engine::volume_name(&self.container, "data")] } else { Vec::new() };
            let container = serde_json::json!({ "service": "db", "workstream": null, "engine": "postgres", "adminUser": "postgres", "adminPassword": "old-admin", "volumes": volumes });
            let stored = serde_json::json!({ "projects": { &self.project: { "containers": { &self.container: container }, "assignments": {} } } });
            if !dir.join("services.json").exists() {
                std::fs::write(dir.join("services.json"), stored.to_string()).unwrap();
            }
            Worker::at(&dir)
        }

        async fn starts(&self, worker: &Worker) -> Db {
            worker.starts(&self.project, "ws_old", self.compose).await
        }

        fn own(&self, worker: &Worker) -> String {
            container_name(&worker.0.owner, &self.project, "db", None)
        }
    }

    #[tokio::test]
    async fn docker_two_workers_each_take_a_copy_of_the_database_they_shared() {
        if !docker_tests() {
            return;
        }
        let old = Old::made("shared", POSTGRES).await;
        let started = docker(&["inspect", "--format", "{{.State.StartedAt}}", &old.container]).await.stdout;
        let (first, second) = (old.worker("first"), old.worker("second"));
        let (a, b) = tokio::join!(old.starts(&first), old.starts(&second));
        a.sql("update t set x = 1").await.unwrap();
        let answers = (a.sql("select x from t").await, b.sql("select x from t").await, old.sql("select x from t").await);
        let state = docker(&["inspect", "--format", "{{.State.Status}}", &old.container]).await.stdout;
        let still = docker(&["inspect", "--format", "{{.State.StartedAt}}", &old.container]).await.stdout;
        first.ends(&old.project, "ws_old").await;
        let again = old.starts(&old.worker("first")).await.sql("select x from t").await;
        clear(&old.project).await;
        assert_eq!(answers, (Ok("1".into()), Ok("42".into()), "42".into()));
        assert_eq!((state.trim(), still), ("running", started), "whoever uses the old one keeps it");
        assert_eq!(again.as_deref(), Ok("1"), "copied once, not over newer data");
    }

    #[tokio::test]
    async fn docker_a_copy_that_was_cut_off_is_made_again() {
        if !docker_tests() {
            return;
        }
        let old = Old::made("cut", POSTGRES).await;
        let killed = old.worker("worker");
        let own = old.own(&killed);
        let partial = StoredContainer { copied_from: Some(old.container.clone()), ..killed.0.stored_container(&old.project, &old.container).unwrap() };
        killed.0.change_project(&old.project, |project| project.copies.insert(own.clone(), partial));
        let volume = format!("{}:/to", engine::volume_name(&own, "data"));
        assert!(docker(&["run", "--rm", "--volume", &volume, "busybox:1.37", "sh", "-c", "echo 17 > /to/PG_VERSION"]).await.ok());
        assert!(docker(&["pause", &old.container]).await.ok());

        let worker = old.worker("worker");
        takeover::thaw_left_frozen(worker.0, &Docker::installed().unwrap()).await;
        let thawed = old.sql("select x from t").await;
        assert!(docker(&["stop", &old.container]).await.ok());
        let answer = old.starts(&worker).await.sql("select x from t").await;
        clear(&old.project).await;
        assert_eq!(thawed, "42", "the old container goes on");
        assert_eq!(answer.as_deref(), Ok("42"));
    }

    #[tokio::test]
    async fn docker_an_anonymous_volume_is_copied_too() {
        if !docker_tests() {
            return;
        }
        let old = Old::made("anon", ANONYMOUS).await;
        assert!(docker(&["stop", &old.container]).await.ok());
        let answer = old.starts(&old.worker("worker")).await.sql("select x from t").await;
        clear(&old.project).await;
        assert_eq!(answer.as_deref(), Ok("42"));
    }

    #[tokio::test]
    async fn docker_a_database_no_record_names_is_left_alone() {
        if !docker_tests() {
            return;
        }
        let old = Old::made("unowned", POSTGRES).await;
        let stranger = Worker::at(&old.root.path().join("stranger"));
        let empty = old.starts(&stranger).await.sql("select x from t").await;
        let kept = old.sql("select x from t").await;
        let own = old.own(&stranger);
        stranger.ends(&old.project, "ws_old").await;
        std::fs::remove_file(old.root.path().join("stranger/services.json")).unwrap();
        let forgot = old.worker("stranger");
        let wanted = Wanted { project_id: old.project.clone(), workstream_id: "ws_old".into(), run_id: "run_x".into(), declared: Declared { file: "compose.yaml".into(), text: POSTGRES.into(), dotenv: None } };
        let refused = acquire_from(forgot.0, &wanted, "this computer", &|_| {}).await.note.unwrap();
        let there = docker(&["volume", "ls", "-q"]).await.stdout.contains(&engine::volume_name(&own, "data"));
        clear(&old.project).await;
        assert!(empty.unwrap_err().contains("does not exist"));
        assert_eq!(kept, "42");
        assert!(refused.contains("has no record of it") && there, "never replaces a volume it cannot account for: {refused}");
    }

    #[test]
    fn a_worker_finds_the_container_with_its_data() {
        let stored: StoredProject = serde_json::from_str(
            r#"{ "containers": {
                "autopilot-svc-p-db": { "service": "db", "workstream": null, "engine": "postgres", "adminUser": "postgres", "adminPassword": "a", "volumes": [] },
                "autopilot-svc-p-db-ws-1": { "service": "db", "workstream": "ws_1", "engine": "postgres", "adminUser": "postgres", "adminPassword": "b", "volumes": [] }
            }, "assignments": {} }"#,
        )
        .unwrap();
        let name = |stored: &StoredProject, own: &str, workstream| stored.holding(own, "db", workstream).map(|(name, _)| name.to_owned());
        assert_eq!(name(&stored, "own", None).as_deref(), Some("autopilot-svc-p-db"));
        assert_eq!(name(&stored, "own-ws-1", Some("ws_1")).as_deref(), Some("autopilot-svc-p-db-ws-1"));
        assert_eq!(name(&stored, "own-ws-2", Some("ws_2")), None);
        let mut moved = stored;
        let copy = StoredContainer { copied_from: Some("autopilot-svc-p-db".into()), ..moved.containers["autopilot-svc-p-db"].clone() };
        moved.copies.insert("own".into(), copy.clone());
        assert_eq!(name(&moved, "own", None).as_deref(), Some("autopilot-svc-p-db"), "until the copy is finished");
        moved.containers.insert("own".into(), copy);
        assert_eq!(name(&moved, "own", None).as_deref(), Some("own"));
        assert_eq!(name(&moved, "new-owner-id", None).as_deref(), Some("own"), "the newest copy, not what it was made from");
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
