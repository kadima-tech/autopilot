//! An agent's retained access to an external environment: revoking a grant,
//! storing its issued credential, completing a setup step, and the agent's
//! access tools (propose an identity, read through a grant, ask for one write
//! and use it). Port of `apps/api/src/domain/access-grants.ts`. Finishing
//! setup closes the run's "Verify setup" approvals, appending
//! `approval.resolved` with the workstream's projection. Deciding an access
//! approval (`precheckAccessApproval`, `resolveAccessApproval`) is here too,
//! for `approval_resolution.rs`; the TypeScript copy stays for the
//! TypeScript hub and the investigation tool.

use anyhow::Result;
use autopilot_contracts::access_grants::{
    access_environment_key, access_grant_fields, next_setup_step_text, remaining_setup_steps, AccessGrantView, AccessSetupStep,
    ACCESS_SETUP_MODES, ACCESS_WRITE_NEVER_RETAINED,
};
use autopilot_contracts::harness_credentials::is_credential_ciphertext;
use autopilot_contracts::js;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::stored_json;
use crate::domain::access_grant_store::{load_grant_row, map_grant};
use crate::domain::agent_tools::{js_string, text_field, AgentRun, Refusal, ToolAnswer};
use crate::domain::harness_credentials::runtime_vault_access;
use crate::domain::ids::new_id;
use crate::domain::settings_audit::{self, AuditInput, SETTINGS_ACTOR};
use crate::domain::store::append_workstream;
use crate::domain::vault::INSTALL_VAULT_ID;

/// Revoke through the vault: the ciphertext is deleted, so no later run can read. `None` for an unknown grant.
pub async fn revoke_access(db: &PgPool, grant_id: &str) -> sqlx::Result<Option<AccessGrantView>> {
    let mut tx = db.begin().await?;
    let Some(row) = load_grant_row(&mut *tx, grant_id).await? else { return Ok(None) };
    let grant = map_grant(&row)?;
    if grant.state == "revoked" {
        return Ok(Some(grant));
    }
    sqlx::query("update access_grants set state = 'revoked', ciphertext = null, revoked_at = now(), updated_at = now() where id = $1")
        .bind(grant_id)
        .execute(&mut *tx)
        .await?;
    audit(&mut tx, "access.revoke", &grant).await?;
    let revoked = load_grant_row(&mut *tx, grant_id).await?.map(|row| map_grant(&row)).transpose()?;
    tx.commit().await?;
    Ok(revoked)
}

async fn audit(tx: &mut PgConnection, action: &str, grant: &AccessGrantView) -> sqlx::Result<()> {
    audit_by(tx, action, grant, SETTINGS_ACTOR, json!({})).await
}

async fn audit_by(tx: &mut PgConnection, action: &str, grant: &AccessGrantView, actor_id: &str, detail: Value) -> sqlx::Result<()> {
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action,
            subject_kind: "credential",
            subject_id: &grant.id,
            subject_label: &format!("{} · {}", grant.identity, grant.environment),
            actor_id,
            detail,
        },
    )
    .await
}

async fn load_grant(tx: &mut PgConnection, grant_id: &str) -> sqlx::Result<AccessGrantView> {
    let row = load_grant_row(&mut *tx, grant_id).await?.ok_or(sqlx::Error::RowNotFound)?;
    map_grant(&row)
}

