use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::handoff::{package_digest, HandoffAnswer, HandoffRecipient, LeaseHandoff, PackageKeys, RunHandoff, PACKAGE_DAYS};
use autopilot_contracts::made_devices::{MadeState, MadeTemplateView};
use autopilot_contracts::needs::{self, listed, parse_needs, Condition, Need, NeedOrigin, NeedStrength};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row as _};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::Notify;

use crate::db::stored_json;
use crate::domain::checkout_provisioning::{end_lease, provision_for};
use crate::domain::device_holds;
use crate::domain::made_devices::{self, share_out, For, Share, Wanting};
use crate::domain::device_permission;
use crate::domain::dispatch::{elsewhere, Elsewhere, Way};
use crate::domain::git_http::same_token;
use crate::domain::ids::new_id;
use crate::domain::lease_fence::{give_up, Lease};
use crate::domain::placement::{record_placed, Computer, Placed};
use crate::domain::planning_actions::Planning;
use crate::domain::repo_manager::{home_path, mirror_path, Mirrors, GIT_NETWORK_TIMEOUT_MS};
use crate::domain::runtimes::OWN;
use crate::domain::worker_hub::{ExecRequest, WorkerHub};
use crate::domain::workstream_grant::{move_run, Moving};
use crate::domain::workstream_lifecycle::{append, runtime_name};
use crate::domain::workstream_transcript::{workstream_transcript, TRANSCRIPT_CHARS};
use crate::domain::{job_needs, need_rule_proposals};
use crate::profile_scope;

/// The worker capability both computers of a switch must have.
pub const CAPABILITY: &str = "envSwitch";
const MAX_PER_RUN: i64 = 5;
const PREPARE_LIMIT: Duration = Duration::from_secs(15 * 60);
/// A new device may first need an image, which takes a while once per host: one for macOS is tens of gigabytes.
const MAKE_LIMIT: Duration = Duration::from_secs(4 * 60 * 60);
const READY_LIMIT: Duration = Duration::from_secs(20 * 60);
/// How long a harness may take to end its turn once the other computer is ready.
const TURN_GRACE: Duration = Duration::from_secs(60);
const ANSWER_WAIT: Duration = Duration::from_secs(40);
const ANSWER_TICK: Duration = Duration::from_millis(400);
const OPEN_TICK: Duration = Duration::from_secs(2);
const IDLE_TICK: Duration = Duration::from_secs(60);
const PACKAGES: &str = "handoffs";
/// The status of work that a made device is still sending.
const RESCUING: &str = "rescuing";

/// The switches this process is working on.
#[derive(Default)]
pub struct Switches {
    wanted: Notify,
    advancing: Mutex<HashSet<String>>,
    committing: Mutex<HashSet<String>>,
}

struct Held<'a>(&'a Mutex<HashSet<String>>, String);

impl<'a> Held<'a> {
    fn take(set: &'a Mutex<HashSet<String>>, id: &str) -> Option<Held<'a>> {
        let free = set.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id.to_owned());
        free.then(|| Held(set, id.to_owned()))
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&self.1);
    }
}

struct Switch {
    id: String,
    run_id: String,
    workstream_id: String,
    lease_id: String,
    from: String,
    to: Option<String>,
    /// The worker process that has the work's branch checked out and waits for it.
    incarnation: Option<String>,
    needs: Vec<Need>,
    why: String,
    status: String,
    detail: Option<String>,
    age: Duration,
    /// The run is still on the computer that asked.
    held: bool,
}

const SWITCH: &str = "select s.*, extract(epoch from now() - coalesce(s.ready_at, s.chosen_at, s.created_at))::float8 as age,
        exists (select 1 from leases l join runs r on r.id = l.run_id where l.id = s.lease_id and l.status = 'active' and r.status in ('leased','running')) as held
   from env_switches s";

fn read_needs(stored: &Value) -> Vec<Need> {
    serde_json::from_value(stored_json(stored)).unwrap_or_default()
}

impl Switch {
    fn of(row: &PgRow) -> sqlx::Result<Switch> {
        Ok(Switch {
            id: row.try_get("id")?,
            run_id: row.try_get("run_id")?,
            workstream_id: row.try_get("workstream_id")?,
            lease_id: row.try_get("lease_id")?,
            from: row.try_get("from_runtime_id")?,
            to: row.try_get("to_runtime_id")?,
            incarnation: row.try_get("to_incarnation")?,
            needs: read_needs(&row.try_get("needs")?),
            why: row.try_get("why")?,
            status: row.try_get("status")?,
            detail: row.try_get("detail")?,
            age: Duration::from_secs_f64(row.try_get::<f64, _>("age")?.max(0.0)),
            held: row.try_get("held")?,
        })
    }

    async fn load(db: &PgPool, id: &str) -> sqlx::Result<Option<Switch>> {
        sqlx::query(&format!("{SWITCH} where s.id = $1")).bind(id).fetch_optional(db).await?.as_ref().map(Switch::of).transpose()
    }

    /// What the agent itself asked for, as it would type it.
    fn asked(&self) -> Vec<String> {
        asked(&self.needs)
    }

    fn open(&self) -> bool {
        matches!(self.status.as_str(), "preparing" | "ready")
    }
}

