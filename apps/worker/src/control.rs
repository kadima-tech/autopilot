//! The connection to the control plane: register, take leases, answer its
//! requests, and re-register when the machine's harnesses change.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autopilot_contracts::harness::{DetectedHarness, DetectedSandbox, HarnessConfigCandidate, HarnessInstance, HarnessModelCatalog};
use autopilot_contracts::runtime_identity::RuntimeApprovalState;
use autopilot_contracts::worker::{
    CredentialsReport, HarnessInstallResult, HelloOk, Lease, ModelsRefreshResult, SandboxInstallResult, VaultDelivery, WorkerCapabilities, WorkerHello,
    WorkerToControl, WorkspaceProbe,
};
use autopilot_contracts::worker_protocol::{WorkspaceTransport, WORKER_PROTOCOL_VERSION};
use autopilot_worker_kit::openshell::{detect_openshell, sandbox_signature};
use futures::{SinkExt, StreamExt};
use indexmap::IndexMap;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use crate::catalog::attach_model_catalogs;
use crate::detect::{candidates_signature, detect_config_candidates, detect_harnesses, harness_signature, usable_adapters};
use crate::instances::{attach_usage, detect_instances, instance_signature};
use crate::state::{ActiveRun, Shared};
use crate::vault::{credential_probe_result, unseal_vault_key};
use crate::workspace::release_git_worktrees;

struct Scan {
    harnesses: Vec<DetectedHarness>,
    candidates: Vec<HarnessConfigCandidate>,
    instances: Vec<HarnessInstance>,
    sandbox: DetectedSandbox,
    catalogs: IndexMap<String, HarnessModelCatalog>,
}

impl Scan {
    fn signature(&self) -> String {
        [
            harness_signature(&self.harnesses),
            candidates_signature(&self.candidates),
            instance_signature(&self.instances),
            sandbox_signature(Some(&self.sandbox)),
        ]
        .join("\u{0}")
    }
}

/// What the worker keeps between messages.
#[derive(Default)]
struct Session {
    last_signature: Mutex<String>,
    shared_workspace: Mutex<Option<bool>>,
    sandbox_installing: AtomicBool,
    harness_installs: Mutex<HashSet<String>>,
    plugins_noted: AtomicBool,
}

fn send(shared: &Shared, message: WorkerToControl) {
    if let Ok(value) = serde_json::to_value(message) {
        shared.send(value);
    }
}

async fn scan(shared: &Shared, force: bool, model_only: Option<&str>) -> Scan {
    let (harnesses, sandbox) = tokio::join!(detect_harnesses(force), detect_openshell(force));
    let candidates = detect_config_candidates();
    let instances = attach_usage(detect_instances(&harnesses, &candidates, &shared.config.runtime_id).await).await;
    // Models are read after instances so discovery uses the same account
    // directory (and so the same credential) the harness runs with.
    let (harnesses, catalogs) = attach_model_catalogs(harnesses, &instances, force, model_only).await;
    Scan { harnesses, candidates, instances, sandbox, catalogs }
}

fn hello(shared: &Shared, scan: &Scan) -> WorkerToControl {
    // `scripted` is always available: the platform's own smoke-test double.
    let mut adapters = vec!["scripted".to_owned()];
    for adapter in usable_adapters(&scan.harnesses) {
        if crate::registry::harness(&adapter).is_some() && !adapters.contains(&adapter) {
            adapters.push(adapter);
        }
    }
    let config = &shared.config;
    let (active_runs, active_leases) = running(shared);
    WorkerToControl::Hello(Box::new(WorkerHello {
        runtime_id: config.runtime_id.clone(),
        token: config.token.clone(),
        name: shared.name.clone(),
        host: host_name(),
        os: autopilot_contracts::computers::process_platform(std::env::consts::OS),
        arch: autopilot_contracts::computers::process_arch().into(),
        machine_id: shared.machine_id.clone(),
        public_key: Some(shared.identity.public_key.clone()),
        fingerprint: Some(shared.identity.fingerprint.clone()),
        incarnation: Some(shared.incarnation.clone()),
        active_runs: Some(active_runs),
        active_leases: Some(active_leases),
        capabilities: WorkerCapabilities {
            adapters,
            models: vec![
                "scripted/deterministic".into(),
                autopilot_worker_kit::env::raw_var("OPENCODE_MODEL").unwrap_or_else(|| "opencode/big-pickle".into()),
            ],
            cwd_worktrees: true,
            max_concurrent: (config.max_concurrent > 0).then_some(config.max_concurrent),
            harnesses: Some(scan.harnesses.clone()),
            config_candidates: Some(scan.candidates.clone()),
            sandbox: Some(Some(scan.sandbox.clone())),
            instances: Some(scan.instances.clone()),
            protocol: Some(WORKER_PROTOCOL_VERSION),
            supervisor_chat: Some(true),
            voice_chat: Some(true),
            workspaces: Some(vec![WorkspaceTransport::Shared, WorkspaceTransport::Git]),
            forge_workspace: Some(true),
            checkout_on_demand: Some(true),
            investigate: Some(true),
            investigate_live: Some(true),
            credential_files: Some(true),
            desktop: Some(true),
            desktop_kinds: Some(crate::desktop::SUPPORTED_KINDS.iter().map(|kind| kind.as_str().to_owned()).collect()),
            commit: autopilot_worker_kit::env::raw_var(crate::self_update::COMMIT_ENV).filter(|commit| !commit.trim().is_empty()),
            update_note: autopilot_worker_kit::env::raw_var(crate::self_update::NOTE_ENV).filter(|note| !note.trim().is_empty()),
        },
    }))
}