async fn update_steps(tx: &mut PgConnection, grant_id: &str, steps: &[AccessSetupStep]) -> Result<()> {
    sqlx::query("update access_grants set setup = $2::jsonb, updated_at = now() where id = $1")
        .bind(grant_id)
        .bind(serde_json::to_value(steps)?)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// The pending follow-up cards of one grant that ask for `next`.
async fn open_followups(tx: &mut PgConnection, grant_id: &str, next: &str) -> sqlx::Result<Vec<PgRow>> {
    let pending = sqlx::query("select * from approvals where action = 'access_followup' and status = 'pending'").fetch_all(&mut *tx).await?;
    let mut open = Vec::new();
    for approval in pending {
        let scope = stored_json(&approval.try_get::<Value, _>("scope")?);
        if scope.get("grantId").and_then(Value::as_str) == Some(grant_id) && scope.get("next").and_then(Value::as_str) == Some(next) {
            open.push(approval);
        }
    }
    Ok(open)
}

/// Setup finished by itself: the "Verify setup" cards have nothing left to ask.
async fn close_setup_followups(tx: &mut PgConnection, grant_id: &str) -> Result<()> {
    for approval in open_followups(tx, grant_id, "verify_setup").await? {
        let approval_id: String = approval.try_get("id")?;
        sqlx::query("update approvals set status = 'approved', note = 'Setup verified', resolved_at = now(), resolved_by = 'system' where id = $1")
            .bind(&approval_id)
            .execute(&mut *tx)
            .await?;
        let payload = json!({ "approvalId": approval_id, "decision": "approved", "note": "Setup verified" });
        append_workstream(tx, &approval.try_get::<String, _>("workstream_id")?, &[("approval.resolved", payload)], "system").await?;
    }
    Ok(())
}

/// A grant is ready only when every step, including the credential, is done.
async fn settle_setup(tx: &mut PgConnection, grant_id: &str) -> Result<AccessGrantView> {
    let grant = load_grant(tx, grant_id).await?;
    if grant.state != "setup_pending" || !remaining_setup_steps(&grant.setup).is_empty() {
        return Ok(grant);
    }
    sqlx::query("update access_grants set state = 'ready', updated_at = now() where id = $1").bind(grant_id).execute(&mut *tx).await?;
    audit(tx, "access.ready", &grant).await?;
    close_setup_followups(tx, grant_id).await?;
    Ok(load_grant(tx, grant_id).await?)
}

/// The user marks a manual step they performed (a merged PR, a console step).
pub async fn complete_setup_step(db: &PgPool, grant_id: &str, step_id: &str) -> Result<Result<AccessGrantView, String>> {
    let mut tx = db.begin().await?;
    let Some(row) = load_grant_row(&mut *tx, grant_id).await? else { return Ok(Err("Unknown access grant".into())) };
    let grant = map_grant(&row)?;
    if grant.state != "setup_pending" {
        return Ok(Err("This grant is not waiting for setup".into()));
    }
    let Some(step) = grant.setup.iter().find(|candidate| candidate.id == step_id) else { return Ok(Err("Unknown setup step".into())) };
    // The credential step is satisfied by the vault, never by a claim.
    if step.kind == "credential" {
        return Ok(Err("Store the credential in the vault to finish this step".into()));
    }
    let steps: Vec<AccessSetupStep> =
        grant.setup.iter().map(|step| AccessSetupStep { done: step.done || step.id == step_id, ..step.clone() }).collect();
    update_steps(&mut tx, grant_id, &steps).await?;
    let settled = settle_setup(&mut tx, grant_id).await?;
    tx.commit().await?;
    Ok(Ok(settled))
}

/// Store the issued credential for one grant: the native app's ciphertext
/// under the vault key, never plaintext.
pub async fn store_access_credential(db: &PgPool, grant_id: &str, ciphertext: &Value) -> Result<Result<AccessGrantView, String>> {
    let mut tx = db.begin().await?;
    let Some(row) = load_grant_row(&mut *tx, grant_id).await? else { return Ok(Err("Unknown access grant".into())) };
    let grant = map_grant(&row)?;
    if grant.state != "setup_pending" && grant.state != "ready" {
        return Ok(Err("Approve the agent identity before storing its credential".into()));
    }
    if !is_credential_ciphertext(ciphertext) {
        return Ok(Err("The credential must be the native app's ciphertext envelope".into()));
    }
    let vault: Option<String> = sqlx::query_scalar("select id from credential_vaults where id = $1").bind(INSTALL_VAULT_ID).fetch_optional(&mut *tx).await?;
    let Some(vault_id) = vault else { return Ok(Err("Create the vault in the native app before storing a credential".into())) };
    sqlx::query("update access_grants set ciphertext = $2::jsonb, vault_id = $3, updated_at = now() where id = $1")
        .bind(grant_id)
        .bind(ciphertext)
        .bind(vault_id)
        .execute(&mut *tx)
        .await?;
    let steps: Vec<AccessSetupStep> =
        grant.setup.iter().map(|step| AccessSetupStep { done: step.done || step.kind == "credential", ..step.clone() }).collect();
    update_steps(&mut tx, grant_id, &steps).await?;
    let rotated = js::truthy(row.try_get::<Option<Value>, _>("ciphertext")?.as_ref());
    audit(&mut tx, if rotated { "access.credential.rotate" } else { "access.credential.store" }, &grant).await?;
    let settled = settle_setup(&mut tx, grant_id).await?;
    tx.commit().await?;
    Ok(Ok(settled))
}

/// `typeof value === "string" ? value.trim().slice(0, max) : ""`.
fn text(value: Option<&Value>, max: usize) -> String {
    value.and_then(Value::as_str).map(|text| js::truncate(js::trim(text), max)).unwrap_or_default()
}

fn fields(grant: &AccessGrantView) -> String {
    access_grant_fields(&grant.id, &grant.environment, &grant.identity, &grant.state_label)
}

fn proposal_steps(value: Option<&Value>) -> Vec<AccessSetupStep> {
    let mut steps: Vec<AccessSetupStep> = value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, item)| {
            let step = item.as_object();
            let body = text(step.and_then(|step| step.get("text")), 600);
            if !(item.is_object() || item.is_array()) || body.is_empty() {
                return None;
            }
            let owner = Some(text(step.and_then(|step| step.get("owner")), 80)).filter(|owner| !owner.is_empty()).unwrap_or_else(|| "You".into());
            Some(AccessSetupStep { id: format!("step_{}", index + 1), owner, text: body, kind: "manual", done: false })
        })
        .collect();
    steps.push(AccessSetupStep {
        id: "credential".into(),
        owner: "Environment administrator".into(),
        text: "Store the issued agent credential for this environment in the vault.".into(),
        kind: "credential",
        done: false,
    });
    steps
}

