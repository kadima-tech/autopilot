//! Reach: a run uses another computer without moving there. This server relays each link and ends it with the run's lease.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::Result;
use autopilot_contracts::devices::DeviceView;
use autopilot_contracts::investigate::{cap_investigation_output, INVESTIGATION_OUTPUT_LIMIT};
use autopilot_contracts::needs::listed;
use autopilot_contracts::phones::{AttachedDeviceView, PhonePlatform};
use autopilot_contracts::reach::{asks_first, DeviceLink, ReachCommand, LINK_ROUTE};
use autopilot_reach::mux::Mux;
use autopilot_reach::near::{exec, Exec};
use autopilot_reach::wire::{join, pair, socket, End, Wire};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::{AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{mpsc, Notify};

use crate::db::stored_json;
use crate::domain::access_grants::request_approval;
use crate::domain::agent_tools::active_run_for_token;
use crate::domain::device_holds::{caller, Caller, NO_LEASE};
use crate::domain::devices;
use crate::domain::git_http::same_token;
use crate::domain::ids::random_uuid;
use crate::domain::planning_actions::Planning;
use crate::domain::worker_hub::WorkerHub;
use crate::domain::workstream_lifecycle::append;
use crate::ws::Socket;

const ACTION: &str = "device_reach";
/// How long both ends may take to connect.
const MEET_LIMIT: Duration = Duration::from_secs(30);
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How many leases and computers are remembered at once.
const TOLD: usize = 4096;
const DEFAULT_SECONDS: u64 = 120;
const MAX_SECONDS: u64 = 600;

struct Link {
    lease_id: String,
    to: String,
    end: End,
    /// The tokens of the ends that have not connected yet.
    expected: Vec<String>,
    /// The end that connected first.
    waiting: Option<Wire>,
    opened: Instant,
}

/// The links this process relays. A restart ends them, and with them what they started.
#[derive(Default)]
pub struct Links {
    open: Mutex<HashMap<String, Link>>,
    /// What each lease has reached, so its timeline says it once.
    told: Mutex<HashSet<(String, String)>>,
    wanted: Notify,
}

impl Links {
    fn open(&self) -> MutexGuard<'_, HashMap<String, Link>> {
        self.open.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether a lease reaches this computer for the first time.
    fn first(&self, lease_id: String, computer: &str) -> bool {
        let mut told = self.told.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if told.len() >= TOLD {
            told.clear();
        }
        told.insert((lease_id, computer.to_owned()))
    }

    /// Takes the token of one end, which works once.
    pub fn admit(&self, id: &str, token: &str) -> bool {
        let mut open = self.open();
        let Some(link) = open.get_mut(id) else { return false };
        let expected = link.expected.iter().position(|known| same_token(known, token));
        expected.map(|at| link.expected.remove(at)).is_some()
    }

    pub fn connect(self: &Arc<Self>, id: &str, one: Socket) {
        let end = self.open().get(id).map(|link| link.end.clone());
        if let Some(end) = end {
            self.meet(id, socket(one, end));
        }
    }

    fn meet(self: &Arc<Self>, id: &str, one: Wire) {
        let other = {
            let mut open = self.open();
            let Some(link) = open.get_mut(id) else { return };
            match link.waiting.take() {
                Some(other) => other,
                None => {
                    link.waiting = Some(one);
                    return;
                }
            }
        };
        let (links, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            join(one, other).await;
            links.open().remove(&id);
        });
    }

    fn cut(&self, over: impl Fn(&Link) -> Option<&'static str>) {
        self.open().retain(|_, link| match over(link) {
            Some(why) => {
                link.end.over(why);
                false
            }
            None => !link.end.is_over(),
        });
    }
}

