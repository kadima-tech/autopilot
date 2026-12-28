use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use anyhow::Result;
use autopilot_contracts::computers::agents_per_computer;
use autopilot_contracts::devices::DeviceView;
use autopilot_contracts::made_devices::{Driver, MadeState, MadeTemplateView};
use autopilot_contracts::needs::{Condition, ConsideredDevice, DeviceStanding, Need, PreferredDevice};
use autopilot_contracts::project_services::docker_readiness;
use autopilot_contracts::stream::{chat_hint, workstream_pointer};
use autopilot_contracts::voice::VOICE_CHAT_ID;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::domain::design_agent::{self, DesignLeaseContext, DESIGN};
use crate::domain::devices;
use crate::domain::device_permission::{self, AskFirst};
use crate::domain::env_switch;
use crate::domain::made_devices::{self, share_out, For, Made, Share, Stock, Wanting};
use crate::domain::node_turns;
use crate::domain::placement::{self, Computer, Fleet, Job, MadeFor, Placed, Stage, Unfit, MOVING_UNRANKED, RANKING};
use crate::domain::planning_turns;
use crate::domain::project_task_start::{self, agent_capacity_refusal};
use crate::domain::runtime_capabilities::{offered_capabilities, SCRIPTED};
use crate::domain::supervisor_turns::{self, SUPERVISOR};
use crate::domain::turn_store::running_per_runtime;
use crate::domain::worker_hub::WorkerHub;
use crate::domain::workstream_grant::{self, QueuedRun};
use crate::profile_scope;

pub const PASSES_PER_WAKE: usize = 10;
const WORKSTREAM: &str = "workstream";
const NODE: &str = "node";
const PLANNING: &str = "planning";
/// The kinds of work a computer's free slots alternate between.
pub const SOURCES: [&str; 5] = [WORKSTREAM, NODE, PLANNING, DESIGN, SUPERVISOR];

const RUN_JOBS: &str = "select to_jsonb(x) from (
  select r.id, r.workstream_id, r.adapter, r.model, r.profile_id, r.mode, r.waiting, r.needs, w.project_id as ws_project_id, w.repo_id as ws_repo_id,
         w.required_runtime_id, w.unpushed_runtime_id, w.unpushed_refused, w.workspace_mode, w.repo_ready, extract(epoch from r.created_at)::float8 as queued_at
    from runs r
    join workstreams w on w.id = r.workstream_id
    join tasks t on t.id = r.task_id
   where ";

const QUEUED: &str = "r.status in ('queued','recovering')
     and not exists (select 1 from runs b where b.workstream_id = r.workstream_id and b.status in ('leased','running'))";

const QUEUED_NODES: &str = "select id, adapter, agent, workstream_id, waiting, extract(epoch from created_at)::float8 as queued_at
   from node_turns n
  where status = 'queued'
    and not exists (select 1 from node_turns b where b.workstream_id = n.workstream_id and b.status in ('leased','running'))
  order by created_at, id";

const QUEUED_CHATS: &str = "select id, surface, chat_id, adapter, waiting, extract(epoch from created_at)::float8 as queued_at
   from chat_turns where status = 'queued' and surface = any($1) order by created_at, id";

fn chat_surfaces() -> Vec<&'static str> {
    [DESIGN, SUPERVISOR].into_iter().chain(planning_turns::SURFACES.iter().copied()).collect()
}