fn setup_summary(steps: &[AccessSetupStep]) -> String {
    steps.iter().enumerate().map(|(index, step)| format!("{}. {}: {}", index + 1, step.owner, step.text)).collect::<Vec<_>>().join("\n")
}

async fn append_note(tx: &mut PgConnection, run: &AgentRun, message: &str) -> Result<()> {
    append_workstream(tx, &run.workstream_id, &[("run.progress", json!({ "runId": run.run_id, "message": message }))], "worker").await?;
    Ok(())
}

/// An approval on the run, with the `approval.requested` event that shows it.
pub async fn request_approval(tx: &mut PgConnection, run: &AgentRun, action: &str, title: &str, detail: &str, scope: Value) -> Result<String> {
    let approval_id = new_id("apv");
    insert_approval(tx, run, &approval_id, action, title, detail, scope).await?;
    Ok(approval_id)
}

/// As [`request_approval`], under an id the caller already stored elsewhere.
pub async fn insert_approval(tx: &mut PgConnection, run: &AgentRun, approval_id: &str, action: &str, title: &str, detail: &str, scope: Value) -> Result<()> {
    sqlx::query(
        "insert into approvals (id, workstream_id, task_id, run_id, action, scope, status)
         values ($1,$2,$3,$4,$5,$6::jsonb,'pending')",
    )
    .bind(approval_id)
    .bind(&run.workstream_id)
    .bind(&run.task_id)
    .bind(&run.run_id)
    .bind(action)
    .bind(&scope)
    .execute(&mut *tx)
    .await?;
    let payload = json!({
        "approvalId": approval_id,
        "runId": run.run_id,
        "action": action,
        "title": title,
        "detail": detail,
        "severity": "normal",
        "scope": scope,
    });
    append_workstream(tx, &run.workstream_id, &[("approval.requested", payload)], "worker").await?;
    Ok(())
}

/// A needs-you card with exactly one action (`requestFollowup`): a blocked
/// setup or a declined request stays visible with what remains.
async fn request_followup(tx: &mut PgConnection, run: &AgentRun, grant: &AccessGrantView, next: &str, extra: Map<String, Value>) -> Result<String> {
    let (title, approve, body) = match next {
        "verify_setup" => (
            "Waiting for access setup",
            "Verify setup",
            format!("{}\n\nRemaining: {}", fields(grant), next_setup_step_text(&grant.setup).unwrap_or_else(|| "verification".into())),
        ),
        "reconsider_identity" => (
            "Identity declined · Needs you",
            "Request a fresh identity review",
            format!("{}\n\nSetup has not started. The run still needs an approved identity for {}.", fields(grant), grant.environment),
        ),
        _ => (
            "Write declined · Needs you",
            "Request a fresh write review",
            format!("{}\n\nThe write remains unperformed. Retained read is still active.", fields(grant)),
        ),
    };
    let mut scope = json!({
        "grantId": grant.id,
        "environment": grant.environment,
        "identity": grant.identity,
        "next": next,
        "approveLabel": approve,
        "declineLabel": null,
        "alwaysAsk": true,
    });
    scope.as_object_mut().expect("an object").extend(extra);
    request_approval(tx, run, "access_followup", title, &body, scope).await
}