/// Ends every link whose lease is over or whose computer may no longer be reached.
async fn settle(db: &PgPool, links: &Links) -> sqlx::Result<bool> {
    let (leases, computers): (Vec<String>, Vec<String>) = links.open().values().map(|link| (link.lease_id.clone(), link.to.clone())).unzip();
    if leases.is_empty() {
        return Ok(false);
    }
    let live: Vec<String> = sqlx::query_scalar("select id from leases where id = any($1) and status = 'active' and expires_at > now()").bind(&leases).fetch_all(db).await?;
    let approved: Vec<String> = sqlx::query_scalar("select id from runtimes where id = any($1) and approval_state = 'approved' and removed_at is null").bind(&computers).fetch_all(db).await?;
    links.cut(|link| {
        if leases.contains(&link.lease_id) && !live.contains(&link.lease_id) {
            Some("the run's turn ended")
        } else if computers.contains(&link.to) && !approved.contains(&link.to) {
            Some("that computer is no longer approved")
        } else {
            (link.opened.elapsed() > MEET_LIMIT && !(link.expected.is_empty() && link.waiting.is_none())).then_some("the other end did not connect in time")
        }
    });
    Ok(true)
}

/// Looks after the links until the server stops.
pub async fn run(hub: Arc<WorkerHub>) {
    loop {
        match settle(hub.pool(), &hub.links).await {
            Ok(true) => tokio::time::sleep(LOOK_AGAIN).await,
            Ok(false) => hub.links.wanted.notified().await,
            Err(err) => {
                eprintln!("[server] could not look after the links between computers; it is tried again: {err:#}");
                tokio::time::sleep(LOOK_AGAIN).await;
            }
        }
    }
}

fn same(name: &str, known: &str) -> bool {
    known.eq_ignore_ascii_case(name)
}

/// What an agent named: a computer, or a phone and the computer it is on.
enum Named<'a> {
    Computer(&'a DeviceView),
    Phone(&'a DeviceView, &'a AttachedDeviceView),
}

fn find<'a>(all: &'a [DeviceView], name: &str) -> Result<Named<'a>, String> {
    if let Some(device) = all.iter().find(|device| device.id == name) {
        return Ok(Named::Computer(device));
    }
    let phones = || all.iter().flat_map(|device| device.attached.iter().map(move |phone| (device, phone)));
    if let Some((device, phone)) = phones().find(|(_, phone)| phone.id == name) {
        return Ok(Named::Phone(device, phone));
    }
    let mut called: Vec<(&str, Named<'a>)> = all.iter().filter(|device| same(name, &device.name)).map(|device| (device.id.as_str(), Named::Computer(device))).collect();
    if called.is_empty() {
        called = phones().filter(|(_, phone)| same(name, &phone.name)).map(|(device, phone)| (phone.id.as_str(), Named::Phone(device, phone))).collect();
    }
    match called.len() {
        1 => Ok(called.remove(0).1),
        0 => {
            let known: Vec<String> = all.iter().map(|device| device.name.clone()).collect();
            Err(format!("No approved computer is called {name}. {}", if known.is_empty() { "There is none yet.".into() } else { format!("There is {}.", listed(&known)) }))
        }
        _ => Err(format!("More than one is called {name}; use an id: {}.", listed(&called.iter().map(|(id, _)| (*id).to_owned()).collect::<Vec<_>>()))),
    }
}

/// Why this phone is not reached this way, and what to do instead.
fn about_phone(computer: &DeviceView, phone: &AttachedDeviceView) -> String {
    match phone.platform {
        PhonePlatform::Ios => format!(
            "{} is connected to {}, and an iPhone, iPad or simulator can only be used from the Mac it is on. `autopilot env switch --needs ios --why \"…\"` moves this run there.",
            phone.title(),
            computer.name
        ),
        PhonePlatform::Android => format!(
            "{} is a phone, not a computer. Attach it with `autopilot device attach --needs android-device`; `adb` in this run then reaches it, also with `adb push`. To use the computer it is on, name {}.",
            phone.title(),
            computer.name
        ),
    }
}

