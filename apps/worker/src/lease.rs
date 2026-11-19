//! Run one leased chat turn, whatever surface it belongs to.
//!
//! Everything that differs between surfaces comes from the lease's `chat`
//! (derived from `purpose` when an older control plane sent none): the
//! workspace, the context file, the prompt parts, the tool grants and the
//! output file. Nothing here branches on the surface itself.
//!
//! The transport decides where the turn runs: `shared` uses the control
//! plane's path; `git` uses this worker's data directory, fetching first and
//! pushing back before `complete`, which then carries the pushed `headSha`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail};
use autopilot_contracts::chat::{ChatSurface, ChatWorkspace};
use autopilot_contracts::events::cap_event_payload;
use autopilot_contracts::git_access::{open_forge_git_access, ForgeGitAccess};
use autopilot_contracts::planning::{wrap_planning_context, PLANNING_CONTEXT_MAX_LINE_LENGTH};
use autopilot_contracts::prompt_parts::{compose_prompt, ComposedPrompt, PluginToolUsage, PromptContext, PromptTask, PromptTools, PromptWorkspace};
use autopilot_contracts::views::ReportedRunUsage;
use autopilot_contracts::worker::Lease;
use autopilot_contracts::worker_protocol::{chat_for_lease, lease_message_header, LeaseChat, LeaseGit, LeaseGitForge, LeaseMessageKind, LeaseToolUrls, WorkspaceTransport};
use autopilot_worker_kit::usage_events::{merge_reported_usage, no_usage, reportable_usage};
use autopilot_worker_kit::{AdapterContext, AdapterResult, RunCredential, RunSink, Task, TaskAttachment};
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::attachments::prepare_attachments;
use crate::project_files::restore_project_files;
use crate::state::Shared;
use crate::vault::{credential_rejected_message, decrypt_lease_credential, looks_like_credential_rejection, Redactor};
use crate::workspace::{
    lease_forge, materialise_design, prepare_git_worktree, prepare_shared_checkout, push_git_worktree, rebase_tool_grants, rebase_tools, scratch_path,
    GitPushReport, PreparedGitWorktree,
};

/// Where one run's events, usage and logs go; every path is redacted.
struct LeaseSink {
    shared: Arc<Shared>,
    surface: ChatSurface,
    run_id: String,
    lease_id: String,
    epoch: i64,
    redactor: Mutex<Redactor>,
    usage: Mutex<ReportedRunUsage>,
}