async fn request_verify_followup(tx: &mut PgConnection, run: &AgentRun, grant: &AccessGrantView) -> Result<String> {
    request_followup(tx, run, grant, "verify_setup", Map::new()).await
}

fn identity_scope(grant: &AccessGrantView, explanation: &str) -> Value {
    json!({
        "grantId": grant.id,
        "environment": grant.environment,
        "identity": grant.identity,
        "approveLabel": "Approve agent identity",
        "declineLabel": "Decline identity",
        "alwaysAsk": true,
        "explanation": explanation,
    })
}

/// `requestWriteApproval`: one write, approved once and never retained; `extra` binds an investigation command.
pub(crate) async fn request_write_approval(tx: &mut PgConnection, run: &AgentRun, grant: &AccessGrantView, target: &str, operation: &str, extra: Map<String, Value>) -> Result<String> {
    let detail = [
        fields(grant),
        format!("Target: {target}\nOperation: {operation}"),
        "One write. It is performed only if you approve it, and it is not retained.".into(),
    ]
    .join("\n\n");
    let mut scope = json!({
        "grantId": grant.id,
        "environment": grant.environment,
        "identity": grant.identity,
        "target": target,
        "operation": operation,
        "approveLabel": "Approve one write",
        "declineLabel": "Decline write",
        "alwaysAsk": true,
    });
    scope.as_object_mut().expect("an object").extend(extra);
    request_approval(tx, run, "access_write", "Approve one write", &detail, scope).await
}

/// Propose an identity for an environment. An environment that already has a
/// live grant reuses it, so a later run never asks again.
pub async fn propose_access(db: &PgPool, run: &AgentRun, input: &Map<String, Value>) -> Result<ToolAnswer> {
    let environment = text(input.get("environment"), 200);
    let identity = text(input.get("identity"), 200);
    let kind = text(input.get("kind"), 80);
    if environment.is_empty() {
        return Ok(Err(Refusal::new("An environment name is required")));
    }
    if identity.is_empty() {
        return Ok(Err(Refusal::new("The agent identity name is required")));
    }
    if kind.is_empty() {
        return Ok(Err(Refusal::new("The kind of environment is required")));
    }
    let setup_mode = input.get("setupMode").and_then(Value::as_str).filter(|mode| ACCESS_SETUP_MODES.contains(mode)).unwrap_or("manual");
    let key = access_environment_key(&environment);
    if key.is_empty() {
        return Ok(Err(Refusal::new("The environment name needs letters or digits")));
    }
    let mut tx = db.begin().await?;
    let existing = sqlx::query(
        "select * from access_grants
          where project_id = $1 and environment_key = $2 and identity = $3 and state <> 'revoked'
          order by created_at desc limit 1",
    )
    .bind(&run.project_id)
    .bind(&key)
    .bind(&identity)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(existing) = &existing {
        if existing.try_get::<String, _>("state")? != "declined" {
            return Ok(Ok(json!({ "grant": map_grant(existing)?, "approvalId": null })));
        }
    }
    let steps = proposal_steps(input.get("steps"));
    let steps_json = serde_json::to_value(&steps)?;
    let grant_id = match &existing {
        Some(existing) => {
            let grant_id: String = existing.try_get("id")?;
            sqlx::query(
                "update access_grants set state = 'awaiting_identity', setup_mode = $2, setup = $3::jsonb,
                        environment = $4, kind = $5, updated_at = now() where id = $1",
            )
            .bind(&grant_id)
            .bind(setup_mode)
            .bind(&steps_json)
            .bind(&environment)
            .bind(&kind)
            .execute(&mut *tx)
            .await?;
            grant_id
        }
        None => {
            let grant_id = new_id("gnt");
            sqlx::query(
                "insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, setup_mode, setup)
                 values ($1,$2,$3,$4,$5,$6,'awaiting_identity',$7,$8::jsonb)",
            )
            .bind(&grant_id)
            .bind(&run.project_id)
            .bind(&environment)
            .bind(&key)
            .bind(&kind)
            .bind(&identity)
            .bind(setup_mode)
            .bind(&steps_json)
            .execute(&mut *tx)
            .await?;
            grant_id
        }
    };
    let grant = load_grant(&mut tx, &grant_id).await?;
    let discovery = text(input.get("discovery"), 2000);
    let explanation = format!(
        "Set up this agent identity{}. Read access becomes retained after setup verification.",
        match setup_mode {
            "pull_request" => " through a configuration PR",
            "both" => " through a configuration PR and manual steps",
            _ => " through manual steps",
        }
    );
    let detail = [
        fields(&grant),
        explanation.clone(),
        if discovery.is_empty() { String::new() } else { format!("Discovered: {discovery}") },
        format!("Proposed setup:\n{}", setup_summary(&steps)),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");
    let approval_id = request_approval(&mut tx, run, "access_identity", "Approve agent identity", &detail, identity_scope(&grant, &explanation)).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "grant": grant, "approvalId": approval_id })))
}