/// The computer a link leads to, or why there is none.
async fn destination<'a>(db: &PgPool, caller: &Caller, all: &'a [DeviceView], name: &str, phones: bool) -> Result<Result<&'a DeviceView, String>> {
    let computer = match find(all, name) {
        Ok(Named::Computer(computer)) => computer,
        Ok(Named::Phone(computer, phone)) if phones && phone.platform == PhonePlatform::Android => computer,
        Ok(Named::Phone(computer, phone)) => return Ok(Err(about_phone(computer, phone))),
        Err(problem) => return Ok(Err(problem)),
    };
    if phones {
        let holds: bool = sqlx::query_scalar(
            "select exists (select 1 from device_holds h join attached_devices d on d.id = h.device_id
                             where h.lease_id = $1 and h.state = 'held' and d.parent_id = $2 and d.platform = 'android')",
        )
        .bind(&caller.lease_id)
        .bind(&computer.id)
        .fetch_one(db)
        .await?;
        if !holds {
            return Ok(Err("This run has no Android phone there. Attach one first: autopilot device attach --needs android-device".into()));
        }
    }
    Ok(Ok(computer))
}

/// Asks the user before a run reaches a computer that is shared or in production, once for each run.
async fn permission(p: &Planning<'_>, token: &str, computer: &DeviceView) -> Result<Result<Option<String>, String>> {
    let Some(kind) = asks_first(computer) else { return Ok(Ok(None)) };
    let run = match active_run_for_token(p.db(), token, NO_LEASE).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal.error)),
    };
    let mut tx = p.db().begin().await?;
    sqlx::query("select pg_advisory_xact_lock(hashtextextended('device_reach:' || $1, 0))").bind(&run.run_id).execute(&mut *tx).await?;
    let asked: Vec<(String, Value, Option<String>)> =
        sqlx::query_as("select status, scope, note from approvals where run_id = $1 and action = $2 order by requested_at desc").bind(&run.run_id).bind(ACTION).fetch_all(&mut *tx).await?;
    let waiting = Ok(Ok(Some(format!("{} is marked {kind}, so the user is asked first.", computer.name))));
    match asked.iter().find(|(_, scope, _)| stored_json(scope)["deviceId"] == computer.id.as_str()) {
        Some((status, ..)) if status == "approved" => return Ok(Ok(None)),
        Some((status, ..)) if status == "pending" => return waiting,
        Some((_, _, note)) => {
            let note = note.as_deref().filter(|note| !note.trim().is_empty()).map(|note| format!(": {note}")).unwrap_or_default();
            return Ok(Err(format!("The user does not want this run to use {}{note}", computer.name)));
        }
        None => {}
    }
    let detail = format!("The agent wants to run commands on {}, which is marked {kind}. This counts for this run only.", computer.name);
    let scope = json!({ "deviceId": computer.id, "approveLabel": "Allow for this run", "declineLabel": "Don't allow", "alwaysAsk": true });
    request_approval(&mut tx, &run, ACTION, &format!("Use {}?", computer.name), &detail, scope).await?;
    tx.commit().await?;
    waiting
}

enum Opened {
    Link { id: String, token: String, end: End, computer: String },
    Waits(String),
}