fn asked(needs: &[Need]) -> Vec<String> {
    needs.iter().filter(|need| need.origin == NeedOrigin::Agent).filter_map(Need::condition).map(|need| need.short()).collect()
}

pub fn asked_in(stored: &Value) -> Vec<String> {
    asked(&read_needs(stored))
}

fn in_words(needs: &[Need]) -> String {
    listed(&needs.iter().filter(|need| need.origin == NeedOrigin::Agent).filter_map(Need::condition).map(|need| need.words()).collect::<Vec<_>>())
}

/// How many slots each computer keeps for runs that are on their way to it.
pub async fn expected_on(db: &PgPool, runtime_ids: &[&str]) -> sqlx::Result<HashMap<String, i64>> {
    let rows: Vec<(String, i64)> =
        sqlx::query_as("select to_runtime_id, count(*)::bigint from env_switches where status in ('preparing', 'ready') and to_runtime_id = any($1) group by to_runtime_id")
            .bind(runtime_ids)
            .fetch_all(db)
            .await?;
    Ok(rows.into_iter().collect())
}

/// What the run must have from now on: what it had to have already, with the agent's latest words for its own part.
fn needs_after(stored: &[Need], wanted: Vec<Need>) -> Vec<Need> {
    let kept = stored.iter().filter(|need| need.origin != NeedOrigin::Agent && !wanted.iter().any(|new| new.need == need.need)).cloned();
    let mut needs: Vec<Need> = kept.collect();
    needs.extend(wanted);
    needs
}

fn shortfalls(needs: &[Need], computer: &Computer) -> Vec<String> {
    needs::shortfalls(&musts(needs), computer.offer())
}

fn musts(needs: &[Need]) -> Vec<Condition> {
    needs.iter().filter(|need| need.strength == NeedStrength::Must).filter_map(Need::condition).collect()
}

fn nowhere(found: &Elsewhere) -> String {
    let each: Vec<String> = found
        .considered(None)
        .into_iter()
        .map(|device| format!("{}: {}", device.name, device.reason.unwrap_or_else(|| "it is offline".into())))
        .collect();
    format!("No other computer can take this run over, so it stays here. {}. `autopilot device list` shows what each one has.", each.join("; "))
}

/// Asks for the run that holds this token to move. Answers once the other computer is ready, or after a short wait with `waiting`.
pub async fn request(p: &Planning<'_>, token: &str, needs: &str, why: &str) -> Result<Result<Value, String>> {
    let db = p.db();
    let held: Option<(String, String, String, String, Value, Option<String>)> = sqlx::query_as(
        "select l.id, l.run_id, l.runtime_id, r.workstream_id, r.needs, w.repo_id
           from leases l join runs r on r.id = l.run_id join workstreams w on w.id = r.workstream_id
          where l.tool_token = $1 and l.status = 'active' and l.expires_at > now() and r.status in ('leased','running')",
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    let Some((lease_id, run_id, runtime_id, workstream_id, stored, repo_id)) = held else {
        return Ok(Err("This run no longer holds its computer.".into()));
    };
    if let Some(open) = sqlx::query_scalar("select id from env_switches where run_id = $1 and status in ('preparing', 'ready')").bind(&run_id).fetch_optional(db).await? {
        return answer(db, open).await;
    }
    let untold: Option<Option<String>> = sqlx::query_scalar(
        "update env_switches set told = true where id = (
           select id from env_switches where lease_id = $1 and status = 'rolled_back' and not told order by created_at desc limit 1) returning detail",
    )
    .bind(&lease_id)
    .fetch_optional(db)
    .await?;
    if let Some(detail) = untold {
        return Ok(Err(stayed(detail.as_deref())));
    }
    let wanted = match parse_needs([needs]) {
        Ok(wanted) if wanted.is_empty() => return Ok(Err("Say what the computer must have with needs, such as macos,xcode>=16.".into())),
        Ok(wanted) => wanted.iter().map(|need| Need::must(need, NeedOrigin::Agent)).collect::<Vec<_>>(),
        Err(problem) => return Ok(Err(problem)),
    };
    if repo_id.is_none_or(|id| id.is_empty()) {
        return Ok(Err("This run has no repository checkout to continue elsewhere. Use `autopilot investigate` to look at another computer, or `autopilot delegate --needs …` for work there.".into()));
    }
    let moved: i64 = sqlx::query_scalar("select count(*) from env_switches where run_id = $1 and status = 'committed' and rescue_token is null").bind(&run_id).fetch_one(db).await?;
    if moved >= MAX_PER_RUN {
        return Ok(Err(format!("This run has moved {moved} times already. Finish what you can here, and say in your summary what is left for another computer.")));
    }
    let Some(hub) = p.reach.hub else { return Ok(Err("No computers are connected.".into())) };
    let needs = needs_after(&read_needs(&stored), wanted);
    let Some(found) = elsewhere(hub, &run_id, &needs, &runtime_id).await? else { return Ok(Err("This run no longer holds its computer.".into())) };
    if let Some(here) = found.fleet.computers.iter().find(|computer| computer.runtime_id == runtime_id) {
        if shortfalls(&needs, here).is_empty() {
            let message = format!("You are on {}, which has {} already. Carry on here.", here.name, in_words(&needs));
            return Ok(Ok(json!({ "status": "here", "computer": here.name, "message": message })));
        }
        if !here.can(CAPABILITY) {
            return Ok(Err(format!("The worker on {} is too old to hand a run over; it updates itself to the latest main, or the user updates it.", here.name)));
        }
    }
    if found.unfit.iter().all(Option::is_some) && found.to_ask().is_none() {
        match found.way(hub).await {
            Way::None => return Ok(Err(nowhere(&found))),
            Way::Blocked(unfit) => return Ok(Err(format!("{} So this run stays here.", unfit.waiting.unwrap_or(unfit.reason)))),
            Way::Coming(_) | Way::New(_) | Way::Ask(_) => {}
        }
    }
    let id = new_id("switch");
    let opened: Option<String> = sqlx::query_scalar(
        "insert into env_switches (id, run_id, workstream_id, lease_id, from_runtime_id, needs, why) values ($1, $2, $3, $4, $5, $6, $7)
         on conflict (run_id) where status in ('preparing', 'ready') do nothing returning id",
    )
    .bind(&id)
    .bind(&run_id)
    .bind(&workstream_id)
    .bind(&lease_id)
    .bind(&runtime_id)
    .bind(json!(needs))
    .bind(autopilot_contracts::js::truncate(why, 500))
    .fetch_optional(db)
    .await?;
    let open = match opened {
        Some(id) => Some(id),
        None => sqlx::query_scalar("select id from env_switches where run_id = $1 order by created_at desc limit 1").bind(&run_id).fetch_optional(db).await?,
    };
    // A run that waits for a phone holds none.
    device_holds::let_go(hub, &lease_id).await?;
    hub.switches.wanted.notify_one();
    answer(db, open.unwrap_or(id)).await
}

