use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autopilot_contracts::devices::HostDriver;
use autopilot_contracts::harness::{DetectedHarness, HarnessConfigCandidate, HarnessInstance, HarnessModelCatalog};
use autopilot_contracts::made_devices::{DevicesMade, Driver};
use autopilot_contracts::project_services::DockerCheck;
use autopilot_contracts::runtime_identity::RuntimeApprovalState;
use autopilot_contracts::worker::{
    CompleteOk, CredentialsReport, HarnessInstallResult, HelloOk, Lease, ModelsRefreshResult, VaultDelivery, WorkerCapabilities, WorkerHello,
    WorkerToControl, WorkspaceProbe,
};
use autopilot_contracts::worker_protocol::{WorkspaceTransport, WORKER_PROTOCOL_VERSION};
use autopilot_worker_kit::probes::{probed, Probed};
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
    docker: DockerCheck,
    drivers: Vec<HostDriver>,
    probed: Probed,
    catalogs: IndexMap<String, HarnessModelCatalog>,
}

impl Scan {
    fn signature(&self) -> String {
        [
            harness_signature(&self.harnesses),
            candidates_signature(&self.candidates),
            instance_signature(&self.instances),
            crate::services::check::signature(&self.docker),
            format!("{:?}", self.drivers),
            format!("{:?}", self.probed),
        ]
        .join("\u{0}")
    }
}

#[derive(Default)]
struct Session {
    last_signature: Mutex<String>,
    shared_workspace: Mutex<Option<bool>>,
    harness_installs: Mutex<HashSet<String>>,
    plugins_noted: AtomicBool,
}

pub fn send(shared: &Shared, message: WorkerToControl) {
    if let Ok(value) = serde_json::to_value(message) {
        shared.send(value);
    }
}

async fn scan(shared: &Shared, force: bool, model_only: Option<&str>) -> Scan {
    let (harnesses, docker, drivers, probed) = tokio::join!(detect_harnesses(force), crate::services::check::check(), crate::desktop::drivers(), probed());
    let candidates = detect_config_candidates();
    let instances = attach_usage(detect_instances(&harnesses, &candidates, &shared.config.runtime_id).await).await;
    let (harnesses, catalogs) = attach_model_catalogs(harnesses, &instances, force, model_only).await;
    Scan { harnesses, candidates, instances, docker, drivers, probed, catalogs }
}

fn hello(shared: &Shared, scan: &Scan) -> WorkerToControl {
    let mut adapters = vec!["scripted".to_owned()];
    for adapter in usable_adapters(&scan.harnesses) {
        if crate::registry::harness(&adapter).is_some() && !adapters.contains(&adapter) {
            adapters.push(adapter);
        }
    }
    let config = &shared.config;
    let (active_runs, active_leases) = running(shared);
    WorkerToControl::Hello(Box::new(WorkerHello {
        ticket: config.ticket.clone(),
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
        facts: Some(scan.probed.facts.clone()),
        drivers: Some(scan.drivers.clone()),
        capabilities: WorkerCapabilities {
            makes_devices: shared.host.is_none().then_some(true),
            device_services: shared.host.is_none().then_some(true),
            device_drivers: shared.host.is_none().then(|| Driver::ALL.map(|driver| driver.as_str().to_owned()).to_vec()),
            adapters,
            models: vec![
                "scripted/deterministic".into(),
                autopilot_worker_kit::env::raw_var("OPENCODE_MODEL").unwrap_or_else(|| "opencode/big-pickle".into()),
            ],
            cwd_worktrees: true,
            max_concurrent: (config.max_concurrent > 0).then_some(config.max_concurrent),
            harnesses: Some(scan.harnesses.clone()),
            config_candidates: Some(scan.candidates.clone()),
            instances: Some(scan.instances.clone()),
            protocol: Some(WORKER_PROTOCOL_VERSION),
            supervisor_chat: Some(true),
            voice_chat: Some(true),
            workspaces: Some(vec![WorkspaceTransport::Shared, WorkspaceTransport::Git]),
            forge_workspace: Some(true),
            checkout_on_demand: Some(true),
            investigate: Some(true),
            investigate_live: Some(true),
            env_switch: Some(true),
            reach: Some(true),
            credential_files: Some(true),
            desktop: Some(true),
            desktop_kinds: Some(crate::desktop::startable_kinds(&scan.drivers)),
            docker: Some(scan.docker.clone()),
            commit: autopilot_worker_kit::env::raw_var(crate::self_update::COMMIT_ENV).filter(|commit| !commit.trim().is_empty()),
            update_note: autopilot_worker_kit::env::raw_var(crate::self_update::NOTE_ENV).filter(|note| !note.trim().is_empty()),
        },
    }))
}