/// The host name as the OS reports it.
pub fn host_name() -> String {
    autopilot_platform::machine::host_name().unwrap_or_else(|| "localhost".into())
}

async fn register(shared: &Shared, session: &Session, force: bool) {
    let scan = scan(shared, force, None).await;
    *session.last_signature.lock().unwrap_or_else(|p| p.into_inner()) = scan.signature();
    send(shared, hello(shared, &scan));
    let ready: Vec<&str> = scan.harnesses.iter().filter(|h| h.status == autopilot_contracts::harness::HarnessStatus::Ready).map(|h| h.name.as_str()).collect();
    let count = scan.instances.len();
    shared.log(&format!(
        "harnesses: {} · {count} instance{}",
        if ready.is_empty() { "none detected".to_owned() } else { ready.join(", ") },
        if count == 1 { "" } else { "s" }
    ));
}

/// Unwrap the sealed vault key and prove which profile credentials open. The
/// probe decrypts and discards; only the ready/unreadable verdict travels.
fn install_vault_key(shared: &Arc<Shared>, delivery: &VaultDelivery) {
    install_vault(shared, delivery);
    // Each configured account's allowance is read once the vault is in.
    tokio::spawn(crate::profile_usage::report(shared.clone()));
}

fn install_vault(shared: &Shared, delivery: &VaultDelivery) {
    let mut vault = shared.vault.lock().unwrap_or_else(|p| p.into_inner());
    vault.key = None;
    vault.error = None;
    shared.usage.replace(Vec::new(), delivery.broker_profiles.clone().unwrap_or_default());
    let Some(envelope) = delivery.vault_key.as_ref().and_then(Option::as_ref) else { return };
    let key = match unseal_vault_key(envelope, &shared.identity.secret_key) {
        Ok(key) => key,
        Err(err) => {
            vault.error = Some(err.to_string());
            shared.log(&format!("vault key unavailable: {err}"));
            return;
        }
    };
    let probes = delivery.credentials.clone().unwrap_or_default();
    vault.key = Some(key.clone());
    drop(vault);
    if probes.is_empty() {
        return;
    }
    let profiles: Vec<_> = probes.iter().map(|probe| credential_probe_result(&key, probe)).collect();
    // The credentials that decrypt here are the accounts whose allowance this runtime reads.
    let readable = probes.iter().zip(&profiles).filter(|(_, result)| result.ready).map(|(probe, _)| probe.clone()).collect();
    shared.usage.replace(readable, delivery.broker_profiles.clone().unwrap_or_default());
    let ready = profiles.iter().filter(|profile| profile.ready).count();
    let total = profiles.len();
    send(shared, WorkerToControl::CredentialsReport(CredentialsReport { profiles }));
    shared.log(&format!("credential readiness: {ready}/{total} profile credential{} decrypt", if total == 1 { "" } else { "s" }));
}

