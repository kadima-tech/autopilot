use std::collections::{HashMap, HashSet};

use anyhow::Result;
use autopilot_contracts::computers::agents_per_computer;
use autopilot_contracts::needs::{Condition, ConsideredDevice, Need, PreferredDevice};
use autopilot_contracts::project_services::docker_readiness;
use autopilot_contracts::stream::chat_hint;
use autopilot_contracts::voice::VOICE_CHAT_ID;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::domain::design_agent::{self, DesignLeaseContext, DESIGN};
use crate::domain::devices;
use crate::domain::env_switch;
use crate::domain::node_turns;
use crate::domain::placement::{self, Computer, Fleet, Job, Placed, Stage, Unfit};
use crate::domain::planning_turns;
use crate::domain::project_task_start::{self, agent_capacity_refusal};
use crate::domain::runtime_capabilities::offered_capabilities;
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
    let mut devices = devices::approved(db).await?;
    if connections.is_empty() {
        return Ok(Fleet { computers: Vec::new(), away: devices });
    }
    crate::plugins::refresh_harness_registry(db).await?;
    let ids: Vec<&str> = connections.iter().map(|(_, id, ..)| id.as_str()).collect();
    let rows = sqlx::query("select id, max_concurrent, capabilities from runtimes where id = any($1)").bind(&ids).fetch_all(db).await?;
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

    let computers = connections
        .into_iter()
        .map(|(conn, runtime_id, incarnation, git)| {
            let (setting, reported) = runtimes.get(&runtime_id).cloned().unwrap_or((None, Value::Null));
            let capabilities = crate::db::stored_json(&reported);
            let offered = offered_capabilities(&capabilities);
            let device = devices.iter().position(|device| device.id == runtime_id).map(|at| devices.remove(at));
            let (facts, phones, makes) = device.as_ref().map(|device| (device.facts.clone(), device.attached.clone(), device.makes.clone())).unwrap_or_default();
            let held = |counts: &HashMap<String, i64>| counts.get(&runtime_id).copied().unwrap_or(0);
            Computer {
                max: agents_per_computer(setting.map(Value::from).as_ref(), Some(&capabilities), deployment_default.as_ref()),
                active: held(&leases) + held(&turns) + held(&nodes) + held(&expected),
                adapters: offered.get("adapters").and_then(Value::as_array).cloned().unwrap_or_default(),
                forge_workspace: capabilities.get("forgeWorkspace") == Some(&Value::Bool(true)),
                docker_problem: docker_readiness(&capabilities).err(),
                name: device.as_ref().map(|device| device.name.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| runtime_id.clone()),
                facts,
                phones,
                makes,
                capabilities,
                git,
                conn,
                runtime_id,
                incarnation,
            }
        })
        .collect();
    Ok(Fleet { computers, away: devices })
}