impl LeaseSink {
    fn redactor(&self) -> Redactor {
        self.redactor.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn redact(&self, secret: &str) {
        self.redactor.lock().unwrap_or_else(|p| p.into_inner()).add(secret);
    }

    /// A lease message for the protocol the control plane speaks right now.
    fn message(&self, kind: LeaseMessageKind, fields: Value) -> Value {
        let header = lease_message_header(kind, self.surface, self.shared.protocol());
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
        self.shared.send(self.message(kind, fields));
    }
}

impl RunSink for LeaseSink {
    fn emit(&self, kind: &str, payload: Map<String, Value>) {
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
}

/// The tool URLs a v1 lease carries, for deriving its `chat`.
fn tool_urls(lease: &Lease) -> Option<LeaseToolUrls> {
    let tools = lease.tools.as_ref()?.as_ref()?;
    Some(LeaseToolUrls {
        open_change_url: Some(tools.open_change_url.clone()),
        image_url: Some(Some(tools.image_url.clone())),
        planning_url: Some(tools.planning_url.clone()),
        memory_url: Some(tools.memory_url.clone()),
    })
}

/// Open the forge credential sealed to this runtime; `None` means the forge
/// fetch is tried without one (a public repository).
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

/// The run's prompt: its granted parts, with tool text only for tools it has.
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

async fn run_adapter(adapter: &str, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    if adapter == "scripted" {
        return crate::scripted::run(ctx).await;
    }
    let harness = crate::registry::harness(adapter).ok_or_else(|| anyhow!("unsupported adapter: {adapter}"))?;
    harness.run(ctx).await
}

/// A `git` transport turn's checkout and the forge credential it opened.
#[derive(Default)]
struct GitState {
    prepared: Option<PreparedGitWorktree>,
    access: Option<ForgeGitAccess>,
}

/// Push what the turn left, when it has a git checkout.
async fn push(lease: &Lease, state: &GitState, keep: Option<&str>) -> anyhow::Result<GitPushReport> {
    match (state.prepared.as_ref(), lease.git.as_ref()) {
        (Some(prepared), Some(git)) => push_git_worktree(prepared, git, keep, state.access.as_ref(), lease.conflict_fix == Some(true)).await,
        _ => Ok(GitPushReport::default()),
    }
}

/// The push report as `complete` fields.
fn report_fields(fields: &mut Value, report: GitPushReport) {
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
}

/// The vault key this runtime holds, or why it has none (when it knows).
fn vault_key(shared: &Shared) -> Result<String, Option<String>> {
    let vault = shared.vault.lock().unwrap_or_else(|p| p.into_inner());
    vault.key.clone().ok_or_else(|| vault.error.clone())
}

/// Run one lease to its `complete` message. `keep_work` is set when the
/// control plane cancelled to steer the turn: its unfinished work is kept.
pub async fn run_chat_lease(shared: Arc<Shared>, lease: Lease, cancel: CancellationToken, keep_work: Arc<AtomicBool>) {
    let chat = chat_for_lease(lease.chat.as_ref(), lease.purpose, lease.conflict_fix.unwrap_or(false), tool_urls(&lease).as_ref());
    let sink = Arc::new(LeaseSink {
        shared: shared.clone(),
        surface: chat.surface,
        run_id: lease.run_id.clone(),
        lease_id: lease.lease_id.clone(),
        epoch: lease.epoch,
        redactor: Mutex::default(),
        usage: Mutex::new(no_usage()),
    });
    // The mint capability can spend the account's lineage, so it is redacted
    // like a credential.
    if let Some(broker) = lease.broker.as_ref() {
        sink.redact(&broker.token);
    }
    let started = Instant::now();
    let heartbeat = {
        let sink = sink.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(crate::config::HEARTBEAT_MS));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                sink.send(LeaseMessageKind::Heartbeat, json!({}));
            }
        })
    };

    let mut git = GitState::default();
    let mut credential: Option<RunCredential> = None;
    let outcome = turn(&shared, &lease, &chat, &sink, &cancel, &mut git, &mut credential).await;
    let usage = || reportable_usage(&sink.usage.lock().unwrap_or_else(|p| p.into_inner()), started.elapsed().as_millis() as f64);
    let redactor = sink.redactor();
    let outcome = match outcome {
        Ok((summary, output)) => match push(&lease, &git, None).await {
            Ok(report) => {
                let mut fields = json!({ "status": "completed", "summary": redactor.text(&summary), "usage": usage() });
                if let Some((key, value)) = output {
                    fields[key] = redactor.value(value);
                }
                report_fields(&mut fields, report);
                sink.send(LeaseMessageKind::Complete, fields);
                sink.log(&format!("completed {}", lease.run_id));
                Ok(())
            }
            Err(err) => Err(err),
        },
        Err(err) => Err(err),
    };
    if let Err(err) = outcome {
        let mut message = autopilot_worker_kit::error_text(&err);
        // A harness that rejects the token gets the one actionable failure; it
        // is never retried elsewhere, because the run is already failed here.
        if let Some(credential) = credential.as_ref() {
            if looks_like_credential_rejection(&message) {
                message = credential_rejected_message(&lease.adapter, &credential.env_var);
            }
        }
        let message = redactor.text(&message);
        let aborted = cancel.is_cancelled();
        // Whatever the harness committed reaches the branch; the control plane
        // decides whether to integrate it. A forge push lands on the branch
        // itself, so a cancelled turn's work is pushed only when the control
        // plane asked to keep it.
        let forge = matches!(lease.git, Some(LeaseGit::Forge(_)));
        let dropped = aborted && forge && !keep_work.load(Ordering::SeqCst);
        let keep = aborted.then(|| format!("Interrupted: {}", lease.task.title));
        let report = if dropped {
            GitPushReport::default()
        } else {
            push(&lease, &git, keep.as_deref()).await.unwrap_or_else(|push_error| {
                sink.log(&format!("could not push {}: {push_error:#}", lease.run_id));
                GitPushReport::default()
            })
        };
        let mut fields = json!({ "status": if aborted { "cancelled" } else { "failed" }, "error": message, "usage": usage() });
        report_fields(&mut fields, report);
        sink.send(LeaseMessageKind::Complete, fields);
        sink.log(&format!("failed {}: {message}", lease.run_id));
    }
    heartbeat.abort();
}