pub fn host_name() -> String {
    autopilot_platform::machine::host_name().unwrap_or_else(|| "localhost".into())
}

async fn register(shared: &Shared, session: &Session, force: bool) {
    let scan = scan(shared, force, None).await;
    *session.last_signature.lock().unwrap_or_else(|p| p.into_inner()) = scan.signature();
    send(shared, hello(shared, &scan));
    let ready: Vec<&str> = scan.harnesses.iter().filter(|h| h.status == autopilot_contracts::harness::HarnessStatus::Ready).map(|h| h.name.as_str()).collect();
    shared.log(&autopilot_contracts::project_services::docker_line(&scan.docker.readiness()));
    let count = scan.instances.len();
    shared.log(&format!(
        "harnesses: {} · {count} instance{}",
        if ready.is_empty() { "none detected".to_owned() } else { ready.join(", ") },
        if count == 1 { "" } else { "s" }
    ));
}

fn install_vault_key(shared: &Arc<Shared>, delivery: &VaultDelivery) {
    install_vault(shared, delivery);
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

fn running(shared: &Shared) -> (Vec<String>, Vec<String>) {
    let mut turns = shared.completions.turns();
    turns.extend(shared.active.lock().unwrap_or_else(|p| p.into_inner()).iter().map(|(lease_id, run)| (lease_id.clone(), run.run_id.clone())));
    let (mut leases, mut runs): (Vec<String>, Vec<String>) = turns.into_iter().unzip();
    for ids in [&mut leases, &mut runs] {
        ids.sort();
        ids.dedup();
    }
    (runs, leases)
}

fn track(shared: &Shared, lease: &Lease) -> CancellationToken {
    let cancel = CancellationToken::new();
    let run = ActiveRun { cancel: cancel.clone(), run_id: lease.run_id.clone(), workstream_id: lease.workstream_id.clone() };
    shared.active.lock().unwrap_or_else(|p| p.into_inner()).insert(lease.lease_id.clone(), run);
    shared.stay_awake();
    cancel
}

fn untrack(shared: &Shared, lease_id: &str) {
    shared.active.lock().unwrap_or_else(|p| p.into_inner()).remove(lease_id);
    shared.stay_awake();
}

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

async fn install_toolbelt(shared: Arc<Shared>, toolbelt: autopilot_contracts::worker::Toolbelt) {
    let config = autopilot_worker_kit::tools::ap::DeviceConfig { url: toolbelt.url, token: toolbelt.token };
    match autopilot_worker_kit::tools::ap::write_device_toolbelt(&shared.config.data_dir.join("bin"), &config).await {
        // A device that a computer made is nobody's own computer, so nobody has to ask for this there.
        Ok(command) if shared.host.is_some() => match crate::ap_setup::install_command(&command) {
            Ok((command, said)) => shared.log(&format!("ap is ready at {}. {said}", command.display())),
            Err(err) => shared.log(&format!("could not put ap on the PATH: {err:#}")),
        },
        Ok(command) => shared.log(&format!("ap is ready at {}; run `{} setup` once to have it in your terminal and your harnesses", command.display(), command.display())),
        Err(err) => shared.log(&format!("could not write the ap command: {err}")),
    }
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
            shared.completions.send_all(shared);
            tokio::spawn(crate::services::report_all());
            send(shared, shared.phones.report());
            if let Some(approval) = ok.approval.as_ref() {
                let fingerprint = approval.fingerprint.clone().unwrap_or_else(|| shared.identity.fingerprint.clone());
                shared.log(&match approval.state {
                    RuntimeApprovalState::Pending => format!(
                        "approval pending for fingerprint {fingerprint}{}; approve this runtime in the Autopilot app — it receives no leases until then",
                        if approval.key_changed { " (key changed)" } else { "" }
                    ),
                    RuntimeApprovalState::Approved => format!("approved (fingerprint {fingerprint})"),
                    RuntimeApprovalState::Rejected => {
                        tokio::spawn(crate::workspace_vault::revoke(shared.clone()));
                        shared.devices.want(DevicesMade { devices: Vec::new() });
                        format!("the control plane refused this runtime's key (fingerprint {fingerprint})")
                    }
                    other => format!("approval state: {} (fingerprint {fingerprint})", other.as_str()),
                });
            }
            if let Some(probe) = ok.workspace_probe.clone() {
                tokio::spawn(answer_workspace_probe(shared.clone(), session.clone(), probe));
            }
            install_vault_key(shared, &ok.vault);
            if let Some(toolbelt) = ok.toolbelt {
                tokio::spawn(install_toolbelt(shared.clone(), toolbelt));
            }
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
        "phones.holds" => {
            if let Some(orders) = parse::<autopilot_contracts::phones::PhonesHolds>(shared, &kind, message) {
                crate::phones::follow(shared, orders);
            }
        }
        "phone.exec" => {
            if let Some(request) = parse::<autopilot_contracts::phones::PhoneExec>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let result = crate::phones::handle(shared.clone(), request).await;
                    send(&shared, WorkerToControl::WorkspaceExecResult(result));
                });
            }
        }
        "device.link" => {
            if let Some(request) = parse::<autopilot_contracts::reach::DeviceLink>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let result = crate::reach::handle(&shared, request).await;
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
        "run.handoff" => {
            if let Some(request) = parse::<autopilot_contracts::handoff::RunHandoff>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let result = crate::handoff::agree(&shared, request).await;
                    send(&shared, WorkerToControl::WorkspaceExecResult(result));
                });
            }
        }
        "devices.made" => {
            if let Some(list) = parse::<DevicesMade>(shared, &kind, message) {
                shared.devices.want(list);
            }
        }
        "device.rescue" => {
            if let Some(request) = parse::<autopilot_contracts::made_devices::DeviceRescue>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let result = crate::handoff::rescue(&shared, request).await;
                    send(&shared, WorkerToControl::WorkspaceExecResult(result));
                });
            }
        }
        "investigate.stop" => {
            if let Some(request) = parse::<autopilot_contracts::worker::InvestigateStop>(shared, &kind, message) {
                crate::investigate::stop(&request.request_id);
            }
        }
        "vault.update" => {
            shared.usage.forget();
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
                    shared.log(&format!("not starting {}: this worker is stopping", lease.run_id));
                    return;
                }
                tokio::spawn(handle_lease(shared.clone(), lease));
            }
        }
        "harness.install" => {
            tokio::spawn(handle_harness_install(shared.clone(), session.clone(), text_field(&message, "requestId"), text_field(&message, "harnessId")));
        }
        "models.refresh" => {
            let harness_id = message.get("harnessId").and_then(Value::as_str).map(str::to_owned);
            tokio::spawn(handle_models_refresh(shared.clone(), text_field(&message, "requestId"), harness_id));
        }
        // A made device goes as a whole, after its work is saved.
        "workspaces.release" if shared.host.is_some() => {}
        "workspaces.release" => {
            let ids = message.get("workstreamIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            tokio::spawn(handle_workspaces_release(shared.clone(), ids));
        }
        "services.release" => {
            if let Some(request) = parse::<autopilot_contracts::worker::ServicesRelease>(shared, &kind, message) {
                let shared = shared.clone();
                tokio::spawn(async move {
                    for note in crate::services::release_workstreams(&request.workstream_ids).await {
                        shared.log(&note);
                    }
                });
            }
        }
        "complete.ok" => {
            if let Some(ok) = parse::<CompleteOk>(shared, &kind, message) {
                shared.completions.settle(&ok.run_id, Some(&ok.lease_id));
            }
        }
        "cancel" => {
            let run_id = text_field(&message, "runId");
            cancel_turns(shared, |_, run| run.run_id == run_id, "cancel requested for");
        }
        "error" => {
            let text = text_field(&message, "message");
            shared.log(&format!("control plane error: {text}"));
            if let Some(run_id) = text.split("stale lease epoch for run ").nth(1).and_then(|rest| rest.split_whitespace().next()) {
                let lease_id = message.get("leaseId").and_then(Value::as_str);
                shared.completions.settle(run_id, lease_id);
                let why = "abandoning a stale lease of";
                match lease_id {
                    Some(lease_id) => cancel_turns(shared, |id, run| id == lease_id && run.run_id == run_id && !crate::handoff::sending(shared, id), why),
                    None => cancel_turns(shared, |id, run| run.run_id == run_id && !crate::handoff::sending(shared, id), why),
                }
            }
        }
        _ => {}
    }
}