async fn answer_workspace_probe(shared: Arc<Shared>, session: Arc<Session>, probe_path: String) {
    let install_id = if shared.config.force_git {
        None
    } else {
        tokio::fs::read_to_string(&probe_path).await.ok().map(|id| id.trim().to_owned()).filter(|id| !id.is_empty())
    };
    let visible = install_id.is_some();
    send(&shared, WorkerToControl::WorkspaceProbe(WorkspaceProbe { install_id }));
    let mut reported = session.shared_workspace.lock().unwrap_or_else(|p| p.into_inner());
    if *reported != Some(visible) {
        *reported = Some(visible);
        if !visible {
            let data = shared.config.data_dir.display();
            shared.log(&if shared.config.force_git {
                format!("AUTOPILOT_WORKER_TRANSPORT=git: leases will run over git in {data}")
            } else {
                format!("control plane data directory ({probe_path}) is not visible here; leases will run over git in {data}")
            });
        }
    }
}

/// The run ids and the lease ids of the turns in flight, for `hello`.
fn running(shared: &Shared) -> (Vec<String>, Vec<String>) {
    let active = shared.active.lock().unwrap_or_else(|p| p.into_inner());
    let mut runs: Vec<String> = active.values().map(|run| run.run_id.clone()).collect();
    runs.sort();
    runs.dedup();
    let mut leases: Vec<String> = active.keys().cloned().collect();
    leases.sort();
    (runs, leases)
}

/// File a turn under its lease id. A newer lease of the same run (granted
/// after an outage) is a turn of its own beside the old one, not a
/// replacement for it.
fn track(shared: &Shared, lease: &Lease) -> CancellationToken {
    let cancel = CancellationToken::new();
    let run = ActiveRun { cancel: cancel.clone(), run_id: lease.run_id.clone(), workstream_id: lease.workstream_id.clone() };
    shared.active.lock().unwrap_or_else(|p| p.into_inner()).insert(lease.lease_id.clone(), run);
    shared.sleep.update(shared.active_count());
    cancel
}

/// The turn of this lease ended; any other turn of its run stays filed.
fn untrack(shared: &Shared, lease_id: &str) {
    shared.active.lock().unwrap_or_else(|p| p.into_inner()).remove(lease_id);
    shared.sleep.update(shared.active_count());
}

/// Cancel the turns `pick` selects, logging `why` for each.
fn cancel_turns(shared: &Shared, pick: impl Fn(&str, &ActiveRun) -> bool, why: &str) {
    for (lease_id, run) in shared.active.lock().unwrap_or_else(|p| p.into_inner()).iter() {
        if pick(lease_id, run) {
            shared.log(&format!("{why} {} (lease {lease_id})", run.run_id));
            run.cancel.cancel();
        }
    }
}

async fn handle_lease(shared: Arc<Shared>, lease: Lease) {
    let cancel = track(&shared, &lease);
    let lease_id = lease.lease_id.clone();
    crate::lease::run_chat_lease(shared.clone(), lease, cancel).await;
    untrack(&shared, &lease_id);
}

async fn handle_workspaces_release(shared: Arc<Shared>, ids: Vec<String>) {
    let ids: Vec<String> = ids.into_iter().filter(|id| !id.is_empty()).collect();
    if ids.is_empty() {
        return;
    }
    let busy: HashSet<String> = shared.active.lock().unwrap_or_else(|p| p.into_inner()).values().map(|run| run.workstream_id.clone()).collect();
    let released = release_git_worktrees(&shared.git, &ids, &busy).await;
    if !released.is_empty() {
        shared.log(&format!("removed the worktrees of {} finished workstream(s)", released.len()));
    }
}

/// Re-read live model catalogs at the user's request, bypassing the cache.
async fn handle_models_refresh(shared: Arc<Shared>, request_id: String, harness_id: Option<String>) {
    if request_id.is_empty() {
        return;
    }
    let scan = scan(&shared, true, harness_id.as_deref()).await;
    let catalogs = scan.catalogs;
    let ok = catalogs.values().any(|catalog| catalog.status == autopilot_contracts::harness::HarnessModelStatus::Ok);
    let detail = catalogs.is_empty().then(|| "No harness matched the refresh request.".to_owned());
    let names = catalogs.keys().cloned().collect::<Vec<_>>().join(", ");
    send(&shared, WorkerToControl::ModelsRefreshResult(ModelsRefreshResult { request_id, catalogs, ok, detail }));
    shared.log(&format!("refreshed model catalogs for {}", if names.is_empty() { "no harnesses".into() } else { names }));
}