fn stayed(detail: Option<&str>) -> String {
    format!("The run did not move and stays here: {}", detail.unwrap_or("the switch ended"))
}

async fn answer(db: &PgPool, id: String) -> Result<Result<Value, String>> {
    let until = tokio::time::Instant::now() + ANSWER_WAIT;
    loop {
        let Some(switch) = Switch::load(db, &id).await? else { return Ok(Err(stayed(None))) };
        let computer = match &switch.to {
            Some(to) => Some(runtime_name(db, to).await?),
            None => None,
        };
        let name = computer.clone().unwrap_or_else(|| "a computer that fits".into());
        match switch.status.as_str() {
            "ready" | "committed" if switch.held || switch.status == "committed" => {
                let phones = device_holds::claimed(db, &id).await?;
                let kept = if phones.is_empty() { String::new() } else { format!(" {} is kept for you there; `autopilot device attach` says how to reach it.", listed(&phones)) };
                let message = format!(
                    "{name} is ready.{kept} End your turn now with one short sentence and start nothing more: this run continues there, with your commits, your uncommitted changes and this conversation. Ignored files, installed dependencies and running servers stay behind."
                );
                return Ok(Ok(json!({ "status": "ready", "switchId": id, "computer": computer, "message": message })));
            }
            "rolled_back" => {
                told(db, &id).await?;
                return Ok(Err(stayed(switch.detail.as_deref())));
            }
            _ if tokio::time::Instant::now() >= until => {
                let doing = switch.detail.unwrap_or_else(|| format!("Preparing {name}."));
                let message = format!("{doing} Run the same command again to wait for it. You can keep working, but do not end your turn before it answers that the computer is ready.");
                return Ok(Ok(json!({ "status": "waiting", "switchId": id, "computer": computer, "message": message })));
            }
            _ => tokio::time::sleep(ANSWER_TICK).await,
        }
    }
}

/// Moves every open switch along until the server stops. What it knows is in the database, so a restart picks up where it was.
pub async fn run(hub: Arc<WorkerHub>) {
    loop {
        let open = open_switches(hub.pool()).await.unwrap_or_else(|err| {
            eprintln!("[server] could not read the open computer switches: {err:#}");
            Vec::new()
        });
        let idle = open.is_empty();
        for switch in open {
            let hub = hub.clone();
            tokio::spawn(async move {
                let Some(_held) = Held::take(&hub.switches.advancing, &switch.id) else { return };
                let (id, run_id) = (switch.id.clone(), switch.run_id.clone());
                let advanced = profile_scope::for_owner(hub.pool(), &run_id, advance(&hub, switch)).await;
                if let Err(err) = advanced.map_err(anyhow::Error::from).and_then(|advanced| advanced) {
                    eprintln!("[server] could not move switch {id} along; it is tried again: {err:#}");
                }
            });
        }
        if idle {
            drop_old_packages(&hub.run_context().data_dir).await;
        }
        let _ = tokio::time::timeout(if idle { IDLE_TICK } else { OPEN_TICK }, hub.switches.wanted.notified()).await;
    }
}

async fn open_switches(db: &PgPool) -> sqlx::Result<Vec<Switch>> {
    sqlx::query(&format!("{SWITCH} where s.status in ('preparing', 'ready') order by s.created_at")).fetch_all(db).await?.iter().map(Switch::of).collect()
}