/// The turn itself: workspace, prompt, harness, output. Returns the summary
/// and the output field to complete with.
async fn turn(
    shared: &Arc<Shared>,
    lease: &Lease,
    chat: &LeaseChat,
    sink: &Arc<LeaseSink>,
    cancel: &CancellationToken,
    git_state: &mut GitState,
    credential_slot: &mut Option<RunCredential>,
) -> anyhow::Result<(String, Option<(&'static str, Value)>)> {
    if lease.adapter != "scripted" && crate::registry::harness(&lease.adapter).is_none() {
        bail!("unsupported adapter: {}", lease.adapter);
    }
    // Decrypt before touching the workspace: a credential that cannot be
    // opened fails the run with a clear reason, never a fallback login.
    if let Some(sealed) = lease.credential.as_ref().and_then(Option::as_ref) {
        let key = vault_key(shared).map_err(|error| {
            anyhow!(error.unwrap_or_else(|| "credential unavailable: this runtime has no wrapped vault key. Approve it and rewrap the vault.".into()))
        })?;
        let credential = decrypt_lease_credential(&key, sealed)?;
        sink.redact(&credential.value);
        *credential_slot = Some(credential);
    }

    let transport = lease.workspace.transport.unwrap_or(WorkspaceTransport::Shared);
    let mut worktree = PathBuf::from(&lease.workspace.path);
    let mut design = lease.task.design.clone();
    let mut tools = lease.tools.clone().flatten();
    let mut grants = chat.tool_grants.clone();
    // Git access for the harness's own commands, and what it starts from.
    let mut git_env: Vec<(String, String)> = Vec::new();
    let mut git_config: Vec<(String, String)> = Vec::new();
    let mut base_info: Option<(String, String, Option<usize>)> = None;
    if transport == WorkspaceTransport::Git {
        let config = &shared.git;
        if chat.workspace == ChatWorkspace::Scratch {
            worktree = scratch_path(config, chat.surface.as_str(), &lease.workstream_id, &lease.run_id);
        } else {
            let git = lease.git.as_ref().ok_or_else(|| anyhow!("control plane did not provide a git workspace"))?;
            let access = open_forge_access(lease_forge(git), &shared.identity.secret_key, sink);
            if lease_forge(git).is_some_and(|forge| forge.access.is_some()) && access.is_none() {
                bail!("the forge credential sealed to this runtime could not be opened; approve this runtime again and retry the run");
            }
            for value in access.iter().flat_map(|access| access.env.values()) {
                sink.redact(value);
            }
            if let LeaseGit::Mirror(mirror) = git {
                sink.redact(&mirror.token);
            }
            let fetching = |message: &str| {
                sink.emit("run.progress", json!({ "message": message, "step": 1, "total": 3 }).as_object().cloned().unwrap_or_default())
            };
            fetching(if lease_forge(git).is_some() { "Fetching the repository from its forge" } else { "Fetching the workstream from the control plane" });
            let forge_url = lease_forge(git).map(|forge| forge.url.clone()).unwrap_or_default();
            let fallback_sink = sink.clone();
            let on_fallback = move |reason: &str| {
                fallback_sink.log(&format!("could not fetch {forge_url} directly ({reason}); fetching the base from the control plane"))
            };
            let prepared = prepare_git_worktree(config, &lease.workstream_id, git, &lease.workspace.base_branch, access.as_ref(), &on_fallback, &fetching).await?;
            worktree = prepared.path.clone();
            git_env = prepared.git_env.clone();
            git_config = prepared.git_config.clone();
            base_info = Some((prepared.base_ref.clone(), prepared.base_sha.clone(), prepared.fetched_refs));
            git_state.prepared = Some(prepared);
            git_state.access = access;
            design = materialise_design(&worktree, design).await?;
            let (key, missing) = match vault_key(shared) {
                Ok(key) => (Some(key), String::new()),
                Err(error) => {
                    (None, error.unwrap_or_else(|| "project files unavailable: this runtime has no wrapped vault key. Approve it and rewrap the vault.".into()))
                }
            };
            let noting = |message: &str| sink.emit("run.progress", json!({ "message": message }).as_object().cloned().unwrap_or_default());
            let files = lease.project_files.as_deref().unwrap_or_default();
            restore_project_files(&worktree, files, key.as_deref(), &missing, &|secret| sink.redact(secret), &noting).await?;
        }
        tools = rebase_tools(&config.control_base, tools);
        grants = rebase_tool_grants(&config.control_base, grants);
    } else if chat.workspace != ChatWorkspace::Scratch && !worktree.as_os_str().is_empty() {
        // A shared checkout still needs the run's own forge credential: the
        // agent fetches and lists refs itself, and the token must not be in a
        // config file. Opening it here also proves it before the harness starts.
        let access = open_forge_access(lease.workspace.forge.as_ref(), &shared.identity.secret_key, sink);
        if lease.workspace.forge.as_ref().is_some_and(|forge| forge.access.is_some()) && access.is_none() {
            bail!("the forge credential sealed to this runtime could not be opened; approve this runtime again and retry the run");
        }
        for value in access.iter().flat_map(|access| access.env.values()) {
            sink.redact(value);
        }
        let prepared = prepare_shared_checkout(&worktree, &lease.workspace.base_branch, lease.workspace.forge.as_ref(), access.as_ref()).await?;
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
    // The base is recorded before the harness starts, so review can name the
    // exact commit this run fetched rather than the branch it expected.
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

    let mut task = Task {
        title: lease.task.title.clone(),
        objective: lease.task.objective.clone(),
        risk: lease.task.risk.clone(),
        attachments: lease.task.attachments.iter().flatten().map(|data| TaskAttachment { data: data.clone(), path: None }).collect(),
        design,
    };
    // Images travel with the lease and are written into the workspace; the
    // prompt names their absolute paths.
    if let Some(attachments) = lease.task.attachments.as_ref().filter(|list| !list.is_empty()) {
        let (files, section) = prepare_attachments(&worktree, attachments).await?;
        task.objective = [task.objective.as_str(), section.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("\n\n");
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
    if let Some(context) = chat.context_file.as_ref() {
        // The file is the last place before a harness sees the snapshot, so
        // long lines are wrapped here too.
        let path = worktree.join(&context.file);
        write_private(&path, &wrap_planning_context(&task.objective, PLANNING_CONTEXT_MAX_LINE_LENGTH)).await?;
        task.objective = context.objective.replace("{path}", &path.display().to_string());
    }

    let worktree_text = worktree.display().to_string();
    let chat_with_grants = LeaseChat { tool_grants: grants.clone(), ..chat.clone() };
    let prompt = compose_run_prompt(
        &chat_with_grants,
        &task,
        &worktree_text,
        &lease.workspace.branch,
        &lease.workspace.base_branch,
        &lease.workspace.base_ref,
    );
    let ctx = AdapterContext {
        run_id: lease.run_id.clone(),
        workspace_kind: chat.workspace,
        prompt,
        workstream_id: Some(lease.workstream_id.clone()),
        worktree: worktree.clone(),
        tools,
        tool_grants: grants,
        resume_session_id: lease.resume_session_id.clone().flatten(),
        profile: lease.profile.clone(),
        credential: credential_slot.clone(),
        git_env,
        git_config,
        billing: lease.billing.clone(),
        broker: lease.broker.clone(),
        control_base: Some(shared.git.control_base.clone()),
        branch: lease.workspace.branch.clone(),
        base_branch: Some(lease.workspace.base_branch.clone()),
        workstream_branch: Some(lease.workspace.base_ref.clone()),
        model: lease.model.clone(),
        task,
        sink: sink.clone(),
        cancel: cancel.clone(),
    };
    let result = run_adapter(&lease.adapter, &ctx).await?;

    let Some(output) = chat.output.as_ref() else { return Ok((result.summary, None)) };
    let path = worktree.join(&output.file);
    match tokio::fs::symlink_metadata(&path).await {
        // No output file: the harness stopped to say something instead. Its
        // own words only, never the adapter's fallback summary.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok((result.reply.unwrap_or_default(), None)),
        Err(err) => Err(err.into()),
        Ok(meta) => {
            if !meta.is_file() || meta.len() as usize > output.max_bytes {
                bail!(
                    "The {} artifact must be a JSON file under {} MB.",
                    chat.surface.as_str(),
                    (output.max_bytes as f64 / (1024.0 * 1024.0)).round()
                );
            }
            let parsed: Value = serde_json::from_slice(&tokio::fs::read(&path).await?)?;
            let key = if shared.protocol() >= 2 { "output" } else { "artifact" };
            Ok((result.summary, Some((key, parsed))))
        }
    }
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