const RECONNECT: Duration = Duration::from_secs(2);
const RECONNECT_DUPLICATE: Duration = Duration::from_secs(60);
const DUPLICATE_RUNTIME_CLOSE: u16 = 4009;
const RECONNECT_SUSPENDED: Duration = Duration::from_secs(5);
const SUSPENDED_CLOSE: u16 = 4005;

const CLOSE_LIMIT: Duration = Duration::from_secs(2);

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
    shared.devices.forget();
    let (mut write, mut read) = socket.split();
    let (outbox, mut queued) = mpsc::unbounded_channel::<String>();
    shared.set_outbox(Some(outbox));
    let mut writer = tokio::spawn(async move {
        while let Some(text) = queued.recv().await {
            if write.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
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
                let code = frame.map(|frame| u16::from(frame.code));
                if code == Some(SUSPENDED_CLOSE) {
                    shared.log("suspended until it is needed");
                    retry = Some(RECONNECT_SUSPENDED);
                }
                if code == Some(DUPLICATE_RUNTIME_CLOSE) {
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
        if tokio::time::timeout(CLOSE_LIMIT, &mut writer).await.is_err() {
            writer.abort();
        }
    } else {
        writer.abort();
    }
    retry
}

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
        shared.log("what this computer has changed or was measured again; re-registering");
        send(&shared, hello(&shared, &scan));
    }
}