/// Has a computer connect to a new link. The run's own end is still to come.
async fn open(p: &Planning<'_>, token: &str, name: &str, phones: bool) -> Result<Result<Opened, String>> {
    let db = p.db();
    let Some(caller) = caller(db, token).await? else { return Ok(Err(NO_LEASE.into())) };
    let all = devices::approved(db).await?;
    let computer = match destination(db, &caller, &all, name, phones).await? {
        Ok(computer) => computer,
        Err(problem) => return Ok(Err(problem)),
    };
    if !computer.online {
        return Ok(Err(format!("{} is offline.", computer.name)));
    }
    if !p.hub.reaches(&computer.id) {
        return Ok(Err(format!("The worker on {} is too old for this; it updates itself to the latest main, or the user updates it.", computer.name)));
    }
    if !phones && computer.id != caller.runtime_id {
        match permission(p, token, computer).await? {
            Ok(None) => {}
            Ok(Some(message)) => return Ok(Ok(Opened::Waits(message))),
            Err(problem) => return Ok(Err(problem)),
        }
    }
    let (id, near, far, end) = (random_uuid(), random_uuid(), random_uuid(), End::default());
    let link = Link { lease_id: caller.lease_id.clone(), to: computer.id.clone(), end: end.clone(), expected: vec![near.clone(), far.clone()], waiting: None, opened: Instant::now() };
    p.hub.links.open().insert(id.clone(), link);
    p.hub.links.wanted.notify_one();
    let ask = DeviceLink {
        request_id: String::new(),
        link_id: id.clone(),
        url: format!("{LINK_ROUTE}/{id}"),
        token: far,
        run_id: caller.run_id.clone(),
        lease_id: caller.lease_id.clone(),
        phones_only: phones,
    };
    let answer = p.hub.open_link(&computer.id, ask).await;
    if !answer.ok {
        p.hub.links.open().remove(&id);
        end.over(&answer.detail);
        return Ok(Err(format!("{} could not be reached: {}", computer.name, answer.detail)));
    }
    if !phones && p.hub.links.first(caller.lease_id, &computer.id) {
        let workstream: Option<String> = sqlx::query_scalar("select workstream_id from runs where id = $1").bind(&caller.run_id).fetch_optional(db).await?;
        if let Some(workstream) = workstream {
            append(db, &workstream, &[("run.progress", json!({ "runId": caller.run_id, "message": format!("Uses {} from here", computer.name) }))], "system").await?;
        }
    }
    Ok(Ok(Opened::Link { id, token: near, end, computer: computer.name.clone() }))
}

/// Gives a run's `ap` its end of a link to another computer.
pub async fn link_device(p: &Planning<'_>, token: &str, name: &str, phones: bool) -> Result<Result<Value, String>> {
    Ok(open(p, token, name, phones).await?.map(|opened| match opened {
        Opened::Link { id, token, computer, .. } => json!({ "status": "ready", "device": computer, "url": format!("{LINK_ROUTE}/{id}"), "linkToken": token }),
        Opened::Waits(message) => json!({ "status": "waiting", "message": message }),
    }))
}

/// Keeps the last part of what a command says, from both of its outputs in the order they came.
#[derive(Clone, Default)]
struct Said(Arc<Mutex<Vec<u8>>>);

impl Said {
    fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        cap_investigation_output(&String::from_utf8_lossy(&bytes), INVESTIGATION_OUTPUT_LIMIT)
    }
}

impl AsyncWrite for Said {
    fn poll_write(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>, bytes: &[u8]) -> std::task::Poll<std::io::Result<usize>> {
        let mut said = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        said.extend_from_slice(bytes);
        if said.len() > INVESTIGATION_OUTPUT_LIMIT * 8 {
            let excess = said.len() - INVESTIGATION_OUTPUT_LIMIT * 4;
            said.drain(..excess);
        }
        std::task::Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
        self.poll_flush(cx)
    }
}

