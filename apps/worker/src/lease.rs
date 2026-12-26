use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use autopilot_contracts::chat::{ChatSession, ChatWorkspace};
use autopilot_contracts::domain::PushRefusalKind;
use autopilot_contracts::events::cap_event_payload;
use autopilot_contracts::git_access::{open_forge_git_access, ForgeGitAccess};
use autopilot_contracts::planning::{wrap_planning_context, PLANNING_CONTEXT_MAX_LINE_LENGTH};
use autopilot_contracts::project_vault::LeaseProjectFile;
use autopilot_contracts::prompt_parts::{compose_prompt, ComposedPrompt, PluginToolUsage, PromptContext, PromptTask, PromptTools, PromptWorkspace};
use autopilot_contracts::views::ReportedRunUsage;
use autopilot_contracts::worker::Lease;
use autopilot_contracts::worker_protocol::{chat_for_lease, lease_message_header, output_unusable, LeaseChat, LeaseContextFile, LeaseGit, LeaseGitForge, LeaseMessageKind, LeaseToolUrls, WorkspaceTransport};
use autopilot_worker_kit::run::HarnessExit;
use autopilot_worker_kit::tools::ap::Platform;
use autopilot_worker_kit::usage_events::{merge_reported_usage, no_usage, reportable_usage};
use autopilot_worker_kit::{AdapterContext, AdapterResult, RunCredential, RunSink, Task, TaskAttachment};
use futures::FutureExt as _;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::attachments::prepare_attachments;
use crate::forge_access::{ForgeAccessRenewal, ForgeCredential};
use crate::handoff::{self, Conversation, Gone, Landed, Left, Movable};
use crate::opening::{self, Sealed};
use crate::project_files::restore_project_files;
use crate::state::Shared;
use crate::vault::{credential_rejected_message, looks_like_credential_rejection, Redactor};
use crate::workspace::{
    control_url, expanded_git_env, lease_forge, local_only_head, materialise_design, prepare_git_worktree, prepare_shared_checkout, push_git_worktree, push_retryable,
    rebase_control_url, rebase_tool_grants, rebase_tools, scratch_path, settle, GitPushReport, PreparedGitWorktree, PushRefused,
};

struct LeaseSink {
    shared: Arc<Shared>,
    surface: String,
    run_id: String,
    lease_id: String,
    epoch: i64,
    redactor: Mutex<Redactor>,
    usage: Mutex<ReportedRunUsage>,
    dropped: AtomicU64,
    last_event: Mutex<(Instant, String)>,
    session: Mutex<Option<String>>,
}

const QUIET_LOG_AFTER: Duration = Duration::from_secs(5 * 60);

impl LeaseSink {
    fn redactor(&self) -> Redactor {
        self.redactor.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn redact(&self, secret: &str) {
        self.redactor.lock().unwrap_or_else(|p| p.into_inner()).add(secret);
    }

    fn message(&self, kind: LeaseMessageKind, fields: Value) -> Value {
        let header = lease_message_header(kind, &self.surface, self.shared.protocol());
        let mut message = match serde_json::to_value(header) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        };
        message.insert("runId".into(), json!(self.run_id));
        message.insert("leaseId".into(), json!(self.lease_id));
        message.insert("epoch".into(), json!(self.epoch));
        if let Value::Object(fields) = fields {
            message.extend(fields);
        }
        Value::Object(message)
    }

    fn send(&self, kind: LeaseMessageKind, fields: Value) {
        if self.shared.send(self.message(kind, fields)) {
            let dropped = self.dropped.swap(0, Ordering::SeqCst);
            if dropped > 0 {
                self.log(&format!("reconnected: {dropped} message(s) of {} were lost while disconnected", self.run_id));
            }
        } else if self.dropped.fetch_add(1, Ordering::SeqCst) == 0 {
            self.log(&format!("not connected: {}'s {kind:?} message and any after it are lost until the worker reconnects", self.run_id));
        }
    }

    fn complete(&self, fields: Value) {
        self.shared.completions.keep(&self.lease_id, &self.run_id, self.message(LeaseMessageKind::Complete, fields));
        self.shared.completions.send_new(&self.shared);
        if !self.shared.connected() {
            self.log(&format!("not connected: how {} ended is kept until the control plane confirms it", self.run_id));
        }
    }

    fn note_quiet(&self, logged: &mut Option<Instant>) {
        let (at, kind) = self.last_event.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let quiet = at.elapsed();
        if quiet < QUIET_LOG_AFTER {
            *logged = None;
            return;
        }
        if logged.is_some_and(|last| last.elapsed() < QUIET_LOG_AFTER) {
            return;
        }
        *logged = Some(Instant::now());
        self.log(&format!("{}: no event from the harness for {} min; the last was {kind}", self.run_id, quiet.as_secs() / 60));
    }
}

impl RunSink for LeaseSink {
    fn emit(&self, kind: &str, payload: Map<String, Value>) {
        *self.last_event.lock().unwrap_or_else(|p| p.into_inner()) = (Instant::now(), kind.to_owned());
        if let Some(session) = payload.get("sessionId").and_then(Value::as_str).filter(|_| kind == "session.started") {
            *self.session.lock().unwrap_or_else(|p| p.into_inner()) = Some(session.to_owned());
        }
        let payload = self.redactor().value(Value::Object(cap_event_payload(kind, &payload)));
        self.send(LeaseMessageKind::Event, json!({ "event": { "type": kind, "payload": payload } }));
    }

    fn report_usage(&self, usage: ReportedRunUsage) {
        let mut current = self.usage.lock().unwrap_or_else(|p| p.into_inner());
        *current = merge_reported_usage(&current, &usage);
    }

    fn log(&self, message: &str) {
        self.shared.log(&self.redactor().text(message));
    }

    fn leaving(&self) -> bool {
        handoff::movable(&self.shared, &self.lease_id).is_some_and(|leaving| leaving.is_asked())
    }
}

fn tool_urls(lease: &Lease) -> Option<LeaseToolUrls> {
    let tools = lease.tools.as_ref()?.as_ref()?;
    Some(LeaseToolUrls {
        open_change_url: Some(tools.open_change_url.clone()),
        image_url: Some(Some(tools.image_url.clone())),
        planning_url: Some(tools.planning_url.clone()),
        memory_url: Some(tools.memory_url.clone()),
    })
}

fn open_forge_access(forge: Option<&LeaseGitForge>, secret_key: &str, sink: &LeaseSink) -> Option<ForgeGitAccess> {
    let envelope = forge?.access.as_ref()?;
    match open_forge_git_access(envelope, secret_key) {
        Ok(access) => Some(access),
        Err(_) => {
            sink.log("could not open the forge credential sealed to this runtime; its key may have changed");
            None
        }
    }
}

fn compose_run_prompt(chat: &LeaseChat, task: &Task, worktree: &str, branch: &str, base_branch: &str, workstream_branch: &str) -> ComposedPrompt {
    let granted = |id: &str| chat.tool_grants.iter().find(|grant| grant.id == id).map(|grant| grant.url.as_str());
    let plugin_tools: Vec<PluginToolUsage> =
        chat.tool_grants.iter().filter_map(|grant| Some(PluginToolUsage { id: &grant.id, usage: grant.usage.as_deref()? })).collect();
    let instructions = chat.instructions.clone().unwrap_or_default();
    compose_prompt(
        &chat.prompt_parts,
        &PromptContext {
            task: Some(PromptTask { title: Some(&task.title), objective: Some(&task.objective), design: task.design.as_ref() }),
            tools: Some(PromptTools { open_change_url: granted("pr.open"), image_url: granted("image.add"), memory_url: granted("memory.propose") }),
            plugin_tools: &plugin_tools,
            plugin_instructions: &instructions,
            workspace: Some(PromptWorkspace { worktree, branch, base_branch: Some(base_branch), workstream_branch: Some(workstream_branch) }),
        },
    )
}

fn registered(adapter: &str) -> anyhow::Result<Arc<dyn autopilot_worker_kit::WorkerHarness>> {
    crate::registry::harness(adapter).ok_or_else(|| anyhow!("unsupported adapter: {adapter}"))
}

async fn run_adapter(adapter: &str, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    if adapter == "scripted" {
        return crate::scripted::run(ctx).await;
    }
    registered(adapter)?.run(ctx).await
}