/// Install a harness CLI, then rescan and re-register before answering, so
/// the computer already lists it when the result arrives.
async fn handle_harness_install(shared: Arc<Shared>, session: Arc<Session>, request_id: String, harness_id: String) {
    if request_id.is_empty() {
        return;
    }
    if !session.harness_installs.lock().unwrap_or_else(|p| p.into_inner()).insert(harness_id.clone()) {
        let detail = format!("{harness_id} is already being installed here.");
        send(&shared, WorkerToControl::HarnessInstallResult(HarnessInstallResult { request_id, ok: false, detail }));
        return;
    }
    shared.log(&format!("installing harness {harness_id} at the control plane's request"));
    let result = crate::install::install_harness(&harness_id).await;
    if result.ok {
        register(&shared, &session, true).await;
    }
    shared.log(&format!("harness install {harness_id}: {}", result.detail));
    send(&shared, WorkerToControl::HarnessInstallResult(HarnessInstallResult { request_id, ok: result.ok, detail: result.detail }));
    session.harness_installs.lock().unwrap_or_else(|p| p.into_inner()).remove(&harness_id);
}

/// Install OpenShell; the result carries fresh detection so the panel can
/// update before the next rescan.
async fn handle_sandbox_install(shared: Arc<Shared>, session: Arc<Session>, request_id: String) {
    if request_id.is_empty() {
        return;
    }
    if session.sandbox_installing.swap(true, Ordering::SeqCst) {
        let detail = "An OpenShell installation is already running on this runtime.".to_owned();
        send(&shared, WorkerToControl::SandboxInstallResult(SandboxInstallResult { request_id, ok: false, detail, sandbox: None }));
        return;
    }
    shared.log("installing OpenShell at the control plane's request");
    let result = crate::install::install_openshell().await;
    let sandbox = detect_openshell(false).await;
    send(
        &shared,
        WorkerToControl::SandboxInstallResult(SandboxInstallResult { request_id, ok: result.ok, detail: result.detail.clone(), sandbox: Some(Some(sandbox)) }),
    );
    shared.log(&format!("OpenShell install {}: {}", if result.ok { "finished" } else { "failed" }, result.detail));
    session.sandbox_installing.store(false, Ordering::SeqCst);
    if result.ok {
        register(&shared, &session, true).await;
    }
}

fn parse<T: serde::de::DeserializeOwned>(shared: &Shared, kind: &str, message: Value) -> Option<T> {
    match serde_json::from_value(message) {
        Ok(value) => Some(value),
        Err(err) => {
            shared.log(&format!("ignoring a malformed {kind} message: {err}"));
            None
        }
    }
}

fn text_field(message: &Value, key: &str) -> String {
    autopilot_contracts::js::to_string(message.get(key)).unwrap_or_default()
}