/// Runs one command on another computer for an agent that has no shell of its own; this server is the run's end of the link.
pub async fn run_on_device(p: &Planning<'_>, token: &str, name: &str, command: &str, cwd: Option<&str>, seconds: Option<u64>) -> Result<Result<Value, String>> {
    let (id, end, computer) = match open(p, token, name, false).await? {
        Ok(Opened::Link { id, token, end, computer }) => {
            p.hub.links.admit(&id, &token);
            (id, end, computer)
        }
        Ok(Opened::Waits(message)) => return Ok(Ok(json!({ "status": "waiting", "message": format!("{message} Call this again to wait for the answer.") }))),
        Err(problem) => return Ok(Err(problem)),
    };
    let (mine, theirs) = pair(end);
    p.hub.links.meet(&id, theirs);
    let (link, _streams) = Mux::new(mine, true);
    let limit = Duration::from_secs(seconds.unwrap_or(DEFAULT_SECONDS).clamp(1, MAX_SECONDS));
    let (said, (_sizes, changes)) = (Said::default(), mpsc::channel(1));
    let what = Exec { command: ReachCommand::Line(command.to_owned()), cwd: cwd.map(str::to_owned), terminal: None };
    let (mut out, mut errors) = (said.clone(), said.clone());
    let ended = tokio::time::timeout(limit, exec(&link, what, None::<tokio::io::Empty>, changes, &mut out, &mut errors)).await;
    let _ = out.shutdown().await;
    Ok(match ended {
        Ok(Ok(code)) => Ok(json!({ "status": "done", "device": computer, "exitCode": code, "output": said.text(), "message": format!("Exited with status {code}.") })),
        Ok(Err(problem)) => Err(format!("{computer}: {problem}")),
        Err(_) => Ok(json!({ "status": "timed_out", "device": computer, "output": said.text(), "message": format!("It was stopped after {} seconds.", limit.as_secs()) })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::devices::{DeviceFactView, FactSource};
    use autopilot_contracts::phones::example_phone;
    use autopilot_contracts::reach::LINK_SILENCE_SECONDS;

    fn computer(id: &str, name: &str) -> DeviceView {
        serde_json::from_value(json!({ "id": id, "name": name, "kind": "physical", "online": true, "lastSeen": null, "approvalState": "approved", "host": null, "facts": [] })).unwrap()
    }

    #[test]
    fn a_computer_is_named_by_id_or_name_and_a_phone_says_how_to_reach_it() {
        let mut mac = computer("rt_mac", "Mac Studio");
        mac.attached = vec![example_phone(PhonePlatform::Android, "Pixel", &[]), example_phone(PhonePlatform::Ios, "Test iPhone", &[])];
        let all = [mac, computer("rt_a", "Box"), computer("rt_b", "box")];
        assert!(matches!(find(&all, "mac studio"), Ok(Named::Computer(device)) if device.id == "rt_mac"));
        assert!(matches!(find(&all, "rt_b"), Ok(Named::Computer(device)) if device.id == "rt_b"));
        assert!(find(&all, "box").err().unwrap().contains("rt_a and rt_b"));
        assert!(find(&all, "gpu").err().unwrap().contains("Mac Studio"));
        let told = |name: &str| match find(&all, name) {
            Ok(Named::Phone(computer, phone)) => about_phone(computer, phone),
            _ => panic!("{name} is a phone"),
        };
        assert!(told("pixel").contains("adb push") && told("Test iPhone").contains("env switch --needs ios"));
    }

    #[test]
    fn a_run_asks_only_before_it_uses_a_shared_or_production_computer() {
        let fact = |key: &str, value: &str| DeviceFactView { key: key.into(), value: value.into(), source: FactSource::Declared, checked_at: String::new() };
        let with = |facts: Vec<DeviceFactView>| DeviceView { facts, ..computer("rt", "Box") };
        assert_eq!(asks_first(&with(vec![fact("os", "linux")])), None);
        assert_eq!(asks_first(&with(vec![fact("production", "true")])), Some("production"));
        assert_eq!(asks_first(&with(vec![fact("shared", "false")])), None);
    }

    #[test]
    fn a_link_is_given_up_before_its_run_can_start_again() {
        let ttl: u64 = crate::domain::lease_fence::LEASE_TTL.split(' ').next().unwrap().parse().unwrap();
        let heartbeat = crate::domain::worker_hub::HEARTBEAT_MS / 1000;
        assert!(LINK_SILENCE_SECONDS < ttl - heartbeat);
    }

    #[tokio::test]
    async fn an_end_connects_once_and_only_with_its_own_token() {
        let links = Links::default();
        let link = Link { lease_id: "l".into(), to: "rt".into(), end: End::default(), expected: vec!["near".into(), "far".into()], waiting: None, opened: Instant::now() };
        links.open().insert("one".into(), link);
        assert!(!links.admit("one", "other") && !links.admit("two", "near"));
        assert!(links.admit("one", "near") && !links.admit("one", "near") && links.admit("one", "far"));
    }
}