/// Ends a switch that has not been committed; the run carries on where it is.
async fn roll_back(hub: &WorkerHub, switch: &Switch, detail: &str) -> Result<()> {
    let ended: Option<String> =
        sqlx::query_scalar("update env_switches set status = 'rolled_back', detail = $2 where id = $1 and status in ('preparing', 'ready') returning id")
            .bind(&switch.id)
            .bind(detail)
            .fetch_optional(hub.pool())
            .await?;
    if ended.is_some() {
        if switch.held {
            note(hub.pool(), switch, format!("Stayed on {}: {detail}", runtime_name(hub.pool(), &switch.from).await?)).await?;
        }
        hub.wake();
    }
    Ok(())
}

async fn note(db: &PgPool, switch: &Switch, message: String) -> Result<()> {
    append(db, &switch.workstream_id, &[("run.progress", json!({ "runId": switch.run_id, "message": message }))], "system").await
}

async fn say(db: &PgPool, switch: &Switch, detail: Option<&str>) -> sqlx::Result<()> {
    sqlx::query("update env_switches set detail = $2 where id = $1 and status = 'preparing'").bind(&switch.id).bind(detail).execute(db).await.map(drop)
}

async fn advance(hub: &Arc<WorkerHub>, switch: Switch) -> Result<()> {
    if !switch.held {
        return roll_back(hub, &switch, "the run ended first").await;
    }
    let connected = |id: &str| hub.leasing_connections().into_iter().find(|(_, runtime_id, ..)| runtime_id == id);
    if switch.status == "ready" {
        let restarted = switch.to.as_deref().and_then(connected).is_some_and(|(_, _, incarnation, _)| incarnation != switch.incarnation);
        return match (restarted, switch.age > READY_LIMIT) {
            (true, _) => roll_back(hub, &switch, "the worker on the other computer restarted").await,
            (_, true) => roll_back(hub, &switch, "the work was not handed over in time").await,
            _ => Ok(()),
        };
    }
    let making = match &switch.to {
        Some(to) => made_devices::state_of(hub.pool(), to).await?,
        None => None,
    };
    let limit = if matches!(making, Some((MadeState::Creating, _))) { MAKE_LIMIT } else { PREPARE_LIMIT };
    if switch.age > limit {
        let detail = switch.detail.clone().unwrap_or_else(|| "the other computer was not ready within 15 minutes".into());
        return roll_back(hub, &switch, &detail).await;
    }
    if let (Some((state, doing)), Some(to)) = (&making, &switch.to) {
        if matches!(state, MadeState::Draining | MadeState::Gone) {
            return roll_back(hub, &switch, doing).await;
        }
        if connected(to).is_none() {
            return Ok(say(hub.pool(), &switch, Some(doing)).await?);
        }
        if switch.detail.is_some() {
            sqlx::query("update env_switches set chosen_at = now(), detail = null where id = $1").bind(&switch.id).execute(hub.pool()).await?;
            hub.switches.wanted.notify_one();
            return Ok(());
        }
    }
    let to = match switch.to.clone().filter(|to| connected(to).is_some()) {
        Some(to) => to,
        None => match choose(hub, &switch).await? {
            Some(to) => to,
            None => return Ok(()),
        },
    };
    let name = runtime_name(hub.pool(), &to).await?;
    let Some((_, _, Some(incarnation), git)) = connected(&to) else { return Ok(()) };
    if git {
        if let Err(problem) = prepare(hub, &switch, &to).await? {
            return roll_back(hub, &switch, &format!("{name} could not check the work out: {problem}")).await;
        }
    }
    let prepared: Option<String> = sqlx::query_scalar("update env_switches set to_incarnation = $2, detail = null where id = $1 and status = 'preparing' returning id")
        .bind(&switch.id)
        .bind(&incarnation)
        .fetch_optional(hub.pool())
        .await?;
    if prepared.is_none() {
        return Ok(());
    }
    let handoff = RunHandoff {
        request_id: String::new(),
        lease_id: switch.lease_id.clone(),
        run_id: switch.run_id.clone(),
        switch_id: switch.id.clone(),
        to: name,
        package_url: package_url(&switch.id),
        recipients: recipients(hub.pool()).await?,
        grace_ms: TURN_GRACE.as_millis() as i64,
    };
    let agreed = hub.hand_over(&switch.from, handoff).await;
    if !agreed.ok {
        return roll_back(hub, &switch, &agreed.detail).await;
    }
    sqlx::query("update env_switches set status = 'ready', ready_at = now() where id = $1 and status = 'preparing'").bind(&switch.id).execute(hub.pool()).await?;
    Ok(())
}

