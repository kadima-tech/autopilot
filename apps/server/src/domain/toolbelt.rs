use anyhow::{bail, Result};
use autopilot_contracts::commands::TaskCreate;
use autopilot_contracts::delegations::{DelegationKind, DelegatorKind};
use autopilot_contracts::domain::Risk;
use autopilot_contracts::harness_credentials::CredentialCiphertext;
use autopilot_contracts::project_vault::{decrypt_project_vault_file, ProjectVaultFileRef};
use autopilot_contracts::schema::{Contract, PathSegment};
use base64::Engine;
use serde_json::{json, Map, Value};

use crate::domain::agent_tools::{self, ImageInput, ToolAnswer};
use crate::domain::credential_broker::open_broker_vault_key;
use crate::domain::delegations::{self, DelegatedBy, NewDelegation, Whose};
use crate::domain::harness_credentials::vault_envelope_for_runtime;
use crate::domain::ids::random_uuid;
use crate::domain::mcp_access::{self, sha256_hex, Holder, McpClient, McpRefusal};
use crate::domain::planning_actions::Planning;
use crate::domain::tasks::{create_task_from, Origin};
use crate::domain::workstream_lifecycle::{request_change, ChangeRequestInput};
use crate::domain::{device_holds, devices, env_switch, planning_refinement, project_playbook, project_vault, questions, reach, routing, run_steps, work_updates};

fn text<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty())
}

fn answered(answer: ToolAnswer) -> Result<Value> {
    match answer {
        Ok(result) => Ok(result),
        Err(refusal) => bail!(McpRefusal(refusal.error)),
    }
}

fn changed(answer: Result<Value, String>) -> Result<Value> {
    answer.map_err(|error| McpRefusal(error).into())
}

fn given<T: Contract>(input: &Value) -> Result<T> {
    autopilot_contracts::parse::<T>(input).map_err(|error| {
        let at: Vec<String> = error.issues.first().into_iter().flat_map(|issue| &issue.path).map(|part| match part {
            PathSegment::Key(key) => key.clone(),
            PathSegment::Index(index) => index.to_string(),
        }).collect();
        McpRefusal(if at.is_empty() { error.to_string() } else { format!("{}: {error}", at.join(".")) }).into()
    })
}

async fn project_of(p: &Planning<'_>, client: &McpClient, input: &Value, scope: &str) -> Result<String> {
    let project = match (text(input, "projectId"), mcp_access::holder_projects(p.db(), client).await?) {
        (Some(project), _) => project.to_string(),
        (None, Some(projects)) if projects.len() == 1 => projects[0].clone(),
        _ => bail!(McpRefusal("Name the project with projectId.".into())),
    };
    mcp_access::require_mcp_scope(p.db(), client, &project, scope).await?;
    Ok(project)
}

pub async fn dispatch(p: &Planning<'_>, client: &McpClient, name: &str, input: &Value) -> Result<Value> {
    let db = p.db();
    let run_token = || mcp_access::holder_run_token(db, client, text(input, "runId"));
    match name {
        "workstream_status" => answered(agent_tools::workstream_status(db, &run_token().await?).await?),
        "open_pull_request" => {
            let body = input.as_object().cloned().unwrap_or_default();
            changed(request_change(&p.reach, &run_token().await?, ChangeRequestInput::from_body(&body)).await?)
        }
        "add_image" => {
            let field = |key: &str| text(input, key).map(str::to_string);
            let image = ImageInput { name: field("name"), mime_type: field("mimeType"), data: field("data"), caption: field("caption"), source: field("source") };
            answered(agent_tools::attach_image(db, p.reach.data_dir, &run_token().await?, &image).await?)
        }
        "update_steps" => answered(match &client.holder {
            Holder::Turn(turn) => run_steps::update_of_turn(db, turn, &given(input)?).await?,
            _ => run_steps::update(db, &run_token().await?, &given(input)?).await?,
        }),
        "report_update" => {
            let words = work_updates::text_of(text(input, "text").unwrap_or_default()).map_err(McpRefusal)?;
            let key = text(input, "requestKey");
            match &client.holder {
                Holder::Turn(turn) => answered(work_updates::from_turn(db, turn, &words, key).await?),
                Holder::Breakout { breakout_id, .. } => Ok(serde_json::to_value(planning_refinement::update_from_agent(p, breakout_id, words, key).await?)?),
                _ => answered(work_updates::from_run(db, &run_token().await?, &words, key).await?),
            }
        }
        "delegate" => delegate(p, client, input).await,
        "list_reports" => list_reports(p, client, input).await,
        "read_playbook" => {
            let project = project_of(p, client, input, "project:read").await?;
            let configuration = routing::project_configuration(db, &project).await?.unwrap_or(Value::Null);
            let entries: Map<String, Value> = project_playbook::project_playbook(&configuration).into_iter().map(|(field, text)| (field.to_string(), json!(text))).collect();
            Ok(json!({ "projectId": project, "playbook": entries }))
        }
        "list_vault_files" => {
            let project = project_of(p, client, input, "project:read").await?;
            let files = project_vault::project_vault(db, &project).await?.files;
            Ok(json!({ "projectId": project, "files": files }))
        }
        "read_vault_file" => read_vault_file(p, client, input).await,
        "switch_computer" => {
            let Some(needs) = text(input, "needs") else { bail!(McpRefusal("Say what the computer must have with needs, such as macos,xcode>=16.".into())) };
            changed(env_switch::request(p, &run_token().await?, needs, text(input, "why").unwrap_or_default()).await?)
        }
        "ask_user" => {
            let mut question = input.clone();
            question.as_object_mut().map(|question| question.remove("runId"));
            changed(questions::ask(db, &run_token().await?, &question).await?)
        }
        "read_answer" => {
            let Some(id) = text(input, "questionId") else { bail!(McpRefusal("Name the question with questionId.".into())) };
            changed(questions::read_answer(db, &run_token().await?, id).await?)
        }
        "attach_device" => changed(device_holds::attach(p, &run_token().await?, text(input, "needs")).await?),
        "detach_device" => changed(device_holds::detach(p, &run_token().await?).await?),
        "use_device" => changed(device_holds::use_device(p, &run_token().await?, input).await?),
        "link_device" => {
            let Some(device) = text(input, "device") else { bail!(McpRefusal("Say which computer with device, by its name or id.".into())) };
            changed(reach::link_device(p, &run_token().await?, device, input["phones"] == true).await?)
        }
        "run_on_device" => {
            let (Some(device), Some(command)) = (text(input, "device"), text(input, "command")) else {
                bail!(McpRefusal("Say which computer with device, and the command to run there.".into()))
            };
            changed(reach::run_on_device(p, &run_token().await?, device, command, text(input, "cwd"), input["timeoutSeconds"].as_u64()).await?)
        }
        "list_devices" => {
            mcp_access::require_any_project(db, client, "project:read").await?;
            let token = run_token().await.ok();
            devices::against(&devices::open_to(db, token.as_deref()).await?, text(input, "needs")).map_err(|error| McpRefusal(error).into())
        }
        _ => bail!(McpRefusal("Unknown tool.".into())),
    }
}