pub async fn capacity_refusal(hub: &WorkerHub) -> Result<Option<String>> {
    let computers = fleet(hub).await?.computers;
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
    /// The best computer with a free slot, and why it is the best.
    pub fn best(&self) -> Option<(usize, String)> {
        let free: Vec<usize> = (0..self.unfit.len()).filter(|ix| self.unfit[*ix].is_none() && self.fleet.computers[*ix].has_room()).collect();
        (!free.is_empty()).then(|| self.fleet.best(&self.job, &free, None))
    }

    pub fn considered(&self, chosen: Option<usize>) -> Vec<ConsideredDevice> {
        self.fleet.considered(&self.job, &self.unfit, chosen)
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

struct Pass<'a> {
    hub: &'a WorkerHub,
    fleet: Fleet,
    jobs: Vec<Job>,
    /// What looking closer at a job on a computer gave; nothing is asked twice in one pass.
    checked: HashMap<(usize, usize), Option<Unfit>>,
    /// Jobs that left the queue in this pass.
    placed: HashSet<usize>,
    granted: Vec<usize>,
}

impl Pass<'_> {
    fn guesses(&self, job: usize) -> (Vec<Condition>, Vec<Condition>) {
        self.fleet.settle_guesses(&self.jobs[job], |computer| matches!(self.checked.get(&(job, computer)), Some(Some(_))))
    }

    fn known(&self, job: usize, computer: usize, guesses: &[Condition]) -> Option<Unfit> {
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

    /// Whether a job of this kind is already being worked on for the same workstream.
    fn overlaps(&self, job: usize) -> bool {
        let wanted = &self.jobs[job];
        let shared = matches!(wanted.kind, WORKSTREAM | NODE) && !wanted.chat.is_empty();
        shared && self.placed.iter().any(|other| self.jobs[*other].kind == wanted.kind && self.jobs[*other].chat == wanted.chat)
    }

    /// The job a computer's next slot is for: the oldest it fits, of the first kind in its turn that has one.
    async fn claimant(&mut self, computer: usize) -> Option<usize> {
        let turn = self.hub.turn(&self.fleet.computers[computer].runtime_id);
        for offset in 0..SOURCES.len() {
            let kind = SOURCES[(turn + offset) % SOURCES.len()];
            for job in 0..self.jobs.len() {
                if self.jobs[job].kind == kind && !self.placed.contains(&job) && !self.overlaps(job) && self.unfit(job, computer).await.is_none() {
                    return Some(job);
                }
            }
        }
        None
    }

    async fn grant_one(&mut self, ranked: bool) -> Result<Option<bool>> {
        let mut claims: Vec<(usize, usize)> = Vec::new();
        for computer in 0..self.fleet.computers.len() {
            if self.fleet.computers[computer].has_room() {
                claims.extend(self.claimant(computer).await.map(|job| (computer, job)));
            }
        }
        let next = if ranked {
            claims.iter().min_by(|(_, a), (_, b)| self.jobs[*a].queued_at.total_cmp(&self.jobs[*b].queued_at))
        } else {
            claims.iter().min_by_key(|(computer, _)| (self.granted[*computer], *computer))
        };
        let Some((next_free, job)) = next.copied() else { return Ok(None) };
        let takers: Vec<usize> = claims.iter().filter(|(_, claimed)| *claimed == job).map(|(computer, _)| *computer).collect();
        let home = if takers.len() > 1 { last_computer(self.hub.db(), &self.jobs[job]).await? } else { None };
        let (best, why) = self.fleet.best(&self.jobs[job], &takers, home.as_deref());
        let chosen = if ranked { best } else { next_free };
        let preferred = (best != chosen).then(|| PreferredDevice {
            device_id: self.fleet.computers[best].runtime_id.clone(),
            device_name: self.fleet.computers[best].name.clone(),
            reason: why.clone(),
        });
        let reason = if best == chosen { why } else { format!("It was the next of the {} that fit to have a free slot.", takers.len()) };
        let mut unfit = Vec::with_capacity(self.fleet.computers.len());
        for computer in 0..self.fleet.computers.len() {
            unfit.push(if self.fleet.computers[computer].has_room() { self.unfit(job, computer).await } else { self.known(job, computer, &self.guesses(job).0) });
        }
        let considered = self.fleet.considered(&self.jobs[job], &unfit, Some(chosen));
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
            self.checked.insert((job, chosen), Some(Unfit::new(Stage::Claim, "it could not start it yet", waiting)));
            return Ok(Some(false));
        };
        self.hub.send_text(self.fleet.computers[chosen].conn, lease.to_string());
        self.placed.insert(job);
        self.granted[chosen] += 1;
        self.fleet.computers[chosen].active += 1;
        let source = SOURCES.iter().position(|source| *source == self.jobs[job].kind).unwrap_or(0);
        let runtime_id = self.fleet.computers[chosen].runtime_id.clone();
        self.hub.set_turn(&runtime_id, (source + 1) % SOURCES.len());
        let placed = Placed { device_id: &runtime_id, epoch: lease["epoch"].as_i64(), reason: &reason, preferred, dropped: &dropped, considered: &considered };
        if let Err(err) = placement::record_placed(self.hub.db(), &self.jobs[job], &placed).await {
            eprintln!("[server] could not record why {} runs on {runtime_id}: {err:#}", self.jobs[job].id);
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
            if self.placed.contains(&ix) || self.overlaps(ix) {
                continue;
            }
            let (guesses, dropped) = self.guesses(ix);
            let unfit: Vec<Option<Unfit>> = (0..self.fleet.computers.len()).map(|computer| self.known(ix, computer, &guesses)).collect();
            let job = &self.jobs[ix];
            let (shown, reason) = self.fleet.waits_for(job, &unfit);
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
    let mut pass = Pass { hub, fleet, jobs, checked: HashMap::new(), placed: HashSet::new(), granted };
    let ranked = ranking_decides();
    let mut any = false;
    while let Some(granted) = pass.grant_one(ranked).await? {
        any |= granted;
    }
    pass.explain().await?;
    Ok(any)
}

/// The computer that last worked on the same workstream or chat, which has its checkout and session.
async fn last_computer(db: &PgPool, job: &Job) -> sqlx::Result<Option<String>> {
    let last = match job.kind {
        WORKSTREAM => "select runtime_id from runs where workstream_id = $1 and $2 <> '' and runtime_id is not null order by created_at desc limit 1",
        NODE => "select runtime_id from node_turns where workstream_id = $1 and $2 <> '' and runtime_id is not null order by created_at desc limit 1",
        _ => "select runtime_id from chat_turns where chat_id = $1 and surface = $2 and runtime_id is not null order by created_at desc limit 1",
    };
    sqlx::query_scalar(last).bind(&job.chat).bind(&job.surface).fetch_optional(db).await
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