/// The files another computer needs to continue the conversation; none when the harness cannot, and the history is used instead.
async fn conversation(ctx: &AdapterContext, adapter: &str, session_id: Option<String>) -> Conversation {
    let files = match (registered(adapter), session_id.as_deref().filter(|id| autopilot_worker_kit::sessions::is_file_name(id))) {
        (Ok(harness), Some(session)) => harness.export_session(ctx, session).await.unwrap_or_else(|err| {
            ctx.log(&format!("could not pack the conversation: {err:#}"));
            Vec::new()
        }),
        _ => Vec::new(),
    };
    Conversation { adapter: adapter.to_owned(), session_id: session_id.filter(|_| !files.is_empty()), files }
}

/// The conversation to resume here, when the harness could take it over.
async fn resumable(ctx: &AdapterContext, adapter: &str, landed: &Landed) -> Option<String> {
    let session = landed.session_id.as_deref().filter(|_| landed.adapter == adapter)?;
    let imported = registered(adapter).ok()?.import_session(ctx, session, &landed.from_worktree, &landed.session).await;
    match imported {
        Ok(true) => Some(session.to_owned()),
        Ok(false) => None,
        Err(err) => {
            ctx.log(&format!("could not take the conversation over: {err:#}"));
            None
        }
    }
}

/// Runs the harness, and stops it when it was asked to hand its work over and does not end its turn in time.
async fn run_until_left(harness: &dyn TurnHarness, ctx: &AdapterContext, leaving: &handoff::Leaving) -> anyhow::Result<AdapterResult> {
    let mut run = harness.run(ctx);
    tokio::select! {
        ran = &mut run => return ran,
        () = leaving.overdue() => {}
    }
    ctx.cancel.cancel();
    run.await
}

type HarnessFuture<'a> = Pin<Box<dyn Future<Output = anyhow::Result<AdapterResult>> + Send + 'a>>;

trait TurnHarness: Send + Sync {
    fn run<'a>(&'a self, ctx: &'a AdapterContext) -> HarnessFuture<'a>;
}

struct Registered(String);

impl TurnHarness for Registered {
    fn run<'a>(&'a self, ctx: &'a AdapterContext) -> HarnessFuture<'a> {
        Box::pin(run_adapter(&self.0, ctx))
    }
}

struct TurnState {
    prepared: Option<PreparedGitWorktree>,
    started_from: Option<String>,
    credential: ForgeCredential,
    harness_credential: Option<RunCredential>,
}

fn forge_renewal(lease: &Lease, forge: Option<&LeaseGitForge>, control_base: &str, secret_key: &str) -> Option<ForgeAccessRenewal> {
    let path = forge?.refresh_url.as_deref().filter(|url| !url.is_empty())?;
    let token = lease.tools.as_ref()?.as_ref()?.token.clone();
    let url = if path.starts_with('/') { control_url(control_base, path) } else { rebase_control_url(control_base, path) };
    Some(ForgeAccessRenewal { url, token, secret_key: secret_key.to_owned() })
}

fn read_only_checkout(lease: &Lease) -> bool {
    lease.read_only == Some(true)
}

async fn push(lease: &Lease, state: &TurnState, keep: Option<&str>) -> anyhow::Result<GitPushReport> {
    if read_only_checkout(lease) {
        return Ok(GitPushReport::default());
    }
    match (state.prepared.as_ref(), lease.git.as_ref()) {
        (Some(prepared), Some(git)) => push_git_worktree(prepared, git, keep, &state.credential, lease.conflict_fix == Some(true)).await,
        _ => Ok(GitPushReport::default()),
    }
}

async fn unpushed_head(lease: &Lease, state: &TurnState) -> Option<String> {
    local_only_head(state.prepared.as_ref()?, lease.git.as_ref()?).await
}

fn report_fields(fields: &mut Value, report: GitPushReport, state: &TurnState) {
    if let Some(started_from) = &state.started_from {
        fields["baseSha"] = json!(started_from);
    }
    if let Some(head) = report.head_sha {
        fields["headSha"] = json!(head);
    }
    if let Some(stat) = report.diff_stat {
        fields["diffStat"] = json!(stat);
    }
    if let Some(paths) = report.changed_paths {
        fields["changedPaths"] = json!(paths);
    }
    if let Some(clean) = report.merges_cleanly {
        fields["mergesCleanly"] = json!(clean);
    }
    if let Some(head) = report.unpushed_head {
        fields["unpushedHead"] = json!(head);
    }
    if let Some(kind) = report.refused {
        fields["pushRefused"] = json!({ "kind": kind, "retryable": push_retryable(kind) });
    }
}

enum Failure {
    Turn(anyhow::Error),
    Push(anyhow::Error),
}

impl Failure {
    fn gone(&self) -> Option<&Gone> {
        match self {
            Failure::Turn(err) => err.downcast_ref(),
            Failure::Push(_) => None,
        }
    }
}

fn turn_failure_message(err: &anyhow::Error, adapter: &str, credential: Option<&RunCredential>) -> String {
    match (err.downcast_ref::<HarnessExit>(), credential) {
        (Some(exit), Some(credential)) if looks_like_credential_rejection(&exit.detail) => credential_rejected_message(adapter, &credential.env_var, &exit.detail),
        _ => autopilot_worker_kit::error_text(err),
    }
}

fn push_refusal(err: &anyhow::Error) -> Option<PushRefusalKind> {
    err.downcast_ref::<PushRefused>().map(|refused| refused.kind)
}

fn kept_here(computer: &str, refusal: Option<PushRefusalKind>) -> String {
    if refusal.is_some_and(|kind| !push_retryable(kind)) {
        format!("Nothing is lost: the commits stay in this workstream's checkout on {computer}. Pushing them again would be refused the same way, so the workstream waits until that is fixed and the push is retried.")
    } else {
        format!("Nothing is lost: the commits stay in this workstream's checkout on {computer}, and its next run there pushes them.")
    }
}

fn push_failure_message(err: &anyhow::Error, computer: &str) -> String {
    format!("The work is committed on {computer} but was not pushed. {} {}", autopilot_worker_kit::error_text(err), kept_here(computer, push_refusal(err)))
}

pub async fn run_chat_lease(shared: Arc<Shared>, lease: Lease, cancel: CancellationToken) {
    let harness = Registered(lease.adapter.clone());
    run_lease_with(shared, lease, cancel, &harness).await
}

async fn run_lease_with(
    shared: Arc<Shared>,
    lease: Lease,
    cancel: CancellationToken,
    harness: &dyn TurnHarness,
) {
    let chat = chat_for_lease(lease.chat.as_ref(), lease.purpose, lease.conflict_fix.unwrap_or(false), tool_urls(&lease).as_ref());
    let sink = Arc::new(LeaseSink {
        shared: shared.clone(),
        surface: chat.surface.clone(),
        run_id: lease.run_id.clone(),
        lease_id: lease.lease_id.clone(),
        epoch: lease.epoch,
        redactor: Mutex::default(),
        usage: Mutex::new(no_usage()),
        dropped: AtomicU64::new(0),
        last_event: Mutex::new((Instant::now(), "none yet".to_owned())),
        session: Mutex::default(),
    });
    sink.log(&format!("started {} (lease epoch {}, {})", lease.run_id, lease.epoch, lease.adapter));
    if let Some(broker) = lease.broker.as_ref() {
        sink.redact(&broker.token);
    }
    let started = Instant::now();
    let heartbeat = {
        let sink = sink.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(crate::config::HEARTBEAT_MS));
            ticker.tick().await;
            let mut quiet_logged = None;
            loop {
                ticker.tick().await;
                sink.send(LeaseMessageKind::Heartbeat, json!({}));
                sink.note_quiet(&mut quiet_logged);
            }
        })
    };

    let mut git = TurnState { prepared: None, started_from: None, credential: ForgeCredential::leased(None), harness_credential: None };
    let turned = turn(&shared, &lease, &chat, &sink, &cancel, &mut git, harness).await;
    shared.checkouts.lock().unwrap_or_else(|p| p.into_inner()).remove(&lease.lease_id);
    let outcome = match turned {
        Ok(done) => push(&lease, &git, None).await.map(|report| (done, report)).map_err(Failure::Push),
        Err(err) => Err(Failure::Turn(err)),
    };
    if let Some(note) = crate::desktop::release_run(&lease.run_id).await {
        sink.log(&note);
    }
    match &shared.host {
        Some(device) => device.release_services(&lease.run_id),
        None => crate::services::release_run(&lease.run_id).await,
    }
    let usage = || reportable_usage(&sink.usage.lock().unwrap_or_else(|p| p.into_inner()), started.elapsed().as_millis() as f64);
    let redactor = sink.redactor();
    if let Some(gone) = outcome.as_ref().err().and_then(Failure::gone) {
        sink.log(&format!("{} {gone}", lease.run_id));
        heartbeat.abort();
        return;
    }
    match outcome {
        Ok(((summary, output), report)) => {
            let mut fields = json!({ "status": "completed", "summary": redactor.text(&summary), "usage": usage() });
            if let Some((key, value)) = output {
                fields[key] = redactor.value(value);
            }
            report_fields(&mut fields, report, &git);
            sink.complete(fields);
            sink.log(&format!("completed {}", lease.run_id));
        }
        Err(failure) => {
            let aborted = cancel.is_cancelled();
            let (mut message, report) = match failure {
                Failure::Push(err) => (
                    push_failure_message(&err, &shared.name),
                    GitPushReport { unpushed_head: unpushed_head(&lease, &git).await, refused: push_refusal(&err), ..Default::default() },
                ),
                Failure::Turn(err) => {
                    let mut message = turn_failure_message(&err, &lease.adapter, git.harness_credential.as_ref());
                    let keep = format!("Interrupted: {}", lease.task.title);
                    let report = match push(&lease, &git, Some(&keep)).await {
                        Ok(report) => report,
                        Err(push_error) => {
                            let unpushed_head = unpushed_head(&lease, &git).await;
                            let refused = push_refusal(&push_error);
                            if unpushed_head.is_some() {
                                message = format!(
                                    "{message}\nWhat this run committed was not pushed either. {} {}",
                                    autopilot_worker_kit::error_text(&push_error),
                                    kept_here(&shared.name, refused)
                                );
                            }
                            GitPushReport { unpushed_head, refused, ..Default::default() }
                        }
                    };
                    (message, report)
                }
            };
            if shared.is_stopping() {
                sink.log(&format!("stopped {} as the worker shuts down; its work is on the branch", lease.run_id));
                heartbeat.abort();
                return;
            }
            message = redactor.text(&message);
            let mut fields = json!({ "status": if aborted { "cancelled" } else { "failed" }, "error": message, "usage": usage() });
            report_fields(&mut fields, report, &git);
            sink.complete(fields);
            sink.log(&format!("failed {}: {message}", lease.run_id));
        }
    }
    heartbeat.abort();
}