async fn fleet(hub: &WorkerHub) -> Result<Fleet> {
    let connections = hub.leasing_connections();
    let db = hub.db();
    let ids: Vec<&str> = connections.iter().map(|(_, id, ..)| id.as_str()).collect();
    let mut snapshot = db.begin_with("begin isolation level repeatable read read only").await?;
    let approved = devices::approved(&mut snapshot).await?;
    let rows = sqlx::query("select id, max_concurrent, capabilities from runtimes where id = any($1)").bind(&ids).fetch_all(&mut *snapshot).await?;
    snapshot.commit().await?;
    let (mut made, mut devices): (Vec<DeviceView>, Vec<DeviceView>) = approved.into_iter().partition(|device| device.made.is_some());
    let asks: HashMap<String, AskFirst> = devices.iter().filter_map(|device| Some((device.id.clone(), AskFirst::of(device)?))).collect();
    if connections.is_empty() {
        return Ok(Fleet { computers: Vec::new(), away: devices, stock: Stock::default() });
    }
    let stock = made_devices::stock(db).await?;
    crate::plugins::refresh_harness_registry(db).await?;
    let mut runtimes: HashMap<String, (Option<i32>, Value)> = HashMap::new();
    for row in rows {
        runtimes.insert(row.try_get("id")?, (row.try_get("max_concurrent")?, row.try_get::<Option<Value>, _>("capabilities")?.unwrap_or(Value::Null)));
    }
    let leases: HashMap<String, i64> = sqlx::query_as(
        "select runtime_id, count(*)::bigint from leases where status = 'active' and runtime_id = any($1) group by runtime_id",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect();
    let nodes: HashMap<String, i64> = node_turns::running_on(db, &ids).await?;
    let expected: HashMap<String, i64> = env_switch::expected_on(db, &ids).await?;
    let turns: HashMap<String, i64> = running_per_runtime(db, &chat_surfaces()).await?.into_iter().collect();
    let deployment_default = std::env::var("AUTOPILOT_MAX_CONCURRENT_RUNS").ok().map(Value::String);

    let host_docker: HashMap<String, Option<String>> =
        runtimes.iter().map(|(id, (_, reported))| (id.clone(), made_devices::services_problem(&crate::db::stored_json(reported)))).collect();
    let computers = connections
        .into_iter()
        .filter_map(|(conn, runtime_id, incarnation, git)| {
            let (setting, reported) = runtimes.get(&runtime_id).cloned().unwrap_or((None, Value::Null));
            let capabilities = crate::db::stored_json(&reported);
            let offered = offered_capabilities(&capabilities);
            let taken = |from: &mut Vec<DeviceView>| from.iter().position(|device| device.id == runtime_id).map(|at| from.remove(at));
            let device = taken(&mut devices).or_else(|| taken(&mut made))?;
            let made = stock.made.iter().find(|made| made.device_id == runtime_id).map(|made| MadeFor { host: made.made_by.clone(), workstreams: made.workstreams.clone() });
            let drivers = if made.is_none() { made_devices::drivers(&capabilities, device.host.as_ref()) } else { Vec::new() };
            if made.is_some() != device.made.is_some() {
                return None;
            }
            let held = |counts: &HashMap<String, i64>| counts.get(&runtime_id).copied().unwrap_or(0);
            Some(Computer {
                max: agents_per_computer(setting.map(Value::from).as_ref(), Some(&capabilities), deployment_default.as_ref()),
                active: held(&leases) + held(&turns) + held(&nodes) + held(&expected),
                adapters: offered.get("adapters").and_then(Value::as_array).cloned().unwrap_or_default(),
                forge_workspace: capabilities.get("forgeWorkspace") == Some(&Value::Bool(true)),
                docker_problem: match &made {
                    Some(made) => host_docker.get(&made.host).cloned().unwrap_or_else(|| Some("the computer that made this device is not connected".into())),
                    None => docker_readiness(&capabilities).err(),
                },
                name: if device.name.is_empty() { runtime_id.clone() } else { device.name },
                facts: device.facts,
                phones: device.attached,
                makes: device.makes,
                drivers,
                ask_first: asks.get(made.as_ref().map_or(&runtime_id, |made| &made.host)).cloned(),
                made,
                capabilities,
                git,
                conn,
                runtime_id,
                incarnation,
            })
        })
        .collect();
    Ok(Fleet { computers, away: devices, stock })
}

pub async fn capacity_refusal(hub: &WorkerHub) -> Result<Option<String>> {
    let mut computers = fleet(hub).await?.computers;
    computers.retain(|computer| computer.made.is_none());
    if computers.is_empty() {
        return Ok(None);
    }
    let mut adapters: Vec<&str> = Vec::new();
    for adapter in computers.iter().flat_map(|computer| computer.adapters.iter().filter_map(Value::as_str)) {
        if !adapters.contains(&adapter) {
            adapters.push(adapter);
        }
    }
    let queued: i64 = sqlx::query_scalar(
        "select (select count(*) from runs where status in ('queued','recovering') and waiting is null and adapter = any($1::text[]))::bigint
              + (select count(*) from chat_turns where status = 'queued' and waiting is null and adapter = any($1::text[]))::bigint",
    )
    .bind(&adapters)
    .fetch_one(hub.db())
    .await?;
    let computers: Vec<project_task_start::Computer> =
        computers.into_iter().map(|computer| project_task_start::Computer { name: computer.name, max: computer.max, active: computer.active }).collect();
    Ok(agent_capacity_refusal(&computers, queued))
}

fn job(kind: &'static str, id: String, chat: String, adapter: String, queued_at: f64, waiting: Option<String>) -> Job {
    Job {
        kind,
        id,
        chat,
        surface: kind.to_owned(),
        adapter,
        capabilities: Vec::new(),
        needs: Vec::new(),
        musts: Vec::new(),
        guesses: Vec::new(),
        tie: None,
        queued_at,
        waiting,
        run: None,
        unprepared: false,
    }
}

async fn queued_runs(db: &PgPool) -> Result<Vec<Job>> {
    let rows: Vec<Value> = sqlx::query_scalar(&format!("{RUN_JOBS} {QUEUED}) x order by (x.queued_at), x.id")).fetch_all(db).await?;
    run_jobs(db, rows, |run| run).await
}

async fn run_jobs(db: &PgPool, rows: Vec<Value>, seen_as: impl Fn(QueuedRun) -> QueuedRun) -> Result<Vec<Job>> {
    let rows: Vec<Map<String, Value>> = rows.into_iter().filter_map(|row| row.as_object().cloned()).collect();
    let runs: Vec<QueuedRun> = rows.iter().map(|row| seen_as(QueuedRun::of(row))).collect();
    let mut named: Vec<String> = runs.iter().flat_map(QueuedRun::named).cloned().collect();
    named.sort();
    named.dedup();
    let names = placement::names(db, &named).await?;
    let text = |row: &Map<String, Value>, key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
    Ok(rows
        .iter()
        .zip(runs)
        .map(|(row, run)| {
            let at = row.get("queued_at").and_then(Value::as_f64).unwrap_or_default();
            let field = |key: &str| text(row, key).unwrap_or_default();
            let mut job = job(WORKSTREAM, field("id"), field("workstream_id"), field("adapter"), at, text(row, "waiting"));
            job.tie = run.tie(&names);
            job.require(&run.needs);
            job.run = Some(run);
            job.unprepared = row.get("repo_ready") != Some(&Value::Bool(true));
            job
        })
        .collect())
}

type NodeRow = (String, String, String, Option<String>, Option<String>, f64);
type ChatRow = (String, String, Option<String>, Option<String>, Option<String>, f64);

async fn queued(hub: &WorkerHub) -> Result<Vec<Job>> {
    let db = hub.db();
    let mut jobs = queued_runs(db).await?;
    let nodes: Vec<NodeRow> = sqlx::query_as(QUEUED_NODES).fetch_all(db).await?;
    let host = &hub.run_context().plugin_host;
    for (id, adapter, agent, workstream_id, waiting, queued_at) in nodes {
        if host.handles_turns(&agent) {
            jobs.push(job(NODE, id, workstream_id.unwrap_or_default(), adapter, queued_at, waiting));
        }
    }
    let chats: Vec<ChatRow> = sqlx::query_as(QUEUED_CHATS).bind(chat_surfaces()).fetch_all(db).await?;
    for (id, surface, chat_id, adapter, waiting, queued_at) in chats {
        let kind = SOURCES.into_iter().find(|source| *source == surface).unwrap_or(PLANNING);
        let mut job = job(kind, id, chat_id.unwrap_or_default(), adapter.unwrap_or_default(), queued_at, waiting);
        if kind == SUPERVISOR {
            job.capabilities.push("supervisorChat");
            job.capabilities.extend((job.chat == VOICE_CHAT_ID).then_some("voiceChat"));
        }
        job.surface = surface;
        jobs.push(job);
    }
    for job in jobs.iter_mut().filter(|job| job.run.is_none()) {
        job.require(&[]);
    }
    Ok(jobs)
}

/// Whether ranking decides, or only records what it would have chosen while each free slot takes its job in turn.
fn ranking_decides() -> bool {
    std::env::var("AUTOPILOT_PLACEMENT").is_ok_and(|mode| mode.trim() == "ranked")
}

/// Where a run that is already going could continue instead.
pub struct Elsewhere {
    pub fleet: Fleet,
    pub job: Job,
    /// Why each connected computer cannot take it over, in the fleet's order.
    pub unfit: Vec<Option<Unfit>>,
}

impl Elsewhere {
    fn open(&self) -> Vec<usize> {
        (0..self.unfit.len()).filter(|ix| self.unfit[*ix].is_none() && self.fleet.computers[*ix].has_room()).collect()
    }

    fn standings(&self, among: &[usize]) -> Vec<DeviceStanding> {
        self.fleet.standings(&self.job, None, &among.iter().map(|ix| (*ix, 0)).collect())
    }

    /// The best computer with a free slot.
    pub fn best(&self) -> Option<usize> {
        let open = self.open();
        let order = if ranking_decides() { RANKING } else { MOVING_UNRANKED };
        (!open.is_empty()).then(|| self.fleet.best(&self.job, &open, &self.standings(&open), order).0)
    }

    /// For the record of a run that moved to the computer that kept a slot for it: what ranking prefers, and every device.
    pub fn moved_to(&mut self, chosen: usize) -> (Option<PreferredDevice>, Vec<ConsideredDevice>) {
        let kept_for_it = &mut self.fleet.computers[chosen].active;
        *kept_for_it = (*kept_for_it - 1).max(0);
        let mut open = self.open();
        if !open.contains(&chosen) {
            open.push(chosen);
        }
        let standings = self.standings(&open);
        let (best, why) = self.fleet.best(&self.job, &open, &standings, RANKING);
        (self.fleet.preferred(best, chosen, &why), self.fleet.considered(&self.job, &self.unfit, Some((chosen, &standings))))
    }

    /// How a device can be made for it, when no computer will ever do.
    pub async fn way(&self, hub: &WorkerHub) -> Way {
        way(hub, &self.fleet, &self.job, &self.unfit).await
    }

    /// The first computer that would do if the user allowed it, when none does without asking.
    pub fn to_ask(&self) -> Option<&AskFirst> {
        to_ask(&self.fleet, &self.unfit)
    }

    pub fn considered(&self) -> Vec<ConsideredDevice> {
        self.fleet.considered(&self.job, &self.unfit, None)
    }
}

pub async fn elsewhere(hub: &WorkerHub, run_id: &str, needs: &[Need], from: &str) -> Result<Option<Elsewhere>> {
    let db = hub.db();
    let fleet = fleet(hub).await?;
    let mut rows: Vec<Value> = sqlx::query_scalar(&format!("{RUN_JOBS} r.id = $1) x")).bind(run_id).fetch_all(db).await?;
    for row in &mut rows {
        row["needs"] = json!(needs);
    }
    let Some(job) = run_jobs(db, rows, QueuedRun::moving).await?.pop() else { return Ok(None) };
    let mut unfit = Vec::with_capacity(fleet.computers.len());
    for computer in &fleet.computers {
        let old = || Unfit::new(Stage::Harness, "its worker is too old to take over a run", None);
        let known = if computer.runtime_id == from {
            Some(Unfit::new(Stage::Tied, "the run is on it now", None))
        } else {
            fleet.mismatch(&job, computer, &[]).or_else(|| (!computer.can(env_switch::CAPABILITY)).then(old))
        };
        unfit.push(match (known, &job.run) {
            (None, Some(run)) => workstream_grant::refusal(hub, computer, run).await,
            (known, _) => known,
        });
    }
    Ok(Some(Elsewhere { fleet, job, unfit }))
}

fn to_ask<'a>(fleet: &'a Fleet, unfit: &[Option<Unfit>]) -> Option<&'a AskFirst> {
    if unfit.iter().any(Option::is_none) {
        return None;
    }
    let asks = fleet.computers.iter().zip(unfit).filter(|(_, unfit)| unfit.as_ref().is_some_and(|unfit| unfit.stage == Stage::Permission));
    asks.max_by_key(|(computer, _)| computer.has_room()).and_then(|(computer, _)| computer.ask_first.as_ref())
}

