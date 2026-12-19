use anyhow::Result;
use autopilot_contracts::configuration::ConfigurationScope;
use serde_json::{json, Value};

use crate::domain::configuration::{create_configuration_request, NewConfigurationRequest};
use crate::domain::ids::new_id;
use crate::domain::planning_actions::{changed, conversation, event, resolve_repository_proposal, Planning};
use crate::domain::planning_turns::Conversation;

pub enum TicketRequest {
    Repository { forge: String, full_name: String },
    Config { key: String, name: String, purpose: String, scope: ConfigurationScope, secret: bool },
}

pub fn requests_of(blockers: &Value) -> Vec<TicketRequest> {
    let Some(blockers) = blockers.as_array() else { return Vec::new() };
    let mut found = Vec::new();
    for request in blockers.iter().filter_map(|blocker| blocker.get("request")).filter(|request| request.is_object()) {
        let text = |key: &str| request.get(key).and_then(Value::as_str).map(str::to_string);
        match request.get("kind").and_then(Value::as_str) {
            Some("repository") => {
                if let (Some(forge), Some(full_name)) = (text("forge"), text("fullName")) {
                    found.push(TicketRequest::Repository { forge, full_name });
                }
            }
            Some("config") => {
                if let (Some(key), Some(name)) = (text("key"), text("name")) {
                    found.push(TicketRequest::Config {
                        key,
                        name,
                        purpose: text("purpose").unwrap_or_default(),
                        scope: if request.get("scope").and_then(Value::as_str) == Some("account") { ConfigurationScope::Account } else { ConfigurationScope::Project },
                        secret: request.get("secret") != Some(&Value::Bool(false)),
                    });
                }
            }
            _ => {}
        }
    }
    found
}

pub async fn request_for_ticket(p: &Planning<'_>, project_id: &str, task_id: &str, requests: &[TicketRequest]) -> Result<Vec<String>> {
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    let asked = request(p, project_id, task_id, requests).await?;
    if !asked.is_empty() {
        sqlx::query("update project_tasks set discovery = jsonb_set(discovery, '{asked}', $2::jsonb), updated_at = now() where id = $1 and discovery is not null")
            .bind(task_id)
            .bind(json!(asked))
            .execute(p.db())
            .await?;
    }
    Ok(asked)
}

async fn pm_conversation(db: &sqlx::PgPool, project_id: &str) -> Result<Option<Conversation>> {
    let pm: Option<String> =
        sqlx::query_scalar("select id from planning_conversations where project_id=$1 and kind='pm' order by created_at limit 1").bind(project_id).fetch_optional(db).await?;
    match pm {
        Some(pm) => Ok(Some(conversation(db, &pm).await?)),
        None => Ok(None),
    }
}

async fn request(p: &Planning<'_>, project_id: &str, task_id: &str, requests: &[TicketRequest]) -> Result<Vec<String>> {
    let db = p.db();
    let Some(c) = pm_conversation(db, project_id).await? else { return Ok(Vec::new()) };
    let mut asked = Vec::new();
    for request in requests {
        match request {
            TicketRequest::Config { key, name, purpose, scope, secret } => {
                let mut tx = db.begin().await?;
                let created = create_configuration_request(
                    &mut tx,
                    &NewConfigurationRequest {
                        project_id,
                        conversation_id: &c.id,
                        turn_id: None,
                        request_key: key,
                        name,
                        purpose,
                        destination: name,
                        secret: *secret,
                        required: true,
                        scope: *scope,
                    },
                )
                .await?;
                tx.commit().await?;
                let (view, created) = match created {
                    Ok(created) => created,
                    Err(error) => {
                        asked.push(format!("Could not ask for {name}: {error}"));
                        continue;
                    }
                };
                let view = serde_json::to_value(&view)?;
                if view.get("status").and_then(Value::as_str) == Some("set") {
                    continue;
                }
                sqlx::query("update configuration_requests set project_task_id=$2 where id=$1").bind(view.get("id").and_then(Value::as_str)).bind(task_id).execute(db).await?;
                if created {
                    event(db, &c, None, "config.requested", json!({ "request": view })).await?;
                }
                asked.push(format!("Value requested: {name}"));
            }
            TicketRequest::Repository { forge, full_name } => {
                let reason = format!("Discovery found this ticket needs {full_name}, which the project does not have. The ticket starts once it is linked.");
                asked.push(ask_to_link(p, &c, task_id, forge, full_name, &reason).await?);
            }
        }
    }
    changed(db, project_id, &c.id).await?;
    Ok(asked)
}