fn handle_message(shared: &Arc<Shared>, session: &Arc<Session>, raw: &str) {
    let Ok(message) = serde_json::from_str::<Value>(raw) else { return };
    let kind = message.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
    match kind.as_str() {
        "hello.ok" => {
            let Some(ok) = parse::<HelloOk>(shared, &kind, message) else { return };
            let protocol = if ok.protocol.unwrap_or(1) >= 2 { 2 } else { 1 };
            shared.protocol.store(protocol, Ordering::Relaxed);
            shared.log(&format!("registered as {} (worker protocol v{protocol})", ok.runtime_id));
            // A report sent while the worker was away was lost: send each project's services again.
            tokio::spawn(crate::services::report_all());
            if let Some(approval) = ok.approval.as_ref() {
                let fingerprint = approval.fingerprint.clone().unwrap_or_else(|| shared.identity.fingerprint.clone());
                shared.log(&match approval.state {
                    RuntimeApprovalState::Pending => format!(
                        "approval pending for fingerprint {fingerprint}{}; approve this runtime in the Autopilot app — it receives no leases until then",
                        if approval.key_changed { " (key changed)" } else { "" }
                    ),
                    RuntimeApprovalState::Approved => format!("approved (fingerprint {fingerprint})"),
                    RuntimeApprovalState::Rejected => {
                        // A refused (revoked) device loses its checkouts.
                        tokio::spawn(crate::workspace_vault::revoke(shared.clone()));
                        format!("the control plane refused this runtime's key (fingerprint {fingerprint})")
                    }
                    other => format!("approval state: {} (fingerprint {fingerprint})", other.as_str()),
                });
            }
            if let Some(probe) = ok.workspace_probe.clone() {
                tokio::spawn(answer_workspace_probe(shared.clone(), session.clone(), probe));
            }
            // Unwrapped before the next message is read, so a lease cannot race it.
            install_vault_key(shared, &ok.vault);
        }
        "broker.token.result" => {
            if let Some(result) = parse::<autopilot_contracts::worker::BrokerTokenResult>(shared, &kind, message) {
                shared.usage.answer(result);
            }
        }
        "workspace.exec" => {
            if let Some(request) = parse::<autopilot_contracts::worker::WorkspaceExec>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let busy = shared.active.lock().unwrap_or_else(|p| p.into_inner()).values().any(|run| run.workstream_id == request.workstream_id);
                    let request_id = request.request_id.clone();
                    let progress = |detail: &str| {
                        send(
                            &shared,
                            WorkerToControl::WorkspaceExecProgress(autopilot_contracts::worker::WorkspaceExecProgress {
                                request_id: request_id.clone(),
                                detail: detail.to_owned(),
                            }),
                        )
                    };
                    let ctx = crate::workspace_exec::ExecContext { transport: &shared.git, secret_key: &shared.identity.secret_key, busy, on_progress: &progress };
                    let result = crate::workspace_exec::handle(&request, &ctx).await;
                    send(&shared, WorkerToControl::WorkspaceExecResult(result));
                });
            }
        }
        "investigate.exec" => {
            if let Some(request) = parse::<autopilot_contracts::worker::InvestigateExec>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let request_id = request.request_id.clone();
                    let outbox = shared.clone();
                    let progress: crate::investigate::OnLine = std::sync::Arc::new(move |line: &str| {
                        send(
                            &outbox,
                            WorkerToControl::WorkspaceExecProgress(autopilot_contracts::worker::WorkspaceExecProgress {
                                request_id: request_id.clone(),
                                detail: line.to_owned(),
                            }),
                        )
                    });
                    let vault_key = shared.vault.lock().unwrap_or_else(|p| p.into_inner()).key.clone();
                    let result = crate::investigate::handle(&request, vault_key.as_deref(), progress).await;
                    send(&shared, WorkerToControl::WorkspaceExecResult(result));
                });
            }
        }
        "desktop.exec" => {
            if let Some(request) = parse::<autopilot_contracts::worker::DesktopExec>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let result = crate::desktop::handle(&request).await;
                    send(&shared, WorkerToControl::WorkspaceExecResult(result));
                });
            }
        }
        "credential.file.write" => {
            if let Some(request) = parse::<autopilot_contracts::worker::CredentialFileWrite>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let result = crate::credential_files::handle(&shared, &request).await;
                    send(&shared, WorkerToControl::WorkspaceExecResult(result));
                });
            }
        }
        "desktops.release" => {
            if let Some(request) = parse::<autopilot_contracts::worker::DesktopsRelease>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    for name in crate::desktop::release_workstreams(&request.workstream_ids).await {
                        shared.log(&format!("deleted the kept virtual desktop {name} of a finished workstream"));
                    }
                });
            }
        }
        "investigate.stop" => {
            if let Some(request) = parse::<autopilot_contracts::worker::InvestigateStop>(shared, &kind, message) {
                crate::investigate::stop(&request.request_id);
            }
        }
        "vault.update" => {
            // An account's allowance is read again: its credential may be new.
            shared.usage.forget();
            // A lease already in flight keeps the credential it decrypted.
            if let Some(update) = parse::<autopilot_contracts::worker::VaultUpdate>(shared, &kind, message) {
                install_vault_key(shared, &update.vault);
            }
        }
        "plugins.update" => {
            if !session.plugins_noted.swap(true, Ordering::Relaxed) && message.get("plugins").and_then(Value::as_array).is_some_and(|p| !p.is_empty()) {
                shared.log("installed plugins with worker code are not loaded: this worker's harnesses are built in");
            }
        }
        "lease" => {
            if let Some(lease) = parse::<Lease>(shared, &kind, message) {
                if shared.is_stopping() {
                    // Sent before the control plane saw the socket close; the
                    // lease ends by the control plane's own recovery rules.
                    shared.log(&format!("not starting {}: this worker is stopping", lease.run_id));
                    return;
                }
                tokio::spawn(handle_lease(shared.clone(), lease));
            }
        }
        "sandbox.install" => {
            tokio::spawn(handle_sandbox_install(shared.clone(), session.clone(), text_field(&message, "requestId")));
        }
        "harness.install" => {
            tokio::spawn(handle_harness_install(shared.clone(), session.clone(), text_field(&message, "requestId"), text_field(&message, "harnessId")));
        }
        "models.refresh" => {
            let harness_id = message.get("harnessId").and_then(Value::as_str).map(str::to_owned);
            tokio::spawn(handle_models_refresh(shared.clone(), text_field(&message, "requestId"), harness_id));
        }
        "workspaces.release" => {
            let ids = message.get("workstreamIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            tokio::spawn(handle_workspaces_release(shared.clone(), ids));
        }
        "services.release" => {
            // Finished workstreams: their assignments in the project's services go, and the containers of their own.
            if let Some(request) = parse::<autopilot_contracts::worker::ServicesRelease>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    for note in crate::services::release_workstreams(&request.workstream_ids).await {
                        shared.log(&note);
                    }
                });
            }
        }
        "cancel" => {
            let run_id = text_field(&message, "runId");
            // `keepWork` is not read: a stopped turn always keeps its work.
            cancel_turns(shared, |_, run| run.run_id == run_id, "cancel requested for");
        }
        "error" => {
            let text = text_field(&message, "message");
            shared.log(&format!("control plane error: {text}"));
            if let Some(run_id) = text.split("stale lease epoch for run ").nth(1).and_then(|rest| rest.split_whitespace().next()) {
                // Only the refused lease's turn is abandoned: a newer lease of
                // the same run may be running here too. A control plane that
                // does not name the lease leaves only the run to go by.
                let lease_id = message.get("leaseId").and_then(Value::as_str);
                let why = "abandoning a stale lease of";
                match lease_id {
                    Some(lease_id) => cancel_turns(shared, |id, run| id == lease_id && run.run_id == run_id, why),
                    None => cancel_turns(shared, |_, run| run.run_id == run_id, why),
                }
            }
        }
        _ => {}
    }
}