/// Picks the computer and keeps a slot on it, or says what the switch waits for.
async fn choose(hub: &WorkerHub, switch: &Switch) -> Result<Option<String>> {
    let db = hub.pool();
    let Some(found) = elsewhere(hub, &switch.run_id, &switch.needs, &switch.from).await? else { return Ok(None) };
    if let Some((chosen, _)) = found.best() {
        let to = found.fleet.computers[chosen].runtime_id.clone();
        let musts: Vec<Condition> = musts(&switch.needs);
        if let Some(waits) = device_holds::claim(hub, &switch.id, &switch.run_id, &switch.lease_id, &to, &musts).await? {
            say(db, switch, Some(&waits)).await?;
            return Ok(None);
        }
        let kept: Option<String> = sqlx::query_scalar("update env_switches set to_runtime_id = $2, detail = null, chosen_at = now() where id = $1 and status = 'preparing' returning id")
            .bind(&switch.id)
            .bind(&to)
            .fetch_optional(db)
            .await?;
        return Ok(kept.map(|_| to));
    }
    if found.unfit.iter().all(Option::is_some) {
        let way = found.way(hub).await;
        let first = found.to_ask().or(if let Way::Ask(first) = &way { Some(first) } else { None });
        if let Some(first) = first {
            device_permission::ask(db, &switch.run_id, first, "work on").await?;
            say(db, switch, Some(&first.waiting())).await?;
            return Ok(None);
        }
        match way {
            Way::New(hosts) => make(hub, switch, &found, hosts).await?,
            Way::Coming(doing) => say(db, switch, Some(&doing)).await?,
            Way::Blocked(unfit) => roll_back(hub, switch, &unfit.waiting.unwrap_or(unfit.reason)).await?,
            Way::None | Way::Ask(_) => roll_back(hub, switch, &nowhere(&found)).await?,
        }
    } else {
        say(db, switch, Some(&found.fleet.waits_for(&found.job, &found.unfit).1)).await?;
    }
    Ok(None)
}

/// Has a host make the device it moves to, once there is room for one.
async fn make(hub: &WorkerHub, switch: &Switch, found: &Elsewhere, hosts: Vec<(String, MadeTemplateView)>) -> Result<()> {
    let db = hub.pool();
    let want = Wanting { job: 0, workstream: switch.workstream_id.clone(), hosts: made_devices::makers(&hosts) };
    let share = share_out(&[want], &found.fleet.stock.rooms, &[]).0.pop();
    if let Some(Share::GivesWay { spare, .. }) = &share {
        made_devices::give_way(hub, spare).await?;
    }
    if let Some(Share::Make { host }) = &share {
        let template = hosts.iter().find(|(on, _)| on == host).map(|(_, template)| template);
        let made = match template {
            Some(template) => made_devices::create(hub, host, template, For::Switch(&switch.id)).await?,
            None => None,
        };
        if let Some(id) = made {
            sqlx::query("update env_switches set to_runtime_id = $2, detail = $3, chosen_at = now() where id = $1 and status = 'preparing'")
                .bind(&switch.id)
                .bind(&id)
                .bind(format!("Making a {} on {}.", template.map_or_else(|| "device".to_owned(), MadeTemplateView::words), runtime_name(db, host).await?))
                .execute(db)
                .await?;
            return Ok(());
        }
    }
    Ok(say(db, switch, Some("Waiting for room for a new device.")).await?)
}

async fn prepare(hub: &WorkerHub, switch: &Switch, to: &str) -> Result<Result<(), String>> {
    let Some(runtime) = hub.lease_takers().await?.into_iter().find(|runtime| runtime.runtime_id == to) else { return Ok(Err("it went offline".into())) };
    let context = hub.run_context();
    let limit = PREPARE_LIMIT.saturating_sub(switch.age).as_millis() as u64;
    let (lease_id, checkout) = match provision_for(hub.pool(), &context.plugin_host, &context.data_dir, &switch.workstream_id, &runtime, limit.max(1)).await? {
        Ok(provisioned) => provisioned,
        Err(problem) => return Ok(Err(problem)),
    };
    let answer = hub
        .exec_in_workspace(ExecRequest {
            runtime_id: Some(to),
            workstream_id: &switch.workstream_id,
            action: "prepare",
            command: "",
            workspace: None,
            workspace_on_runtime: false,
            route: None,
            timeout_ms: limit.max(1),
            checkout: Some(checkout),
            on_progress: None,
        })
        .await;
    end_lease(hub.pool(), &lease_id).await?;
    Ok(if answer.ok { Ok(()) } else { Err(answer.detail) })
}

pub fn package_url(switch_id: &str) -> String {
    format!("/api/worker/handoffs/{switch_id}")
}

/// Every approved computer: whichever takes the run next must be able to open the work. The host of a made device opens it there.
pub async fn recipients(db: &PgPool) -> sqlx::Result<Vec<HandoffRecipient>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        &format!("select id, public_key from runtimes rt where approval_state = 'approved' and removed_at is null and coalesce(public_key, '') <> ''
            and {OWN} order by id"),
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|(runtime_id, public_key)| HandoffRecipient { runtime_id, public_key }).collect())
}

fn package_path(data_dir: &Path, switch_id: &str) -> PathBuf {
    data_dir.join(PACKAGES).join(switch_id)
}

async fn store_package(data_dir: &Path, switch_id: &str, bytes: &[u8]) -> std::io::Result<()> {
    let path = package_path(data_dir, switch_id);
    tokio::fs::create_dir_all(data_dir.join(PACKAGES)).await?;
    let partial = path.with_extension("part");
    let mut file = tokio::fs::File::create(&partial).await?;
    file.write_all(bytes).await?;
    file.sync_all().await?;
    tokio::fs::rename(&partial, &path).await
}

async fn drop_old_packages(data_dir: &Path) {
    let Ok(mut entries) = tokio::fs::read_dir(data_dir.join(PACKAGES)).await else { return };
    let kept = Duration::from_secs(PACKAGE_DAYS as u64 * 24 * 60 * 60);
    while let Ok(Some(entry)) = entries.next_entry().await {
        let age = entry.metadata().await.ok().and_then(|meta| meta.modified().ok()).and_then(|at| at.elapsed().ok());
        if age.is_some_and(|age| age > kept) {
            let _ = tokio::fs::remove_file(entry.path()).await;
        }
    }
}

