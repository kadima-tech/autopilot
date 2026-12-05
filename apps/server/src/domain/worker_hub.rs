//! The worker hub with `AUTOPILOT_WORKER_HUB=rust`: it holds every worker's
//! socket, admits a `hello` (token, device key, approval, a second process
//! under one runtime id), keeps the `runtimes` row online, sends `hello.ok`
//! with the vault copy, acts on the operator's decisions and pushes the
//! vault. It owns the workstream leases' fence, renewal, heartbeats, expiry,
//! adoption and rebuild at boot (`domain/lease_fence.rs`), and dispatch
//! (`domain/dispatch.rs`), decides each connection's workspace mode from its
//! `workspace.probe`, and sends `desktop.exec` for the virtual desktop routes
//! (`domain/virtual_desktop.rs`), `workspace.exec` for the Verify step,
//! grounding captures and run captures, and `investigate.exec` and
//! `investigate.stop` for the investigation tool (`domain/investigate.rs`),
//! taking each answer and streamed line before the link sees it. Building a grant, the turn sources, a run's events and completion
//! and the other requests that wait for an answer are still the TypeScript
//! `WorkerHub`'s, which it reaches over the link; see "The worker hub" in
//! `docs/server.md`.
//! With `AUTOPILOT_WORKER_HUB=typescript` none of this runs and
//! `apps/api/src/domain/worker-hub.ts` answers hellos itself.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use autopilot_contracts::js;
use autopilot_contracts::virtual_desktop::{is_viewer_op, DesktopKind};
use autopilot_contracts::stream::{read_bridged_message, BridgedMessage, RuntimeControlAction, StreamHintKind, STREAM_API_NOTIFY_CHANNEL, STREAM_NOTIFY_CHANNEL};
use autopilot_contracts::worker_protocol::{read_lease_message, LeaseMessageKind, WORKER_PROTOCOL_VERSION};
use futures_util::{SinkExt, StreamExt};
use regex::Regex;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use tokio::sync::{mpsc, oneshot, watch, Notify};

use crate::auth::{worker_authorized, AuthConfig};
use crate::domain::credential_broker::{self, broker_usage_profiles};
use crate::domain::design_agent;
use crate::domain::{dispatch, node_turns};
use crate::domain::harness_credentials::{credential_probes_for_runtime, vault_envelope_for_runtime};
use crate::domain::lease_fence::{self, Fence};
use crate::domain::model_selection::merge_model_catalog_with_last_known;
use crate::domain::runtime_identity::{claim_runtime_identity, HelloDetails};
use crate::domain::hosted_commands::Reach;
use crate::domain::{planning_turns, run_completion, runtime_reports, supervisor_turns, turn_store, workstream_turns};
use crate::plugin_host::PluginHost;
use crate::ws::{self, Message, Socket};

/// Where the TypeScript API accepts the link, and the header carrying its secret.
pub const LINK_PATH: &str = "/api/internal/worker-hub";
pub const LINK_HEADER: &str = "x-autopilot-hub-link";
/// The variable that hands the secret to the TypeScript API this server starts.
pub const LINK_TOKEN_ENV: &str = "AUTOPILOT_WORKER_HUB_LINK_TOKEN";

/// How long a connected worker has to answer a ping before a newcomer under its runtime id may replace it.
const DUPLICATE_PING: Duration = Duration::from_secs(3);
/// A second worker process under a connected runtime id; the worker backs off on it.
const DUPLICATE_RUNTIME_CLOSE: u16 = 4009;
/// How long a hello waits for the TypeScript API to link before the worker is told to retry.
const LINK_WAIT: Duration = Duration::from_secs(30);
/// How long a closed socket waits for the worker's close reply, as the `ws` package did.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often expiry looks again while a lease is held, and while none is.
const EXPIRY_TICK: Duration = Duration::from_secs(1);
const EXPIRY_IDLE: Duration = Duration::from_secs(5);
/// How often dispatch runs with no wake, so a missed one strands nothing (`DISPATCH_SWEEP_MS`).
const DISPATCH_SWEEP: Duration = Duration::from_secs(5);
/// The heartbeat interval `hello.ok` gives a worker with no TypeScript API to say it (`HEARTBEAT_MS`).
const HEARTBEAT_MS: u64 = 5000;
const SANDBOX_INSTALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const MODEL_REFRESH_TIMEOUT: Duration = Duration::from_secs(30);
const HARNESS_INSTALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

static RUNTIME_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]{1,64}$").expect("static pattern"));

enum Out {
    Text(String),
    Close(u16, String),
    Ping,
}

struct Conn {
    out: mpsc::UnboundedSender<Out>,
    pongs: Arc<Mutex<Vec<oneshot::Sender<()>>>>,
    runtime_id: Option<String>,
    /// The TypeScript hub was told about it, so it hears when it closes.
    linked: bool,
    closing: bool,
}

/// The connection that holds a runtime id.
struct Live {
    conn: u64,
    approved: bool,
    incarnation: Option<String>,
    /// The first connection under this id since it was last free: dispatch visits runtimes in this order, as the TypeScript hub visits its map.
    since: u64,
    /// The kinds of virtual desktop it runs `desktop.exec` for; empty when it runs none.
    desktop_kinds: Vec<String>,
    /// How it reaches the workspace (`shared`, `git` or `none`); `None` until it answers the probe.
    mode: Option<&'static str>,
    /// What it advertised in `capabilities.workspaces`.
    transports: Vec<String>,
    /// It takes forge-workspace leases (`capabilities.forgeWorkspace`).
    forge_workspace: bool,
    /// It can prepare a checkout for `workspace.exec` (`capabilities.checkoutOnDemand`).
    checkout_on_demand: bool,
    /// It advertised `capabilities.investigate`: it runs `investigate.exec`.
    investigate: bool,
    /// It opens grant credentials for live-system investigation commands.
    investigate_live: bool,
}

impl Live {
    /// `leasable`, less the socket check: approved, in a mode that takes leases.
    fn takes_leases(&self) -> bool {
        self.approved && matches!(self.mode, Some("shared" | "git"))
    }
}

struct LinkConfig {
    heartbeat_ms: Value,
}

/// The workspace probe a worker answers, and whether this control plane serves git to one that cannot see its data directory.
struct WorkspaceAccess {
    /// `DATA_DIR/install-id` and the id in it (`ensureInstallId`).
    probe: Option<(String, String)>,
    git_transport: bool,
}

/// A connected, approved runtime that takes leases, as `verifyRuntimes` lists it.
#[derive(Debug, Clone)]
pub struct VerifyRuntime {
    pub runtime_id: String,
    pub name: String,
    /// `shared` sees this server's data directory; `git` keeps its own checkouts.
    pub git: bool,
    pub forge_workspace: bool,
    pub checkout_on_demand: bool,
    pub public_key: Option<String>,
}

/// One `workspace.exec` for [`WorkerHub::exec_in_workspace`].
pub struct ExecRequest<'a> {
    /// The computer to run on while it is connected; otherwise `rt_local` or the first connected one.
    pub runtime_id: Option<&'a str>,
    pub workstream_id: &'a str,
    pub action: &'a str,
    pub command: &'a str,
    /// A checkout on this server's disk, sent only to a computer that shares it.
    pub workspace: Option<&'a str>,
    /// `workspace` is a checkout recorded on the target computer itself, so it is sent whatever its transport.
    pub workspace_on_runtime: bool,
    pub route: Option<&'a str>,
    pub timeout_ms: u64,
    /// Prepare the checkout first; only for a computer that advertised `checkoutOnDemand`.
    pub checkout: Option<Value>,
    /// Told each progress line the computer sends before its result.
    pub on_progress: Option<Progress>,
}

/// A request's progress lines, as they arrive.
pub type Progress = Arc<dyn Fn(String) + Send + Sync>;

/// How many finished workstreams a connecting `git` runtime is told to release.
const FINISHED_RELEASE_LIMIT: i64 = 2000;
/// How long a playbook command may run before the request gives up; the worker kills it first. A checkout lease lasts as long.
pub const WORKSPACE_EXEC_TIMEOUT_MS: u64 = 15 * 60 * 1000;

/// `ensureInstallId`: a random id in the data directory. A runtime that can
/// read the same value at the same path shares this filesystem.
async fn ensure_install_id(data_dir: &std::path::Path) -> std::io::Result<(String, String)> {
    let mut resolved = std::path::PathBuf::new();
    for part in data_dir.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    let file = resolved.join("install-id");
    let path = file.display().to_string();
    let existing = tokio::fs::read_to_string(&file).await.map(|value| value.trim().to_string()).unwrap_or_default();
    if !existing.is_empty() {
        return Ok((path, existing));
    }
    let id = crate::domain::ids::random_uuid();
    tokio::fs::create_dir_all(&resolved).await?;
    tokio::fs::write(&file, format!("{id}\n")).await?;
    Ok((path, id))
}

#[derive(Default)]
struct State {
    conns: HashMap<u64, Conn>,
    live: HashMap<String, Live>,
    link: Option<mpsc::UnboundedSender<String>>,
    /// Sent by the TypeScript API when the link opens; hellos wait for it.
    config: Option<LinkConfig>,
    /// The worker halves of the installed plugins: this server's plugin host's, else as the TypeScript API last sent them.
    plugins: Value,
    /// This server's plugin host packages them, so the TypeScript API's copy is ignored.
    plugins_here: bool,
    /// The TypeScript turn sources, in the order dispatch takes them round-robin.
    sources: Vec<String>,
    /// Where the next fair claim starts.
    cursor: usize,
    /// Link requests waiting for the TypeScript hub's answer.
    requests: HashMap<u64, oneshot::Sender<Value>>,
    /// Requests this server sent a worker (`desktop.exec`), by request id, until its result arrives.
    runtime_requests: HashMap<String, RuntimeWaiter>,
}

impl State {
    /// The connection holding a runtime id, while it is open.
    fn open(&self, runtime_id: &str) -> Option<(String, u64)> {
        self.live
            .get(runtime_id)
            .filter(|live| self.conns.get(&live.conn).is_some_and(|conn| !conn.closing))
            .map(|live| (runtime_id.to_string(), live.conn))
    }

    /// `rt_local` while it is connected, else the runtime connected longest.
    fn preferred(&self) -> Option<(String, u64)> {
        self.open("rt_local").or_else(|| {
            self.live
                .iter()
                .filter(|(_, live)| self.conns.get(&live.conn).is_some_and(|conn| !conn.closing))
                .min_by_key(|(_, live)| live.since)
                .map(|(id, live)| (id.clone(), live.conn))
        })
    }
}

pub struct WorkerHub {
    db: PgPool,
    auth: AuthConfig,
    state: Mutex<State>,
    next_conn: AtomicU64,
    next_request: AtomicU64,
    ready: watch::Sender<bool>,
    dispatch_wanted: Notify,
    /// Set with `AUTOPILOT_PLUGIN_HOST=rust`: workstream runs are granted, and their events taken, here.
    runs: OnceLock<RunContext>,
    /// Set with `AUTOPILOT_LEGACY=off`: there is no TypeScript hub to link to (`run_unlinked`).
    unlinked: OnceLock<()>,
    /// The investigation watches the runs hold open, which live as long as the sockets they stream from.
    pub(crate) investigations: crate::domain::investigate::Watches,
    /// The workspace probe and the git transport, set before the link opens.
    access: OnceLock<WorkspaceAccess>,
    /// This hub, for work it starts in the background.
    me: std::sync::Weak<WorkerHub>,
    /// The workstreams whose repository is being prepared (`workstream_prepare`).
    preparing: Mutex<std::collections::HashSet<String>>,
}