async fn turn(
    shared: &Arc<Shared>,
    lease: &Lease,
    chat: &LeaseChat,
    sink: &Arc<LeaseSink>,
    cancel: &CancellationToken,
    git_state: &mut TurnState,
    harness: &dyn TurnHarness,
) -> anyhow::Result<(String, Option<(&'static str, Value)>)> {
    if lease.adapter != "scripted" && crate::registry::harness(&lease.adapter).is_none() {
        bail!("unsupported adapter: {}", lease.adapter);
    }
    if let Some(sealed) = lease.credential.as_ref().and_then(Option::as_ref) {
        let credential = opening::credential(shared, sealed).await?;
        sink.redact(&credential.value);
        git_state.harness_credential = Some(credential);
    }

    let mcp = lease.mcp.as_ref().map(|leased| autopilot_worker_kit::mcp::RunMcp::open(leased, &shared.identity.secret_key));
    if let Some(mcp) = mcp.as_ref() {
        for secret in mcp.secrets() {
            sink.redact(secret);
        }
    }

    let transport = lease.workspace.transport.unwrap_or(WorkspaceTransport::Shared);
    let mut worktree = PathBuf::from(&lease.workspace.path);
    let mut design = lease.task.design.clone();
    let mut tools = lease.tools.clone().flatten();
    let mut grants = chat.tool_grants.clone();
    let mut unpushed = 0;
    let mut landed: Option<Landed> = None;
    let mut setup = crate::setup::Setup::Nothing;
    let mut git_env: Vec<(String, String)> = Vec::new();
    let mut git_config: Vec<(String, String)> = Vec::new();
    let mut base_info: Option<(String, String, Option<usize>)> = None;
    if transport == WorkspaceTransport::Git {
        let config = &shared.git;
        if chat.workspace == ChatWorkspace::Scratch {
            worktree = scratch_path(config, &chat.surface, &lease.workstream_id, scratch_turn(chat, &lease.run_id));
        } else {
            let git = lease.git.as_ref().ok_or_else(|| anyhow!("control plane did not provide a git workspace"))?;
            let forge = lease_forge(git);
            let access = open_forge_access(forge, &shared.identity.secret_key, sink);
            if forge.is_some_and(|forge| forge.access.is_some()) && access.is_none() {
                bail!("the forge credential sealed to this runtime could not be opened; approve this runtime again and retry the run");
            }
            if let LeaseGit::Mirror(mirror) = git {
                sink.redact(&mirror.token);
            }
            let redacting = sink.clone();
            git_state.credential = ForgeCredential::renewable(
                access,
                forge_renewal(lease, forge, &config.control_base, &shared.identity.secret_key),
                Box::new(move |secret| redacting.redact(secret)),
            );
            let fetching = |message: &str| {
                sink.emit("run.progress", json!({ "message": message, "step": 1, "total": 3 }).as_object().cloned().unwrap_or_default())
            };
            fetching(if lease_forge(git).is_some() { "Fetching the repository from its forge" } else { "Fetching the workstream from the control plane" });
            let forge_url = lease_forge(git).map(|forge| forge.url.clone()).unwrap_or_default();
            let fallback_sink = sink.clone();
            let on_fallback = move |reason: &str| {
                fallback_sink.log(&format!("could not fetch {forge_url} directly ({reason}); fetching the base from the control plane"))
            };
            let prepared = prepare_git_worktree(
                config,
                &lease.workstream_id,
                git,
                &lease.workspace.base_branch,
                lease.commit_limit_override.as_deref(),
                &git_state.credential, &on_fallback, &fetching).await?;
            worktree = prepared.path.clone();
            unpushed = prepared.unpushed;
            git_env = prepared.git_env.clone();
            git_config = prepared.git_config.clone();
            base_info = Some((prepared.base_ref.clone(), prepared.base_sha.clone(), prepared.fetched_refs));
            if let Some(moved) = lease.handoff.as_ref() {
                landed = Some(handoff::land(shared, lease, moved, &worktree).await?);
            }
            git_state.started_from = autopilot_worker_kit::git::git(&worktree, &["merge-base", "HEAD", &prepared.base_ref]).await.ok();
            git_state.prepared = Some(prepared);
            if let Some(output) = &chat.output {
                autopilot_worker_kit::git::exclude_from_commits(&worktree, &[autopilot_worker_kit::git::literal_exclude_pattern(&output.file)]).await?;
            }
            design = materialise_design(&worktree, design).await?;
            let noting = |message: &str| sink.emit("run.progress", json!({ "message": message }).as_object().cloned().unwrap_or_default());
            let files = lease.project_files.as_deref().unwrap_or_default();
            let opened = |file: &LeaseProjectFile| {
                let (shared, sealed) = (shared.clone(), Sealed::ProjectFile(file.clone()));
                async move { opening::open(&shared, sealed).await }.boxed()
            };
            restore_project_files(&worktree, files, &opened, &|secret| sink.redact(secret), &noting).await?;
            setup = crate::setup::prepare(&worktree, lease.setup.as_deref(), &expanded_git_env(&git_env, &git_config), &noting).await;
        }
        tools = rebase_tools(&config.control_base, tools);
        grants = rebase_tool_grants(&config.control_base, grants);
    } else if chat.workspace != ChatWorkspace::Scratch && !worktree.as_os_str().is_empty() {
        let forge = lease.workspace.forge.as_ref();
        let access = open_forge_access(forge, &shared.identity.secret_key, sink);
        if forge.is_some_and(|forge| forge.access.is_some()) && access.is_none() {
            bail!("the forge credential sealed to this runtime could not be opened; approve this runtime again and retry the run");
        }
        let redacting = sink.clone();
        git_state.credential = ForgeCredential::renewable(
            access,
            forge_renewal(lease, forge, &shared.git.control_base, &shared.identity.secret_key),
            Box::new(move |secret| redacting.redact(secret)),
        );
        let prepared = prepare_shared_checkout(&worktree, &lease.workspace.base_branch, forge, &git_state.credential).await?;
        if let Some(moved) = lease.handoff.as_ref() {
            landed = Some(handoff::land(shared, lease, moved, &worktree).await?);
        }
        git_env = prepared.git_env;
        git_config = prepared.git_config;
        base_info = Some((prepared.base_ref, prepared.base_sha, prepared.fetched_refs));
    }
    if worktree.as_os_str().is_empty() {
        bail!("control plane did not provide a worktree");
    }
    sink.log(&format!(
        "lease {} adapter={} worktree={} transport={}",
        lease.run_id,
        lease.adapter,
        worktree.display(),
        transport.as_str()
    ));
    if chat.workspace == ChatWorkspace::Scratch {
        tokio::fs::create_dir_all(&worktree).await?;
    }
    if let Some(repositories) = lease.repositories.as_deref().filter(|list| !list.is_empty()) {
        let noting = |message: &str| sink.emit("run.progress", json!({ "message": message }).as_object().cloned().unwrap_or_default());
        let secret_key = shared.identity.secret_key.clone();
        let redacting = sink.clone();
        let access = move |forge: &autopilot_contracts::worker_protocol::LeaseGitForge| {
            let opened = forge.access.as_ref().and_then(|envelope| open_forge_git_access(envelope, &secret_key).ok());
            for value in opened.iter().flat_map(|access| access.env.values()) {
                redacting.redact(value);
            }
            opened
        };
        let (env, config) = crate::workspace::checkout_repositories(&worktree, repositories, &access, &noting).await?;
        if git_env.is_empty() {
            git_env = env;
            git_config = config;
        }
    }
    crate::desktop::register_run(&lease.run_id, &lease.workstream_id, &worktree).await;
    let redacting = sink.clone();
    let checkout = crate::state::RunCheckout { run_id: lease.run_id.clone(), worktree: worktree.clone(), redact: Arc::new(move |secret| redacting.redact(secret)) };
    shared.checkouts.lock().unwrap_or_else(|p| p.into_inner()).insert(lease.lease_id.clone(), checkout);
    sink.emit(
        "run.started",
        json!({
            "runId": lease.run_id,
            "adapter": lease.adapter,
            "model": lease.model,
            "baseSha": base_info.as_ref().map(|(_, sha, _)| sha.clone()),
            "baseRef": base_info.as_ref().map(|(base_ref, _, _)| base_ref.clone()).unwrap_or_default(),
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
    );
    if let Some((base_ref, base_sha, fetched_refs)) = base_info.as_ref() {
        let message = match fetched_refs {
            Some(refs) => format!("Fetched {base_ref} at {base_sha}; git ls-remote listed {refs} refs"),
            None => format!("Fetched {base_ref} at {base_sha}"),
        };
        sink.emit("run.progress", json!({ "message": message }).as_object().cloned().unwrap_or_default());
    }

    let services = match (chat.workspace, lease.project_id.as_deref().filter(|id| !id.is_empty())) {
        (workspace, Some(project_id)) if workspace != ChatWorkspace::Scratch => {
            let noting = |message: &str| sink.emit("run.progress", json!({ "message": message }).as_object().cloned().unwrap_or_default());
            match crate::services::Declared::read(&worktree) {
                Some(declared) => {
                    let wanted = crate::services::Wanted { project_id: project_id.to_owned(), workstream_id: lease.workstream_id.clone(), run_id: lease.run_id.clone(), declared };
                    crate::services::for_run(shared, wanted, &noting).await
                }
                None => crate::services::RunServices::default(),
            }
        }
        _ => crate::services::RunServices::default(),
    };
    for secret in &services.secrets {
        sink.redact(secret);
    }

    let phones = shared.phones.join_run(&lease.lease_id, tools.as_ref().map(|tools| Platform::of_run(&tools.image_url, &tools.token))).await;
    let mut service_env = services.env;
    service_env.extend(phones.iter().flat_map(|phones: &crate::phones::RunPhones| phones.env.iter().cloned()));

    let mut task = Task {
        title: lease.task.title.clone(),
        objective: lease.task.objective.clone(),
        risk: lease.task.risk.clone(),
        attachments: lease.task.attachments.iter().flatten().map(|data| TaskAttachment { data: data.clone(), path: None }).collect(),
        design,
    };
    let mut images = String::new();
    if let Some(attachments) = lease.task.attachments.as_ref().filter(|list| !list.is_empty()) {
        let (files, section) = prepare_attachments(&worktree, attachments).await?;
        task.objective = [task.objective.as_str(), section.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
        images = section;
        for attachment in &mut task.attachments {
            attachment.path = files.iter().find(|file| file.id == attachment.data.attachment.id).map(|file| file.path.clone());
        }
        let count = files.len();
        sink.emit(
            "run.progress",
            json!({ "message": format!("Prepared {count} attached image{}", if count == 1 { "" } else { "s" }) }).as_object().cloned().unwrap_or_default(),
        );
        sink.log(&format!("materialised {count} attachment(s) for {}", lease.run_id));
    }
    if unpushed > 0 {
        task.objective = format!("{}\n\n{}", unpushed_work_note(unpushed, &lease.workspace.branch), task.objective);
    }
    if let Some(note) = setup.note() {
        task.objective = format!("{note}\n\n{}", task.objective);
    }
    if let Some(note) = services.note.as_deref() {
        task.objective = format!("{note}\n\n{}", task.objective);
    }
    if let Some(landed) = landed.as_ref() {
        task.objective = format!("{}\n\n{}", landed.note, task.objective);
    }
    if let Some(context) = chat.context_file.as_ref() {
        let path = worktree.join(&context.file);
        write_private(&path, &wrap_planning_context(&task.objective, PLANNING_CONTEXT_MAX_LINE_LENGTH)).await?;
        task.objective = context_file_objective(context, &path, lease.task.message.as_deref(), &images);
    }

    let worktree_text = worktree.display().to_string();
    let chat_with_grants = LeaseChat { tool_grants: grants.clone(), ..chat.clone() };
    let compose = |task: &Task| {
        compose_run_prompt(&chat_with_grants, task, &worktree_text, &lease.workspace.branch, &lease.workspace.base_branch, &lease.workspace.base_ref)
    };
    let prompt = compose(&task);
    let mut ctx = AdapterContext {
        run_id: lease.run_id.clone(),
        workspace_kind: chat.workspace,
        read_only_checkout: read_only_checkout(lease),
        prompt,
        workstream_id: Some(lease.workstream_id.clone()),
        worktree: worktree.clone(),
        tools,
        tool_grants: grants,
        resume_session_id: lease.resume_session_id.clone().flatten(),
        profile: lease.profile.clone(),
        mcp,
        credential: git_state.harness_credential.clone(),
        git_env,
        git_config,
        service_env,
        billing: lease.billing.clone(),
        broker: lease.broker.clone(),
        control_base: Some(shared.git.control_base.clone()),
        branch: lease.workspace.branch.clone(),
        base_branch: Some(lease.workspace.base_branch.clone()),
        workstream_branch: Some(lease.workspace.base_ref.clone()),
        commit_limit_override: lease.commit_limit_override.clone(),
        model: lease.model.clone(),
        task,
        sink: sink.clone(),
        cancel: cancel.clone(),
    };
    if !ctx.read_only_checkout {
        autopilot_worker_kit::git::clear_commit_message(&ctx.worktree).await;
    }
    if let Some(landed) = landed.as_ref() {
        ctx.resume_session_id = resumable(&ctx, &lease.adapter, landed).await;
        ctx.emit("run.progress", json!({ "message": landed.line, "landed": landed.switch_id }));
    }
    let movable = Movable::open(shared, &lease.lease_id, &ctx.worktree);
    let result = loop {
        ctx.cancel = cancel.child_token();
        let ran = run_until_left(harness, &ctx, &movable.leaving).await;
        let (Some(request), Some((base_ref, ..))) = (movable.leaving.asked(), base_info.as_ref()) else { break ran? };
        if cancel.is_cancelled() {
            bail!("cancelled by user");
        }
        ctx.progress(format!("Packing the work for {}", request.to));
        let session = sink.session.lock().unwrap_or_else(|p| p.into_inner()).clone().or_else(|| ctx.resume_session_id.clone());
        let packed = conversation(&ctx, &lease.adapter, session.clone()).await;
        let left = handoff::leave(shared, lease, &movable.leaving, &request, base_ref, packed).await;
        let Left::Stays(reason) = left else {
            if let (Left::Moved, Some(prepared)) = (&left, git_state.prepared.as_ref()) {
                settle(prepared, &autopilot_worker_kit::git::git(&worktree, &["rev-parse", "HEAD"]).await?).await;
            }
            bail!(Gone(left));
        };
        if cancel.is_cancelled() {
            bail!("cancelled by user");
        }
        ctx.log(&format!("{} stays here: {reason}", lease.run_id));
        movable.leaving.forget();
        ctx.resume_session_id = session;
        let again = Task { objective: format!("{}\n\n{}", handoff::stayed_note(&request.to, &reason), ctx.task.objective), ..ctx.task.clone() };
        ctx.prompt = compose(&again);
    };
    drop(movable);

    let Some(output) = chat.output.as_ref() else { return Ok((result.summary, None)) };
    let path = worktree.join(&output.file);
    match tokio::fs::symlink_metadata(&path).await {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok((result.reply.unwrap_or_default(), None)),
        Err(err) => Err(err.into()),
        Ok(meta) => {
            if !meta.is_file() || meta.len() as usize > output.max_bytes {
                bail!(output_unusable(&format!(
                    "The {} artifact must be a JSON file under {} MB.",
                    chat.surface.as_str(),
                    (output.max_bytes as f64 / (1024.0 * 1024.0)).round()
                )));
            }
            let parsed = parse_output(&output.file, &tokio::fs::read(&path).await?)?;
            let key = if shared.protocol() >= 2 { "output" } else { "artifact" };
            Ok((result.summary, Some((key, parsed))))
        }
    }
}

fn parse_output(file: &str, bytes: &[u8]) -> anyhow::Result<Value> {
    serde_json::from_slice(bytes).map_err(|err| anyhow!(output_unusable(&format!("{file} is not valid JSON ({err})."))))
}

fn scratch_turn<'a>(chat: &LeaseChat, run_id: &'a str) -> &'a str {
    if chat.session == Some(ChatSession::HarnessResume) {
        "session"
    } else {
        run_id
    }
}

fn unpushed_work_note(count: usize, branch: &str) -> String {
    format!(
        "Workspace note: this checkout already holds {} from an earlier run of this workstream that could not be pushed when that run ended. That work is on `{branch}` here, in `git log`: build on it and do not redo it. When this run ends, the platform pushes it together with this run's changes.",
        crate::workspace::plural(count)
    )
}

fn context_file_objective(context: &LeaseContextFile, path: &Path, message: Option<&str>, images: &str) -> String {
    let read = context.objective.replace("{path}", &path.display().to_string());
    [read.as_str(), message.unwrap_or_default().trim(), images.trim()].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join("\n\n")
}

async fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    tokio::fs::write(path, contents).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_malformed_output_file_names_the_file_and_the_parse_error() {
        let error = super::parse_output("discovery.json", b"{\"summary\": \"x\",}").unwrap_err().to_string();
        let problem = autopilot_contracts::worker_protocol::output_unusable_in(&error).unwrap();
        assert!(problem.starts_with("discovery.json is not valid JSON (trailing comma at line 1"), "{problem}");
        assert_eq!(super::parse_output("discovery.json", b"{\"summary\": \"x\"}").unwrap()["summary"], "x");
    }

    use super::*;
    use autopilot_contracts::chat::ChatSurface;

    #[test]
    fn a_resumed_chat_keeps_one_scratch_directory() {
        use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
        let canvas = lease_chat(ChatSurface::Canvas, &LeaseChatOptions::default());
        assert_eq!(scratch_turn(&canvas, "turn_1"), "session");
        assert_eq!(scratch_turn(&canvas, "turn_2"), "session");
        let design = lease_chat(ChatSurface::Design, &LeaseChatOptions::default());
        assert_eq!(scratch_turn(&design, "turn_1"), "turn_1");
    }
    use crate::workspace::testing::{accept_any_token, forge, forge_head, require_token};
    use autopilot_contracts::harness_credentials::{create_vault_key, encrypt_harness_credential};
    use autopilot_worker_kit::git::{commit_worktree_changes, git};

    const TOKEN: &str = "sk-ant-oat01-the-claude-token";

    fn credential() -> RunCredential {
        RunCredential { profile_id: "hp_1".into(), kind: "claude_oauth_token".into(), env_var: "CLAUDE_CODE_OAUTH_TOKEN".into(), value: TOKEN.into() }
    }

    fn exit(detail: &str) -> anyhow::Error {
        HarnessExit { message: format!("claude exited with 1: {detail}"), detail: detail.to_owned() }.into()
    }

    #[test]
    fn only_the_harness_cli_refusing_its_credential_is_a_rejected_credential() {
        let credential = credential();
        let said = "Invalid API key · Please run /login";
        assert_eq!(
            turn_failure_message(&exit(said), "claude", Some(&credential)),
            format!("credential rejected: claude refused CLAUDE_CODE_OAUTH_TOKEN. Rotate it in Settings. (claude said: {said})")
        );
        assert_eq!(turn_failure_message(&exit(said), "claude", None), format!("claude exited with 1: {said}"), "a run on the machine's own sign-in has no credential to rotate");

        for said in ["The endpoint returns 401 until the sign-in page sets a cookie", "error_during_execution", "HTTP 403: unauthorized, authentication failed"] {
            assert_eq!(turn_failure_message(&exit(said), "claude", Some(&credential)), format!("claude exited with 1: {said}"));
        }
        for step in [
            "Could not fetch main from https://github.com/o/r.git: fatal: Authentication failed for 'https://github.com/o/r.git'",
            "Invalid API key in the attachment manifest",
        ] {
            assert_eq!(turn_failure_message(&anyhow!(step.to_owned()), "claude", Some(&credential)), step);
        }
    }

    #[test]
    fn a_context_file_turn_still_hands_the_harness_its_new_messages() {
        use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
        let chat = lease_chat(ChatSurface::Breakout, &LeaseChatOptions::default());
        let context = chat.context_file.as_ref().expect("a breakout reads its brief from a file");
        let path = Path::new("/scratch/breakout/pconv_1/session/project-context.txt");
        let said = "New in this conversation since your last turn:\n[{\"type\":\"user.message\",\"text\":\"Review bots: amend the existing ticket\"}]";

        let told = context_file_objective(context, path, Some(said), "");
        assert!(told.starts_with(&format!("Read {} for the breakout problem", path.display())), "{told}");
        assert!(told.ends_with(said), "the agent is given what the user said, not only told to read a file: {told}");
        assert_ne!(told, context_file_objective(context, path, Some("[{\"type\":\"user.message\",\"text\":\"Roadmapping\"}]"), ""));
        assert_eq!(context_file_objective(context, path, None, ""), context.objective.replace("{path}", &path.display().to_string()));
        assert_eq!(context_file_objective(context, path, Some("  \n"), ""), context_file_objective(context, path, None, ""));
    }

    struct Committing {
        files: Vec<&'static str>,
        objective: Mutex<String>,
    }

    impl TurnHarness for Committing {
        fn run<'a>(&'a self, ctx: &'a AdapterContext) -> HarnessFuture<'a> {
            Box::pin(async move {
                *self.objective.lock().unwrap() = ctx.task.objective.clone();
                for file in &self.files {
                    tokio::fs::write(ctx.worktree.join(file), "work\n").await?;
                }
                commit_worktree_changes(&ctx.worktree, "The work").await?;
                Ok(AdapterResult { summary: "done".into(), reply: None })
            })
        }
    }

    struct Runtime {
        shared: Arc<Shared>,
        outbox: tokio::sync::mpsc::UnboundedReceiver<String>,
        vault_key: String,
    }

    fn runtime(root: &Path) -> Runtime {
        let (shared, outbox) = Shared::for_test(root.join("data"));
        let shared = Arc::new(shared);
        let vault_key = create_vault_key().unwrap();
        shared.vault.lock().unwrap().key = Some(vault_key.clone());
        Runtime { shared, outbox, vault_key }
    }

    fn lease(runtime: &Runtime, run_id: &str, forge_url: &str) -> Lease {
        let ciphertext = encrypt_harness_credential(&runtime.vault_key, TOKEN, None).unwrap();
        serde_json::from_value(json!({
            "leaseId": format!("lease_{run_id}"), "epoch": 1, "runId": run_id, "workstreamId": "ws_1", "adapter": "scripted", "model": "default",
            "task": { "title": "Add the feature", "objective": "Do it", "risk": "low" },
            "profile": null,
            "credential": { "profileId": "hp_1", "kind": "claude_oauth_token", "envVar": "CLAUDE_CODE_OAUTH_TOKEN", "ciphertext": ciphertext },
            "git": { "mode": "forge", "repoId": "repo_1", "branch": "ws/feature", "baseBranch": "main", "expectedHead": null, "forge": { "url": forge_url, "access": null } },
            "workspace": { "path": "", "transport": "git", "branch": "ws/feature", "baseRef": "ws/feature", "baseBranch": "main", "repoPath": "" }
        }))
        .unwrap()
    }

    async fn run(runtime: &mut Runtime, lease: Lease, harness: &dyn TurnHarness) -> (Value, Vec<String>) {
        run_lease_with(runtime.shared.clone(), lease, CancellationToken::new(), harness).await;
        sent(runtime).unwrap_or_else(|| panic!("the lease sent no complete message"))
    }

    fn sent(runtime: &mut Runtime) -> Option<(Value, Vec<String>)> {
        let mut progress = Vec::new();
        while let Ok(raw) = runtime.outbox.try_recv() {
            assert!(!raw.contains(TOKEN), "{raw}");
            let message: Value = serde_json::from_str(&raw).unwrap();
            if message.get("status").is_some() {
                return Some((message, progress));
            }
            if message.pointer("/event/type").and_then(Value::as_str) == Some("run.progress") {
                progress.push(message.pointer("/event/payload/message").and_then(Value::as_str).unwrap_or_default().to_owned());
            }
        }
        None
    }

    #[tokio::test]
    async fn a_failed_push_is_reported_as_one_and_the_next_run_pushes_the_kept_commits() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let mut runtime = runtime(root.path());
        require_token(&forge).await;

        let working = Committing { files: vec!["feature.txt"], objective: Mutex::default() };
        let first = lease(&runtime, "run_1", &url);
        let (complete, _) = run(&mut runtime, first, &working).await;
        let error = complete["error"].as_str().unwrap();
        assert_eq!(complete["status"], "failed");
        assert!(error.starts_with("The work is committed on Mac Studio but was not pushed. Could not push ws/feature to "), "{error}");
        assert!(error.contains("Authentication failed for 'the forge'"), "{error}");
        assert!(error.ends_with("Pushing them again would be refused the same way, so the workstream waits until that is fixed and the push is retried."), "{error}");
        assert_eq!(complete["pushRefused"], json!({ "kind": "credential", "retryable": false }));
        assert!(!error.contains("credential rejected") && !error.contains("CLAUDE_CODE_OAUTH_TOKEN"), "{error}");
        let unpushed = complete["unpushedHead"].as_str().unwrap().to_owned();
        assert!(complete.get("headSha").is_none());
        assert_eq!(forge_head(&forge).await, None);

        accept_any_token(&forge).await;
        let idle = Committing { files: Vec::new(), objective: Mutex::default() };
        let second = lease(&runtime, "run_2", &url);
        let (complete, progress) = run(&mut runtime, second, &idle).await;
        assert_eq!(complete["status"], "completed", "{complete}");
        assert_eq!(complete["headSha"], json!(unpushed), "a run that changed nothing pushes the earlier run's commit");
        assert!(complete.get("unpushedHead").is_none());
        assert_eq!(complete["diffStat"]["files"], 1);
        assert_eq!(forge_head(&forge).await.as_deref(), Some(unpushed.as_str()));
        assert!(progress.iter().any(|line| line.starts_with("This checkout holds 1 commit from an earlier run that never reached the remote.")), "{progress:?}");
        let told = idle.objective.lock().unwrap().clone();
        assert!(told.starts_with("Workspace note: this checkout already holds 1 commit from an earlier run of this workstream"), "{told}");
        assert!(told.ends_with("Do it"), "{told}");
    }

    #[derive(Default)]
    struct Listening {
        prompt: Mutex<String>,
    }

    impl TurnHarness for Listening {
        fn run<'a>(&'a self, ctx: &'a AdapterContext) -> HarnessFuture<'a> {
            Box::pin(async move {
                *self.prompt.lock().unwrap() = ctx.prompt.task.clone();
                Ok(AdapterResult { summary: "done".into(), reply: None })
            })
        }
    }

    struct Stopped {
        cancel: CancellationToken,
        content: &'static str,
    }

    impl TurnHarness for Stopped {
        fn run<'a>(&'a self, ctx: &'a AdapterContext) -> HarnessFuture<'a> {
            Box::pin(async move {
                tokio::fs::write(ctx.worktree.join("half.txt"), format!("{}\n", self.content)).await?;
                self.cancel.cancel();
                anyhow::bail!("stopped")
            })
        }
    }

    #[tokio::test]
    async fn a_canvas_turn_pushes_what_it_committed_and_only_a_read_only_lease_does_not() {
        use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let mut runtime = runtime(root.path());
        let mut chat = serde_json::to_value(lease_chat(ChatSurface::Canvas, &LeaseChatOptions::default())).unwrap();
        chat["workspace"] = json!("git-worktree");
        let canvas = |run_id: &str, read_only: bool| -> Lease {
            serde_json::from_value(json!({
                "leaseId": format!("lease_{run_id}"), "epoch": 1, "runId": run_id, "workstreamId": "pconv_canvas", "adapter": "scripted", "model": "default",
                "purpose": "canvas", "chat": chat, "readOnly": read_only,
                "task": { "title": "Design canvas", "objective": "Sketch it", "risk": "low" },
                "profile": null, "credential": null,
                "git": { "mode": "forge", "repoId": "repo_1", "branch": "canvas/pconv_canvas", "baseBranch": "main", "expectedHead": null, "forge": { "url": url, "access": null } },
                "workspace": { "path": "", "transport": "git", "branch": "canvas/pconv_canvas", "baseBranch": "main", "baseRef": "", "repoPath": "" }
            }))
            .unwrap()
        };

        let held = Committing { files: vec!["held.txt"], objective: Mutex::default() };
        let (complete, _) = run(&mut runtime, canvas("turn_held", true), &held).await;
        assert_eq!(complete["status"], "completed", "{complete}");
        let pushed = || git(&forge, &["rev-parse", "--verify", "-q", "refs/heads/canvas/pconv_canvas"]);
        assert!(pushed().await.is_err(), "a lease marked read-only pushes nothing");

        let sketched = Committing { files: vec!["sketch.txt"], objective: Mutex::default() };
        let (complete, _) = run(&mut runtime, canvas("turn_sketch", false), &sketched).await;
        assert_eq!(complete["status"], "completed", "{complete}");
        assert!(pushed().await.is_ok(), "the canvas turn pushed its branch: {complete}");
    }

    struct Reviewing;

    impl TurnHarness for Reviewing {
        fn run<'a>(&'a self, ctx: &'a AdapterContext) -> HarnessFuture<'a> {
            Box::pin(async move {
                tokio::fs::write(ctx.worktree.join("verdict.json"), r#"{"outcome":"approve","summary":"Ran it.","appRunPassed":true}"#).await?;
                tokio::fs::write(ctx.worktree.join("suggestion.txt"), "tidier\n").await?;
                commit_worktree_changes(&ctx.worktree, "Suggest a tidier version").await?;
                Ok(AdapterResult { summary: "done".into(), reply: None })
            })
        }
    }

    #[tokio::test]
    async fn a_review_turn_pushes_its_own_branch_and_leaves_the_pull_requests_branch_alone() {
        use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let mut runtime = runtime(root.path());
        let engineered = Committing { files: vec!["feature.txt"], objective: Mutex::default() };
        let engineering = lease(&runtime, "run_1", &url);
        let (complete, _) = run(&mut runtime, engineering, &engineered).await;
        assert_eq!(complete["status"], "completed", "{complete}");
        let reviewed = forge_head(&forge).await.expect("the engineer pushed the pull request's branch");

        let mut chat = serde_json::to_value(lease_chat(ChatSurface::Canvas, &LeaseChatOptions::default())).unwrap();
        chat["surface"] = json!("autopilot.review/agent");
        chat["workspace"] = json!("git-worktree");
        chat["output"] = json!({ "kind": "json-file", "file": "verdict.json", "maxBytes": 65536 });
        chat["contextFile"] = Value::Null;
        let review: Lease = serde_json::from_value(json!({
            "leaseId": "lease_nturn_1", "epoch": 1, "runId": "nturn_1", "workstreamId": "nturn_1", "adapter": "scripted", "model": "default",
            "chat": chat, "task": { "title": "Review ws_1", "objective": "Judge it", "risk": "low" },
            "profile": null, "credential": null,
            "git": { "mode": "forge", "repoId": "repo_1", "branch": "review/nturn_1", "baseBranch": "ws/feature", "expectedHead": null, "forge": { "url": url, "access": null } },
            "workspace": { "path": "", "transport": "git", "branch": "review/nturn_1", "baseBranch": "ws/feature", "baseRef": "", "repoPath": "" }
        }))
        .unwrap();
        let (complete, _) = run(&mut runtime, review, &Reviewing).await;
        assert_eq!(complete["status"], "completed", "{complete}");
        assert_eq!(complete["artifact"]["outcome"], "approve", "{complete}");
        assert_eq!(complete["baseSha"], json!(reviewed), "the turn reports the commit it reviewed");
        assert_eq!(forge_head(&forge).await, Some(reviewed.clone()), "the pull request's branch is untouched");
        let suggested = git(&forge, &["rev-parse", "--verify", "-q", "refs/heads/review/nturn_1"]).await.expect("the review pushed its own branch");
        assert_eq!(complete["headSha"], json!(suggested));
        assert_eq!(git(&forge, &["rev-parse", &format!("{suggested}^")]).await.unwrap(), reviewed, "the suggestion sits on the reviewed commit");
        assert!(git(&forge, &["show", &format!("{suggested}:suggestion.txt")]).await.is_ok());
        assert!(git(&forge, &["show", &format!("{suggested}:verdict.json")]).await.is_err(), "the verdict is kept out of the suggestion");
    }

    #[tokio::test]
    async fn a_pm_turn_names_the_attached_images_in_its_prompt() {
        use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
        let root = tempfile::tempdir().unwrap();
        let mut runtime = runtime(root.path());
        let chat = lease_chat(ChatSurface::Planning, &LeaseChatOptions::default());
        use base64::Engine;
        let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nimage");
        let message = "New in this conversation since your last turn:\n[{\"type\":\"user.message\",\"text\":\"I mean these tickets\"}]";
        let lease: Lease = serde_json::from_value(json!({
            "leaseId": "lease_pm", "epoch": 1, "runId": "turn_pm", "workstreamId": "pconv_1", "adapter": "scripted", "model": "default",
            "purpose": "planning", "chat": chat, "resumeSessionId": "sess_1",
            "task": { "title": "Project manager: Autopilot", "objective": "Project brief", "risk": "low", "message": message,
                      "attachments": [{ "id": "att_1", "name": "Board tickets.png", "mimeType": "image/png", "size": 13, "data": png }] },
            "profile": null, "credential": null,
            "workspace": { "path": "", "transport": "git", "branch": "", "baseRef": "", "baseBranch": "", "repoPath": "" }
        }))
        .unwrap();
        let listening = Listening::default();
        let (complete, _) = run(&mut runtime, lease, &listening).await;
        assert_eq!(complete["status"], "completed", "{complete}");
        let prompt = listening.prompt.lock().unwrap().clone();
        let image = root.path().join("data").join("scratch");
        let written = prompt.lines().find(|line| line.contains("01-board-tickets.png")).unwrap_or_else(|| panic!("the prompt names no attached image:\n{prompt}"));
        let path = written.split('`').nth(1).expect("the image path is quoted");
        assert!(Path::new(path).starts_with(&image), "{path}");
        assert_eq!(std::fs::read(path).unwrap(), b"\x89PNG\r\n\x1a\nimage");
        assert!(prompt.contains("I mean these tickets"), "{prompt}");
    }

    #[tokio::test]
    async fn a_head_of_product_turn_is_told_where_its_portfolio_is_and_what_was_asked() {
        use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
        let root = tempfile::tempdir().unwrap();
        let mut runtime = runtime(root.path());
        let chat = lease_chat(ChatSurface::Supervisor, &LeaseChatOptions::default());
        let question = "Tell kimmies-kitchen's PM how to integrate with Smikkel";
        let objective = json!({ "portfolio": { "projects": [{ "id": "proj_kk", "name": "kimmies-kitchen" }] }, "transcript": [{ "type": "user.message", "text": question }] });
        let lease: Lease = serde_json::from_value(json!({
            "leaseId": "lease_hop", "epoch": 1, "runId": "sturn_1", "workstreamId": "head-of-product", "adapter": "scripted", "model": "default",
            "purpose": "supervisor", "chat": chat, "resumeSessionId": null,
            "task": { "title": "Head of Product", "objective": objective.to_string(), "risk": "low", "message": question },
            "profile": null, "credential": null,
            "workspace": { "path": "", "transport": "git", "branch": "", "baseRef": "", "baseBranch": "", "repoPath": "" }
        }))
        .unwrap();
        let listening = Listening::default();
        let (complete, _) = run(&mut runtime, lease, &listening).await;
        assert_eq!(complete["status"], "completed", "{complete}");
        let prompt = listening.prompt.lock().unwrap().clone();
        let file = prompt.split_whitespace().find(|word| word.contains("portfolio-context.txt")).unwrap_or_else(|| panic!("the prompt never says where the portfolio is:\n{prompt}"));
        let context = std::fs::read_to_string(file.trim_end_matches(['.', ',', ':'])).expect("the named context file exists");
        assert!(context.contains("kimmies-kitchen"), "{context}");
        assert!(prompt.contains(question), "the prompt does not carry the user's message:\n{prompt}");
    }

    #[tokio::test]
    async fn a_stopped_turn_pushes_its_unfinished_work_and_a_shutdown_leaves_the_run_to_resume() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let mut runtime = runtime(root.path());
        let on_forge = |head: String| {
            let forge = forge.clone();
            async move { git(&forge, &["show", &format!("{head}:half.txt")]).await.ok() }
        };

        let cancel = CancellationToken::new();
        run_lease_with(runtime.shared.clone(), lease(&runtime, "run_1", &url), cancel.clone(), &Stopped { cancel, content: "unfinished" }).await;
        let (complete, _) = sent(&mut runtime).expect("a cancelled run reports itself");
        assert_eq!(complete["status"], "cancelled", "{complete}");
        let head = forge_head(&forge).await.expect("the unfinished work reached the branch");
        assert_eq!(on_forge(head.clone()).await.as_deref(), Some("unfinished"));
        assert_eq!(git(&forge, &["log", "-1", "--format=%s", &head]).await.unwrap(), "Interrupted: Add the feature");

        runtime.shared.begin_stopping();
        let cancel = CancellationToken::new();
        let mut stopping = lease(&runtime, "run_2", &url);
        if let Some(LeaseGit::Forge(forge)) = stopping.git.as_mut() {
            forge.expected_head = Some(head.clone());
        }
        run_lease_with(runtime.shared.clone(), stopping, cancel.clone(), &Stopped { cancel, content: "more" }).await;
        assert!(sent(&mut runtime).is_none(), "a shutdown is not a cancellation: the control plane resumes the run");
        let after = forge_head(&forge).await.unwrap();
        assert_ne!(after, head, "the second run's work was pushed too");
        assert_eq!(on_forge(after).await.as_deref(), Some("more"));
    }

    /// Stands in for the control plane: keeps the one package it is sent, and gives it back.
    #[derive(Default)]
    struct Desk {
        package: Vec<u8>,
        keys: String,
        declined: Option<String>,
    }

    async fn desk(answer: Value) -> (String, Arc<Mutex<Desk>>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let desk = Arc::new(Mutex::new(Desk::default()));
        let kept = desk.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let head = loop {
                    let mut part = [0u8; 4096];
                    let read = stream.read(&mut part).await.unwrap();
                    raw.extend(&part[..read]);
                    if let Some(at) = raw.windows(4).position(|end| end == b"\r\n\r\n") {
                        break at;
                    }
                };
                let headers = String::from_utf8_lossy(&raw[..head]).into_owned();
                let header = |name: &str| headers.lines().find_map(|line| line.split_once(": ").filter(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.to_owned()));
                assert_eq!(header("authorization").as_deref(), Some("Bearer run-token"));
                let length = header("content-length").and_then(|length| length.parse().ok()).unwrap_or(0);
                let mut body = raw[head + 4..].to_vec();
                while body.len() < length {
                    let mut part = [0u8; 4096];
                    let read = stream.read(&mut part).await.unwrap();
                    body.extend(&part[..read]);
                }
                let reply = {
                    let mut desk = kept.lock().unwrap();
                    match headers.split(' ').next().unwrap() {
                        "PUT" => {
                            *desk = Desk { package: body, keys: header("x-autopilot-package-keys").unwrap(), declined: None };
                            answer.to_string().into_bytes()
                        }
                        "DELETE" => {
                            desk.declined = serde_json::from_slice::<Value>(&body).unwrap()["reason"].as_str().map(str::to_owned);
                            Vec::new()
                        }
                        _ => desk.package.clone(),
                    }
                };
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", reply.len());
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(&reply).await.unwrap();
            }
        });
        (url, desk)
    }

    fn with_token(mut lease: Lease) -> Lease {
        lease.tools = serde_json::from_value(json!({ "openChangeUrl": null, "imageUrl": "", "token": "run-token" })).unwrap();
        lease
    }

    /// Works, is asked to move, and either ends its turn or keeps going until it is stopped.
    struct Asked {
        shared: Arc<Shared>,
        recipient: String,
        ends: bool,
        turns: Mutex<Vec<(Option<String>, String)>>,
    }

    impl TurnHarness for Asked {
        fn run<'a>(&'a self, ctx: &'a AdapterContext) -> HarnessFuture<'a> {
            Box::pin(async move {
                self.turns.lock().unwrap().push((ctx.resume_session_id.clone(), ctx.prompt.task.clone()));
                if self.turns.lock().unwrap().len() > 1 {
                    return autopilot_worker_kit::git::finalize_run(ctx, "done", 0, "done").await;
                }
                ctx.emit("session.started", json!({ "sessionId": "s-1", "resumable": true }));
                tokio::fs::write(ctx.worktree.join("done.txt"), "done\n").await?;
                commit_worktree_changes(&ctx.worktree, "Done").await?;
                tokio::fs::write(ctx.worktree.join("half.txt"), "half\n").await?;
                let request = autopilot_contracts::handoff::RunHandoff {
                    request_id: "q".into(),
                    lease_id: format!("lease_{}", ctx.run_id),
                    run_id: ctx.run_id.clone(),
                    switch_id: "switch_1".into(),
                    to: "Linux box".into(),
                    package_url: "/api/worker/handoffs/switch_1".into(),
                    recipients: vec![autopilot_contracts::handoff::HandoffRecipient { runtime_id: "rt_box".into(), public_key: self.recipient.clone() }],
                    grace_ms: if self.ends { 60_000 } else { 100 },
                };
                assert!(handoff::agree(&self.shared, request).await.ok);
                if !self.ends {
                    ctx.cancel.cancelled().await;
                    bail!("cancelled by user");
                }
                autopilot_worker_kit::git::finalize_run(ctx, "handing over", 0, "done").await
            })
        }
    }

    fn at(root: &Path, control: &str) -> Runtime {
        let mut made = runtime(root);
        let shared = Arc::get_mut(&mut made.shared).unwrap();
        shared.git.control_base = control.to_owned();
        made
    }

    #[tokio::test]
    async fn a_run_that_moves_leaves_no_trace_here_and_goes_on_there_with_all_of_its_work() {
        for ends in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (forge, url) = forge(root.path()).await;
            let (control, desk) = desk(json!({ "moved": true, "reason": null })).await;
            let (mut old, mut new) = (at(&root.path().join("old"), &control), at(&root.path().join("new"), &control));
            let asked = Asked { shared: old.shared.clone(), recipient: new.shared.identity.public_key.clone(), ends, turns: Mutex::default() };
            let first = with_token(lease(&old, "run_1", &url));
            run_lease_with(old.shared.clone(), first, CancellationToken::new(), &asked).await;
            assert!(sent(&mut old).is_none(), "the old computer does not report the run");
            assert_eq!(forge_head(&forge).await, None, "nor push it");
            assert!(old.shared.movable.lock().unwrap().is_empty());
            assert_eq!(asked.turns.lock().unwrap().len(), 1);

            let mut second = with_token(lease(&new, "run_1", &url));
            assert!(!desk.lock().unwrap().package.windows(5).any(|part| part == b"half\n"), "the package is encrypted");
            second.handoff = serde_json::from_value(landing(&desk)).unwrap();
            let listening = Asked { shared: new.shared.clone(), recipient: String::new(), ends, turns: Mutex::new(vec![(None, String::new())]) };
            let (complete, _) = run(&mut new, second, &listening).await;
            assert_eq!(complete["status"], "completed", "{complete}");
            let told = listening.turns.lock().unwrap()[1].1.clone();
            assert!(told.contains("This run moved here") && told.contains("because it needs Linux") && told.contains("Do it"), "{told}");
            let pushed = forge_head(&forge).await.expect("the new computer pushed the work");
            for file in ["done.txt", "half.txt"] {
                assert!(git(&forge, &["show", &format!("{pushed}:{file}")]).await.is_ok(), "{file}");
            }
            assert_eq!(git(&forge, &["log", "--format=%s", &format!("main..{pushed}")]).await.unwrap(), "Add the feature\nDone");
            let checkout = crate::workspace::workstream_home(&new.shared.git, "ws_1");
            assert_eq!(std::fs::read_to_string(checkout.join(".autopilot/moved-conversation.txt")).unwrap(), "You said: do it");
        }
    }

    fn landing(desk: &Arc<Mutex<Desk>>) -> Value {
        let desk = desk.lock().unwrap();
        json!({
            "switchId": "switch_1", "packageUrl": "/api/worker/handoffs/switch_1", "key": serde_json::from_str::<Value>(&desk.keys).unwrap()["rt_box"],
            "sha256": autopilot_contracts::handoff::package_digest(&desk.package), "from": "Mac Studio", "needs": "Linux", "why": "", "history": "You said: do it"
        })
    }

    #[tokio::test]
    async fn what_a_device_did_not_push_is_saved_and_the_next_computer_goes_on_with_it() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        let (control, desk) = desk(json!({ "moved": true, "reason": null })).await;
        let (mut device, mut next) = (at(&root.path().join("device"), &control), at(&root.path().join("next"), &control));
        let ask = || autopilot_contracts::made_devices::DeviceRescue {
            request_id: "q".into(),
            workstream_id: "ws_1".into(),
            switch_id: "switch_1".into(),
            package_url: "/api/worker/handoffs/switch_1".into(),
            token: "run-token".into(),
            recipients: vec![autopilot_contracts::handoff::HandoffRecipient { runtime_id: "rt_box".into(), public_key: next.shared.identity.public_key.clone() }],
        };
        let nothing = Some(autopilot_contracts::made_devices::NOTHING_TO_SAVE);
        let saved = handoff::rescue(&device.shared, ask()).await;
        assert_eq!((saved.ok, Some(saved.detail.as_str())), (true, nothing), "it never worked for this workstream");

        let working = |shared: &Arc<Shared>| Asked { shared: shared.clone(), recipient: String::new(), ends: true, turns: Mutex::new(vec![(None, String::new())]) };
        let first = with_token(lease(&device, "run_1", &url));
        let harness = working(&device.shared);
        run(&mut device, first, &harness).await;
        let saved = handoff::rescue(&device.shared, ask()).await;
        assert_eq!((saved.ok, Some(saved.detail.as_str())), (true, nothing), "everything is on the branch");

        let checkout = crate::workspace::workstream_home(&device.shared.git, "ws_1");
        crate::workspace::testing::commit(&checkout, "kept.txt", "kept\n").await;
        std::fs::write(checkout.join("half.txt"), "half\n").unwrap();
        let saved = handoff::rescue(&device.shared, ask()).await;
        assert!(saved.ok && Some(saved.detail.as_str()) != nothing, "{}", saved.detail);

        let mut second = with_token(lease(&next, "run_2", &url));
        second.handoff = serde_json::from_value(landing(&desk)).unwrap();
        let harness = working(&next.shared);
        let (complete, _) = run(&mut next, second, &harness).await;
        assert_eq!(complete["status"], "completed", "{complete}");
        let pushed = forge_head(&forge).await.expect("the next computer pushed the work");
        for file in ["kept.txt", "half.txt"] {
            assert!(git(&forge, &["show", &format!("{pushed}:{file}")]).await.is_ok(), "{file}");
        }
    }

    #[tokio::test]
    async fn a_run_that_does_not_move_goes_on_in_the_same_conversation_with_its_work_untouched() {
        let root = tempfile::tempdir().unwrap();
        let (forge, url) = forge(root.path()).await;
        for (index, recipient) in ["", "not a key"].into_iter().enumerate() {
            let (control, desk) = desk(json!({ "moved": false, "reason": "Linux box went offline" })).await;
            let mut old = at(&root.path().join(format!("old{index}")), &control);
            let recipient = if recipient.is_empty() { old.shared.identity.public_key.clone() } else { recipient.to_owned() };
            let asked = Asked { shared: old.shared.clone(), recipient, ends: true, turns: Mutex::default() };
            let leased = with_token(lease(&old, "run_1", &url));
            let (complete, _) = run(&mut old, leased, &asked).await;
            assert_eq!(complete["status"], "completed", "{complete}");
            let turns = asked.turns.lock().unwrap().clone();
            assert_eq!(turns.len(), 2);
            assert_eq!(turns[1].0.as_deref(), Some("s-1"));
            assert!(turns[1].1.contains("The run did not move to Linux box: ") && turns[1].1.contains("Do it"), "{}", turns[1].1);
            assert_eq!(desk.lock().unwrap().declined.is_some(), index == 1, "a run that cannot be packed says so");
            let pushed = forge_head(&forge).await.unwrap();
            assert!(git(&forge, &["show", &format!("{pushed}:half.txt")]).await.is_ok());
        }
    }
}
