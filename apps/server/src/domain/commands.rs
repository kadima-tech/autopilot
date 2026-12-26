use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::commands::CommandInput;
use autopilot_contracts::configuration::ConfigurationRequestView;
use autopilot_contracts::stream::{cancel_run as stream_cancel_run, StreamHintKind};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use crate::domain::project_notes::{self, Step};
use crate::domain::projector::lock_workstream;
use crate::domain::settings_audit::SETTINGS_ACTOR;
use crate::domain::store::{append_chat, append_workstream};
use crate::domain::work_updates;
use crate::domain::project_tasks::{self, TicketWrite};
use crate::domain::{
    app_settings, app_update, chat, client_devices, configuration, design_review, design_tickets, harness_credentials, harness_profiles, initiatives, jev_routing, mcp_oauth, note_capture, owed_messages,
    project_mcps, project_vault, projects, signals, workspace,
};
use crate::stream;

const PUSHES_VAULT: &[&str] = &["harness.vault.save", "harness.vault.rewrap", "harness.credential.save", "harness.vault.rotate"];


pub fn pushes_vault(kind: &str) -> bool {
    PUSHES_VAULT.contains(&kind)
}

pub fn done(result: Value) -> Value {
    json!({ "ok": true, "result": result })
}

pub fn refused(error: impl Into<String>) -> Value {
    json!({ "ok": false, "error": error.into() })
}

pub fn answer(outcome: Result<Value, String>) -> Value {
    match outcome {
        Ok(result) => done(result),
        Err(error) => refused(error),
    }
}

fn chat_answer(outcome: Result<Value, chat::ChatError>) -> Value {
    answer(outcome.map_err(|error| error.message))
}

async fn commit_projects<T>(mut tx: Transaction<'_, Postgres>, outcome: &Result<T, String>) -> sqlx::Result<()> {
    if outcome.is_ok() {
        stream::publish_hint(&mut tx, StreamHintKind::Projects).await?;
    }
    tx.commit().await
}

async fn publish_configuration_update(tx: &mut PgConnection, request: &ConfigurationRequestView) -> anyhow::Result<()> {
    let payload: Map<String, Value> = serde_json::from_value(json!({
        "requestId": request.id,
        "status": request.status,
        "scope": request.value_scope,
        "setBy": request.set_by,
        "setAt": request.set_at,
    }))?;
    append_chat(tx, ChatSurface::Planning, &request.conversation_id, None, "config.updated", &payload, SETTINGS_ACTOR).await?;
    Ok(())
}

pub async fn unarchive_workstream(db: &PgPool, workstream_id: &str, actor_id: &str) -> anyhow::Result<Value> {
    let mut tx = db.begin().await?;
    let branch: Option<String> = sqlx::query_scalar("select branch from workstreams where id = $1").bind(workstream_id).fetch_optional(&mut *tx).await?;
    let Some(branch) = branch else { return Ok(refused("Unknown workstream")) };
    append_workstream(&mut tx, workstream_id, &[("workstream.unarchived", json!({ "reason": "restored by user" }))], actor_id).await?;
    tx.commit().await?;
    Ok(done(json!({ "workstreamId": workstream_id, "archived": false, "branch": branch })))
}

async fn run_workstream(tx: &mut PgConnection, run_id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("select workstream_id from runs where id = $1").bind(run_id).fetch_optional(tx).await
}

pub async fn cancel_run_command(db: &PgPool, run_id: &str, actor_id: &str) -> anyhow::Result<Value> {
    Ok(if cancel_run(db, run_id, actor_id, "cancelled by user").await? { json!({ "ok": true }) } else { refused("Unknown run") })
}