/// How long to wait before reconnecting, by how the last connection ended.
const RECONNECT: Duration = Duration::from_secs(2);
/// The control plane refused this process because another one holds its
/// runtime id (close code 4009). Retrying every 2s would only add noise.
const RECONNECT_DUPLICATE: Duration = Duration::from_secs(60);
const DUPLICATE_RUNTIME_CLOSE: u16 = 4009;

/// How long a closing socket may take to flush and say goodbye.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);

/// One connection, until it drops or the worker begins stopping. Returns how
/// long to wait before the next one; `None` when the worker is stopping.
async fn connect_once(shared: &Arc<Shared>, session: &Arc<Session>) -> Option<Duration> {
    let url = &shared.config.control_url;
    shared.log(&format!("connecting to {url}"));
    let connected = tokio::select! {
        connected = tokio_tungstenite::connect_async(url.as_str()) => connected,
        _ = shared.stopped() => return None,
    };
    let socket = match connected {
        Ok((socket, _)) => socket,
        Err(err) => {
            shared.log(&format!("socket error: {err}"));
            return Some(RECONNECT);
        }
    };
    shared.log("connected");
    let (mut write, mut read) = socket.split();
    let (outbox, mut queued) = mpsc::unbounded_channel::<String>();
    shared.set_outbox(Some(outbox));
    let mut writer = tokio::spawn(async move {
        while let Some(text) = queued.recv().await {
            if write.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
        // The outbox was dropped: say goodbye so the control plane drops this
        // runtime now instead of when the TCP connection times out.
        let _ = write.close().await;
    });
    {
        let (shared, session) = (shared.clone(), session.clone());
        tokio::spawn(async move { register(&shared, &session, false).await });
    }
    let mut retry = Some(RECONNECT);
    loop {
        let frame = tokio::select! {
            frame = read.next() => frame,
            _ = shared.stopped() => {
                shared.log("stopping: closing the connection so the control plane leases nothing more here");
                retry = None;
                break;
            }
        };
        let Some(frame) = frame else { break };
        match frame {
            Ok(Message::Text(text)) => handle_message(shared, session, text.as_str()),
            Ok(Message::Close(frame)) => {
                if frame.is_some_and(|frame| u16::from(frame.code) == DUPLICATE_RUNTIME_CLOSE) {
                    shared.log(&format!(
                        "another worker process is connected as {}; give this one its own RUNTIME_ID. Retrying in {}s",
                        shared.config.runtime_id,
                        RECONNECT_DUPLICATE.as_secs()
                    ));
                    retry = Some(RECONNECT_DUPLICATE);
                }
                break;
            }
            Ok(_) => {}
            Err(err) => {
                shared.log(&format!("socket error: {err}"));
                break;
            }
        }
    }
    shared.set_outbox(None);
    if retry.is_none() {
        // Dropping the outbox lets the writer send what is queued, then the close frame.
        if tokio::time::timeout(CLOSE_LIMIT, &mut writer).await.is_err() {
            writer.abort();
        }
    } else {
        writer.abort();
    }
    retry
}

/// Re-probe periodically so a harness installed while the runtime is up joins
/// without a restart; re-register only when something changed.
async fn rescan(shared: Arc<Shared>, session: Arc<Session>) {
    let mut ticker = tokio::time::interval(Duration::from_millis(crate::config::HARNESS_RESCAN_MS));
    ticker.tick().await;
    loop {
        ticker.tick().await;
        if !shared.connected() {
            continue;
        }
        tokio::spawn(crate::profile_usage::report(shared.clone()));
        let scan = scan(&shared, true, None).await;
        let signature = scan.signature();
        {
            let mut last = session.last_signature.lock().unwrap_or_else(|p| p.into_inner());
            if *last == signature {
                continue;
            }
            *last = signature;
        }
        shared.log("harness, usage or sandbox changed; re-registering");
        send(&shared, hello(&shared, &scan));
    }
}

/// Stay connected until the worker begins stopping; then the connection
/// closes and is not opened again.
pub async fn run(shared: Arc<Shared>) {
    let session = Arc::new(Session::default());
    let rescans = tokio::spawn(rescan(shared.clone(), session.clone()));
    while let Some(retry) = connect_once(&shared, &session).await {
        if retry == RECONNECT {
            shared.log("disconnected, retrying in 2s");
        }
        tokio::select! {
            _ = tokio::time::sleep(retry) => {}
            _ = shared.stopped() => break,
        }
    }
    rescans.abort();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::net::TcpListener;

    const WAIT: Duration = Duration::from_secs(10);

    async fn listener() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/api/worker", listener.local_addr().unwrap());
        (listener, url)
    }

    #[tokio::test]
    async fn a_stopping_worker_closes_its_connection_at_once_and_does_not_reconnect() {
        let root = tempfile::tempdir().unwrap();
        let (listener, url) = listener().await;
        let shared = Arc::new(crate::state::test_shared(root.path().join("data"), &url));
        let running = tokio::spawn(run(shared.clone()));

        let (stream, _) = tokio::time::timeout(WAIT, listener.accept()).await.expect("the worker did not connect").unwrap();
        let mut control = tokio_tungstenite::accept_async(stream).await.unwrap();
        while !shared.connected() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // A run in flight is not waited for: the connection goes first.
        shared.active.lock().unwrap().insert("run_busy".into(), ActiveRun { cancel: CancellationToken::new(), run_id: "run_busy".into(), workstream_id: "ws_1".into() });
        shared.begin_stopping();
        let closed = tokio::time::timeout(WAIT, async {
            loop {
                match control.next().await {
                    None | Some(Ok(Message::Close(_))) | Some(Err(_)) => return,
                    Some(Ok(_)) => {}
                }
            }
        })
        .await;
        assert!(closed.is_ok(), "the control plane still holds the stopping worker's connection");
        tokio::time::timeout(WAIT, running).await.expect("the connection loop kept running").unwrap();
        assert!(!shared.connected());
        assert!(tokio::time::timeout(Duration::from_secs(3), listener.accept()).await.is_err(), "the stopping worker connected again");
    }

    #[tokio::test]
    async fn a_worker_that_stops_while_disconnected_does_not_connect_again() {
        let root = tempfile::tempdir().unwrap();
        // Nothing listens: every attempt fails and is retried.
        let (listener, url) = listener().await;
        drop(listener);
        let shared = Arc::new(crate::state::test_shared(root.path().join("data"), &url));
        let running = tokio::spawn(run(shared.clone()));
        tokio::time::sleep(Duration::from_millis(200)).await;
        shared.begin_stopping();
        tokio::time::timeout(WAIT, running).await.expect("the worker kept retrying after it began stopping").unwrap();
    }

    #[tokio::test]
    async fn a_lease_that_arrives_while_stopping_is_not_started() {
        let root = tempfile::tempdir().unwrap();
        let shared = Arc::new(crate::state::test_shared(root.path().join("data"), "ws://127.0.0.1:1/api/worker"));
        let session = Arc::new(Session::default());
        let lease = json!({
            "type": "lease",
            "leaseId": "lease_run_1", "epoch": 1, "runId": "run_1", "workstreamId": "ws_1", "adapter": "scripted", "model": "default",
            "task": { "title": "Add the feature", "objective": "Do it", "risk": "low" },
            "profile": null,
            "workspace": { "path": "", "transport": "git", "branch": "ws/feature", "baseRef": "ws/feature", "baseBranch": "main", "repoPath": "" }
        });
        serde_json::from_value::<Lease>(lease.clone()).expect("the test lease must be one the worker would take");

        assert!(shared.begin_stopping());
        handle_message(&shared, &session, &lease.to_string());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(shared.active_count(), 0, "a stopping worker started a lease");
        assert!(!shared.begin_stopping(), "a second stop must not run the shutdown again");
    }

    fn lease(lease_id: &str, epoch: i64, run_id: &str) -> Lease {
        serde_json::from_value(json!({
            "leaseId": lease_id, "epoch": epoch, "runId": run_id, "workstreamId": "ws_1", "adapter": "scripted", "model": "default",
            "task": { "title": "Add the feature", "objective": "Do it", "risk": "low" },
            "profile": null,
            "workspace": { "path": "", "transport": "git", "branch": "ws/feature", "baseRef": "ws/feature", "baseBranch": "main", "repoPath": "" }
        }))
        .unwrap()
    }

    fn worker() -> (tempfile::TempDir, Arc<Shared>, Arc<Session>) {
        let root = tempfile::tempdir().unwrap();
        let (shared, _outbox) = Shared::for_test(root.path().join("data"));
        (root, Arc::new(shared), Arc::new(Session::default()))
    }

    /// The pilot's trace (`verification/leases/traces/finding-stale-cancels-new-turn.txt`):
    /// the worker runs the turn of lease 1; its socket stays down for over
    /// 60 s, so lease 1 lapses; on reconnect the run is granted again to the
    /// same worker as lease 2 while the old turn is still running. The old
    /// turn's next heartbeat is stale, and the control plane says so.
    #[test]
    fn a_stale_error_for_the_old_turn_leaves_the_newer_turn_of_the_run_running() {
        let (_root, shared, session) = worker();
        let old = track(&shared, &lease("lease_1", 1, "run_1"));
        let new = track(&shared, &lease("lease_2", 2, "run_1"));

        let stale = json!({ "type": "error", "message": "stale lease epoch for run run_1", "runId": "run_1", "leaseId": "lease_1", "epoch": 1 });
        handle_message(&shared, &session, &stale.to_string());

        assert!(old.is_cancelled(), "the old turn is abandoned");
        assert!(!new.is_cancelled(), "the newer turn of the same run was cancelled by the old turn's stale error");

        // The old turn ends; the newer one is still filed, so a later stale
        // error for it, a user's cancel and the next hello still find it.
        untrack(&shared, "lease_1");
        assert_eq!(running(&shared), (vec!["run_1".to_owned()], vec!["lease_2".to_owned()]));
        let stale = json!({ "type": "error", "message": "stale lease epoch for run run_1", "runId": "run_1", "leaseId": "lease_2", "epoch": 2 });
        handle_message(&shared, &session, &stale.to_string());
        assert!(new.is_cancelled(), "a stale error for the newer lease abandons it");
    }

    #[test]
    fn hello_lists_each_turn_by_lease_and_each_run_once() {
        let (_root, shared, _session) = worker();
        track(&shared, &lease("lease_1", 1, "run_1"));
        track(&shared, &lease("lease_2", 2, "run_1"));
        track(&shared, &lease("lease_9", 1, "run_9"));
        assert_eq!(running(&shared), (vec!["run_1".to_owned(), "run_9".to_owned()], vec!["lease_1".to_owned(), "lease_2".to_owned(), "lease_9".to_owned()]));
    }

    /// A control plane that does not name the lease leaves only the run to go by.
    #[test]
    fn a_stale_error_without_a_lease_abandons_the_run_and_spares_others() {
        let (_root, shared, session) = worker();
        let mine = track(&shared, &lease("lease_1", 1, "run_1"));
        let other = track(&shared, &lease("lease_9", 1, "run_9"));
        handle_message(&shared, &session, &json!({ "type": "error", "message": "stale lease epoch for run run_1" }).to_string());
        assert!(mine.is_cancelled());
        assert!(!other.is_cancelled());
    }

    #[test]
    fn a_cancel_stops_every_turn_of_its_run() {
        let (_root, shared, session) = worker();
        let old = track(&shared, &lease("lease_1", 1, "run_1"));
        let new = track(&shared, &lease("lease_2", 2, "run_1"));
        let other = track(&shared, &lease("lease_9", 1, "run_9"));
        handle_message(&shared, &session, &json!({ "type": "cancel", "runId": "run_1" }).to_string());
        assert!(old.is_cancelled() && new.is_cancelled());
        assert!(!other.is_cancelled());
    }
}