/// The project's grant a call names, by id or environment.
pub(crate) async fn pick_grant(tx: &mut PgConnection, run: &AgentRun, selector: &Map<String, Value>) -> sqlx::Result<Option<PgRow>> {
    let grant_id = text(selector.get("grantId"), 100);
    if !grant_id.is_empty() {
        let row = load_grant_row(&mut *tx, &grant_id).await?;
        return Ok(row.filter(|row| row.try_get::<String, _>("project_id").ok().as_deref() == Some(run.project_id.as_str())));
    }
    let key = access_environment_key(&text(selector.get("environment"), 200));
    if key.is_empty() {
        return Ok(None);
    }
    sqlx::query(
        "select * from access_grants where project_id = $1 and environment_key = $2 and state <> 'revoked'
          order by created_at desc limit 1",
    )
    .bind(&run.project_id)
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await
}

pub(crate) fn grant_remaining_step(grant: &AccessGrantView) -> String {
    match grant.state.as_str() {
        "setup_pending" => next_setup_step_text(&grant.setup).unwrap_or_else(|| "Verify the setup".into()),
        "awaiting_identity" => "Approve the agent identity".into(),
        "declined" => "Request a fresh identity review".into(),
        _ => "Propose a new agent identity".into(),
    }
}

/// Read through a retained grant. A ready grant is delivered to the run's
/// runtime with no new approval; anything else stops with the exact remaining
/// step, and the user's own credentials are never a fallback.
pub async fn read_access(db: &PgPool, run: &AgentRun, selector: &Map<String, Value>) -> Result<ToolAnswer> {
    let mut tx = db.begin().await?;
    let Some(row) = pick_grant(&mut tx, run, selector).await? else {
        return Ok(Err(Refusal::needs(
            "No agent identity is approved for this environment. Propose one; the user's own login is never used.",
            "Propose an agent identity for this environment",
        )));
    };
    let grant = map_grant(&row)?;
    if grant.state != "ready" {
        let remaining = grant_remaining_step(&grant);
        if grant.state == "setup_pending" && open_followups(&mut tx, &grant.id, "verify_setup").await?.is_empty() {
            request_verify_followup(&mut tx, run, &grant).await?;
            tx.commit().await?;
        }
        return Ok(Err(Refusal::needs(format!("{}. Remaining: {remaining}", grant.state_label), remaining)));
    }
    let ciphertext = row.try_get::<Option<Value>, _>("ciphertext")?.map(|value| stored_json(&value)).unwrap_or(Value::Null);
    if !is_credential_ciphertext(&ciphertext) {
        return Ok(Err(Refusal::needs("The grant's credential is not in the vault", "Store the issued credential in the vault")));
    }
    let Some(runtime_id) = &run.runtime_id else { return Ok(Err(Refusal::new("This run has no runtime to deliver the credential to"))) };
    let vault_id = row.try_get::<Option<String>, _>("vault_id")?.unwrap_or_default();
    if let Some(error) = runtime_vault_access(db, runtime_id, &vault_id).await? {
        return Ok(Err(Refusal::needs(error, "Approve this computer for the vault")));
    }
    sqlx::query("update access_grants set last_used_at = now() where id = $1").bind(&grant.id).execute(&mut *tx).await?;
    append_note(&mut tx, run, &format!("Read completed · Retained access · {}", fields(&grant).replace('\n', " · "))).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "grant": grant, "credential": { "ciphertext": ciphertext } })))
}