pub async fn run(shared: Arc<Shared>) {
    let session = Arc::new(Session::default());
    let rescans = tokio::spawn(rescan(shared.clone(), session.clone()));
    let repeats = tokio::spawn(crate::completions::repeat(shared.clone()));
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
    repeats.abort();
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
    async fn saying_hello_again_does_not_forget_the_devices_that_are_wanted() {
        let dir = tempfile::tempdir().unwrap();
        let (shared, _outbox) = Shared::for_test(dir.path().into());
        let (shared, session) = (Arc::new(shared), Arc::new(Session::default()));
        handle_message(&shared, &session, r#"{"type":"devices.made","devices":[]}"#);
        handle_message(&shared, &session, r#"{"type":"hello.ok","runtimeId":"rt_test"}"#);
        assert_eq!(shared.devices.wanted(), Some(Vec::new()), "the control plane tells it once for each connection");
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
        let shared = Arc::new(crate::state::test_shared(root.path().join("data"), "ws://127.0.0.1:1/api/worker"));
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

    #[test]
    fn a_stale_error_for_the_old_turn_leaves_the_newer_turn_of_the_run_running() {
        let (_root, shared, session) = worker();
        let old = track(&shared, &lease("lease_1", 1, "run_1"));
        let new = track(&shared, &lease("lease_2", 2, "run_1"));

        let stale = json!({ "type": "error", "message": "stale lease epoch for run run_1", "runId": "run_1", "leaseId": "lease_1", "epoch": 1 });
        handle_message(&shared, &session, &stale.to_string());

        assert!(old.is_cancelled(), "the old turn is abandoned");
        assert!(!new.is_cancelled(), "the newer turn of the same run was cancelled by the old turn's stale error");

        untrack(&shared, "lease_1");
        assert_eq!(running(&shared), (vec!["run_1".to_owned()], vec!["lease_2".to_owned()]));
        let stale = json!({ "type": "error", "message": "stale lease epoch for run run_1", "runId": "run_1", "leaseId": "lease_2", "epoch": 2 });
        handle_message(&shared, &session, &stale.to_string());
        assert!(new.is_cancelled(), "a stale error for the newer lease abandons it");
    }

    fn completes(outbox: &mut mpsc::UnboundedReceiver<String>) -> Vec<Value> {
        std::iter::from_fn(|| outbox.try_recv().ok()).map(|raw| serde_json::from_str::<Value>(&raw).unwrap()).filter(|frame| frame["type"] == "complete").collect()
    }

    fn reconnect(shared: &Arc<Shared>) -> mpsc::UnboundedReceiver<String> {
        let (sender, outbox) = mpsc::unbounded_channel();
        shared.set_outbox(Some(sender));
        outbox
    }

    const REGISTERED: &str = r#"{"type":"hello.ok","runtimeId":"rt_test","heartbeatMs":5000,"protocol":2}"#;

    #[tokio::test]
    async fn a_turn_that_ends_while_disconnected_is_reported_until_the_control_plane_confirms_it() {
        let (_root, shared, session) = worker();
        handle_message(&shared, &session, REGISTERED);
        shared.set_outbox(None);
        let unknown = Lease { adapter: "none".into(), ..lease("lease_1", 7, "run_1") };
        handle_lease(shared.clone(), unknown).await;
        assert_eq!(shared.active_count(), 0, "the turn is over");
        assert_eq!(running(&shared), (vec!["run_1".to_owned()], vec!["lease_1".to_owned()]), "its lease is still wanted, so the hello lists it");

        for attempt in ["the first connection", "a second one, because the first broke before the answer"] {
            let mut outbox = reconnect(&shared);
            handle_message(&shared, &session, REGISTERED);
            let sent = completes(&mut outbox);
            assert_eq!(sent.len(), 1, "{attempt}: {sent:?}");
            assert_eq!((&sent[0]["runId"], &sent[0]["leaseId"], &sent[0]["epoch"], &sent[0]["status"]), (&json!("run_1"), &json!("lease_1"), &json!(7), &json!("failed")));
        }

        handle_message(&shared, &session, r#"{"type":"complete.ok","runId":"run_1","leaseId":"lease_1","epoch":7}"#);
        let mut outbox = reconnect(&shared);
        handle_message(&shared, &session, REGISTERED);
        assert!(completes(&mut outbox).is_empty(), "a confirmed completion is not sent again");
        assert_eq!(running(&shared), (Vec::new(), Vec::new()));
    }

    #[test]
    fn hello_lists_each_turn_by_lease_and_each_run_once() {
        let (_root, shared, _session) = worker();
        track(&shared, &lease("lease_1", 1, "run_1"));
        track(&shared, &lease("lease_2", 2, "run_1"));
        track(&shared, &lease("lease_9", 1, "run_9"));
        assert_eq!(running(&shared), (vec!["run_1".to_owned(), "run_9".to_owned()], vec!["lease_1".to_owned(), "lease_2".to_owned(), "lease_9".to_owned()]));
    }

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