pub enum PackageRefusal {
    /// The token is not the one of the lease that asked.
    Unauthorized,
    Damaged,
}

fn stays(detail: Option<String>) -> HandoffAnswer {
    HandoffAnswer { moved: Some(false), reason: Some(detail.unwrap_or_else(|| "the switch ended".into())) }
}

/// Whether this token is the one of the lease that asked for the switch.
pub async fn asked_with(db: &PgPool, switch_id: &str, token: &str) -> sqlx::Result<bool> {
    let stored: Option<Option<String>> = sqlx::query_scalar("select coalesce(s.rescue_token, l.tool_token) from env_switches s join leases l on l.id = s.lease_id where s.id = $1")
        .bind(switch_id)
        .fetch_optional(db)
        .await?;
    Ok(stored.flatten().is_some_and(|stored| !stored.is_empty() && same_token(&stored, token)))
}

/// The computer could not pack the work, so the run stays there.
pub async fn decline(hub: &WorkerHub, switch_id: &str, token: &str, reason: &str) -> Result<Result<(), PackageRefusal>> {
    let db = hub.pool();
    if !asked_with(db, switch_id, token).await? {
        return Ok(Err(PackageRefusal::Unauthorized));
    }
    if let Some(switch) = Switch::load(db, switch_id).await? {
        roll_back(hub, &switch, &autopilot_contracts::js::truncate(reason, 500)).await?;
        told(db, switch_id).await?;
    }
    Ok(Ok(()))
}

/// The worker tells the agent itself, so its next request is a new one.
async fn told(db: &PgPool, switch_id: &str) -> sqlx::Result<()> {
    sqlx::query("update env_switches set told = true where id = $1").bind(switch_id).execute(db).await.map(drop)
}

/// Takes the work of a run whose harness has stopped, and moves the run. Asking again with the same package is safe:
/// the answer is what came of it.
pub async fn hand_over(hub: &Arc<WorkerHub>, switch_id: &str, token: &str, keys: PackageKeys, digest: &str, bytes: &[u8]) -> Result<Result<HandoffAnswer, PackageRefusal>> {
    let db = hub.pool();
    if !asked_with(db, switch_id, token).await? {
        return Ok(Err(PackageRefusal::Unauthorized));
    }
    let Some(_held) = Held::take(&hub.switches.committing, switch_id) else { return Ok(Ok(HandoffAnswer { moved: None, reason: None })) };
    let Some(switch) = Switch::load(db, switch_id).await? else { return Ok(Err(PackageRefusal::Unauthorized)) };
    if switch.status == RESCUING {
        if package_digest(bytes) != digest {
            return Ok(Err(PackageRefusal::Damaged));
        }
        store_package(&hub.run_context().data_dir, switch_id, bytes).await?;
        sqlx::query("update env_switches set status = 'committed', committed_at = now(), package_sha256 = $2, package_keys = $3 where id = $1 and status = $4")
            .bind(switch_id)
            .bind(digest)
            .bind(json!(keys))
            .bind(RESCUING)
            .execute(db)
            .await?;
        return Ok(Ok(HandoffAnswer { moved: Some(true), reason: None }));
    }
    if !switch.open() {
        told(db, switch_id).await?;
        return Ok(Ok(if switch.status == "committed" { HandoffAnswer { moved: Some(true), reason: None } } else { stays(switch.detail) }));
    }
    if package_digest(bytes) != digest {
        return Ok(Err(PackageRefusal::Damaged));
    }
    let data_dir = &hub.run_context().data_dir;
    let moved = async {
        store_package(data_dir, switch_id, bytes).await?;
        sqlx::query("update env_switches set package_sha256 = $2, package_keys = $3 where id = $1").bind(switch_id).bind(digest).bind(json!(keys)).execute(db).await?;
        commit(hub, &switch).await
    };
    let problem = match profile_scope::for_owner(db, &switch.run_id, moved).await? {
        Ok(None) => return Ok(Ok(HandoffAnswer { moved: Some(true), reason: None })),
        Ok(Some(problem)) => problem,
        Err(err) => format!("{err:#}"),
    };
    roll_back(hub, &switch, &problem).await?;
    let ended = Switch::load(db, switch_id).await?;
    if ended.as_ref().is_some_and(|ended| ended.status == "committed") {
        return Ok(Ok(HandoffAnswer { moved: Some(true), reason: None }));
    }
    let _ = tokio::fs::remove_file(package_path(data_dir, switch_id)).await;
    told(db, switch_id).await?;
    Ok(Ok(stays(Some(problem))))
}