/// Who a caller delegates as. A run's work belongs to its workstream, so a later run of it still finds the reports.
async fn delegator(p: &Planning<'_>, client: &McpClient, input: &Value) -> Result<(DelegatedBy, Option<String>)> {
    let run_id = match (&client.holder, text(input, "runId")) {
        (Holder::Run { run_id, .. }, named) => {
            if named.is_some() {
                mcp_access::holder_run_token(p.db(), client, named).await?;
            }
            Some(run_id.clone())
        }
        (Holder::Device { .. }, Some(run_id)) => {
            mcp_access::holder_run_token(p.db(), client, Some(run_id)).await?;
            Some(run_id.to_string())
        }
        _ => None,
    };
    if let Some(run_id) = &run_id {
        if let Some(workstream_id) = delegations::workstream_of(p.db(), run_id).await? {
            return Ok((DelegatedBy::Workstream(workstream_id), Some(run_id.clone())));
        }
    }
    Ok((DelegatedBy::Client { id: client.id.clone(), chat: None }, None))
}

/// One request is one delegation: under the caller's key, or for a run under what it asked for, since agents retry a call without saying so.
async fn delegation_key(db: &sqlx::PgPool, client: &McpClient, run_id: Option<&str>, payload: &TaskCreate, stated: Option<&str>) -> Result<String> {
    let caller = run_id.map_or_else(|| client.id.clone(), |run_id| format!("{}{run_id}", mcp_access::RUN_CLIENT_PREFIX));
    Ok(match (stated, run_id) {
        (Some(key), _) => format!("{caller}:key:{key}"),
        (None, Some(_)) => delegations::repeatable_key(db, &format!("{caller}:work:{}", sha256_hex(serde_json::to_string(payload)?.as_bytes()))).await?,
        (None, None) => format!("{caller}:call:{}", random_uuid()),
    })
}

async fn delegate(p: &Planning<'_>, client: &McpClient, input: &Value) -> Result<Value> {
    let project = project_of(p, client, input, "work:propose").await?;
    let Some(title) = text(input, "title") else { bail!(McpRefusal("delegate needs a title.".into())) };
    let payload = TaskCreate {
        needs: text(input, "needs").map(|needs| vec![needs.to_string()]),
        project_id: project.clone(),
        repo_id: text(input, "repoId").map(str::to_string),
        title: title.to_string(),
        objective: text(input, "objective").unwrap_or_default().to_string(),
        risk: Risk::Low,
        adapter: text(input, "adapter").map(str::to_string),
        model: text(input, "model").map(str::to_string),
        profile_id: None,
        requires_approval: None,
        attachments: Vec::new(),
        project_task_id: None,
        investigation: false,
        ticket: false,
        runtime_id: None,
    };
    let (by, run_id) = delegator(p, client, input).await?;
    let delegation = NewDelegation {
        request_key: delegation_key(p.db(), client, run_id.as_deref(), &payload, text(input, "requestKey")).await?,
        project_id: project.clone(),
        kind: DelegationKind::Work,
        title: title.to_string(),
        ticket_id: None,
        by,
    };
    let created = changed(create_task_from(&p.reach, &payload, &client.id, &Origin { delegation: Some(&delegation), ..Origin::default() }).await?)?;
    let mut answer = json!({ "projectId": project, "duplicate": created["duplicate"] == true });
    for key in ["delegationId", "workstreamId", "runId", "branch", "requiresApproval"] {
        answer[key] = created[key].clone();
    }
    Ok(answer)
}