/// How a job that no connected computer can ever take gets a device made for it.
pub enum Way {
    /// It needs none, or none would do.
    None,
    /// Its own device is there but not ready, for this reason; it is woken when it was suspended.
    Coming(String),
    /// The best template on each host that can make one now.
    New(Vec<(String, MadeTemplateView)>),
    /// The user must allow the host first.
    Ask(AskFirst),
    /// Only something about the job itself is in the way.
    Blocked(Unfit),
}

/// The device a template would give on this host, seen as a computer. Its host opens the vault for it, so it has the host's id.
fn imagined(host: &Computer, template: &MadeTemplateView, job: &Job) -> Computer {
    let facts = template.promised(host.facts.iter().find(|fact| fact.key == "arch").map_or("", |fact| &fact.value));
    let harnesses = facts.iter().filter_map(|fact| fact.key.strip_prefix("harness.")).chain([SCRIPTED]).map(|adapter| json!(adapter)).collect();
    Computer {
        conn: host.conn,
        runtime_id: host.runtime_id.clone(),
        name: template.name.clone(),
        incarnation: None,
        git: true,
        forge_workspace: true,
        max: 1,
        active: 0,
        adapters: harnesses,
        docker_problem: made_devices::services_problem(&host.capabilities),
        capabilities: json!({ env_switch::CAPABILITY: true }),
        facts,
        phones: Vec::new(),
        makes: template.makes(),
        made: Some(MadeFor { host: host.runtime_id.clone(), workstreams: vec![job.chat.clone()] }),
        drivers: Vec::new(),
        ask_first: host.ask_first.clone(),
    }
}