pub async fn cancel_run(db: &PgPool, run_id: &str, actor_id: &str, reason: &str) -> anyhow::Result<bool> {
    let mut tx = db.begin().await?;
    let Some(workstream_id) = run_workstream(&mut tx, run_id).await? else { return Ok(false) };
    lock_workstream(&mut tx, &workstream_id).await?;
    let cancelling: Option<String> =
        sqlx::query_scalar("update runs set finished_at = now() where id = $1 and status not in ('completed','failed','cancelled') returning id")
            .bind(run_id)
            .fetch_optional(&mut *tx)
            .await?;
    if cancelling.is_some() {
        owed_messages::hold(&mut tx, &workstream_id).await?;
        append_workstream(&mut tx, &workstream_id, &[("run.cancelled", json!({ "runId": run_id, "reason": reason }))], actor_id).await?;
        crate::domain::device_permission::withdraw(&mut tx, run_id).await?;
    }
    stream::publish(&mut tx, &stream_cancel_run(run_id)).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn message_run(db: &PgPool, run_id: &str, text: &str, actor_id: &str) -> anyhow::Result<Value> {
    let mut tx = db.begin().await?;
    let Some(workstream_id) = run_workstream(&mut tx, run_id).await? else { return Ok(refused("Unknown run")) };
    lock_workstream(&mut tx, &workstream_id).await?;
    for seq in append_workstream(&mut tx, &workstream_id, &[("user.message", json!({ "runId": run_id, "text": text, "attachments": [] }))], actor_id).await? {
        owed_messages::owe(&mut tx, &workstream_id, seq).await?;
    }
    tx.commit().await?;
    signals::look_again();
    Ok(json!({ "ok": true }))
}

pub async fn execute(db: &PgPool, command: &CommandInput, actor_id: &str) -> anyhow::Result<Value> {
    Ok(match command {
        CommandInput::AppSettingsUpdate(input) => match app_settings::save_app_settings(db, input).await? {
            Ok(settings) => done(json!({ "settings": settings })),
            Err(error) => refused(error),
        },
        CommandInput::AppUpdate(_) => answer(app_update::apply_app_update(db).await?),
        CommandInput::DeviceRegister(input) => answer(client_devices::register(db, input).await?.map(|device| json!({ "device": device }))),
        CommandInput::LayoutSave(input) => match workspace::save_layout(db, &input.layout, input.revision).await? {
            Ok(config) => done(json!({ "workspace": config })),
            Err(error) => refused(error),
        },
        CommandInput::LayoutReset(_) => done(json!({ "workspace": workspace::reset_layout(db).await? })),
        CommandInput::ProjectNoteCreate(input) => answer(project_notes::create(db, input).await?),
        CommandInput::ProjectNoteUpdate(input) => {
            let edit = Step::Update { title: input.title.as_deref(), body: input.body.as_deref() };
            answer(project_notes::step(db, &input.project_id, &input.note_id, input.expected_revision, edit).await?)
        }
        CommandInput::ProjectNoteShape(input) => {
            answer(project_notes::step(db, &input.project_id, &input.note_id, input.expected_revision, Step::Shape).await?)
        }
        CommandInput::ProjectNoteArchive(input) => {
            answer(project_notes::step(db, &input.project_id, &input.note_id, input.expected_revision, Step::Archive).await?)
        }
        CommandInput::ProjectNoteRestore(input) => {
            answer(project_notes::step(db, &input.project_id, &input.note_id, input.expected_revision, Step::Restore).await?)
        }
        CommandInput::ProjectNoteTransfer(input) => match project_notes::transfer(db, input, SETTINGS_ACTOR).await? {
            Ok(moved) => moved,
            Err(error) => refused(error),
        },
        CommandInput::ProjectTaskSkipDesign(input) => answer(design_tickets::skip_design_gate(db, input, SETTINGS_ACTOR).await?),
        CommandInput::ProjectTaskIgnore(input) => answer(project_tasks::write_ticket(db, TicketWrite::Ignore(input)).await?),
        CommandInput::ProjectTaskWorker(input) => answer(project_tasks::write_ticket(db, TicketWrite::Worker(input)).await?),
        CommandInput::ProjectTaskAssign(input) => answer(project_tasks::write_ticket(db, TicketWrite::Assign(input)).await?),
        CommandInput::ProjectTaskDelete(input) => answer(project_tasks::delete_ticket(db, &input.task_id).await?),
        CommandInput::NoteCaptureAck(input) => match note_capture::acknowledge(db, &input.capture_id).await? {
            Some(capture) => done(json!({ "capture": capture })),
            None => refused("Unknown note capture"),
        },
        CommandInput::NoteCapture(input) => answer(note_capture::capture(db, &input.title, &input.body, SETTINGS_ACTOR).await?),
        CommandInput::NoteCaptureResolve(input) => answer(note_capture::resolve(db, &input.capture_id, &input.project_id, SETTINGS_ACTOR).await?),
        CommandInput::NoteCaptureRetry(input) => answer(note_capture::retry(db, &input.capture_id).await?),
        CommandInput::HarnessProfileImport(input) => {
            crate::plugins::refresh_harness_registry(db).await?;
            answer(harness_profiles::import_profile(db, &input.harness_id, &input.path, input.name.as_deref(), input.settings.as_ref()).await?)
        }
        CommandInput::HarnessProfileCreate(input) => {
            crate::plugins::refresh_harness_registry(db).await?;
            answer(harness_profiles::create_profile(db, &input.harness_id, &input.name, input.settings.as_ref()).await?.map(|profile| json!({ "profile": profile })))
        }
        CommandInput::HarnessProfileUpdate(input) => {
            crate::plugins::refresh_harness_registry(db).await?;
            answer(harness_profiles::update_settings(db, &input.profile_id, &input.settings).await?.map(|profile| json!({ "profile": profile })))
        }
        CommandInput::HarnessProfileDelete(input) => match harness_profiles::delete_profile(db, &input.profile_id).await? {
            true => done(json!({ "profileId": input.profile_id })),
            false => refused("Unknown profile"),
        },
        CommandInput::ProjectApplicationSave(input) => answer(projects::save_application(db, input).await?),
        CommandInput::ProjectRoutingSave(input) => answer(jev_routing::save_project_routing(db, input).await?),
        CommandInput::ProjectReorder(input) => answer(projects::reorder(db, &input.project_ids).await?),
        CommandInput::ProjectMcpSave(input) => {
            crate::plugins::refresh_harness_registry(db).await?;
            let mut tx = db.begin().await?;
            let saved = project_mcps::save_project_mcp(&mut tx, &input.project_id, input.mcp_id.as_deref(), &input.fields).await?;
            commit_projects(tx, &saved).await?;
            answer(saved.map(|(mcp, created)| json!({ "mcp": mcp, "created": created })))
        }
        CommandInput::ProjectMcpRemove(input) => {
            let mut tx = db.begin().await?;
            let removed = project_mcps::remove_project_mcp(&mut tx, &input.project_id, &input.mcp_id).await?;
            commit_projects(tx, &removed).await?;
            answer(removed.map(|name| json!({ "mcpId": input.mcp_id, "name": name })))
        }
        CommandInput::ProjectMcpCredential(input) => {
            let mut tx = db.begin().await?;
            let requested = project_mcps::request_project_mcp_credential(&mut tx, &input.project_id, &input.mcp_id, &input.env_var, None).await?;
            tx.commit().await?;
            answer(requested.map(|(request, _)| json!({ "request": request })))
        }
        CommandInput::ProjectMcpOAuthStart(input) => {
            let started = mcp_oauth::start(db, &input.project_id, &input.mcp_id, &input.api_url, input.redirect_uri.as_deref()).await?;
            if started.is_err() {
                let mut conn = db.acquire().await?;
                stream::publish_hint(&mut conn, StreamHintKind::Projects).await?;
            }
            answer(started.map(|url| json!({ "authorizationUrl": url })))
        }
        CommandInput::ProjectMcpOAuthDisconnect(input) => {
            let mut tx = db.begin().await?;
            let disconnected = project_mcps::disconnect_project_mcp_oauth(&mut tx, &input.project_id, &input.mcp_id).await?;
            commit_projects(tx, &disconnected).await?;
            answer(disconnected.map(|mcp| json!({ "mcp": mcp })))
        }
        CommandInput::ConfigValueSave(input) => {
            let mut tx = db.begin().await?;
            let saved = configuration::save_configuration_value(&mut tx, &input.request_id, &input.value, input.scope, SETTINGS_ACTOR).await?;
            if let Ok(request) = &saved {
                publish_configuration_update(&mut tx, request).await?;
            }
            tx.commit().await?;
            answer(saved.map(|request| json!({ "request": request })))
        }
        CommandInput::ConfigValueRevoke(input) => {
            let mut tx = db.begin().await?;
            let revoked = configuration::revoke_configuration_value(&mut tx, &input.request_id).await?;
            if let Ok(request) = &revoked {
                publish_configuration_update(&mut tx, request).await?;
            }
            tx.commit().await?;
            answer(revoked.map(|request| json!({ "request": request })))
        }
        CommandInput::WorkstreamReport(input) => answer(work_updates::from_user(db, &input.workstream_id, &input.text, input.request_key.as_deref()).await?),
        CommandInput::WorkstreamUnarchive(input) => unarchive_workstream(db, &input.workstream_id, SETTINGS_ACTOR).await?,
        CommandInput::RunCancel(input) => cancel_run_command(db, &input.run_id, actor_id).await?,
        CommandInput::RunMessage(input) => message_run(db, &input.run_id, &input.text, SETTINGS_ACTOR).await?,
        CommandInput::DesignCountSet(input) => answer(design_review::set_design_count(db, input).await?),
        CommandInput::DesignDirectionDecide(input) => answer(design_review::decide_design_direction(db, input, SETTINGS_ACTOR).await?),
        CommandInput::HarnessVaultSave(input) => answer(harness_credentials::save_vault(db, input).await?.map(|vault| json!({ "vault": vault }))),
        CommandInput::HarnessVaultRewrap(input) => {
            answer(harness_credentials::rewrap_vault(db, &input.recipients).await?.map(|vault| json!({ "vault": vault })))
        }
        CommandInput::HarnessCredentialSave(input) => {
            answer(harness_credentials::save_credential(db, input).await?.map(|credential| json!({ "credential": credential })))
        }
        CommandInput::HarnessVaultRotate(input) => answer(harness_credentials::rotate_vault(db, input).await?.map(|vault| json!({ "vault": vault }))),
        CommandInput::ProjectVaultFileSave(input) => answer(project_vault::save_vault_file(db, input).await?.map(|file| json!({ "file": file }))),
        CommandInput::ProjectNotePromote(input) => answer(project_notes::promote(db, input).await?),
        CommandInput::ProjectAssignRepository(input) => answer(projects::assign_repository(db, input).await?),
        CommandInput::ProjectRemoveRepository(input) => answer(projects::remove_repository(db, input).await?),
        CommandInput::ProjectRepositoryLinkCheckout(input) => answer(project_vault::link_checkout(db, input).await?),
        CommandInput::InitiativeEdit(input) => {
            let actor = initiatives::InitiativeActor::user(SETTINGS_ACTOR);
            let applied = initiatives::apply_initiative_operation(db, &input.project_id, &input.change, &actor).await?;
            answer(applied.map(|(message, initiative, _)| json!({ "message": message, "initiative": initiative })))
        }
        CommandInput::ProjectVaultFileRemove(input) => {
            answer(project_vault::remove_vault_file(db, input).await?.map(|()| json!({ "fileId": input.file_id })))
        }
        CommandInput::ChatHarnessSelect(input) => chat_answer(chat::select_harness(db, input).await?),
        CommandInput::ChatPendingUpdate(input) => chat_answer(chat::update_pending(db, input).await?),
        CommandInput::ChatPendingRemove(input) => chat_answer(chat::remove_pending(db, input).await?),
        other => anyhow::bail!("{} is not run by this server", other.kind()),
    })
}