/// Ask for one write. Always a new approval; nothing earlier covers it.
pub async fn request_write(db: &PgPool, run: &AgentRun, input: &Map<String, Value>) -> Result<ToolAnswer> {
    let target = text(input.get("target"), 300);
    let operation = text(input.get("operation"), 1000);
    if target.is_empty() || operation.is_empty() {
        return Ok(Err(Refusal::new("A write needs a target and the operation to perform")));
    }
    let mut tx = db.begin().await?;
    let Some(row) = pick_grant(&mut tx, run, input).await? else {
        return Ok(Err(Refusal::needs("No agent identity is approved for this environment", "Propose an agent identity")));
    };
    let grant = map_grant(&row)?;
    if grant.state != "ready" {
        let needs = next_setup_step_text(&grant.setup).unwrap_or_else(|| "Finish the access setup".into());
        return Ok(Err(Refusal::needs(format!("{}. A write needs a ready grant.", grant.state_label), needs)));
    }
    let approval_id = request_write_approval(&mut tx, run, &grant, &target, &operation, Map::new()).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "approvalId": approval_id })))
}

type Approval = (Map<String, Value>, Map<String, Value>);

async fn write_approval(tx: &mut PgConnection, run: &AgentRun, approval_id: &str) -> sqlx::Result<Option<Approval>> {
    let row = sqlx::query("select * from approvals where id = $1 and run_id = $2 and action = 'access_write'")
        .bind(approval_id)
        .bind(&run.run_id)
        .fetch_optional(&mut *tx)
        .await?;
    Ok(row.map(|row| {
        let approval = crate::db::node_row(&row);
        let scope = match approval.get("scope").map(stored_json) {
            Some(Value::Object(scope)) => scope,
            _ => Map::new(),
        };
        (approval, scope)
    }))
}

/// Where a write approval stands: pending, approved, declined or performed.
pub async fn write_status(db: &PgPool, run: &AgentRun, approval_id: &str) -> Result<ToolAnswer> {
    let mut tx = db.begin().await?;
    let Some((approval, scope)) = write_approval(&mut tx, run, approval_id).await? else { return Ok(Err(Refusal::new("Unknown write approval"))) };
    let decision = if js::truthy(scope.get("performedAt")) {
        "performed"
    } else {
        match approval.get("status").and_then(Value::as_str) {
            Some("approved") => "approved",
            Some("denied") => "declined",
            _ => "pending",
        }
    };
    let mut answer = json!({ "decision": decision });
    if let Some(note) = approval.get("note").filter(|note| !note.is_null()) {
        answer["note"] = note.clone();
    }
    Ok(Ok(answer))
}

/// The point of use: a write is authorized once, only for an approval the
/// user approved; a second attempt needs a new approval.
pub async fn authorize_write(db: &PgPool, run: &AgentRun, approval_id: &str) -> Result<ToolAnswer> {
    let mut tx = db.begin().await?;
    let Some((approval, mut scope)) = write_approval(&mut tx, run, approval_id).await? else { return Ok(Err(Refusal::new("Unknown write approval"))) };
    if approval.get("status").and_then(Value::as_str) != Some("approved") {
        return Ok(Err(Refusal::needs("This write has not been approved; it is not performed", "Approve or decline the write")));
    }
    if js::truthy(scope.get("performedAt")) {
        return Ok(Err(Refusal::new("This write approval was already used; ask again for another write")));
    }
    let grant = load_grant_row(&mut *tx, &text_field(&scope, "grantId")).await?;
    if grant.map(|grant| grant.try_get::<String, _>("state")).transpose()?.as_deref() != Some("ready") {
        return Ok(Err(Refusal::new("The grant is no longer active")));
    }
    scope.insert("performedAt".into(), json!(js::now_iso()));
    sqlx::query("update approvals set scope = $2::jsonb where id = $1").bind(approval_id).bind(Value::Object(scope)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Ok(json!({})))
}