/// What this server needs to own the workstream run lifecycle: the data directory the mirrors and checkouts are in, the address workers reach tools on, and the plugin host for forge code.
pub struct RunContext {
    pub data_dir: std::path::PathBuf,
    pub public_url: String,
    pub plugin_host: Arc<crate::plugin_host::PluginHost>,
}

/// The TypeScript hub answered a link request with an error, which it has logged.
#[derive(Debug)]
pub struct Answered(String);

impl std::fmt::Display for Answered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Answered {}

/// `preserveLastKnownCatalogs`: the incoming capabilities are authoritative,
/// except that a harness whose model list failed keeps its last usable list,
/// and account usage (sent on its own message) survives a re-register.
pub fn preserve_last_known_catalogs(previous: &Value, next: &Value) -> Value {
    let object_of = |value: &Value| -> Map<String, Value> {
        let parsed = match value {
            Value::String(text) => serde_json::from_str(text).unwrap_or(Value::Null),
            other => other.clone(),
        };
        match parsed {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    };
    let mut incoming = object_of(next);
    let before = object_of(previous);
    let mut previous_harnesses: HashMap<String, &Map<String, Value>> = HashMap::new();
    for raw in before.get("harnesses").and_then(Value::as_array).into_iter().flatten() {
        let Some(harness) = raw.as_object() else { continue };
        if let Some(id) = harness.get("id") {
            previous_harnesses.insert(js::to_string(Some(id)).unwrap_or_else(|| "null".into()), harness);
        }
    }
    let harnesses: Vec<Value> = incoming
        .get("harnesses")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|raw| {
            let Some(harness) = raw.as_object() else { return raw.clone() };
            let id = js::to_string(harness.get("id")).unwrap_or_default();
            let Some(prior) = previous_harnesses.get(&id).and_then(|prior| prior.get("models")).filter(|models| js::truthy(Some(models))) else {
                return raw.clone();
            };
            let mut harness = harness.clone();
            let models = if js::truthy(harness.get("models")) {
                merge_model_catalog_with_last_known(prior, &harness["models"])
            } else {
                let mut stale = prior.as_object().cloned().unwrap_or_default();
                stale.insert("stale".into(), Value::Bool(true));
                Value::Object(stale)
            };
            harness.insert("models".into(), models);
            Value::Object(harness)
        })
        .collect();
    let profile_usage = incoming.get("profileUsage").filter(|usage| !usage.is_null()).or(before.get("profileUsage")).cloned();
    if let Some(usage) = profile_usage {
        incoming.insert("profileUsage".into(), usage);
    }
    incoming.insert("harnesses".into(), Value::Array(harnesses));
    Value::Object(incoming)
}

struct RuntimeWaiter {
    runtime_id: String,
    doing: String,
    done: oneshot::Sender<ExecAnswer>,
    /// Each `workspace.exec.progress` line, for a request that streams.
    progress: Option<Progress>,
}

/// How a request waits: under a given id, and with a listener for its streamed lines.
#[derive(Default)]
struct Waiting {
    request_id: Option<String>,
    progress: Option<Progress>,
}

/// One `investigate.exec` for [`WorkerHub::investigate_exec`].
pub struct InvestigateRequest<'a> {
    pub runtime_id: &'a str,
    pub command: &'a str,
    pub cwd: Option<&'a str>,
    pub timeout_ms: u64,
    pub stream: bool,
    pub env: Option<Value>,
    /// `{ envVar, ciphertext }` for each grant credential the worker opens.
    pub credentials: Vec<Value>,
    /// Use this id, so the caller can stop the request later (`investigate.stop`).
    pub request_id: Option<String>,
    pub progress: Option<mpsc::UnboundedSender<String>>,
}

/// A worker's `workspace.exec.result`, as `RuntimeRequestResult` reads it.
#[derive(Debug, Clone, Default)]
pub struct ExecAnswer {
    pub ok: bool,
    pub detail: String,
    pub output: Option<String>,
    pub screenshot: Option<Value>,
    /// Where the command ran, or why not; absent from an older worker.
    pub checkout: Option<String>,
    pub exit_code: Option<Value>,
}

impl ExecAnswer {
    fn failed(detail: String) -> ExecAnswer {
        ExecAnswer { detail, ..ExecAnswer::default() }
    }

    fn of(message: &Value) -> ExecAnswer {
        ExecAnswer {
            ok: js::truthy(message.get("ok")),
            detail: js::to_string(message.get("detail").filter(|detail| !detail.is_null())).unwrap_or_default(),
            output: message.get("output").and_then(Value::as_str).map(str::to_string),
            screenshot: message.get("screenshot").filter(|shot| js::truthy(Some(shot))).cloned(),
            checkout: message.get("checkout").and_then(Value::as_str).map(str::to_string),
            exit_code: message.get("exitCode").filter(|code| code.is_number()).cloned(),
        }
    }
}

/// One `desktop.exec` for [`WorkerHub::desktop_exec`].
pub struct DesktopRequest<'a> {
    pub runtime_id: &'a str,
    /// Empty for a viewer operation, which names the workstream instead.
    pub run_id: &'a str,
    pub workstream_id: &'a str,
    pub op: &'a str,
    pub kind: &'a str,
    pub image: &'a str,
    pub args: Value,
    pub timeout_ms: u64,
}

/// `advertisedDesktopKinds`: a worker from before kinds advertised only `desktop` and runs macOS ones.
fn advertised_desktop_kinds(capabilities: Option<&Value>) -> Vec<String> {
    if capabilities.and_then(|caps| caps.get("desktop")) != Some(&Value::Bool(true)) {
        return Vec::new();
    }
    match capabilities.and_then(|caps| caps.get("desktopKinds")).and_then(Value::as_array) {
        None => vec!["macos".into()],
        Some(kinds) => kinds.iter().filter_map(Value::as_str).filter(|kind| DesktopKind::parse(kind).is_some()).map(str::to_string).collect(),
    }
}

/// `advertisedTransports`: a worker that names none shares the data directory.
fn advertised_transports(capabilities: Option<&Value>) -> Vec<String> {
    match capabilities.and_then(|caps| caps.get("workspaces")).and_then(Value::as_array) {
        None => vec!["shared".into()],
        Some(listed) => listed.iter().filter_map(Value::as_str).filter(|kind| matches!(*kind, "shared" | "git")).map(str::to_string).collect(),
    }
}

/// `String(value ?? fallback)`.
fn text_or(value: Option<&Value>, fallback: &str) -> String {
    js::to_string(value).unwrap_or_else(|| fallback.to_string())
}

impl WorkerHub {
    pub fn new(db: PgPool, auth: AuthConfig) -> Arc<WorkerHub> {
        Arc::new_cyclic(|me| WorkerHub {
            db,
            auth,
            state: Mutex::new(State { plugins: json!([]), ..State::default() }),
            next_conn: AtomicU64::new(1),
            next_request: AtomicU64::new(1),
            ready: watch::channel(false).0,
            dispatch_wanted: Notify::new(),
            runs: OnceLock::new(),
            unlinked: OnceLock::new(),
            investigations: Default::default(),
            access: OnceLock::new(),
            me: me.clone(),
            preparing: Mutex::default(),
        })
    }

    /// `configureAccess` with `ensureInstallId`: the probe a worker reads to
    /// show it shares this data directory, and whether git is served to one
    /// that does not. Before the link opens.
    pub async fn configure_workspace(&self, data_dir: &std::path::Path) {
        let probe = match ensure_install_id(data_dir).await {
            Ok(probe) => Some(probe),
            Err(err) => {
                eprintln!("[server] could not write the workspace probe: {err}");
                None
            }
        };
        let git_transport = crate::domain::git_http::find_http_backend().await.is_some();
        let _ = self.access.set(WorkspaceAccess { probe, git_transport });
    }

    fn probe(&self) -> Option<&(String, String)> {
        self.access.get().and_then(|access| access.probe.as_ref())
    }

    fn git_transport(&self) -> bool {
        self.access.get().is_some_and(|access| access.git_transport)
    }