async fn way(hub: &WorkerHub, fleet: &Fleet, job: &Job, unfit: &[Option<Unfit>]) -> Way {
    let Some(run) = job.run.as_ref().filter(|run| !run.question) else { return Way::None };
    let own = || fleet.stock.made.iter().filter(|made| made.workstreams.contains(&job.chat) && made.state != MadeState::Draining);
    if let Some(tie) = &job.tie {
        let Some(made) = fleet.stock.made.iter().find(|made| made.device_id == tie.runtime_id && !tie.blocked) else { return Way::None };
        return coming(hub, fleet, made).await;
    }
    if !unfit.iter().all(|unfit| unfit.as_ref().is_some_and(|unfit| unfit.stage.is_lasting())) || job.musts.iter().any(|need| need.named_device().is_some()) {
        return Way::None;
    }
    let templates = || fleet.stock.templates.iter().filter(|template| template.project_id.as_ref().is_none_or(|project| *project == run.project_id));
    let mut fitting: Vec<(&Computer, Computer, &MadeTemplateView, Driver)> = Vec::new();
    for host in fleet.computers.iter() {
        let on_it = templates().filter_map(|template| template.driver().filter(|driver| host.drivers.contains(driver)).map(|driver| (template, driver)));
        let imagined = on_it.map(|(template, driver)| (host, imagined(host, template, job), template, driver));
        fitting.extend(imagined.filter(|(_, device, ..)| fleet.mismatch(job, device, &[]).is_none()));
    }
    if let Some(made) = own().find(|made| fitting.iter().any(|(.., template, _)| made.template_id == template.id)) {
        return coming(hub, fleet, made).await;
    }
    let mut hosts: Vec<(String, MadeTemplateView)> = Vec::new();
    let (mut ask, mut blocked): (Option<AskFirst>, Option<Unfit>) = (None, None);
    for of_host in fitting.chunk_by(|(a, ..), (b, ..)| a.runtime_id == b.runtime_id) {
        let mut no_other_image = None;
        for (host, device, template, driver) in of_host {
            if no_other_image == Some(*driver) {
                continue;
            }
            if let Some(problem) = &template.problem {
                let waiting = format!("The template {} is not used any more, because {problem}. Save it again to have it tried once more.", template.name);
                blocked = blocked.or(Some(Unfit::new(Stage::Claim, problem.clone(), Some(waiting))));
                no_other_image = Some(*driver).filter(|driver| driver.has_large_images());
                continue;
            }
            match workstream_grant::refusal(hub, device, run).await {
                Some(unfit) if unfit.stage == Stage::Permission => ask = ask.or_else(|| host.ask_first.clone()),
                Some(unfit) => blocked = blocked.or(Some(unfit)),
                None => match fleet.stock.failed.get(&(template.id.clone(), host.runtime_id.clone())) {
                    Some(problem) => {
                        let waiting = format!("Could not make a {} on {}: {problem}. It is tried again in a few minutes.", template.words(), host.name);
                        blocked = blocked.or(Some(Unfit::new(Stage::Claim, problem.clone(), Some(waiting))));
                        no_other_image = Some(*driver).filter(|driver| driver.has_large_images());
                    }
                    None => {
                        hosts.push((host.runtime_id.clone(), (*template).clone()));
                        break;
                    }
                },
            }
        }
    }
    match (hosts.is_empty(), ask, blocked) {
        (false, ..) => Way::New(hosts),
        (_, Some(ask), _) => Way::Ask(ask),
        (_, _, Some(blocked)) => Way::Blocked(blocked),
        _ => Way::None,
    }
}