fn link_label(full_name: &str) -> String {
    format!("Link repository {full_name}")
}

async fn ask_to_link(p: &Planning<'_>, c: &Conversation, task_id: &str, forge: &str, full_name: &str, reason: &str) -> Result<String> {
    let db = p.db();
    let label = link_label(full_name);
    let live: Option<String> = sqlx::query_scalar(
        "select id from planning_actions where project_task_id=$1 and status in ('pending','applying') and action->>'kind'='add_repository' and lower(action->>'fullName')=lower($2)",
    )
    .bind(task_id)
    .bind(full_name)
    .fetch_optional(db)
    .await?;
    if live.is_some() {
        return Ok(label);
    }
    let action = match resolve_repository_proposal(p, &c.project_id, forge, full_name).await {
        Ok(action) => Value::Object(action),
        Err(err) => return Ok(format!("Could not ask for {full_name}: {err}")),
    };
    let action_id = new_id("paction");
    sqlx::query("insert into planning_actions(id,conversation_id,turn_id,request_key,action,reason,project_task_id) values($1,$2,$3,$4,$5::jsonb,$6,$7)")
        .bind(&action_id)
        .bind(&c.id)
        .bind(format!("discovery:{task_id}"))
        .bind(format!("discovery-{task_id}-{}", new_id("repo")))
        .bind(&action)
        .bind(reason)
        .bind(task_id)
        .execute(db)
        .await?;
    event(db, c, None, "action.proposed", json!({ "actionId": action_id, "reason": reason, "action": action })).await?;
    event(db, c, None, "panel.focus", json!({ "panel": "decision", "actionId": action_id, "reason": "Discovery needs this repository before the ticket starts" })).await?;
    Ok(label)
}

pub async fn request_repository_link(p: &Planning<'_>, project_id: &str, task_id: &str, forge: &str, full_name: &str, reason: &str) -> Result<Result<String, String>> {
    let db = p.db();
    let Some(c) = pm_conversation(db, project_id).await? else { return Ok(Err("This project has no planning conversation to ask the user in.".into())) };
    let asked = ask_to_link(p, &c, task_id, forge, full_name, reason).await?;
    if asked != link_label(full_name) {
        return Ok(Err(asked));
    }
    sqlx::query(
        "update project_tasks set discovery = jsonb_set(discovery, '{asked}', coalesce(discovery->'asked', '[]'::jsonb) || to_jsonb($2::text)), updated_at = now()
          where id = $1 and discovery is not null and not coalesce(discovery->'asked', '[]'::jsonb) ? $2",
    )
    .bind(task_id)
    .bind(&asked)
    .execute(db)
    .await?;
    changed(db, project_id, &c.id).await?;
    Ok(Ok(asked))
}

pub async fn after_command(hub: Option<&crate::domain::worker_hub::WorkerHub>, kind: &str, result: &Value) {
    let Some(hub) = hub else { return };
    if kind != "config.value.save" || result["ok"] != Value::Bool(true) {
        return;
    }
    let Some(project_id) = result.pointer("/result/request/projectId").and_then(Value::as_str) else { return };
    if let Ok(p) = Planning::new(hub) {
        let _ = crate::domain::planning_actions::resume_requested_tickets(&p, project_id).await;
    }
}