async fn list_reports(p: &Planning<'_>, client: &McpClient, input: &Value) -> Result<Value> {
    mcp_access::require_any_project(p.db(), client, "project:read").await?;
    let (by, _) = delegator(p, client, input).await?;
    let whose = match &by {
        DelegatedBy::Workstream(id) => Whose::Delegator(DelegatorKind::Workstream, id),
        DelegatedBy::Client { id, .. } | DelegatedBy::Chat { id, .. } => Whose::Delegator(DelegatorKind::Client, id),
    };
    Ok(json!({ "delegations": delegations::list(p.db(), whose).await? }))
}

async fn read_vault_file(p: &Planning<'_>, client: &McpClient, input: &Value) -> Result<Value> {
    let db = p.db();
    let project = project_of(p, client, input, "project:read").await?;
    let Some(path) = text(input, "path") else { bail!(McpRefusal("read_vault_file needs the file's path.".into())) };
    let row: Option<(String, String, String, Option<i32>, Value)> = sqlx::query_as(
        "select f.repo_id, f.rel_path, f.sha256, f.mode, f.ciphertext from project_vault_files f join repos r on r.id = f.repo_id
          where r.project_id = $1 and f.rel_path = $2 and ($3::text is null or f.repo_id = $3)
          order by r.sort_order asc, r.created_at asc limit 1",
    )
    .bind(&project)
    .bind(path)
    .bind(text(input, "repoId"))
    .fetch_optional(db)
    .await?;
    let Some((repo_id, path, sha256, mode, ciphertext)) = row else { bail!(McpRefusal("The project's vault has no file at that path.".into())) };
    let ciphertext = crate::db::stored_json(&ciphertext);
    let mut file = json!({ "projectId": project, "repoId": repo_id, "path": path, "sha256": sha256, "mode": mode.unwrap_or(0o600) });
    let runtime_id = match &client.holder {
        Holder::Client => {
            file["content"] = json!(decrypt_on_server(db, &file, &ciphertext).await?);
            return Ok(file);
        }
        Holder::Turn(_) | Holder::Breakout { .. } => bail!(McpRefusal("This token reads no vault files.".into())),
        Holder::Device { runtime_id, .. } => runtime_id.clone(),
        Holder::Run { run_id, .. } => {
            let runtime: Option<String> = sqlx::query_scalar("select runtime_id from leases where run_id = $1 and status = 'active' order by created_at desc limit 1")
                .bind(run_id)
                .fetch_optional(db)
                .await?;
            runtime.unwrap_or_default()
        }
    };
    let fingerprint: Option<String> = sqlx::query_scalar("select fingerprint from runtimes where id = $1").bind(&runtime_id).fetch_optional(db).await?.flatten();
    let vault_key = vault_envelope_for_runtime(db, &runtime_id, fingerprint.as_deref()).await?;
    if vault_key.is_null() {
        bail!(McpRefusal("The vault is not sealed to this computer yet: approve it in Settings, then try again.".into()));
    }
    file["runtimeId"] = json!(runtime_id);
    file["ciphertext"] = ciphertext;
    file["vaultKey"] = vault_key;
    Ok(file)
}

/// A client token has no computer to decrypt on, so the server opens the file with the broker's copy of the vault key.
async fn decrypt_on_server(db: &sqlx::PgPool, file: &Value, ciphertext: &Value) -> Result<String> {
    let vault_key = match open_broker_vault_key(db).await? {
        Ok(key) => key,
        Err(refusal) => bail!(McpRefusal(format!(
            "This server cannot open the vault for a client token: {} Read the file with a run or device token instead, which decrypt on the worker.",
            refusal.error
        ))),
    };
    let ciphertext: CredentialCiphertext = serde_json::from_value(ciphertext.clone()).map_err(|_| McpRefusal("The vault file is unreadable.".into()))?;
    let field = |key: &str| file[key].as_str().unwrap_or_default().to_string();
    let (project_id, repo_id, path) = (field("projectId"), field("repoId"), field("path"));
    let reference = ProjectVaultFileRef { project_id: &project_id, repo_id: &repo_id, path: &path };
    let bytes = decrypt_project_vault_file(&vault_key, &ciphertext, reference).map_err(|_| McpRefusal(format!("{path} could not be decrypted with the broker's vault key.")))?;
    if sha256_hex(&bytes) != field("sha256") {
        bail!(McpRefusal(format!("{path} does not match what the vault recorded.")));
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}