/// Moves the lease and starts the run on the other computer. Gives why the run stays, if it does.
async fn commit(hub: &Arc<WorkerHub>, switch: &Switch) -> Result<Option<String>> {
    let db = hub.pool();
    let to = switch.to.as_deref().unwrap_or_default();
    let Some(found) = elsewhere(hub, &switch.run_id, &switch.needs, &switch.from).await? else { return Ok(Some("the run ended first".into())) };
    let place = found.fleet.computers.iter().position(|computer| computer.runtime_id == to && computer.incarnation.is_some() && computer.incarnation == switch.incarnation);
    let Some(place) = place else { return Ok(Some(format!("{} went offline before it could take over", runtime_name(db, to).await?))) };
    let computer = &found.fleet.computers[place];
    if let Some(unfit) = &found.unfit[place] {
        return Ok(Some(format!("{}: {}", computer.name, unfit.reason)));
    }
    let from_shared: bool = sqlx::query_scalar(
        "select l.git is null and w.workspace_mode = 'mirror' from leases l join runs r on r.id = l.run_id join workstreams w on w.id = r.workstream_id where l.id = $1",
    )
    .bind(&switch.lease_id)
    .fetch_optional(db)
    .await?
    .flatten()
    .unwrap_or(false);
    let needs = json!(switch.needs);
    let started = move_run(hub, computer, &switch.run_id, &Moving { switch_id: &switch.id, needs: &needs, from_shared }).await;
    let committed: bool = sqlx::query_scalar("select status = 'committed' from env_switches where id = $1").bind(&switch.id).fetch_one(db).await?;
    if !committed {
        return Ok(Some(started.err().unwrap_or_else(|| "the lease did not move, or the phone it needs is no longer there".into())));
    }
    let from = runtime_name(db, &switch.from).await?;
    let because = if switch.why.is_empty() { format!("it needs {}", in_words(&switch.needs)) } else { switch.why.clone() };
    note(db, switch, format!("Moved from {from} to {}: {because}", computer.name)).await?;
    match started {
        Ok(lease) => {
            if from_shared && computer.git {
                clean_shared_checkout(hub, &switch.workstream_id).await;
            }
            hub.send_text(computer.conn, lease.to_string());
            let reason = format!("The agent moved the run here from {from}: {because}");
            let considered = found.considered(Some(place));
            let placed = Placed { device_id: to, epoch: lease["epoch"].as_i64(), reason: &reason, preferred: None, dropped: &[], considered: &considered };
            if let Err(err) = record_placed(db, &found.job, &placed).await {
                eprintln!("[server] could not record why {} runs on {to}: {err:#}", switch.run_id);
            }
        }
        Err(problem) => give_up(db, &switch.run_id, &format!("the run moved to {} but could not start there: {problem}", computer.name)).await?,
    }
    if let Err(err) = job_needs::restate_on_ticket(db, &switch.workstream_id, &switch.asked(), &format!("run:{}", switch.run_id)).await {
        eprintln!("[server] could not keep on the ticket what {} needs: {err:#}", switch.run_id);
    }
    hub.released(json!({ "type": "released", "runtimeId": switch.from, "workstreamId": switch.workstream_id }));
    Ok(None)
}

/// The old computer worked in the server's own checkout, where the pushed work is integrated later.
async fn clean_shared_checkout(hub: &WorkerHub, workstream_id: &str) {
    let data_dir = &hub.run_context().data_dir;
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("select repo_id, branch from workstreams where id = $1").bind(workstream_id).fetch_optional(hub.pool()).await.ok().flatten();
    let Some((Some(repo_id), Some(branch))) = row else { return };
    let mirrors = Mirrors { db: hub.pool(), data_dir, hub: Some(hub), network_timeout_ms: GIT_NETWORK_TIMEOUT_MS };
    if let Err(err) = mirrors.reset_to(&mirror_path(data_dir, &repo_id), &home_path(data_dir, workstream_id), &branch, None).await {
        eprintln!("[server] could not clean the checkout {workstream_id} moved out of: {}", err.message());
    }
}

/// Expects the unpushed work of a made device. Once it is here, whoever continues the workstream restores it as after a switch.
pub async fn open_rescue(db: &PgPool, id: &str, run_id: &str, workstream_id: &str, lease_id: &str, from: &str, token: &str) -> sqlx::Result<()> {
    sqlx::query(
        "insert into env_switches (id, run_id, workstream_id, lease_id, from_runtime_id, needs, why, status, rescue_token, told)
         values ($1, $2, $3, $4, $5, '[]', 'the device it was on was deleted', $6, $7, true)",
    )
    .bind(id)
    .bind(run_id)
    .bind(workstream_id)
    .bind(lease_id)
    .bind(from)
    .bind(RESCUING)
    .bind(token)
    .execute(db)
    .await
    .map(drop)
}

/// Stops expecting it, and says whether it came.
pub async fn close_rescue(db: &PgPool, id: &str) -> sqlx::Result<bool> {
    let dropped = sqlx::query("delete from env_switches where id = $1 and status = $2").bind(id).bind(RESCUING).execute(db).await?;
    Ok(dropped.rows_affected() == 0)
}

/// Work that moved and that no computer has finished since.
pub struct Pending {
    id: String,
    sha256: String,
    keys: PackageKeys,
    from: String,
    needs: Vec<Need>,
    why: String,
    workstream_id: String,
}