async fn coming(hub: &WorkerHub, fleet: &Fleet, made: &Made) -> Way {
    if fleet.computers.iter().any(|computer| computer.runtime_id == made.device_id) {
        return Way::None;
    }
    if !made.awake {
        if let Err(err) = made_devices::wake(hub, &made.device_id).await {
            eprintln!("[server] could not wake {}: {err}", made.device_id);
        }
    }
    Way::Coming(made.doing())
}

struct Pass<'a> {
    hub: &'a WorkerHub,
    fleet: Fleet,
    jobs: Vec<Job>,
    /// What looking closer at a job on a computer gave; nothing is asked twice in one pass.
    checked: HashMap<(usize, usize), Option<Unfit>>,
    /// Jobs that left the queue in this pass.
    placed: HashSet<usize>,
    granted: Vec<usize>,
    /// The hosts whose next free room is for this waiting job or an older one.
    owed: HashMap<String, usize>,
    /// What a job waits for that gets a device made for it.
    making: HashMap<usize, String>,
    /// The computer that last worked on each job's workstream or chat, once a job is about to be placed.
    homes: Option<Vec<Option<String>>>,
}

impl Pass<'_> {
    fn guesses(&self, job: usize) -> (Vec<Condition>, Vec<Condition>) {
        self.fleet.settle_guesses(&self.jobs[job], |computer| matches!(self.checked.get(&(job, computer)), Some(Some(_))))
    }

    /// A made device goes to no job younger than one that waits for room on its host.
    fn is_owed(&self, job: usize, computer: usize) -> bool {
        self.fleet.computers[computer].made.as_ref().and_then(|made| self.owed.get(&made.host)).is_some_and(|older| *older < job)
    }

    /// Asks for the computers that need permission, and gives every waiting job that only a new device can serve its share
    /// of the hosts' room, oldest first.
    async fn provide(&mut self) -> Result<()> {
        if !self.fleet.computers.iter().any(|computer| !computer.drivers.is_empty() || computer.ask_first.is_some()) && self.fleet.stock.made.is_empty() {
            return Ok(());
        }
        let mut waiting: Vec<usize> = (0..self.jobs.len()).filter(|job| self.jobs[*job].run.is_some()).collect();
        waiting.sort_by(|a, b| self.jobs[*a].queued_at.total_cmp(&self.jobs[*b].queued_at));
        let queued: Vec<String> = waiting.iter().map(|job| self.jobs[*job].chat.clone()).collect();
        let (mut wanting, mut templates) = (Vec::new(), Vec::new());
        for (place, job) in waiting.iter().copied().enumerate() {
            let mut unfit = Vec::with_capacity(self.fleet.computers.len());
            for computer in 0..self.fleet.computers.len() {
                unfit.push(self.unfit(job, computer).await);
            }
            let wanted = &self.jobs[job];
            let found = profile_scope::for_owner(self.hub.db(), &wanted.id, way(self.hub, &self.fleet, wanted, &unfit)).await?;
            if let Some(ask) = to_ask(&self.fleet, &unfit).or(if let Way::Ask(ask) = &found { Some(ask) } else { None }) {
                device_permission::ask(self.hub.db(), &wanted.id, ask, "work on").await?;
            }
            match found {
                Way::None => {}
                Way::Coming(doing) => drop(self.making.insert(job, doing)),
                Way::Ask(ask) => drop(self.making.insert(job, ask.waiting())),
                Way::Blocked(unfit) => drop(self.making.insert(job, unfit.waiting.unwrap_or(unfit.reason))),
                Way::New(hosts) => {
                    wanting.push(Wanting { job: place, workstream: wanted.chat.clone(), hosts: made_devices::makers(&hosts) });
                    templates.push(hosts);
                }
            }
        }
        let (shares, owed) = share_out(&wanting, &self.fleet.stock.rooms, &queued);
        self.owed = owed.into_iter().map(|(host, place)| (host, waiting[place])).collect();
        for ((want, templates), share) in wanting.iter().zip(templates).zip(shares) {
            let name = |host: &str| self.fleet.computers.iter().find(|computer| computer.runtime_id == host).map_or(host, |computer| &computer.name).to_owned();
            let full = |host: &str| {
                let driver = want.hosts.iter().find(|(on, _)| on == host).map_or(Driver::Docker, |(_, driver)| *driver);
                let most = self.fleet.stock.rooms.get(host).map_or_else(|| made_devices::Room::default().full_of(driver), |room| room.full_of(driver));
                format!("Waiting for room on {}, which has the {most} it may have. The one unused longest gives way.", name(host))
            };
            let text = match share {
                Share::Make { host } => {
                    let template = templates.iter().find(|(on, _)| *on == host).map(|(_, template)| template);
                    if let Some(template) = template {
                        made_devices::create(self.hub, &host, template, For::Workstream(&want.workstream)).await?;
                    }
                    format!("Making a {} for it on {}.", template.map_or_else(|| "new device".to_owned(), MadeTemplateView::words), name(&host))
                }
                Share::GivesWay { host, spare } => {
                    made_devices::give_way(self.hub, &spare).await?;
                    full(&host)
                }
                Share::Waits => full(want.hosts.first().map_or("", |(host, _)| host)),
            };
            self.making.insert(waiting[want.job], text);
        }
        Ok(())
    }

    fn known(&self, job: usize, computer: usize, guesses: &[Condition]) -> Option<Unfit> {
        if self.is_owed(job, computer) {
            return Some(Unfit::new(Stage::Owed, "older work gets the room on its host first", Some("Waiting for older work, which gets the room for a device first.".into())));
        }
        self.fleet.mismatch(&self.jobs[job], &self.fleet.computers[computer], guesses).or_else(|| self.checked.get(&(job, computer)).cloned().flatten())
    }

    async fn unfit(&mut self, job: usize, computer: usize) -> Option<Unfit> {
        let (guesses, _) = self.guesses(job);
        if let Some(unfit) = self.known(job, computer, &guesses) {
            return Some(unfit);
        }
        if let Some(checked) = self.checked.get(&(job, computer)) {
            return checked.clone();
        }
        let (wanted, on) = (&self.jobs[job], &self.fleet.computers[computer]);
        let found = match &wanted.run {
            Some(run) => profile_scope::for_owner(self.hub.db(), &wanted.id, workstream_grant::refusal(self.hub, on, run)).await.ok().flatten(),
            None => None,
        };
        self.checked.insert((job, computer), found.clone());
        found
    }

    fn is_same_work(&self, a: usize, b: usize) -> bool {
        let (a, b) = (&self.jobs[a], &self.jobs[b]);
        !a.chat.is_empty() && a.kind == b.kind && a.chat == b.chat
    }

    /// Whether a job of this kind is already being worked on for the same workstream.
    fn overlaps(&self, job: usize) -> bool {
        matches!(self.jobs[job].kind, WORKSTREAM | NODE) && self.placed.iter().any(|other| self.is_same_work(job, *other))
    }

    fn still_waits(&self, job: usize) -> bool {
        !self.placed.contains(&job) && !self.overlaps(job)
    }

    /// The job a computer's next slot is for: the oldest it fits, of the first kind in its turn that has one.
    async fn claimant(&mut self, computer: usize) -> Option<usize> {
        let turn = self.hub.turn(&self.fleet.computers[computer].runtime_id);
        for offset in 0..SOURCES.len() {
            let kind = SOURCES[(turn + offset) % SOURCES.len()];
            for job in 0..self.jobs.len() {
                if self.jobs[job].kind == kind && self.still_waits(job) && self.unfit(job, computer).await.is_none() {
                    return Some(job);
                }
            }
        }
        None
    }

    fn by_age(&self, a: usize, b: usize) -> Ordering {
        self.jobs[a].queued_at.total_cmp(&self.jobs[b].queued_at).then(a.cmp(&b))
    }

    /// Whether older waiting jobs that fit this computer can use all its free slots. Out of its turn, a job must leave them
    /// those, or work that only this computer can do could wait for ever.
    async fn is_for_older(&mut self, job: usize, computer: usize) -> bool {
        let mut free = self.fleet.computers[computer].free();
        for other in 0..self.jobs.len() {
            if self.by_age(other, job).is_lt() && self.still_waits(other) && self.unfit(other, computer).await.is_none() {
                free -= 1;
                if free <= 0 {
                    return true;
                }
            }
        }
        false
    }

    /// Whether this computer fits the job and has a free slot, and only the last try to start it there did not go through.
    fn did_not_start(&self, job: usize, computer: usize) -> bool {
        self.fleet.computers[computer].has_room() && matches!(self.checked.get(&(job, computer)), Some(Some(unfit)) if unfit.stage == Stage::Claim && unfit.waiting.is_none())
    }

    async fn homes(&mut self) -> Result<&[Option<String>]> {
        if self.homes.is_none() {
            self.homes = Some(last_computers(self.hub.db(), &self.jobs).await?);
        }
        Ok(self.homes.as_deref().unwrap_or_default())
    }

    /// How many other waiting jobs want a slot on each of these computers: their checkout is there, or no other computer
    /// with a free slot can take them.
    async fn wanted(&mut self, job: usize, among: &[usize]) -> Result<HashMap<usize, i64>> {
        let mut wanted: HashMap<usize, i64> = among.iter().map(|computer| (*computer, 0)).collect();
        let free: Vec<usize> = (0..self.fleet.computers.len()).filter(|computer| self.fleet.computers[*computer].has_room()).collect();
        for other in 0..self.jobs.len() {
            if other == job || self.is_same_work(other, job) || !self.still_waits(other) {
                continue;
            }
            let mut fits = Vec::new();
            for computer in &free {
                if self.unfit(other, *computer).await.is_none() {
                    fits.push(*computer);
                }
            }
            let home = self.homes().await?[other].clone();
            let at_home = fits.iter().find(|computer| home.as_ref() == Some(&self.fleet.computers[**computer].runtime_id)).copied();
            let only = if let [only] = fits[..] { Some(only) } else { None };
            if let Some(count) = at_home.or(only).and_then(|computer| wanted.get_mut(&computer)) {
                *count += 1;
            }
        }
        Ok(wanted)
    }

    async fn grant_one(&mut self, ranked: bool) -> Result<Option<bool>> {
        let mut claims: Vec<(usize, usize)> = Vec::new();
        for computer in 0..self.fleet.computers.len() {
            if self.fleet.computers[computer].has_room() {
                claims.extend(self.claimant(computer).await.map(|job| (computer, job)));
            }
        }
        let next = if ranked {
            claims.iter().min_by(|(_, a), (_, b)| self.by_age(*a, *b))
        } else {
            claims.iter().min_by_key(|(computer, _)| (self.granted[*computer], *computer))
        };
        let Some((claimant, job)) = next.copied() else { return Ok(None) };
        let (mut takers, mut compared, mut unfit) = (Vec::new(), Vec::new(), Vec::with_capacity(self.fleet.computers.len()));
        for computer in 0..self.fleet.computers.len() {
            let mut found = if self.fleet.computers[computer].has_room() { self.unfit(job, computer).await } else { self.known(job, computer, &self.guesses(job).0) };
            if claims.contains(&(computer, job)) {
                takers.push(computer);
            } else if found.is_none() && self.fleet.computers[computer].has_room() {
                if self.is_for_older(job, computer).await {
                    found = Some(Unfit::new(Stage::Owed, "its free slots are for older work that waits", None));
                } else {
                    takers.push(computer);
                }
            }
            if takers.contains(&computer) || self.did_not_start(job, computer) {
                compared.push(computer);
            }
            unfit.push(found);
        }
        let home = self.homes().await?[job].clone();
        let wanted = if compared.len() > 1 { self.wanted(job, &compared).await? } else { HashMap::new() };
        let standings = self.fleet.standings(&self.jobs[job], home.as_deref(), &wanted);
        let (best, why) = self.fleet.best(&self.jobs[job], &compared, &standings, RANKING);
        let chosen = if ranked { self.fleet.best(&self.jobs[job], &takers, &standings, RANKING).0 } else { claimant };
        let preferred = self.fleet.preferred(best, chosen, &why);
        let reason = match (best == chosen, ranked) {
            (true, _) => why,
            (false, true) => format!("{} fits better but could not start it yet.", self.fleet.computers[best].name),
            (false, false) => format!("It was the next of the {} that fit to have a free slot.", compared.len()),
        };
        let considered = self.fleet.considered(&self.jobs[job], &unfit, Some((chosen, &standings)));
        let (_, dropped) = self.guesses(job);

        let claimed = claim(self.hub, &self.jobs[job], &self.fleet.computers[chosen]).await.unwrap_or_else(|err| {
            eprintln!("[server] could not lease a {} turn: {err:#}", self.jobs[job].kind);
            None
        });
        let Some(lease) = claimed else {
            let Some(waiting) = still_queued(self.hub.db(), &self.jobs[job]).await? else {
                self.placed.insert(job);
                return Ok(Some(true));
            };
            self.jobs[job].waiting = waiting.clone();
            let waiting = waiting.filter(|_| self.jobs[job].run.is_none());
            let not_yet = Unfit::new(Stage::Claim, "it could not start it yet", waiting);
            if ranked && self.jobs[job].unprepared {
                self.checked.extend((0..self.fleet.computers.len()).map(|computer| ((job, computer), Some(not_yet.clone()))));
            }
            self.checked.insert((job, chosen), Some(not_yet));
            return Ok(Some(false));
        };
        self.hub.send_text(self.fleet.computers[chosen].conn, lease.to_string());
        self.placed.insert(job);
        self.granted[chosen] += 1;
        self.fleet.computers[chosen].active += 1;
        let source = SOURCES.iter().position(|source| *source == self.jobs[job].kind).unwrap_or(0);
        let runtime_id = self.fleet.computers[chosen].runtime_id.clone();
        let whose_turn = if claims.contains(&(chosen, job)) { chosen } else { claimant };
        self.hub.set_turn(&self.fleet.computers[whose_turn].runtime_id, (source + 1) % SOURCES.len());
        let placed = Placed { device_id: &runtime_id, epoch: lease["epoch"].as_i64(), reason: &reason, preferred, dropped: &dropped, considered: &considered };
        if let Err(err) = placement::record_placed(self.hub.db(), &self.jobs[job], &placed).await {
            eprintln!("[server] could not record why {} runs on {runtime_id}: {err:#}", self.jobs[job].id);
        }
        if self.jobs[job].kind == WORKSTREAM {
            made_devices::placed(self.hub.db(), &self.jobs[job].chat, &runtime_id).await?;
        }
        if self.jobs[job].kind == DESIGN {
            design_agent::announce_lease(self.hub.db(), &lease).await?;
        }
        Ok(Some(true))
    }

    /// Says of every job that still waits what it waits for.
    async fn explain(&mut self) -> Result<()> {
        let mut rows = Vec::new();
        for ix in 0..self.jobs.len() {
            if !self.still_waits(ix) {
                continue;
            }
            let (guesses, dropped) = self.guesses(ix);
            let unfit: Vec<Option<Unfit>> = (0..self.fleet.computers.len()).map(|computer| self.known(ix, computer, &guesses)).collect();
            let job = &self.jobs[ix];
            let (shown, reason) = match self.making.get(&ix) {
                Some(doing) => (Some(doing.clone()), doing.clone()),
                None => self.fleet.waits_for(job, &unfit),
            };
            if shown != job.waiting {
                note_waiting(self.hub.db(), job, shown.as_deref()).await?;
            }
            rows.push(placement::waiting_row(job, &reason, &dropped, &self.fleet.considered(job, &unfit, None)));
        }
        Ok(placement::record_waiting(self.hub.db(), &rows).await?)
    }
}

