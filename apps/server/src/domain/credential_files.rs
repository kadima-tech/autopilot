//! A named credential from the project credential store written into one file
//! of a run's checkout, after the user approves that exact transfer
//! (`autopilot credential write`, `/api/agent/tools/credential-file`).
//!
//! It follows the single-use write approval of environment access
//! (`access_grants::request_write_approval`): every request is a new
//! `credential_file` approval on the run, showing the credential's name, the
//! destination and the run; it is never remembered or auto-approved
//! (`approval_resolution` only remembers tool approvals). A declined or
//! unanswered request writes nothing. An approved one is performed once: the
//! approval is spent before the value leaves the database, sealed to the
//! run's computer (`seal_bytes_for_recipient`), and its worker writes it.
//!
//! The value is never in a tool answer, an event, an approval, an audit entry
//! or a log line. Each write, failed write and decline is in the settings
//! audit (subject `credential`), with who approved it.

use anyhow::Result;
use autopilot_contracts::credential_files::{
    credential_file_approval_detail, credential_file_path_error, credential_file_written_note, credential_name_error, CredentialFileRequest,
    CREDENTIAL_FILE_ACTION, CREDENTIAL_FILE_APPROVE, CREDENTIAL_FILE_DECLINE, CREDENTIAL_FILE_TITLE, MAX_CREDENTIAL_REASON,
};
use autopilot_contracts::harness_credentials::seal_bytes_for_recipient;
use autopilot_contracts::js;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};

use crate::db::stored_json;
use crate::domain::access_grants::{append_note, request_approval};
use crate::domain::agent_tools::{js_string, text_field, AgentRun, Refusal, ToolAnswer};
use crate::domain::configuration::load_configuration_value;
use crate::domain::settings_audit::{self, AuditInput};
use crate::domain::worker_hub::{self, WorkerHub};

/// Who the audit names when the run's own request fails before a person decided.
const RUN_ACTOR: &str = "agent";

fn input_text(input: &Map<String, Value>, key: &str) -> String {
    js::trim(&js_string(input.get(key))).to_string()
}

/// `autopilot credential write`: ask for one write. A pending request for the
/// same credential and file is answered again rather than asked twice.
pub async fn request(db: &PgPool, run: &AgentRun, input: &Map<String, Value>) -> Result<ToolAnswer> {
    let name = input_text(input, "name");
    let path = input_text(input, "path");
    let reason = js::truncate(&input_text(input, "reason"), MAX_CREDENTIAL_REASON).to_string();
    if let Some(error) = credential_name_error(&name) {
        return Ok(Err(Refusal::new(error)));
    }
    if let Some(error) = credential_file_path_error(&path) {
        return Ok(Err(Refusal::new(error)));
    }
    let Some(runtime_id) = run.runtime_id.as_deref() else {
        return Ok(Err(Refusal::new("This run has no computer to write the file on")));
    };
    let mut tx = db.begin().await?;
    if load_configuration_value(&mut tx, &run.project_id, &name).await?.is_none() {
        return Ok(Err(Refusal::needs(
            format!("No credential named {name} is in this project's credential store, so nothing was asked. Ask the user to store it there, then request it again."),
            format!("Store {name} in the project's credential store"),
        )));
    }
    let pending: Option<String> = sqlx::query_scalar(
        "select id from approvals where run_id = $1 and action = $2 and status = 'pending'
            and scope->>'credential' = $3 and scope->>'path' = $4
          order by requested_at desc limit 1",
    )
    .bind(&run.run_id)
    .bind(CREDENTIAL_FILE_ACTION)
    .bind(&name)
    .bind(&path)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(approval_id) = pending {
        return Ok(Ok(json!({ "approvalId": approval_id, "decision": "pending" })));
    }
    let computer: Option<String> = sqlx::query_scalar("select name from runtimes where id = $1").bind(runtime_id).fetch_optional(&mut *tx).await?.flatten();
    let computer = computer.filter(|name| !name.is_empty()).unwrap_or_else(|| runtime_id.to_string());
    let run_label = Some(text_field(&run.ws, "title")).filter(|title| !title.is_empty()).unwrap_or_else(|| run.workstream_id.clone());
    let detail = credential_file_approval_detail(&CredentialFileRequest {
        credential: &name,
        path: &path,
        run_label: &run_label,
        run_id: &run.run_id,
        computer: &computer,
        reason: &reason,
    });
    let scope = json!({
        "credential": name,
        "path": path,
        "runId": run.run_id,
        "runLabel": run_label,
        "runtimeId": runtime_id,
        "computer": computer,
        "reason": reason,
        "approveLabel": CREDENTIAL_FILE_APPROVE,
        "declineLabel": CREDENTIAL_FILE_DECLINE,
        "alwaysAsk": true,
        "fullDetail": true,
    });
    let approval_id = request_approval(&mut tx, run, CREDENTIAL_FILE_ACTION, CREDENTIAL_FILE_TITLE, &detail, scope).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "approvalId": approval_id, "decision": "pending" })))
}