/// The work this computer must restore before it continues the workstream; `None` when it has it, or when there is none.
pub async fn pending(db: &PgPool, workstream_id: &str, runtime_id: &str) -> sqlx::Result<Option<Pending>> {
    let row = sqlx::query(
        "select * from (
           select s.*, committed_at > now() - make_interval(days => $3) as kept from env_switches s
            where workstream_id = $1 and status = 'committed' order by committed_at desc limit 1) latest
          where kept and settled_at is null and landed_runtime_id is distinct from $2",
    )
    .bind(workstream_id)
    .bind(runtime_id)
    .bind(PACKAGE_DAYS)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(Pending {
        id: row.try_get("id")?,
        sha256: row.try_get("package_sha256")?,
        keys: serde_json::from_value(stored_json(&row.try_get("package_keys")?)).unwrap_or_default(),
        from: row.try_get("from_runtime_id")?,
        needs: read_needs(&row.try_get("needs")?),
        why: row.try_get("why")?,
        workstream_id: workstream_id.to_owned(),
    }))
}

impl Pending {
    /// Or what the run waits for instead.
    pub fn can_land_on(&self, computer: &Computer) -> Result<(), String> {
        if computer.can(CAPABILITY) && self.keys.contains_key(computer.keeper()) {
            return Ok(());
        }
        Err("Waiting for a computer that was approved when this run moved, and whose worker is up to date: only those can open its unpushed work.".into())
    }

    pub async fn handoff(self, db: &PgPool, runtime_id: &str) -> Result<LeaseHandoff> {
        let key = self.keys.get(&made_devices::keeper(db, runtime_id).await?).cloned().ok_or_else(|| anyhow::anyhow!("the moved work is not sealed to this computer"))?;
        Ok(LeaseHandoff {
            package_url: package_url(&self.id),
            key,
            sha256: self.sha256,
            from: runtime_name(db, &self.from).await?,
            needs: in_words(&self.needs),
            why: self.why,
            history: workstream_transcript(db, &self.workstream_id, TRANSCRIPT_CHARS).await?,
            switch_id: self.id,
        })
    }
}

/// The package for the computer that holds the workstream now.
pub async fn package(db: &PgPool, data_dir: &Path, switch_id: &str, token: &str) -> Result<Option<Vec<u8>>> {
    let held: Option<String> = sqlx::query_scalar(
        "select s.id from env_switches s join runs r on r.workstream_id = s.workstream_id join leases l on l.run_id = r.id
          where s.id = $1 and s.status = 'committed' and l.tool_token = $2 and l.status = 'active' and l.expires_at > now() limit 1",
    )
    .bind(switch_id)
    .bind(token)
    .fetch_optional(db)
    .await?;
    let Some(id) = held else { return Ok(None) };
    Ok(Some(tokio::fs::read(package_path(data_dir, &id)).await?))
}

/// The worker has restored the work, so it is not sent to the same computer again.
pub async fn landed(db: &PgPool, lease: &Lease, switch_id: &str) -> sqlx::Result<()> {
    sqlx::query("update env_switches set landed_runtime_id = $3 where id = $1 and workstream_id = $2 and status = 'committed'")
        .bind(switch_id)
        .bind(&lease.workstream_id)
        .bind(&lease.runtime_id)
        .execute(db)
        .await
        .map(drop)
}

/// After a run ends: its work was handed in by the computer that restored it, and the switch may have taught the project something.
pub async fn settle(hub: &WorkerHub, lease: &Lease) -> Result<()> {
    let db = hub.pool();
    sqlx::query("update env_switches set settled_at = now() where workstream_id = $1 and status = 'committed' and settled_at is null and landed_runtime_id = $2")
        .bind(&lease.workstream_id)
        .bind(&lease.runtime_id)
        .execute(db)
        .await?;
    let latest: Option<Value> = sqlx::query_scalar(
        "select s.needs from env_switches s join runs r on r.id = s.run_id where s.run_id = $1 and s.status = 'committed' and s.rescue_token is null and r.status = 'completed' order by s.committed_at desc limit 1",
    )
    .bind(&lease.run_id)
    .fetch_optional(db)
    .await?;
    let Some(latest) = latest else { return Ok(()) };
    need_rule_proposals::after_switch(hub, &lease.run_id, &asked(&read_needs(&latest))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need(text: &str, origin: NeedOrigin) -> Need {
        Need::must(&parse_needs([text]).unwrap()[0], origin)
    }

    #[test]
    fn an_agents_new_ask_replaces_its_last_one_and_keeps_what_others_stated() {
        let stored = [need("docker", NeedOrigin::Ticket), need("macos", NeedOrigin::Agent)];
        let after = needs_after(&stored, vec![need("linux", NeedOrigin::Agent)]);
        assert_eq!(asked(&after), ["linux"]);
        assert_eq!(after.len(), 2, "{after:?}");
        assert_eq!(needs_after(&stored, vec![need("docker", NeedOrigin::Agent)]), [need("docker", NeedOrigin::Agent)], "a need is listed once");
    }

    #[tokio::test]
    async fn a_package_is_kept_for_a_week() {
        let dir = tempfile::tempdir().unwrap();
        for id in ["switch_old", "switch_new"] {
            store_package(dir.path(), id, b"sealed").await.unwrap();
        }
        let old = std::time::SystemTime::now() - Duration::from_secs((PACKAGE_DAYS as u64 * 24 + 1) * 60 * 60);
        std::fs::File::options().write(true).open(package_path(dir.path(), "switch_old")).unwrap().set_modified(old).unwrap();
        drop_old_packages(dir.path()).await;
        assert!(!package_path(dir.path(), "switch_old").exists());
        assert_eq!(std::fs::read(package_path(dir.path(), "switch_new")).unwrap(), b"sealed");
    }
}