pub async fn pass(hub: &WorkerHub) -> Result<bool> {
    let fleet = fleet(hub).await?;
    let mut jobs = queued(hub).await?;
    if fleet.computers.is_empty() {
        jobs.retain(|job| !job.musts.is_empty());
    }
    let granted = vec![0; fleet.computers.len()];
    let mut pass = Pass { hub, fleet, jobs, checked: HashMap::new(), placed: HashSet::new(), granted, owed: HashMap::new(), making: HashMap::new(), homes: None };
    pass.provide().await?;
    let ranked = ranking_decides();
    let mut any = false;
    while let Some(granted) = pass.grant_one(ranked).await? {
        any |= granted;
    }
    pass.explain().await?;
    Ok(any)
}

/// For each job, the computer that last worked on the same workstream or chat, which has its checkout and session.
async fn last_computers(db: &PgPool, jobs: &[Job]) -> sqlx::Result<Vec<Option<String>>> {
    let chats: Vec<&str> = jobs.iter().map(|job| job.chat.as_str()).filter(|chat| !chat.is_empty()).collect();
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "(select distinct on (workstream_id) $2, workstream_id, runtime_id from runs
           where workstream_id = any($1) and runtime_id is not null order by workstream_id, created_at desc)
         union all
         (select distinct on (workstream_id) $3, workstream_id, runtime_id from node_turns
           where workstream_id = any($1) and runtime_id is not null order by workstream_id, created_at desc)
         union all
         (select distinct on (surface, chat_id) surface, chat_id, runtime_id from chat_turns
           where chat_id = any($1) and runtime_id is not null order by surface, chat_id, created_at desc)",
    )
    .bind(&chats)
    .bind(WORKSTREAM)
    .bind(NODE)
    .fetch_all(db)
    .await?;
    let last: HashMap<(String, String), String> = rows.into_iter().map(|(surface, chat, runtime_id)| ((surface, chat), runtime_id)).collect();
    Ok(jobs.iter().map(|job| last.get(&(job.surface.clone(), job.chat.clone())).cloned()).collect())
}