struct Approval {
    status: String,
    note: Option<String>,
    resolved_by: Option<String>,
    scope: Map<String, Value>,
}

/// The run's own credential file approval, locked for the rest of `tx` when `lock`.
async fn approval(tx: &mut PgConnection, run: &AgentRun, approval_id: &str, lock: bool) -> sqlx::Result<Option<Approval>> {
    let sql = format!(
        "select status, note, resolved_by, scope from approvals where id = $1 and run_id = $2 and action = $3{}",
        if lock { " for update" } else { "" }
    );
    let row = sqlx::query(&sql).bind(approval_id).bind(&run.run_id).bind(CREDENTIAL_FILE_ACTION).fetch_optional(&mut *tx).await?;
    let Some(row) = row else { return Ok(None) };
    let scope = match row.try_get::<Option<Value>, _>("scope")?.map(|scope| stored_json(&scope)) {
        Some(Value::Object(scope)) => scope,
        _ => Map::new(),
    };
    Ok(Some(Approval {
        status: row.try_get::<Option<String>, _>("status")?.unwrap_or_default(),
        note: row.try_get("note")?,
        resolved_by: row.try_get("resolved_by")?,
        scope,
    }))
}

/// Where a request stands: pending, approved, declined or written.
fn decision(approval: &Approval) -> &'static str {
    if js::truthy(approval.scope.get("performedAt")) {
        return "written";
    }
    match approval.status.as_str() {
        "approved" => "approved",
        "denied" => "declined",
        _ => "pending",
    }
}

fn status_answer(approval_id: &str, approval: &Approval) -> Value {
    let decision = decision(approval);
    let message = match decision {
        "approved" => format!("Approved. Run `autopilot credential write --approval {approval_id}` to write it."),
        "declined" => "Declined: nothing was written. Do not ask again for the same write unless the user says so.".to_string(),
        "written" => "Already written; this approval covered that one write. Ask again for another.".to_string(),
        _ => format!("Waiting for the user's approval. Run `autopilot credential wait {approval_id}` to keep waiting."),
    };
    let mut answer = json!({ "approvalId": approval_id, "decision": decision, "message": message });
    if let Some(note) = approval.note.as_ref().filter(|note| !note.is_empty()) {
        answer["note"] = json!(note);
    }
    answer
}

/// `autopilot credential wait`: the request's state, for polling.
pub async fn status(db: &PgPool, run: &AgentRun, approval_id: &str) -> Result<ToolAnswer> {
    let mut conn = db.acquire().await?;
    let Some(approval) = approval(&mut conn, run, approval_id, false).await? else {
        return Ok(Err(Refusal::new("Unknown credential file request for this run")));
    };
    Ok(Ok(status_answer(approval_id, &approval)))
}

fn subject_label(scope: &Map<String, Value>) -> String {
    format!("{} → {}", js_string(scope.get("credential")), js_string(scope.get("path")))
}

fn audit_detail(run: &AgentRun, approval_id: &str, scope: &Map<String, Value>, extra: Value) -> Value {
    let mut detail = json!({
        "credential": scope.get("credential"),
        "path": scope.get("path"),
        "runId": run.run_id,
        "workstreamId": run.workstream_id,
        "projectId": run.project_id,
        "runtimeId": scope.get("runtimeId"),
        "approvalId": approval_id,
    });
    if let (Some(detail), Value::Object(extra)) = (detail.as_object_mut(), extra) {
        detail.extend(extra);
    }
    detail
}

async fn audit(db: &PgPool, action: &str, approval_id: &str, actor: &str, scope: &Map<String, Value>, detail: Value) -> sqlx::Result<()> {
    settings_audit::record(
        db,
        AuditInput { action, subject_kind: "credential", subject_id: approval_id, subject_label: &subject_label(scope), actor_id: actor, detail },
    )
    .await
}