/// Record the outcome of an authorized write in the activity.
pub async fn complete_write(db: &PgPool, run: &AgentRun, approval_id: &str, result: Option<&Value>) -> Result<ToolAnswer> {
    let mut tx = db.begin().await?;
    let Some((_, scope)) = write_approval(&mut tx, run, approval_id).await? else { return Ok(Err(Refusal::new("Unknown write approval"))) };
    if !js::truthy(scope.get("performedAt")) {
        return Ok(Err(Refusal::new("This write was not authorized")));
    }
    let grant = load_grant_row(&mut *tx, &text_field(&scope, "grantId")).await?.map(|row| map_grant(&row)).transpose()?;
    let said = Some(text(result, 300)).filter(|said| !said.is_empty()).unwrap_or_else(|| js_string(scope.get("operation")));
    let place = grant.map_or_else(|| js_string(scope.get("environment")), |grant| fields(&grant).replace('\n', " · "));
    append_note(&mut tx, run, &format!("Write completed · {said} · {place} · {ACCESS_WRITE_NEVER_RETAINED}")).await?;
    tx.commit().await?;
    Ok(Ok(json!({})))
}

/* ------------------------------------------------------------------ */
/* Deciding an access approval (`approval.resolve`)                    */
/* ------------------------------------------------------------------ */

/// What a write approval is bound to besides its grant: an investigation command's target and exact command.
const WRITE_BINDING_KEYS: &[&str] = &["targetId", "op", "command", "computerId", "computer", "investigation"];

fn write_binding(scope: &Map<String, Value>) -> Map<String, Value> {
    WRITE_BINDING_KEYS.iter().filter_map(|key| scope.get(*key).map(|value| (key.to_string(), value.clone()))).collect()
}

fn scope_of(approval: &Map<String, Value>) -> Map<String, Value> {
    match approval.get("scope").map(stored_json) {
        Some(Value::Object(scope)) => scope,
        _ => Map::new(),
    }
}

/// `runOfApproval`: the run that asked, as its tool calls would name it; `None` once its workstream is gone.
async fn run_of_approval(db: &PgPool, approval: &Map<String, Value>) -> sqlx::Result<Option<AgentRun>> {
    let workstream_id = js_string(approval.get("workstream_id"));
    let project: Option<Option<String>> = sqlx::query_scalar("select project_id from workstreams where id = $1").bind(&workstream_id).fetch_optional(db).await?;
    let Some(project_id) = project else { return Ok(None) };
    Ok(Some(AgentRun {
        lease: Map::new(),
        run: Map::new(),
        ws: Map::new(),
        workstream_id,
        run_id: approval.get("run_id").and_then(Value::as_str).unwrap_or_default().to_string(),
        task_id: approval.get("task_id").and_then(Value::as_str).map(str::to_string),
        project_id: project_id.unwrap_or_else(|| "null".into()),
        runtime_id: None,
    }))
}

/// `precheckAccessApproval`: a follow-up is the user's own action, so it has
/// no decline, and "Verify setup" resolves only once setup really is finished.
pub async fn precheck_access_approval(db: &PgPool, approval: &Map<String, Value>, approved: bool) -> Result<Result<(), String>> {
    if approval.get("action").and_then(Value::as_str) != Some("access_followup") {
        return Ok(Ok(()));
    }
    if !approved {
        return Ok(Err("This request has no decline; it waits for your action".into()));
    }
    let scope = scope_of(approval);
    if scope.get("next").and_then(Value::as_str) != Some("verify_setup") {
        return Ok(Ok(()));
    }
    let grant_id = js_string(scope.get("grantId"));
    let mut tx = db.begin().await?;
    if load_grant_row(&mut *tx, &grant_id).await?.is_none() {
        return Ok(Err("Unknown access grant".into()));
    }
    let grant = settle_setup(&mut tx, &grant_id).await?;
    tx.commit().await?;
    if grant.state == "ready" {
        return Ok(Ok(()));
    }
    Ok(Err(match next_setup_step_text(&grant.setup) {
        Some(remaining) => format!("Setup is not finished. Remaining: {remaining}"),
        None => "This grant is not waiting for setup".into(),
    }))
}