fn table_of(job: &Job) -> &'static str {
    match job.kind {
        WORKSTREAM => "runs",
        NODE => "node_turns",
        _ => "chat_turns",
    }
}

/// What a job that is still queued says it waits for; `None` once it left the queue.
async fn still_queued(db: &PgPool, job: &Job) -> sqlx::Result<Option<Option<String>>> {
    let sql = format!("select waiting from {} where id = $1 and status in ('queued','recovering')", table_of(job));
    sqlx::query_scalar(&sql).bind(&job.id).fetch_optional(db).await
}

async fn note_waiting(db: &PgPool, job: &Job, reason: Option<&str>) -> Result<()> {
    let sql = format!("update {} set waiting = $2 where id = $1 and status = 'queued' and waiting is distinct from $2 returning id", table_of(job));
    let mut tx = db.begin().await?;
    let changed: Option<String> = sqlx::query_scalar(&sql).bind(&job.id).bind(reason).fetch_optional(&mut *tx).await?;
    if changed.is_some() && job.kind != NODE {
        crate::stream::publish(&mut tx, &chat_hint(&job.surface, &job.chat)).await?;
    }
    if changed.is_some() && matches!(job.kind, WORKSTREAM | NODE) && !job.chat.is_empty() {
        crate::stream::publish(&mut tx, &workstream_pointer(&job.chat)).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn claim(hub: &WorkerHub, job: &Job, computer: &Computer) -> Result<Option<Value>> {
    let db = hub.db();
    let context = hub.run_context();
    let slot = planning_turns::Slot { runtime_id: &computer.runtime_id, git: computer.git, forge_workspace: computer.forge_workspace };
    let claimed = match job.kind {
        WORKSTREAM => return profile_scope::for_owner(db, &job.id, workstream_grant::claim_run(hub, computer, &job.id)).await?,
        NODE => {
            let reaches = node_turns::Reaches { git: computer.git, forge_workspace: computer.forge_workspace };
            let claimed = node_turns::claim_turn(db, &context.plugin_host, (&context.data_dir, &context.public_url), &computer.runtime_id, reaches, &job.id);
            profile_scope::for_owner(db, &job.id, claimed).await??
        }
        DESIGN => {
            let lease_context = DesignLeaseContext { data_dir: &context.data_dir, public_url: &context.public_url };
            design_agent::lease(db, &lease_context, &computer.runtime_id, &job.id).await?
        }
        SUPERVISOR => supervisor_turns::claim(hub, &slot, &job.id).await?,
        _ => planning_turns::claim(hub, &slot, &job.id).await?,
    };
    let Some(mut lease) = claimed else { return Ok(None) };
    if computer.git {
        lease["workspace"]["transport"] = json!("git");
    }
    if !matches!(job.kind, NODE | DESIGN) {
        let surface = lease.pointer("/chat/surface").and_then(Value::as_str).unwrap_or(&job.surface).to_string();
        let chat = lease["workstreamId"].as_str().unwrap_or_default().to_string();
        hub.chat_turn_leased(&surface, &chat).await;
    }
    Ok(Some(lease))
}