/// `autopilot credential write --approval <id>`: perform an approved write,
/// once. The approval is spent before the value is read for sending, so a
/// failure never leaves it usable for a second attempt.
pub async fn write(db: &PgPool, hub: &WorkerHub, run: &AgentRun, approval_id: &str) -> Result<ToolAnswer> {
    let mut tx = db.begin().await?;
    let Some(mut approval) = approval(&mut tx, run, approval_id, true).await? else {
        return Ok(Err(Refusal::new("Unknown credential file request for this run")));
    };
    match decision(&approval) {
        "approved" => {}
        "written" => return Ok(Err(Refusal::new("This approval was already used for its one write; ask again for another"))),
        "declined" => return Ok(Err(Refusal::new("The user declined this write; nothing was written"))),
        _ => return Ok(Err(Refusal::needs("This write is not approved yet; nothing was written", "Approve or decline the credential file write"))),
    }
    let credential = js_string(approval.scope.get("credential"));
    let path = js_string(approval.scope.get("path"));
    let approved_by = approval.resolved_by.clone().unwrap_or_default();
    // The approval names the computer the run was on; a run that moved asks again.
    let runtime_id = run.runtime_id.clone().unwrap_or_default();
    if runtime_id.is_empty() || js_string(approval.scope.get("runtimeId")) != runtime_id {
        return Ok(Err(Refusal::new("This run is no longer on the computer the approval named; ask again")));
    }
    approval.scope.insert("performedAt".into(), json!(js::now_iso()));
    sqlx::query("update approvals set scope = $2::jsonb where id = $1").bind(approval_id).bind(Value::Object(approval.scope.clone())).execute(&mut *tx).await?;
    let value = load_configuration_value(&mut tx, &run.project_id, &credential).await?;
    let public_key: Option<String> =
        sqlx::query_scalar::<_, Option<String>>("select public_key from runtimes where id = $1").bind(&runtime_id).fetch_optional(&mut *tx).await?.flatten().filter(|key| !key.is_empty());
    tx.commit().await?;

    let sealed = match (value, public_key) {
        (None, _) => Err(format!("{credential} is no longer in the project's credential store")),
        (_, None) => Err(format!("The computer {runtime_id} has no key to seal the value to")),
        (Some(value), Some(key)) => seal_bytes_for_recipient(value.as_bytes(), &key, None).map_err(|_| "The value could not be sealed to the run's computer".to_string()),
    };
    let answer = match &sealed {
        Ok(sealed) => {
            let request = worker_hub::CredentialFileRequest { runtime_id: &runtime_id, run_id: &run.run_id, credential: &credential, path: &path, sealed };
            hub.credential_file_write(request).await
        }
        Err(error) => worker_hub::ExecAnswer { detail: error.clone(), ..Default::default() },
    };
    let actor = if approved_by.is_empty() { RUN_ACTOR } else { approved_by.as_str() };
    if !answer.ok {
        let detail = audit_detail(run, approval_id, &approval.scope, json!({ "approvedBy": approved_by, "error": answer.detail }));
        audit(db, "credential.file.fail", approval_id, actor, &approval.scope, detail).await?;
        return Ok(Err(Refusal::new(format!("Nothing was written: {} This approval is spent; ask again once that is fixed.", answer.detail))));
    }
    let detail = audit_detail(run, approval_id, &approval.scope, json!({ "approvedBy": approved_by }));
    audit(db, "credential.file.write", approval_id, actor, &approval.scope, detail).await?;
    let mut tx = db.begin().await?;
    append_note(&mut tx, run, &credential_file_written_note(&credential, &path)).await?;
    tx.commit().await?;
    Ok(Ok(json!({
        "credential": credential,
        "path": path,
        "written": true,
        "detail": answer.detail,
        "message": format!("Wrote {credential} into {path}. The value is not shown to you; use the file (for example pass it to the tool that encrypts it) without printing it. The file is kept out of commits and pushes."),
    })))
}

/// The user's decision, once recorded: a decline is audited. Writing waits
/// for the run to ask, so an approval for a run that already ended writes nothing.
pub async fn resolve(db: &PgPool, approval: &Map<String, Value>, approved: bool, actor_id: &str) -> Result<()> {
    if approved {
        return Ok(());
    }
    let scope = match approval.get("scope").map(stored_json) {
        Some(Value::Object(scope)) => scope,
        _ => Map::new(),
    };
    let approval_id = js_string(approval.get("id"));
    let detail = json!({
        "credential": scope.get("credential"),
        "path": scope.get("path"),
        "runId": approval.get("run_id"),
        "workstreamId": approval.get("workstream_id"),
        "runtimeId": scope.get("runtimeId"),
        "approvalId": approval_id,
    });
    audit(db, "credential.file.decline", &approval_id, actor_id, &scope, detail).await?;
    Ok(())
}

/// The brief section that tells an engineering run how to get a credential
/// into a file, offered only when the run holds the tool.
pub fn credential_file_prompt() -> String {
    r#"

## A credential the work needs in a file

When the work needs a value from the project credential store in a file (for example a token to encrypt into a SOPS secrets file), ask for it instead of telling the user to do it by hand:

    autopilot credential write --name <CREDENTIAL_NAME> --path <file in this checkout> --reason "<why the work needs it>"

The user approves each write, seeing the credential, the file and this run; nothing is written until they do, and a declined request writes nothing. The command waits for the answer (`autopilot credential wait <id>` keeps waiting) and writes the file once approved. You are never shown the value: use the file without printing it (for example `sops set secrets.enc.yaml '["token"]' "\"$(cat <file>)\""`), never commit it (pushes that contain it are refused), and do not ask for the same write twice."#
        .to_string()
}