/// `decideIdentity`: the user's decision on an identity proposal.
async fn decide_identity(db: &PgPool, approval: &Map<String, Value>, scope: &Map<String, Value>, approved: bool, actor_id: &str) -> Result<()> {
    let run = run_of_approval(db, approval).await?;
    let grant_id = js_string(scope.get("grantId"));
    let mut tx = db.begin().await?;
    let Some(row) = load_grant_row(&mut *tx, &grant_id).await? else { return Ok(()) };
    if row.try_get::<String, _>("state")? != "awaiting_identity" {
        return Ok(());
    }
    if !approved {
        sqlx::query("update access_grants set state = 'declined', updated_at = now() where id = $1").bind(&grant_id).execute(&mut *tx).await?;
        if let Some(run) = &run {
            let grant = load_grant(&mut tx, &grant_id).await?;
            request_followup(&mut tx, run, &grant, "reconsider_identity", Map::new()).await?;
        }
        tx.commit().await?;
        return Ok(());
    }
    sqlx::query("update access_grants set state = 'setup_pending', approved_by = $2, approved_at = now(), updated_at = now() where id = $1")
        .bind(&grant_id)
        .bind(actor_id)
        .execute(&mut *tx)
        .await?;
    let before = map_grant(&row)?;
    let detail = json!({ "environment": before.environment, "identity": before.identity, "approvalId": js_string(approval.get("id")) });
    audit_by(&mut tx, "access.identity.approve", &before, actor_id, detail).await?;
    let grant = settle_setup(&mut tx, &grant_id).await?;
    if let Some(run) = run.filter(|_| grant.state != "ready") {
        request_followup(&mut tx, &run, &grant, "verify_setup", Map::new()).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// `resolveAccessApproval`: what deciding an approval this module owns does
/// once the decision is recorded. `None` when it is not an access approval.
pub async fn resolve_access_approval(db: &PgPool, approval: &Map<String, Value>, approved: bool, actor_id: &str) -> Result<Option<Result<(), String>>> {
    let action = js_string(approval.get("action"));
    let scope = scope_of(approval);
    match action.as_str() {
        "access_identity" => {
            decide_identity(db, approval, &scope, approved, actor_id).await?;
            Ok(Some(Ok(())))
        }
        "access_write" => {
            if let (false, Some(run)) = (approved, run_of_approval(db, approval).await?) {
                let mut tx = db.begin().await?;
                if let Some(row) = load_grant_row(&mut *tx, &js_string(scope.get("grantId"))).await? {
                    let mut extra: Map<String, Value> =
                        ["target", "operation"].iter().filter_map(|key| scope.get(*key).map(|value| (key.to_string(), value.clone()))).collect();
                    extra.extend(write_binding(&scope));
                    request_followup(&mut tx, &run, &map_grant(&row)?, "reconsider_write", extra).await?;
                }
                tx.commit().await?;
            }
            Ok(Some(Ok(())))
        }
        "access_followup" => {
            let grant_id = js_string(scope.get("grantId"));
            let next = scope.get("next").and_then(Value::as_str);
            let reconsider = matches!(next, Some("reconsider_identity" | "reconsider_write"));
            let Some(run) = run_of_approval(db, approval).await?.filter(|_| reconsider) else { return Ok(Some(Ok(()))) };
            let mut tx = db.begin().await?;
            let Some(row) = load_grant_row(&mut *tx, &grant_id).await? else { return Ok(Some(Err("Unknown access grant".into()))) };
            let grant = map_grant(&row)?;
            if next == Some("reconsider_identity") {
                sqlx::query("update access_grants set state = 'awaiting_identity', updated_at = now() where id = $1").bind(&grant_id).execute(&mut *tx).await?;
                let reopened = load_grant(&mut tx, &grant_id).await?;
                let explanation = "A fresh identity review of the same proposal.";
                let detail = format!("{}\n\n{explanation}\n\nProposed setup:\n{}", fields(&reopened), setup_summary(&grant.setup));
                request_approval(&mut tx, &run, "access_identity", "Approve agent identity", &detail, identity_scope(&reopened, explanation)).await?;
            } else {
                let target = js_string(scope.get("target"));
                let operation = js_string(scope.get("operation"));
                request_write_approval(&mut tx, &run, &grant, &target, &operation, write_binding(&scope)).await?;
            }
            tx.commit().await?;
            Ok(Some(Ok(())))
        }
        _ => Ok(None),
    }
}