    /// `modeFor`: the shared data directory when the worker can see it,
    /// otherwise git when both sides support it, otherwise no leases.
    fn mode_for(&self, transports: &[String], install_id: Option<&str>) -> &'static str {
        match self.probe() {
            None => "shared",
            Some((_, id)) if install_id == Some(id.as_str()) => "shared",
            Some(_) if self.git_transport() && transports.iter().any(|kind| kind == "git") => "git",
            Some(_) => "none",
        }
    }

    /// Own the workstream run lifecycle (`AUTOPILOT_PLUGIN_HOST=rust`); before dispatch starts.
    pub fn own_runs(&self, context: RunContext) {
        let _ = self.runs.set(context);
    }

    pub(crate) fn run_context(&self) -> Option<&RunContext> {
        self.runs.get()
    }

    /// Ask for a dispatch pass.
    pub(crate) fn wake(&self) {
        self.dispatch_wanted.notify_one();
    }

    /// Prepare a `mirror` workstream's repository in the background; dispatch is woken when it is ready.
    pub(crate) fn prepare_workstream(&self, workstream_id: &str) {
        if let Some(hub) = self.me.upgrade() {
            crate::domain::workstream_prepare::prepare(hub, workstream_id.to_string());
        }
    }

    /// Whether `workstream_id` was not being prepared yet; it is now.
    pub(crate) fn start_preparing(&self, workstream_id: &str) -> bool {
        self.preparing.lock().unwrap_or_else(|p| p.into_inner()).insert(workstream_id.to_string())
    }

    pub(crate) fn done_preparing(&self, workstream_id: &str) {
        self.preparing.lock().unwrap_or_else(|p| p.into_inner()).remove(workstream_id);
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.db
    }

    /// Tell the TypeScript hub, which counts agent slots for board starts, about a workstream lease granted here.
    pub(crate) fn leased(&self, runtime_id: &str, workstream_id: &str) {
        self.to_link(json!({ "type": "leased", "runtimeId": runtime_id, "workstreamId": workstream_id }));
    }

    /// Tell the worker holding a turn ended here to stop it, and the TypeScript hub, which counts agent slots for board starts, that its slot is free.
    pub(crate) fn cancel_turn(&self, runtime_id: &str, turn_id: &str) {
        let conn = self.state().live.get(runtime_id).map(|live| live.conn);
        if let Some(conn) = conn {
            self.send(conn, &json!({ "type": "cancel", "runId": turn_id }));
        }
        self.to_link(json!({ "type": "freed", "runtimeId": runtime_id }));
        self.wake();
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A merged, archived or discarded workstream's kept virtual desktop goes
    /// with it, on whichever approved computer runs desktops (`releaseWorkspaces`).
    pub fn release_desktops(&self, workstream_ids: &[String]) {
        if workstream_ids.is_empty() {
            return;
        }
        let conns: Vec<u64> = {
            let state = self.state();
            state
                .live
                .values()
                .filter(|live| live.approved && !live.desktop_kinds.is_empty() && state.conns.get(&live.conn).is_some_and(|conn| !conn.closing))
                .map(|live| live.conn)
                .collect()
        };
        for conn in conns {
            self.send(conn, &json!({ "type": "desktops.release", "workstreamIds": workstream_ids }));
        }
    }

    /// A worker answered the workspace probe: how it takes leases from now
    /// on. One that just became `git` is told which finished workstreams to
    /// release (it may have been away when they finished), and the TypeScript
    /// hub, which builds the grants this server does not, hears the mode.
    async fn on_probe(&self, conn: u64, runtime_id: &str, message: &Value) {
        let install_id = message.get("installId").and_then(Value::as_str);
        let (mode, previous, approved, desktops) = {
            let mut state = self.state();
            let Some(live) = state.live.get_mut(runtime_id).filter(|live| live.conn == conn) else { return };
            let mode = self.mode_for(&live.transports, install_id);
            let previous = live.mode.replace(mode);
            (mode, previous, live.approved, !live.desktop_kinds.is_empty())
        };
        if previous != Some(mode) {
            let where_ = self.probe().map(|(path, _)| path.as_str()).unwrap_or_default();
            match mode {
                "shared" => println!("[server] runtime {runtime_id} shares this data directory; it can take leases"),
                "git" => println!("[server] runtime {runtime_id} cannot see this data directory ({where_}); it takes leases over git"),
                _ => {
                    let why = if self.git_transport() { "does not support the git workspace transport" } else { "this control plane cannot serve git" };
                    println!("[server] runtime {runtime_id} cannot see this data directory ({where_}) and {why}; it stays connected but receives no leases");
                }
            }
        }
        self.to_link(json!({ "type": "mode", "conn": conn, "mode": mode }));
        if mode == "git" && previous != Some("git") && approved {
            self.release_finished_on(conn, desktops).await;
        }
        if mode != "none" {
            self.wake();
        }
    }

    /// `releaseFinishedOn`: the most recently finished workstreams, whose worktrees and kept desktops a `git` runtime may still hold.
    async fn release_finished_on(&self, conn: u64, desktops: bool) {
        let ids: Vec<String> = sqlx::query_scalar(&format!(
            "select id from workstreams where archived = true or status = 'done' order by updated_at desc limit {FINISHED_RELEASE_LIMIT}"
        ))
        .fetch_all(&self.db)
        .await
        .unwrap_or_default();
        if ids.is_empty() {
            return;
        }
        if desktops {
            self.send(conn, &json!({ "type": "desktops.release", "workstreamIds": ids }));
        }
        self.send(conn, &json!({ "type": "workspaces.release", "workstreamIds": ids }));
    }

    /// `verifyRuntimes`: the approved, connected runtimes that take leases, the local one first.
    pub async fn verify_runtimes(&self) -> anyhow::Result<Vec<VerifyRuntime>> {
        let mut open: Vec<(String, u64, VerifyRuntime)> = {
            let state = self.state();
            state
                .live
                .iter()
                .filter(|(_, live)| live.takes_leases() && state.conns.get(&live.conn).is_some_and(|conn| !conn.closing))
                .map(|(id, live)| {
                    let runtime = VerifyRuntime {
                        runtime_id: id.clone(),
                        name: id.clone(),
                        git: live.mode == Some("git"),
                        forge_workspace: live.forge_workspace,
                        checkout_on_demand: live.checkout_on_demand,
                        public_key: None,
                    };
                    (id.clone(), live.since, runtime)
                })
                .collect()
        };
        if open.is_empty() {
            return Ok(Vec::new());
        }
        open.sort_by_key(|(id, since, _)| (id != "rt_local", *since));
        let ids: Vec<&str> = open.iter().map(|(id, ..)| id.as_str()).collect();
        let rows: Vec<(String, Option<String>, Option<String>)> =
            sqlx::query_as("select id, name, public_key from runtimes where id = any($1)").bind(&ids).fetch_all(&self.db).await?;
        let by_id: HashMap<String, (Option<String>, Option<String>)> = rows.into_iter().map(|(id, name, key)| (id, (name, key))).collect();
        Ok(open
            .into_iter()
            .map(|(id, _, mut runtime)| {
                if let Some((name, key)) = by_id.get(&id) {
                    runtime.name = name.clone().unwrap_or(id);
                    runtime.public_key = key.clone().filter(|key| !key.is_empty());
                }
                runtime
            })
            .collect())
    }

    fn send(&self, conn: u64, message: &Value) {
        self.send_text(conn, message.to_string());
    }

    fn close(&self, conn: u64, code: u16, reason: &str) {
        if let Some(entry) = self.state().conns.get_mut(&conn).filter(|entry| !entry.closing) {
            entry.closing = true;
            let _ = entry.out.send(Out::Close(code, reason.to_string()));
        }
    }

    /// A lease this server ended: the TypeScript hub frees its slot and
    /// announces the chat; with no TypeScript API the chat is announced here.
    /// Either way the slot is free for dispatch.
    fn released(&self, frame: Value) {
        if self.unlinked.get().is_some() {
            let workstream_id = frame["workstreamId"].as_str().unwrap_or_default().to_string();
            if !workstream_id.is_empty() {
                let surface = frame["surface"].as_str().unwrap_or("workstream").to_string();
                let db = self.db.clone();
                tokio::spawn(async move {
                    let announced = async {
                        let mut conn = db.acquire().await?;
                        crate::stream::publish(&mut conn, &autopilot_contracts::stream::chat_hint(&surface, &workstream_id)).await
                    };
                    if let Err(err) = announced.await {
                        eprintln!("[server] could not announce the {surface} chat {workstream_id}: {err}");
                    }
                });
            }
        } else {
            self.to_link(frame);
        }
        self.wake();
    }

    fn to_link(&self, frame: Value) {
        if let Some(link) = &self.state().link {
            let _ = link.send(frame.to_string());
        }
    }

    fn error(&self, conn: u64, message: &str) {
        self.send(conn, &json!({ "type": "error", "message": message }));
    }

    /// Whether the socket answers a ping in time.
    async fn answers(&self, conn: u64) -> bool {
        let (done, answered) = oneshot::channel();
        {
            let state = self.state();
            let Some(entry) = state.conns.get(&conn).filter(|entry| !entry.closing) else { return false };
            entry.pongs.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(done);
            if entry.out.send(Out::Ping).is_err() {
                return false;
            }
        }
        matches!(tokio::time::timeout(DUPLICATE_PING, answered).await, Ok(Ok(())))
    }

    /// Hold one worker's socket until it closes.
    pub async fn serve_worker(self: Arc<Self>, socket: Socket) {
        let conn = self.next_conn.fetch_add(1, Ordering::SeqCst);
        let (out, mut outgoing) = mpsc::unbounded_channel();
        let pongs: Arc<Mutex<Vec<oneshot::Sender<()>>>> = Arc::default();
        self.state().conns.insert(conn, Conn { out, pongs: pongs.clone(), runtime_id: None, linked: false, closing: false });
        let (mut sink, mut stream) = socket.split();
        let (closed_tx, mut give_up) = oneshot::channel::<()>();
        let writer = tokio::spawn(async move {
            while let Some(out) = outgoing.recv().await {
                let closing = matches!(out, Out::Close(..));
                let message = match out {
                    Out::Text(text) => Message::text(text),
                    Out::Close(code, reason) => ws::close(code, &reason),
                    Out::Ping => Message::Ping(Default::default()),
                };
                if sink.send(message).await.is_err() {
                    break;
                }
                if closing {
                    tokio::time::sleep(CLOSE_TIMEOUT).await;
                    break;
                }
            }
            let _ = closed_tx.send(());
        });
        loop {
            let next = tokio::select! {
                next = stream.next() => next,
                _ = &mut give_up => None,
            };
            let Some(Ok(message)) = next else { break };
            match message {
                Message::Text(text) => Self::on_frame(&self, conn, text.as_str()).await,
                Message::Binary(bytes) => {
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        self.on_frame(conn, text).await;
                    }
                }
                Message::Pong(_) => {
                    for waiter in pongs.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).drain(..) {
                        let _ = waiter.send(());
                    }
                }
                _ => {}
            }
        }
        writer.abort();
        self.on_closed(conn).await;
    }

    async fn on_frame(self: &Arc<Self>, conn: u64, text: &str) {
        let Ok(message) = serde_json::from_str::<Value>(text) else { return };
        if message.get("type").and_then(Value::as_str) == Some("hello") {
            if let Err(err) = self.hello(conn, &message, text).await {
                eprintln!("[server] worker hello failed: {err:#}");
                self.error(conn, &format!("{err:#}"));
            }
            return;
        }
        let Some(runtime_id) = self.state().conns.get(&conn).and_then(|entry| entry.runtime_id.clone()) else { return };
        if self.reported(conn, &runtime_id, &message).await {
            return;
        }
        match message.get("type").and_then(Value::as_str) {
            Some("workspace.probe") => return self.on_probe(conn, &runtime_id, &message).await,
            Some("workspace.exec.progress") if self.progressed(&runtime_id, &message) => return,
            _ => {}
        }
        let lease = read_lease_message(message.get("type"), message.get("surface"));
        if let Some(lease) = lease.as_ref().filter(|lease| self.runs.get().is_some() && lease.agent.as_deref().is_some_and(|agent| planning_turns::SURFACES.contains(&agent))) {
            self.planning_message(conn, &runtime_id, lease.kind, message).await;
            return;
        }
        if let Some(lease) = lease.as_ref().filter(|lease| self.runs.get().is_some() && lease.agent.as_deref() == Some(supervisor_turns::SUPERVISOR)) {
            self.supervisor_message(conn, &runtime_id, lease.kind, message).await;
            return;
        }
        if let Some(design) = lease.as_ref().filter(|lease| self.runs.get().is_some() && lease.agent.as_deref() == Some(design_agent::DESIGN)) {
            self.design_message(conn, &runtime_id, design.kind, message).await;
            return;
        }
        if let (Some(lease), Some(context)) = (&lease, self.runs.get()) {
            if let (None, Some(agent)) = (&lease.surface, &lease.agent) {
                let host = context.plugin_host.clone();
                self.node_message(conn, &runtime_id, &host, agent, lease.kind, message).await;
                return;
            }
        }
        let lease = lease.filter(|lease| lease.agent.as_deref() == Some("workstream"));
        if let Some(lease) = lease {
            if self.runs.get().is_some() && lease.kind != LeaseMessageKind::Heartbeat {
                self.run_message(conn, &runtime_id, lease.kind, message).await;
                return;
            }
            if !self.fenced(conn, &runtime_id, lease.kind, &message).await {
                return;
            }
        }
        self.to_link(json!({ "type": "message", "conn": conn, "text": text }));
    }

    /// Fence and renew a workstream lease message. A stale one writes
    /// nothing and gets the error that makes the worker abandon the run; a
    /// heartbeat is answered here. True when the TypeScript hub should see it.
    async fn fenced(&self, conn: u64, runtime_id: &str, kind: LeaseMessageKind, message: &Value) -> bool {
        let outcome = async {
            let Some(lease) = lease_fence::fence_lease(&self.db, runtime_id, &Fence::of(message)).await? else { return Ok(None) };
            if kind == LeaseMessageKind::Heartbeat {
                lease_fence::heartbeat(&self.db, runtime_id, &lease).await?;
            }
            anyhow::Ok(Some(lease))
        };
        match outcome.await {
            Ok(None) => {
                let run = js::to_string(message.get("runId")).unwrap_or_else(|| "undefined".into());
                self.error(conn, &format!("stale lease epoch for run {run}"));
                false
            }
            Ok(Some(_)) => kind != LeaseMessageKind::Heartbeat,
            Err(err) => {
                self.error(conn, &format!("{err:#}"));
                false
            }
        }
    }

    /// A design turn's lease message (`design_agent`): heartbeats and events
    /// are fenced and stored before the worker's next frame is read; a
    /// completion is recorded in a task of its own, then the TypeScript hub
    /// frees the agent slot it counted (`released`) and dispatch runs.
    async fn design_message(self: &Arc<Self>, conn: u64, runtime_id: &str, kind: LeaseMessageKind, message: Value) {
        let stale = |hub: &WorkerHub| {
            let run = js::to_string(message.get("runId")).unwrap_or_else(|| "undefined".into());
            hub.error(conn, &format!("stale lease epoch for run {run}"));
        };
        if kind != LeaseMessageKind::Complete {
            match design_agent::on_message(&self.db, runtime_id, &message).await {
                Ok(true) => {}
                Ok(false) => stale(self),
                Err(err) => self.error(conn, &format!("{err:#}")),
            }
            return;
        }
        let Some(data_dir) = self.runs.get().map(|context| context.data_dir.clone()) else { return };
        let hub = self.clone();
        let runtime_id = runtime_id.to_string();
        tokio::spawn(async move {
            match design_agent::complete(&hub.db, &data_dir, &runtime_id, &message).await {
                Ok(Some(review_id)) => {
                    hub.chat_turn_released(&runtime_id, design_agent::DESIGN, &review_id);
                    hub.wake();
                }
                Ok(None) => {
                    let run = js::to_string(message.get("runId")).unwrap_or_else(|| "undefined".into());
                    hub.error(conn, &format!("stale lease epoch for run {run}"));
                }
                Err(err) => hub.error(conn, &format!("{err:#}")),
            }
        });
    }

    /// End the design turns no worker can still be running after a restart; once this server grants them.
    pub async fn recover_turns(&self) {
        match design_agent::recover(&self.db).await {
            Ok(0) => {}
            Ok(ended) => println!("[server] ended {ended} design turn(s) interrupted by a restart"),
            Err(err) => eprintln!("[server] could not end the interrupted design turns: {err:#}"),
        }
        if let Some(context) = self.runs.get() {
            match node_turns::recover(&self.db, &context.plugin_host).await {
                Ok(0) => {}
                Ok(ended) => println!("[server] ended {ended} node turn(s) a restart interrupted"),
                Err(err) => eprintln!("[server] could not end the interrupted node turns: {err:#}"),
            }
        }
        self.recover_chat_turns().await;
    }

    /// A workstream run's event or completion, taken here (`workstream_turns`).
    /// Events are stored before the next frame is read, so they keep the
    /// worker's order; a completion is fenced in order, then finished in its
    /// own task so the worker's heartbeats keep flowing meanwhile.
    async fn run_message(self: &Arc<Self>, conn: u64, runtime_id: &str, kind: LeaseMessageKind, message: Value) {
        let fence = Fence::of(&message);
        let fenced = match kind {
            LeaseMessageKind::Complete => lease_fence::fence_lease_ending(&self.db, runtime_id, &fence).await,
            _ => lease_fence::fence_lease(&self.db, runtime_id, &fence).await,
        };
        let lease = match fenced {
            Ok(Some(lease)) => lease,
            Ok(None) => {
                let run = js::to_string(message.get("runId")).unwrap_or_else(|| "undefined".into());
                self.error(conn, &format!("stale lease epoch for run {run}"));
                return;
            }
            Err(err) => {
                self.error(conn, &format!("{err:#}"));
                return;
            }
        };
        if kind != LeaseMessageKind::Complete {
            if let Err(err) = workstream_turns::on_event(&self.db, &lease, &message).await {
                self.error(conn, &format!("{err:#}"));
            }
            return;
        }
        let hub = self.clone();
        let runtime_id = runtime_id.to_string();
        tokio::spawn(async move {
            if let Err(err) = hub.complete_run(&runtime_id, &lease, &message).await {
                hub.error(conn, &format!("{err:#}"));
            }
            hub.wake();
        });
    }

    /// A plugin node turn's heartbeat, event or completion (`NodeTurnSource`).
    /// A completion hands the result to the node's plugin in a task of its
    /// own, then frees the slot the TypeScript hub counted for the grant.
    async fn node_message(self: &Arc<Self>, conn: u64, runtime_id: &str, host: &Arc<PluginHost>, agent: &str, kind: LeaseMessageKind, message: Value) {
        let run = js::to_string(message.get("runId")).unwrap_or_else(|| "undefined".into());
        if !host.handles_turns(agent) {
            let surface = js::to_string(message.get("surface")).unwrap_or_else(|| "undefined".into());
            self.error(conn, &format!("unknown chat surface {surface} for run {run}"));
            return;
        }
        let turn = match node_turns::fence(&self.db, runtime_id, &Fence::of(&message)).await {
            Ok(Some(turn)) => turn,
            Ok(None) => return self.error(conn, &format!("stale lease epoch for run {run}")),
            Err(err) => return self.error(conn, &format!("{err:#}")),
        };
        let done = match kind {
            LeaseMessageKind::Heartbeat => node_turns::heartbeat(&self.db, &turn).await,
            LeaseMessageKind::Event => node_turns::on_event(&self.db, &turn, &message).await,
            LeaseMessageKind::Complete => {
                let (hub, host, runtime_id) = (self.clone(), host.clone(), runtime_id.to_string());
                tokio::spawn(async move {
                    let (status, error, summary, output) = node_turns::completion(&message);
                    match node_turns::finish(&hub.db, &host, &turn, status, error.as_deref(), summary.as_deref(), &output).await {
                        Ok(_) => hub.node_released(&runtime_id),
                        Err(err) => hub.error(conn, &format!("{err:#}")),
                    }
                    hub.wake();
                });
                Ok(())
            }
        };
        if let Err(err) = done {
            self.error(conn, &format!("{err:#}"));
        }
    }

    /// Tell the TypeScript hub, which counted a node turn's grant against its runtime, that the slot is free.
    fn node_released(&self, runtime_id: &str) {
        self.released(json!({ "type": "released", "runtimeId": runtime_id, "workstreamId": "", "surface": "workstream" }));
    }

    /// A planning, breakout or canvas turn's heartbeat, event or completion
    /// (`planning_turns::handle`). Events are stored before the next frame is
    /// read; a completion runs in its own task, since it may deliver the
    /// chat's next message.
    async fn planning_message(self: &Arc<Self>, conn: u64, runtime_id: &str, kind: LeaseMessageKind, message: Value) {
        let hub = self.clone();
        let runtime_id = runtime_id.to_string();
        let handled = async move {
            match planning_turns::handle(&hub, &runtime_id, kind.as_str(), &message).await {
                Ok(planning_turns::Handled::Stale) => {
                    let run = js::to_string(message.get("runId")).unwrap_or_else(|| "undefined".into());
                    hub.error(conn, &format!("stale lease epoch for run {run}"));
                }
                Ok(planning_turns::Handled::Completed(surface, chat)) => {
                    hub.chat_turn_released(&runtime_id, surface.as_str(), &chat);
                    hub.wake();
                }
                Ok(planning_turns::Handled::Continued) => {}
                Err(err) => hub.error(conn, &format!("{err:#}")),
            }
        };
        if kind == LeaseMessageKind::Complete {
            tokio::spawn(handled);
        } else {
            handled.await;
        }
    }

    /// A Head of Product or voice turn's heartbeat, event or completion
    /// (`supervisor_turns::handle`), as `planning_message` takes a planning one.
    async fn supervisor_message(self: &Arc<Self>, conn: u64, runtime_id: &str, kind: LeaseMessageKind, message: Value) {
        let hub = self.clone();
        let runtime_id = runtime_id.to_string();
        let handled = async move {
            match supervisor_turns::handle(&hub, &runtime_id, kind.as_str(), &message).await {
                Ok(planning_turns::Handled::Stale) => {
                    let run = js::to_string(message.get("runId")).unwrap_or_else(|| "undefined".into());
                    hub.error(conn, &format!("stale lease epoch for run {run}"));
                }
                Ok(planning_turns::Handled::Completed(surface, chat)) => {
                    hub.chat_turn_released(&runtime_id, surface.as_str(), &chat);
                    hub.wake();
                }
                Ok(planning_turns::Handled::Continued) => {}
                Err(err) => hub.error(conn, &format!("{err:#}")),
            }
        };
        if kind == LeaseMessageKind::Complete {
            tokio::spawn(handled);
        } else {
            handled.await;
        }
    }

    /// A chat turn left its runtime: the TypeScript hub frees the agent slot it counted and tells the chat it changed.
    fn chat_turn_released(&self, runtime_id: &str, surface: &str, chat_id: &str) {
        self.released(json!({ "type": "released", "runtimeId": runtime_id, "workstreamId": chat_id, "surface": surface }));
    }

    /// A planning turn was granted here: the TypeScript hub counts the agent slot, and the chat's clients refetch.
    pub(crate) async fn chat_turn_leased(&self, runtime_id: &str, surface: &str, chat_id: &str) {
        self.leased(runtime_id, chat_id);
        if let Err(err) = planning_turns::chat_changed(&self.db, surface, chat_id).await {
            eprintln!("[server] announcing a {surface} lease failed: {err:#}");
        }
    }

    /// At boot, before any worker is admitted: end the planning turns no worker can still run, and deliver what waited behind completed ones.
    async fn recover_chat_turns(&self) {
        if self.runs.get().is_none() {
            return;
        }
        match planning_turns::recover(self).await {
            Ok(0) => {}
            Ok(ended) => println!("[server] ended {ended} planning turn(s) a restart interrupted"),
            Err(err) => eprintln!("[server] could not end the interrupted planning turns: {err:#}"),
        }
        match supervisor_turns::recover(self).await {
            Ok(0) => {}
            Ok(ended) => println!("[server] ended {ended} supervisor turn(s) a restart interrupted"),
            Err(err) => eprintln!("[server] could not end the interrupted supervisor turns: {err:#}"),
        }
        match crate::domain::chat_engine::resume_pending(self).await {
            Ok(0) => {}
            Ok(resumed) => println!("[server] resumed pending messages in {resumed} chat(s)"),
            Err(err) => eprintln!("[server] could not resume the pending messages: {err:#}"),
        }
    }

    /// `onComplete` after the fence: the pushed commit is integrated, the run
    /// finished (`run_completion`), then the TypeScript hub frees the slot it
    /// counts for board starts and wakes dispatch (`released`).
    async fn complete_run(&self, runtime_id: &str, lease: &lease_fence::Lease, message: &Value) -> anyhow::Result<()> {
        lease_fence::note_resumed(&self.db, lease).await?;
        let Some(context) = self.runs.get() else { return Ok(()) };
        let refused = match &lease.git {
            Some(git) => workstream_turns::integrate_pushed(&context.data_dir, lease, git, message.get("headSha").and_then(Value::as_str)).await,
            None => None,
        };
        let reach = Reach { db: &self.db, data_dir: &context.data_dir, host: &context.plugin_host, hub: Some(self) };
        let finished = run_completion::complete_run(self, &reach, lease, run_completion::Finished::of(message, refused)).await;
        let mut conn = self.db.acquire().await?;
        crate::stream::publish_hint(&mut conn, autopilot_contracts::stream::StreamHintKind::Runtime).await?;
        self.released(json!({ "type": "released", "runtimeId": runtime_id, "workstreamId": lease.workstream_id }));
        finished
    }

    /// Rebuild the workstream leases after a restart; before any worker is admitted.
    pub async fn recover_leases(&self) {
        match lease_fence::recover(&self.db, "the platform restarted while this run was in flight").await {
            Ok(0) => {}
            Ok(marked) => println!("[server] marked {marked} in-flight run(s) for recovery after a restart"),
            Err(err) => eprintln!("[server] could not rebuild the workstream leases: {err:#}"),
        }
    }

    /// End leases whose time ran out, for as long as the server runs, and
    /// tell the TypeScript hub which slots they freed.
    pub async fn run_expiry(self: Arc<Self>) {
        loop {
            match lease_fence::expire(&self.db).await {
                Ok(ended) => {
                    for turn in ended {
                        self.released(json!({ "type": "released", "runtimeId": turn.runtime_id, "workstreamId": turn.workstream_id }));
                    }
                }
                Err(err) => eprintln!("[server] expiring workstream leases failed: {err:#}"),
            }
            let mut next = lease_fence::next_expiry(&self.db).await.ok().flatten();
            if self.runs.get().is_some() {
                match planning_turns::expire(&self).await {
                    Ok(ended) => {
                        for (runtime_id, surface, chat) in &ended {
                            self.chat_turn_released(runtime_id, surface, chat);
                        }
                        if !ended.is_empty() {
                            self.wake();
                        }
                    }
                    Err(err) => eprintln!("[server] expiring planning turns failed: {err:#}"),
                }
                match supervisor_turns::expire(&self).await {
                    Ok(ended) => {
                        for (runtime_id, chat) in &ended {
                            self.chat_turn_released(runtime_id, supervisor_turns::SUPERVISOR, chat);
                        }
                        if !ended.is_empty() {
                            self.wake();
                        }
                    }
                    Err(err) => eprintln!("[server] expiring supervisor turns failed: {err:#}"),
                }
                match design_agent::expire(&self.db).await {
                    Ok(ended) => {
                        for turn in &ended {
                            let runtime_id = turn.runtime_id.as_deref().unwrap_or_default();
                            self.released(json!({ "type": "released", "runtimeId": runtime_id, "workstreamId": turn.review_id, "surface": design_agent::DESIGN }));
                        }
                        if !ended.is_empty() {
                            self.wake();
                        }
                    }
                    Err(err) => eprintln!("[server] expiring design turns failed: {err:#}"),
                }
                let surfaces: Vec<&str> = [design_agent::DESIGN, supervisor_turns::SUPERVISOR].into_iter().chain(planning_turns::SURFACES.iter().copied()).collect();
                if let Ok(Some(turns)) = turn_store::next_expiry(&self.db, &surfaces).await {
                    next = Some(next.map_or(turns, |leases| leases.min(turns)));
                }
            }
            if let Some(context) = self.runs.get() {
                match node_turns::expire(&self.db, &context.plugin_host).await {
                    Ok(freed) if !freed.is_empty() => {
                        for runtime_id in freed {
                            self.node_released(&runtime_id);
                        }
                        self.wake();
                    }
                    Ok(_) => {}
                    Err(err) => eprintln!("[server] expiring node turns failed: {err:#}"),
                }
            }
            let wait = match next {
                Some(seconds) => Duration::from_secs_f64(seconds.clamp(0.05, EXPIRY_TICK.as_secs_f64())),
                None => EXPIRY_IDLE,
            };
            tokio::time::sleep(wait).await;
        }
    }

    async fn wait_for_link(&self) -> bool {
        let mut ready = self.ready.subscribe();
        let waited = tokio::time::timeout(LINK_WAIT, ready.wait_for(|ready| *ready)).await;
        matches!(waited, Ok(Ok(_)))
    }

    async fn hello(&self, conn: u64, message: &Value, text: &str) -> anyhow::Result<()> {
        if !self.wait_for_link().await {
            self.close(conn, 1013, "control plane starting");
            return Ok(());
        }
        let runtime_id = message.get("runtimeId").and_then(Value::as_str);
        let runtime: Option<PgRow> = match runtime_id {
            Some(id) => sqlx::query("select * from runtimes where id = $1").bind(id).fetch_optional(&self.db).await?,
            None => None,
        };
        let stored_token = runtime.as_ref().map(|row| row.try_get::<Option<String>, _>("token")).transpose()?.map(Option::unwrap_or_default);
        let presented = text_or(message.get("token"), "");
        let Some(id) = runtime_id.filter(|id| RUNTIME_ID.is_match(id) && worker_authorized(&self.auth, &presented, stored_token.as_deref())) else {
            self.error(conn, "invalid runtime credentials");
            self.close(conn, 4001, "unauthorized");
            return Ok(());
        };
        let (name, host, os, arch) = (
            text_or(message.get("name"), id),
            text_or(message.get("host"), ""),
            text_or(message.get("os"), ""),
            text_or(message.get("arch"), ""),
        );
        let details = HelloDetails {
            runtime_id: id,
            name: &name,
            host: &host,
            os: &os,
            arch: &arch,
            public_key: message.get("publicKey"),
            fingerprint: message.get("fingerprint"),
        };
        let identity = match claim_runtime_identity(&self.db, runtime.as_ref(), &details).await? {
            Ok(identity) => identity,
            Err(reason) => {
                eprintln!("[server] refused runtime {id}: {reason}");
                self.error(conn, &reason);
                self.close(conn, 4003, "runtime not approved");
                return Ok(());
            }
        };
        if let Some(log) = &identity.log {
            println!("[server] {log}");
        }

        let incoming = message
            .get("incarnation")
            .and_then(Value::as_str)
            .map(|value| js::truncate(js::trim(value), 64))
            .filter(|value| !value.is_empty());
        let rival = self.state().live.get(id).map(|live| (live.conn, live.incarnation.clone()));
        if let (Some((rival_conn, Some(rival_incarnation))), Some(incoming)) = (&rival, &incoming) {
            if *rival_conn != conn && rival_incarnation != incoming && self.answers(*rival_conn).await {
                eprintln!("[server] refused a second worker process for runtime {id}; another process holds it");
                self.error(conn, &format!("runtime {id} is already connected from another worker process; give this one its own RUNTIME_ID"));
                self.close(conn, DUPLICATE_RUNTIME_CLOSE, "runtime already connected");
                return Ok(());
            }
        }
        if let Some(entry) = self.state().conns.get_mut(&conn) {
            entry.runtime_id = Some(id.to_string());
        }

        let reported: Value = runtime.as_ref().map(|row| row.try_get("capabilities")).transpose()?.unwrap_or(Value::Null);
        let capabilities = preserve_last_known_catalogs(&reported, message.get("capabilities").unwrap_or(&Value::Null));
        let machine_id = message.get("machineId").and_then(Value::as_str).map(js::trim).filter(|value| !value.is_empty()).map(|value| js::truncate(value, 80));
        let raw = |key: &str| js::to_string(message.get(key));
        sqlx::query(
            "update runtimes set status='online', last_seen=now(), host=$2, os=$3, arch=$4, capabilities=$5::jsonb, name=$6,
               machine_id=coalesce($7, machine_id) where id=$1",
        )
        .bind(id)
        .bind(raw("host"))
        .bind(raw("os"))
        .bind(raw("arch"))
        .bind(&capabilities)
        .bind(raw("name"))
        .bind(machine_id)
        .execute(&self.db)
        .await?;

        let advertised = message.get("capabilities");
        let heartbeat_ms = {
            let mut state = self.state();
            let same = state.live.get(id).filter(|live| live.conn == conn);
            let kept = same.and_then(|live| live.incarnation.clone());
            let mode = same.map_or_else(|| self.probe().is_none().then_some("shared"), |live| live.mode);
            let since = state.live.get(id).map_or(conn, |live| live.since);
            let flag = |key: &str| advertised.and_then(|caps| caps.get(key)) == Some(&Value::Bool(true));
            let investigate = flag("investigate");
            let investigate_live = flag("investigateLive");
            state.live.insert(
                id.to_string(),
                Live {
                    conn,
                    approved: identity.approved,
                    incarnation: incoming.or(kept),
                    since,
                    desktop_kinds: advertised_desktop_kinds(advertised),
                    mode,
                    transports: advertised_transports(advertised),
                    forge_workspace: flag("forgeWorkspace"),
                    checkout_on_demand: flag("checkoutOnDemand"),
                    investigate,
                    investigate_live,
                },
            );
            state.config.as_ref().map_or(Value::Null, |config| config.heartbeat_ms.clone())
        };
        let mut ok = json!({ "type": "hello.ok", "runtimeId": id, "heartbeatMs": heartbeat_ms, "protocol": WORKER_PROTOCOL_VERSION });
        if let Some((path, _)) = self.probe() {
            ok["workspaceProbe"] = Value::String(path.clone());
        }
        ok["approval"] = json!({ "state": identity.state.as_str(), "fingerprint": identity.fingerprint, "keyChanged": identity.key_changed });
        if identity.approved {
            let delivery = self.vault_delivery(id, identity.fingerprint.as_deref()).await?;
            ok.as_object_mut().expect("an object").extend(delivery);
        }
        self.send(conn, &ok);
        if identity.approved {
            self.send_plugins(conn);
            let incarnation = self.state().live.get(id).filter(|live| live.conn == conn).and_then(|live| live.incarnation.clone());
            let active_runs: Option<Vec<String>> = message
                .get("activeRuns")
                .and_then(Value::as_array)
                .map(|runs| runs.iter().filter_map(Value::as_str).map(str::to_string).collect());
            let adopted = lease_fence::adopt(&self.db, id, incarnation.as_deref(), active_runs.as_deref()).await?;
            if adopted > 0 {
                eprintln!("[server] worker {id} re-adopted {adopted} in-flight run(s)");
            }
        }
        if let Some(entry) = self.state().conns.get_mut(&conn) {
            entry.linked = true;
        }
        self.to_link(json!({ "type": "connected", "conn": conn, "runtimeId": id, "approved": identity.approved, "text": text }));
        self.wake();
        Ok(())
    }

    fn send_plugins(&self, conn: u64) {
        let plugins = self.state().plugins.clone();
        self.send(conn, &json!({ "type": "plugins.update", "plugins": plugins }));
    }

    /// The worker halves this server's plugin host packaged after a reload (`pushWorkerPlugins`).
    pub fn set_worker_plugins(&self, packages: Value) {
        self.state().plugins_here = true;
        self.replace_plugins(packages);
    }

    /// Keep the worker halves and send them to every approved worker; an unapproved one gets no plugin code.
    fn replace_plugins(&self, packages: Value) {
        let approved: Vec<u64> = {
            let mut state = self.state();
            state.plugins = packages;
            state.live.values().filter(|live| live.approved).map(|live| live.conn).collect()
        };
        for conn in approved {
            self.send_plugins(conn);
        }
    }

    async fn on_closed(&self, conn: u64) {
        let (runtime_id, linked, current) = {
            let mut state = self.state();
            let Some(entry) = state.conns.remove(&conn) else { return };
            let current = entry.runtime_id.as_ref().is_some_and(|id| state.live.get(id).is_some_and(|live| live.conn == conn));
            if current {
                state.live.remove(entry.runtime_id.as_deref().unwrap_or_default());
            }
            (entry.runtime_id, entry.linked, current)
        };
        if let (Some(id), true) = (&runtime_id, current) {
            self.fail_runtime_requests(id);
            if let Err(err) = crate::domain::checkout_provisioning::end_leases_held_by(&self.db, id).await {
                eprintln!("[server] could not end the checkout leases of runtime {id}: {err}");
            }
            if let Err(err) = sqlx::query("update runtimes set status='offline' where id = $1").bind(id).execute(&self.db).await {
                eprintln!("[server] could not mark runtime {id} offline: {err}");
            }
        }
        if linked {
            self.to_link(json!({ "type": "closed", "conn": conn }));
        }
    }

    /// The sealed vault key, credential ciphertexts and broker-held accounts for one approved runtime.
    async fn vault_delivery(&self, runtime_id: &str, fingerprint: Option<&str>) -> anyhow::Result<Map<String, Value>> {
        let mut delivery = Map::new();
        delivery.insert("vaultKey".into(), vault_envelope_for_runtime(&self.db, runtime_id, fingerprint).await?);
        delivery.insert("credentials".into(), Value::Array(credential_probes_for_runtime(&self.db, runtime_id, fingerprint).await?));
        delivery.insert("brokerProfiles".into(), Value::Array(broker_usage_profiles(&self.db).await?));
        Ok(delivery)
    }

    /// Send every approved connection a fresh vault copy; a runtime whose wrap
    /// is missing gets an explicit null, so a stale key cannot outlive its approval.
    pub async fn push_vault(&self) {
        let approved: Vec<(String, u64)> = {
            let state = self.state();
            state
                .live
                .iter()
                .filter(|(_, live)| live.approved && state.conns.get(&live.conn).is_some_and(|conn| !conn.closing))
                .map(|(id, live)| (id.clone(), live.conn))
                .collect()
        };
        for (id, conn) in approved {
            let delivered = async {
                let fingerprint: Option<String> =
                    sqlx::query_scalar("select fingerprint from runtimes where id = $1").bind(&id).fetch_optional(&self.db).await?.flatten();
                self.vault_delivery(&id, fingerprint.as_deref()).await
            };
            match delivered.await {
                Ok(delivery) => {
                    let mut update = Map::new();
                    update.insert("type".into(), "vault.update".into());
                    update.extend(delivery);
                    self.send(conn, &Value::Object(update));
                }
                Err(err) => eprintln!("[server] could not push the vault to runtime {id}: {err:#}"),
            }
        }
    }

    /// `cancelRun`: tell the worker holding a cancelled run's lease to stop,
    /// keeping its work when a steering message stopped it.
    pub async fn cancel_run(&self, run_id: &str) -> anyhow::Result<()> {
        let holder: Option<String> =
            sqlx::query_scalar("select runtime_id from leases where run_id = $1 and status = 'active' order by created_at desc limit 1")
                .bind(run_id)
                .fetch_optional(&self.db)
                .await?;
        let Some(runtime_id) = holder else { return Ok(()) };
        let Some(conn) = self.open_conn(&runtime_id) else { return Ok(()) };
        let interrupted: Option<i32> = sqlx::query_scalar("select 1 from run_steering_interrupts where run_id = $1").bind(run_id).fetch_optional(&self.db).await?;
        let mut cancel = json!({ "type": "cancel", "runId": run_id });
        if interrupted.is_some() {
            cancel["keepWork"] = json!(true);
        }
        self.send(conn, &cancel);
        Ok(())
    }

    /// `releaseWorkspaces`: every approved computer that keeps its own
    /// checkouts (`git`) removes those of these finished workstreams. Their
    /// kept desktops are released by the lifecycle (`release_desktops`).
    pub fn release_workspaces(&self, workstream_ids: &[String]) {
        if workstream_ids.is_empty() {
            return;
        }
        let conns: Vec<u64> = {
            let state = self.state();
            state.live.values().filter(|live| live.approved && live.mode == Some("git")).map(|live| live.conn).collect()
        };
        for conn in conns {
            self.send(conn, &json!({ "type": "workspaces.release", "workstreamIds": workstream_ids }));
        }
    }

    /// The open connection holding a runtime id.
    fn open_conn(&self, runtime_id: &str) -> Option<u64> {
        let state = self.state();
        state.live.get(runtime_id).filter(|live| state.conns.get(&live.conn).is_some_and(|conn| !conn.closing)).map(|live| live.conn)
    }

    /// With the run lifecycle here, what the TypeScript hub heard on the
    /// stream bridge: a cancelled run and finished workstreams reach the
    /// workers from here, and dispatch runs when work is queued (`run.queued`,
    /// the `planning`, `design` and `board` hints) and every five seconds.
    pub async fn run_bridge(self: Arc<Self>, url: String) {
        let sweeper = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(DISPATCH_SWEEP).await;
                sweeper.wake();
            }
        });
        let mut warned = false;
        loop {
            let listening = async {
                let mut listener = sqlx::postgres::PgListener::connect(&url).await?;
                listener.listen_all([STREAM_NOTIFY_CHANNEL, STREAM_API_NOTIFY_CHANNEL]).await?;
                anyhow::Ok(listener)
            };
            match listening.await {
                Ok(mut listener) => {
                    warned = false;
                    // A notification missed while away may have queued work.
                    self.wake();
                    while let Ok(Some(notification)) = listener.try_recv().await {
                        self.on_bridged(notification.payload()).await;
                    }
                }
                Err(err) if !warned => {
                    eprintln!("[server] worker hub: cannot listen on the stream bridge ({err:#}); retrying");
                    warned = true;
                }
                Err(_) => {}
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    async fn on_bridged(&self, payload: &str) {
        match read_bridged_message(payload) {
            Some(BridgedMessage::RuntimeControl(message)) => match message["action"].as_str() {
                Some(action) if action == RuntimeControlAction::CancelRun.as_str() => {
                    let run_id = message["runId"].as_str().unwrap_or_default();
                    if let Err(err) = self.cancel_run(run_id).await {
                        eprintln!("[server] could not tell the worker to stop run {run_id}: {err:#}");
                    }
                }
                Some(action) if action == RuntimeControlAction::ReleaseWorkspaces.as_str() => {
                    let ids: Vec<String> = message["workstreamIds"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                    self.release_workspaces(&ids);
                }
                _ => {}
            },
            Some(BridgedMessage::EventRow(seq)) => {
                let kind: Option<String> = sqlx::query_scalar("select type from events where seq = $1").bind(seq).fetch_optional(&self.db).await.ok().flatten();
                if kind.as_deref() == Some("run.queued") {
                    self.wake();
                }
            }
            Some(BridgedMessage::Publish(message)) => {
                let kind = message["kind"].as_str();
                if [StreamHintKind::Planning, StreamHintKind::Design, StreamHintKind::Board].iter().any(|hint| kind == Some(hint.as_str())) {
                    self.wake();
                }
            }
            _ => {}
        }
    }

    /// With no TypeScript API (`AUTOPILOT_LEGACY=off`): what the link's
    /// `config` frame would say comes from here, and hellos are admitted at once.
    pub fn run_unlinked(&self) {
        let _ = self.unlinked.set(());
        self.state().config = Some(LinkConfig { heartbeat_ms: json!(HEARTBEAT_MS) });
        self.ready.send_replace(true);
        self.wake();
    }

    /// Act on the committed approval of the live connections (all, or one
    /// runtime's): trust an approved one, close a rejected, removed or
    /// unapproved one.
    pub async fn reconcile(&self, runtime_id: Option<&str>) {
        let entries: Vec<(String, u64, bool)> = self
            .state()
            .live
            .iter()
            .filter(|(id, _)| runtime_id.is_none_or(|wanted| wanted == id.as_str()))
            .map(|(id, live)| (id.clone(), live.conn, live.approved))
            .collect();
        if entries.is_empty() {
            return;
        }
        let ids: Vec<&str> = entries.iter().map(|(id, ..)| id.as_str()).collect();
        let rows: Vec<(String, String)> =
            match sqlx::query_as("select id, approval_state from runtimes where id = any($1)").bind(&ids).fetch_all(&self.db).await {
                Ok(rows) => rows,
                Err(err) => {
                    eprintln!("[server] could not read runtime approvals: {err}");
                    return;
                }
            };
        let stored: HashMap<String, String> = rows.into_iter().collect();
        for (id, conn, approved) in entries {
            if self.state().live.get(&id).is_none_or(|live| live.conn != conn) {
                continue;
            }
            match stored.get(&id).map(String::as_str) {
                Some("approved") => {
                    if !approved {
                        if let Some(live) = self.state().live.get_mut(&id) {
                            live.approved = true;
                        }
                        self.send_plugins(conn);
                        self.to_link(json!({ "type": "approval", "conn": conn, "approved": true }));
                        self.wake();
                    }
                }
                Some("removed") => self.disconnect(&id, conn, 4004, "runtime removed"),
                Some("rejected") => self.disconnect(&id, conn, 4003, "runtime rejected"),
                state if approved || state.is_none() => self.disconnect(&id, conn, 4003, "runtime not approved"),
                _ => {}
            }
        }
    }

    fn disconnect(&self, runtime_id: &str, conn: u64, code: u16, reason: &str) {
        if let Some(live) = self.state().live.get_mut(runtime_id) {
            live.approved = false;
        }
        self.to_link(json!({ "type": "approval", "conn": conn, "approved": false }));
        self.close(conn, code, reason);
    }

    /// `WorkerHub.desktopExec`: one operation on a virtual desktop, on the
    /// computer the run (or the kept desktop) is on and nowhere else.
    pub async fn desktop_exec(&self, request: DesktopRequest<'_>) -> ExecAnswer {
        let target = {
            let state = self.state();
            state
                .live
                .get(request.runtime_id)
                .filter(|live| state.conns.get(&live.conn).is_some_and(|conn| !conn.closing))
                .map(|live| (live.conn, live.desktop_kinds.clone()))
        };
        let Some((conn, kinds)) = target else {
            return ExecAnswer::failed(format!("The computer {} this run is on is not connected, so no virtual desktop can start.", request.runtime_id));
        };
        // A kept desktop is opened on the computer it was kept on, whatever kind the project asks for now.
        let missing = if is_viewer_op(request.op) { kinds.is_empty() } else { !kinds.iter().any(|kind| kind == request.kind) };
        if missing {
            let what = if kinds.is_empty() { "a virtual desktop".to_string() } else { format!("a {} virtual desktop", request.kind) };
            return ExecAnswer::failed(format!(
                "The worker on {} is too old to run {what}; it updates itself to the latest main, or the user updates it. Nothing was started on the user's own screen.",
                request.runtime_id
            ));
        }
        let seconds = (request.timeout_ms as f64 / 1000.0).round().max(1.0);
        let message = |request_id: &str| {
            json!({
                "type": "desktop.exec", "requestId": request_id, "runId": request.run_id, "workstreamId": request.workstream_id,
                "op": request.op, "kind": request.kind, "image": request.image, "args": request.args, "timeoutMs": request.timeout_ms,
            })
        };
        // A little longer than the worker's own limit, so its answer arrives first.
        let wait = Duration::from_millis(request.timeout_ms + 15_000);
        let timeout_detail = format!("The computer did not answer desktop {} within {seconds} seconds.", request.op);
        self.request_runtime(conn, request.runtime_id, &format!("running desktop {}", request.op), wait, timeout_detail, message).await
    }

    /// `execInWorkspace`: run one playbook command in a workstream's checkout,
    /// on the computer named while it is connected, else on `rt_local` or the
    /// first connected one. A computer that keeps its own checkouts (`git`)
    /// resolves the path itself, so `workspace` goes only to one that shares
    /// this server's disk, unless it names a checkout on that computer.
    pub async fn exec_in_workspace(&self, request: ExecRequest<'_>) -> ExecAnswer {
        let target = {
            let state = self.state();
            let open = |id: &str| state.live.get(id).filter(|live| state.conns.get(&live.conn).is_some_and(|conn| !conn.closing)).map(|live| (id.to_string(), live.conn, live.mode));
            let first = || state.live.iter().filter(|(_, live)| state.conns.get(&live.conn).is_some_and(|conn| !conn.closing)).min_by_key(|(_, live)| live.since).map(|(id, live)| (id.clone(), live.conn, live.mode));
            match request.runtime_id.and_then(open) {
                Some(found) => Some((found, true)),
                None => open("rt_local").or_else(first).map(|found| (found, false)),
            }
        };
        let Some(((target_id, conn, mode), own)) = target else {
            return ExecAnswer::failed("No runtime is online, so there is no checkout to run this in.".into());
        };
        let shared = request.workspace_on_runtime || !own || mode != Some("git");
        let minutes = ((request.timeout_ms as f64 / 60_000.0).round() as u64).max(1);
        let timeout_detail = format!("The runtime did not finish the command within {minutes} minute{}.", if minutes == 1 { "" } else { "s" });
        let message = |request_id: &str| {
            let mut message = json!({
                "type": "workspace.exec", "requestId": request_id, "workstreamId": request.workstream_id, "action": request.action,
                "command": request.command, "detached": !matches!(request.action, "test" | "capture"),
            });
            if let Some(workspace) = request.workspace.filter(|workspace| shared && !workspace.is_empty()) {
                message["workspace"] = json!(workspace);
            }
            if let Some(route) = request.route.filter(|route| !route.is_empty()) {
                message["route"] = json!(route);
            }
            if let Some(checkout) = &request.checkout {
                message["checkout"] = checkout.clone();
            }
            message
        };
        let doing = format!("running the {} command", request.action);
        let wait = Duration::from_millis(request.timeout_ms);
        self.request_runtime_with(conn, &target_id, &doing, (wait, timeout_detail), Waiting { request_id: None, progress: request.on_progress }, message).await
    }

    /// `requestRuntime` for a request about a computer rather than a run:
    /// the named runtime while it is connected, else `rt_local` (the
    /// machine `pnpm dev` and the desktop app start) or the first connected.
    async fn request_machine(&self, runtime_id: Option<&str>, doing: &str, nobody: &str, wait: Duration, timeout_detail: &str, message: impl FnOnce(&str) -> Value) -> ExecAnswer {
        let target = {
            let state = self.state();
            match runtime_id {
                Some(id) => state.open(id),
                None => state.preferred(),
            }
        };
        let Some((target_id, conn)) = target else {
            return ExecAnswer::failed(match runtime_id {
                Some(id) => format!("Runtime {id} is not online. Reconnect it and try again."),
                None => nobody.to_string(),
            });
        };
        self.request_runtime(conn, &target_id, doing, wait, timeout_detail.to_string(), message).await
    }

    /// `installSandbox`: install OpenShell on a runtime's host.
    pub async fn install_sandbox(&self, runtime_id: Option<&str>) -> ExecAnswer {
        self.request_machine(
            runtime_id,
            "installing OpenShell",
            "No runtime is online, so there is nothing to install OpenShell on.",
            SANDBOX_INSTALL_TIMEOUT,
            "The runtime did not finish installing OpenShell within 20 minutes.",
            |request_id| json!({ "type": "sandbox.install", "requestId": request_id }),
        )
        .await
    }

    /// `refreshModels`: re-read a harness's live model list (or every one's) on a runtime.
    pub async fn refresh_models(&self, harness_id: Option<&str>, runtime_id: Option<&str>) -> ExecAnswer {
        self.request_machine(
            runtime_id,
            "refreshing models",
            "No runtime is online, so there is no harness model list to refresh.",
            MODEL_REFRESH_TIMEOUT,
            "The runtime did not finish refreshing its model list within 30 seconds. Retry, or check the runtime log.",
            |request_id| {
                let mut message = json!({ "type": "models.refresh", "requestId": request_id });
                if let Some(harness_id) = harness_id.filter(|id| !id.is_empty()) {
                    message["harnessId"] = json!(harness_id);
                }
                message
            },
        )
        .await
    }

    /// `installHarness`: install one harness CLI on a runtime's machine; it re-registers before it answers.
    pub async fn install_harness(&self, runtime_id: &str, harness_id: &str) -> ExecAnswer {
        self.request_machine(
            Some(runtime_id),
            &format!("installing {harness_id}"),
            "",
            HARNESS_INSTALL_TIMEOUT,
            "The computer did not finish installing the harness within 10 minutes. Check its worker log.",
            |request_id| json!({ "type": "harness.install", "requestId": request_id, "harnessId": harness_id }),
        )
        .await
    }

    /// `investigateUnavailable`: why a runtime cannot run investigation commands now, in words for the agent.
    pub fn investigate_unavailable(&self, runtime_id: &str) -> Option<String> {
        self.investigate_refusal(runtime_id, false)
    }

    /// `investigateLiveUnavailable`: why it cannot run one with a grant's credential now.
    pub fn investigate_live_unavailable(&self, runtime_id: &str) -> Option<String> {
        self.investigate_refusal(runtime_id, true)
    }

    fn investigate_refusal(&self, runtime_id: &str, live_system: bool) -> Option<String> {
        let state = self.state();
        let Some(live) = state.live.get(runtime_id).filter(|live| state.conns.get(&live.conn).is_some_and(|conn| !conn.closing)) else {
            return Some(format!("The computer {runtime_id} is not online. Ask the user to start Autopilot's worker there."));
        };
        if !live.approved {
            return Some(format!("The computer {runtime_id} is not approved yet; the user approves it in Settings › Computers."));
        }
        if !live.investigate {
            return Some(format!("The worker on {runtime_id} is too old to investigate; it updates itself to the latest main, or the user updates it."));
        }
        if live_system && !live.investigate_live {
            return Some(format!("The worker on {runtime_id} is too old to use a grant's credential; it updates itself to the latest main, or the user updates it."));
        }
        None
    }

    /// Runtimes that are connected now, by id.
    pub fn online_runtime_ids(&self) -> std::collections::HashSet<String> {
        let state = self.state();
        state.live.iter().filter(|(_, live)| state.conns.get(&live.conn).is_some_and(|conn| !conn.closing)).map(|(id, _)| id.clone()).collect()
    }

    /// `WorkerHub.investigateExec`: one investigation command on a runtime, outside any checkout.
    pub async fn investigate_exec(&self, request: InvestigateRequest<'_>) -> ExecAnswer {
        let unavailable =
            if request.credentials.is_empty() { self.investigate_unavailable(request.runtime_id) } else { self.investigate_live_unavailable(request.runtime_id) };
        if let Some(detail) = unavailable {
            return ExecAnswer::failed(detail);
        }
        let Some(conn) = self.state().live.get(request.runtime_id).map(|live| live.conn) else {
            return ExecAnswer::failed(format!("Runtime {} is not online. Reconnect it and try again.", request.runtime_id));
        };
        let seconds = (request.timeout_ms as f64 / 1000.0).round().max(1.0);
        let message = |request_id: &str| {
            let mut message = json!({ "type": "investigate.exec", "requestId": request_id, "command": request.command });
            if let Some(cwd) = request.cwd.filter(|cwd| !cwd.is_empty()) {
                message["cwd"] = json!(cwd);
            }
            message["timeoutMs"] = json!(request.timeout_ms);
            message["stream"] = json!(request.stream);
            if let Some(env) = &request.env {
                message["env"] = env.clone();
            }
            if !request.credentials.is_empty() {
                message["credentials"] = json!(request.credentials);
            }
            message
        };
        // A little longer than the worker's own limit, so its answer (with the output so far) arrives first.
        let wait = Duration::from_millis(request.timeout_ms + 15_000);
        let timeout_detail = format!("The computer did not answer within {seconds} seconds.");
        let progress = request.progress.map(|lines| -> Progress {
            Arc::new(move |line| {
                let _ = lines.send(line);
            })
        });
        let waiting = Waiting { request_id: request.request_id, progress };
        self.request_runtime_with(conn, request.runtime_id, "running an investigation command", (wait, timeout_detail), waiting, message).await
    }

    /// End a running `investigate_exec`; its result arrives with the output so far.
    pub fn stop_investigation(&self, runtime_id: &str, request_id: &str) -> bool {
        let conn = {
            let state = self.state();
            state.live.get(runtime_id).filter(|live| state.conns.get(&live.conn).is_some_and(|conn| !conn.closing)).map(|live| live.conn)
        };
        let Some(conn) = conn else { return false };
        self.send(conn, &json!({ "type": "investigate.stop", "requestId": request_id }));
        true
    }

    /// `requestRuntime`: send one request to a worker and wait for its result.
    async fn request_runtime(&self, conn: u64, runtime_id: &str, doing: &str, wait: Duration, timeout_detail: String, message: impl FnOnce(&str) -> Value) -> ExecAnswer {
        self.request_runtime_with(conn, runtime_id, doing, (wait, timeout_detail), Waiting::default(), message).await
    }

    async fn request_runtime_with(
        &self,
        conn: u64,
        runtime_id: &str,
        doing: &str,
        (wait, timeout_detail): (Duration, String),
        waiting: Waiting,
        message: impl FnOnce(&str) -> Value,
    ) -> ExecAnswer {
        let request_id = waiting.request_id.unwrap_or_else(crate::domain::ids::random_uuid);
        let (done, answer) = oneshot::channel();
        let waiter = RuntimeWaiter { runtime_id: runtime_id.to_string(), doing: doing.to_string(), done, progress: waiting.progress };
        self.state().runtime_requests.insert(request_id.clone(), waiter);
        self.send(conn, &message(&request_id));
        match tokio::time::timeout(wait, answer).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => ExecAnswer::failed(format!("The runtime disconnected while {doing}.")),
            Err(_) => {
                self.state().runtime_requests.remove(&request_id);
                ExecAnswer::failed(timeout_detail)
            }
        }
    }

    /// The waiter for this server's request a result answers, removed from the table; `None` when it is not one of them.
    fn take_waiter(&self, runtime_id: &str, message: &Value) -> Option<RuntimeWaiter> {
        let request_id = message.get("requestId").and_then(Value::as_str)?;
        let mut state = self.state();
        if state.runtime_requests.get(request_id).is_none_or(|waiter| waiter.runtime_id != runtime_id) {
            return None;
        }
        state.runtime_requests.remove(request_id)
    }

    /// A worker frame this server answers itself whichever side asked for
    /// it: a result for one of its own requests, a credential or allowance
    /// report, or `broker.token`. False when the TypeScript hub should see it.
    async fn reported(&self, conn: u64, runtime_id: &str, message: &Value) -> bool {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or_default();
        let outcome = match kind {
            "workspace.exec.result" | "sandbox.install.result" | "harness.install.result" | "models.refresh.result" => {
                let Some(waiter) = self.take_waiter(runtime_id, message) else { return false };
                // Stored before the caller hears, so a panel it refreshes at once never reads the old report.
                let stored = self.store_result(kind, runtime_id, message).await;
                let _ = waiter.done.send(ExecAnswer::of(message));
                stored
            }
            "credentials.report" | "credentials.usage" => {
                let reports = message.get("profiles").and_then(Value::as_array).cloned().unwrap_or_default();
                let stored = if kind == "credentials.report" {
                    runtime_reports::record_credential_readiness(&self.db, runtime_id, &reports).await.map_err(anyhow::Error::from)
                } else {
                    runtime_reports::record_profile_usage(&self.db, runtime_id, &reports).await
                };
                match stored {
                    Ok(()) => runtime_reports::announce(&self.db).await.map_err(anyhow::Error::from),
                    Err(err) => Err(err),
                }
            }
            "broker.token" => self.answer_broker_token(conn, runtime_id, message).await,
            _ => return false,
        };
        if let Err(err) = outcome {
            eprintln!("[server] worker {runtime_id}: {kind} failed: {err:#}");
        }
        true
    }

    /// What an install or a model refresh changed on the worker's machine; a failed write never swallows the result.
    async fn store_result(&self, kind: &str, runtime_id: &str, message: &Value) -> anyhow::Result<()> {
        let written = match kind {
            "sandbox.install.result" => match message.get("sandbox").filter(|sandbox| js::truthy(Some(sandbox))) {
                Some(sandbox) => Some(runtime_reports::record_sandbox(&self.db, runtime_id, sandbox).await),
                None => None,
            },
            "models.refresh.result" => match message.get("catalogs").and_then(Value::as_object).filter(|catalogs| !catalogs.is_empty()) {
                Some(catalogs) => Some(runtime_reports::record_model_catalogs(&self.db, runtime_id, catalogs).await),
                None => None,
            },
            "harness.install.result" => Some(Ok(())),
            _ => None,
        };
        let Some(written) = written else { return Ok(()) };
        if let Err(err) = written {
            eprintln!("[server] could not record what runtime {runtime_id} reported: {err}");
        }
        runtime_reports::announce(&self.db).await?;
        Ok(())
    }

    /// `answerBrokerToken`: a token for this approved connection to read one account's allowance, sent to this socket only.
    async fn answer_broker_token(&self, conn: u64, runtime_id: &str, message: &Value) -> anyhow::Result<()> {
        let Some(request_id) = message.get("requestId").and_then(Value::as_str).filter(|id| !id.is_empty()) else { return Ok(()) };
        let approved = self.state().live.get(runtime_id).is_some_and(|live| live.conn == conn && live.approved);
        let minted = if approved {
            let profile_id = message.get("profileId").and_then(Value::as_str).unwrap_or_default();
            Some(credential_broker::mint_usage_token(&self.db, runtime_id, profile_id).await?)
        } else {
            None
        };
        let answer = match minted {
            Some(Ok(token)) => json!({
                "type": "broker.token.result", "requestId": request_id, "ok": true, "accessToken": token.access_token,
                "accountId": Some(token.account_id).filter(|id| !id.is_empty()), "planType": token.plan_type,
            }),
            Some(Err(refusal)) => json!({ "type": "broker.token.result", "requestId": request_id, "ok": false, "error": refusal.error }),
            None => json!({ "type": "broker.token.result", "requestId": request_id, "ok": false, "error": "This runtime is not approved for subscription accounts." }),
        };
        self.send(conn, &answer);
        Ok(())
    }

    /// Hand a progress line to this server's request it belongs to; false when it is not one of them.
    fn progressed(&self, runtime_id: &str, message: &Value) -> bool {
        let Some(request_id) = message.get("requestId").and_then(Value::as_str) else { return false };
        let progress = {
            let state = self.state();
            match state.runtime_requests.get(request_id) {
                Some(waiter) if waiter.runtime_id == runtime_id => waiter.progress.clone(),
                _ => return false,
            }
        };
        if let Some(progress) = progress {
            progress(js::to_string(message.get("detail").filter(|detail| !detail.is_null())).unwrap_or_default());
        }
        true
    }

    fn fail_runtime_requests(&self, runtime_id: &str) {
        let failed: Vec<RuntimeWaiter> = {
            let mut state = self.state();
            let ids: Vec<String> = state.runtime_requests.iter().filter(|(_, waiter)| waiter.runtime_id == runtime_id).map(|(id, _)| id.clone()).collect();
            ids.iter().filter_map(|id| state.runtime_requests.remove(id)).collect()
        };
        for waiter in failed {
            let detail = format!("The runtime disconnected while {}.", waiter.doing);
            let _ = waiter.done.send(ExecAnswer::failed(detail));
        }
    }

    pub(crate) fn db(&self) -> &PgPool {
        &self.db
    }

    pub(crate) fn sources(&self) -> Vec<String> {
        self.state().sources.clone()
    }

    pub(crate) fn cursor(&self) -> usize {
        self.state().cursor
    }

    pub(crate) fn set_cursor(&self, cursor: usize) {
        self.state().cursor = cursor;
    }

    pub(crate) fn send_text(&self, conn: u64, text: String) {
        if let Some(entry) = self.state().conns.get(&conn).filter(|entry| !entry.closing) {
            let _ = entry.out.send(Out::Text(text));
        }
    }

    /// The open connections that take leases, as `(conn, runtime id, incarnation, over git)` in the order dispatch visits them.
    pub(crate) fn leasing_connections(&self) -> Vec<(u64, String, Option<String>, bool)> {
        let state = self.state();
        let mut live: Vec<(&String, &Live)> = state
            .live
            .iter()
            .filter(|(_, live)| live.takes_leases() && state.conns.get(&live.conn).is_some_and(|conn| !conn.closing))
            .collect();
        live.sort_by_key(|(_, live)| live.since);
        live.into_iter().map(|(id, live)| (live.conn, id.clone(), live.incarnation.clone(), live.mode == Some("git"))).collect()
    }

    /// Send a request over the link and wait for the TypeScript hub's answer.
    pub(crate) async fn ask(&self, mut request: Value) -> anyhow::Result<Value> {
        let id = self.next_request.fetch_add(1, Ordering::SeqCst);
        request["id"] = json!(id);
        let (done, answer) = oneshot::channel();
        {
            let mut state = self.state();
            let Some(link) = &state.link else { anyhow::bail!("the TypeScript API is not linked") };
            if link.send(request.to_string()).is_err() {
                anyhow::bail!("the TypeScript API is not linked");
            }
            state.requests.insert(id, done);
        }
        let answer = answer.await.map_err(|_| anyhow::anyhow!("the link to the TypeScript API closed"))?;
        match answer.get("error").and_then(Value::as_str) {
            Some(error) => Err(Answered(error.to_string()).into()),
            None => Ok(answer),
        }
    }

    /// Ask a service the TypeScript API still runs (`CommandService.serverCall`) and wait for what it answered.
    pub(crate) async fn call_typescript(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let answer = self.ask(json!({ "type": "call", "method": method, "params": params })).await?;
        Ok(answer.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Dispatch whenever the TypeScript hub asks for a pass (`wake`), for as long as the server runs.
    pub async fn run_dispatch(self: Arc<Self>) {
        loop {
            self.dispatch_wanted.notified().await;
            for _ in 0..dispatch::PASSES_PER_WAKE {
                match dispatch::pass(&self).await {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(_) => {
                        // A failed pass must not lose the work it was about to grant.
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        self.dispatch_wanted.notify_one();
                        break;
                    }
                }
            }
        }
    }

    /// Keep the link to the TypeScript API open, reconnecting whenever it drops.
    pub async fn run_link(self: Arc<Self>, authority: String, token: String) {
        let mut warned = false;
        loop {
            match ws::connect(&authority, LINK_PATH, &[(LINK_HEADER, &token)]).await {
                Ok(socket) => {
                    warned = false;
                    self.serve_link(socket).await;
                    eprintln!("[server] worker hub: the link to the TypeScript API closed; closing worker connections");
                    self.drop_link();
                }
                Err(err) => {
                    if !warned {
                        eprintln!("[server] worker hub: cannot link to the TypeScript API yet ({err:#}); retrying");
                        warned = true;
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn serve_link(&self, socket: Socket) {
        let (link, mut outgoing) = mpsc::unbounded_channel::<String>();
        let (mut sink, mut stream) = socket.split();
        self.state().link = Some(link);
        let writer = tokio::spawn(async move {
            while let Some(text) = outgoing.recv().await {
                if sink.send(Message::text(text)).await.is_err() {
                    break;
                }
            }
        });
        while let Some(Ok(message)) = stream.next().await {
            if let Message::Text(text) = message {
                self.on_link_frame(text.as_str()).await;
            }
        }
        writer.abort();
    }

    fn drop_link(&self) {
        self.ready.send_replace(false);
        let conns: Vec<u64> = {
            let mut state = self.state();
            state.link = None;
            state.config = None;
            state.requests.clear();
            state.conns.keys().copied().collect()
        };
        for conn in conns {
            self.close(conn, 1012, "control plane restarting");
        }
    }

    async fn on_link_frame(&self, text: &str) {
        let Ok(frame) = serde_json::from_str::<Value>(text) else { return };
        let conn = frame.get("conn").and_then(Value::as_u64).unwrap_or(0);
        match frame.get("type").and_then(Value::as_str) {
            Some("config") => {
                {
                    let mut state = self.state();
                    state.config = Some(LinkConfig { heartbeat_ms: frame.get("heartbeatMs").cloned().unwrap_or(Value::Null) });
                    state.sources = frame.get("sources").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                }
                self.ready.send_replace(true);
                self.dispatch_wanted.notify_one();
            }
            Some("wake") => self.dispatch_wanted.notify_one(),
            Some("dispatch-state" | "grant" | "git-env" | "call") => {
                let waiter = frame.get("id").and_then(Value::as_u64).and_then(|id| self.state().requests.remove(&id));
                if let Some(waiter) = waiter {
                    let _ = waiter.send(frame);
                }
            }
            Some("plugins") if !self.state().plugins_here => self.replace_plugins(frame.get("plugins").cloned().unwrap_or_else(|| json!([]))),
            Some("send") => self.send_text(conn, text_or(frame.get("text"), "")),
            Some("close") => {
                let code = frame.get("code").and_then(Value::as_u64).and_then(|code| u16::try_from(code).ok()).unwrap_or(1000);
                self.close(conn, code, frame.get("reason").and_then(Value::as_str).unwrap_or(""));
            }
            Some("push-vault") => self.push_vault().await,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_re_register_keeps_the_last_model_list_and_the_account_usage() {
        let previous = json!({
            "profileUsage": { "p": 1 },
            "harnesses": [{ "id": "codex", "models": { "status": "ok", "models": [{ "id": "a" }] } }, { "id": "claude", "models": { "status": "ok", "models": [{ "id": "b" }] } }],
        });
        let next = json!({ "adapters": ["codex"], "harnesses": [{ "id": "codex" }, { "id": "claude", "models": { "status": "error", "models": [] } }, "odd"] });
        assert_eq!(
            preserve_last_known_catalogs(&previous, &next),
            json!({
                "adapters": ["codex"],
                "harnesses": [
                    { "id": "codex", "models": { "status": "ok", "models": [{ "id": "a" }], "stale": true } },
                    { "id": "claude", "models": { "status": "error", "models": [{ "id": "b" }], "stale": true, "detail": "The model list could not be refreshed. Showing the last known list, which may be stale." } },
                    "odd",
                ],
                "profileUsage": { "p": 1 },
            })
        );
        assert_eq!(preserve_last_known_catalogs(&Value::Null, &Value::Null), json!({ "harnesses": [] }));
    }
}
