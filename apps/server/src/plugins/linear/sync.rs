//! The two-way sync between a Linear team and a project's board, and the
//! claim before work starts (`syncLinearIntegration`, `claimLinearTask`).
//!
//! The rule for agent starts holds by construction: the sync only writes
//! `project_tasks` and never starts anything, so a status read from Linear
//! moves a card but cannot start an agent. The board's own move is the only
//! start path.

use anyhow::{anyhow, bail, Result};
use autopilot_contracts::js;
use futures_util::future::join3;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use super::client::{Graphql, Issue, LinearClient, State, User};
use super::{parse_config, state_for_status, status_for_state, LinearConfig};
use crate::db::{node_row, stored_object};
use crate::domain::ids::new_id;

type Row = Map<String, Value>;

fn text(row: &Row, key: &str) -> String {
    js::to_string(row.get(key)).unwrap_or_default()
}

fn optional(row: &Row, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The board values a sync agreed with Linear (`SyncSnapshot.local`).
fn local_values(task: &Row) -> Value {
    json!({ "title": text(task, "title"), "objective": text(task, "objective"), "status": task.get("status").cloned().unwrap_or(Value::Null), "assigneeId": task.get("assignee_id").cloned().unwrap_or(Value::Null) })
}

/// Linear's values a sync agreed (`SyncSnapshot.remote`).
fn remote_values(issue: &Issue) -> Value {
    json!({
        "title": issue.title,
        "description": issue.description.clone().unwrap_or_default(),
        "stateId": issue.state.as_ref().map(|state| state.id.clone()),
        "assigneeId": issue.assignee.as_ref().map(|user| user.id.clone()),
        "updatedAt": issue.updated_at,
    })
}

fn same(a: &Value, b: &Value, keys: &[&str]) -> bool {
    a.is_object() && b.is_object() && keys.iter().all(|key| a.get(*key).unwrap_or(&Value::Null) == b.get(*key).unwrap_or(&Value::Null))
}

fn next_snapshot(local: Value, issue: &Issue, origin: &str) -> Value {
    json!({ "provider": "linear", "local": local, "remote": remote_values(issue), "lastOrigin": origin, "lastError": null })
}

fn metadata(issue_id: &str) -> Value {
    json!({ "provider": "linear", "issueId": issue_id, "syncedAt": js::now_iso() })
}

fn state_field(issue: &Issue, field: fn(&State) -> &String) -> Option<String> {
    issue.state.as_ref().map(|state| field(state).clone())
}

/// `issue.updatedAt || null`.
fn updated_at(issue: &Issue) -> Option<&str> {
    Some(issue.updated_at.as_str()).filter(|at| !at.is_empty())
}

/// The summary of one connection's pass (`LinearSyncSummary`).
#[derive(Default)]
struct Summary {
    imported: u32,
    updated_from_remote: u32,
    pushed_to_remote: u32,
    created_in_remote: u32,
    claimed: u32,
    unchanged: u32,
    conflicts: u32,
    errors: Vec<String>,
}

impl Summary {
    fn json(&self, integration_id: &str, project_id: &str) -> Value {
        json!({
            "integrationId": integration_id,
            "projectId": project_id,
            "provider": "linear",
            "imported": self.imported,
            "updatedFromRemote": self.updated_from_remote,
            "pushedToRemote": self.pushed_to_remote,
            "createdInRemote": self.created_in_remote,
            "claimed": self.claimed,
            "unchanged": self.unchanged,
            "conflicts": self.conflicts,
            "errors": self.errors,
            "started": 0,
        })
    }

    fn stats(&self) -> Value {
        json!({
            "imported": self.imported,
            "updatedFromRemote": self.updated_from_remote,
            "pushedToRemote": self.pushed_to_remote,
            "createdInRemote": self.created_in_remote,
            "unchanged": self.unchanged,
            "conflicts": self.conflicts,
            "errors": self.errors.len(),
        })
    }
}

async fn task_row(db: &PgPool, sql: &str, binds: &[&str]) -> Result<Option<Row>> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    Ok(query.fetch_optional(db).await?.as_ref().map(node_row))
}

async fn insert_imported(db: &PgPool, project_id: &str, issue: &Issue, status: &str) -> Result<()> {
    let local = json!({ "title": issue.title, "objective": issue.description.clone().unwrap_or_default(), "status": status, "assigneeId": issue.assignee.as_ref().map(|user| user.id.clone()) });
    let imported = json!({
        "provider": "linear",
        "issueId": issue.id,
        "identifier": issue.identifier,
        "number": js::number_value(issue.number),
        "priority": issue.priority.map(js::number_value),
        "team": issue.team,
        "syncedAt": js::now_iso(),
    });
    sqlx::query(
        "insert into project_tasks
           (id, project_id, title, objective, status, sort_order,
            external_source, external_id, external_identifier, external_number, external_url,
            external_metadata, external_state_id, external_state_name, external_state_type,
            external_updated_at, assignee_id, assignee_name, assignee_email,
            sync_state, last_synced_at)
         values ($1, $2, $3, $4, $5,
            (select coalesce(max(sort_order), -1) + 1 from project_tasks where status = $5),
            'linear', $6, $7, $8, $9, $10, $11, $12, $13, $14::timestamptz, $15, $16, $17, $18, now())",
    )
    .bind(new_id("ptask"))
    .bind(project_id)
    .bind(&issue.title)
    .bind(issue.description.clone().unwrap_or_default())
    .bind(status)
    .bind(&issue.id)
    .bind(&issue.identifier)
    .bind(issue.number as i32)
    .bind(&issue.url)
    .bind(imported)
    .bind(state_field(issue, |state| &state.id))
    .bind(state_field(issue, |state| &state.name))
    .bind(state_field(issue, |state| &state.kind))
    .bind(updated_at(issue))
    .bind(issue.assignee.as_ref().map(|user| user.id.clone()))
    .bind(issue.assignee.as_ref().map(|user| user.name.clone()))
    .bind(issue.assignee.as_ref().and_then(|user| user.email.clone()))
    .bind(next_snapshot(local, issue, "linear"))
    .execute(db)
    .await?;
    Ok(())
}

/// Linear's values onto the card, only over the row the sync compared: a card moved meanwhile keeps its move (`unchangedLocalGuard`).
async fn pull(db: &PgPool, task: &Row, issue: &Issue, status: &str) -> Result<()> {
    let local = json!({ "title": issue.title, "objective": issue.description.clone().unwrap_or_default(), "status": status, "assigneeId": issue.assignee.as_ref().map(|user| user.id.clone()) });
    sqlx::query(
        "update project_tasks
            set title = $2, objective = $3, status = $4,
                external_identifier = $5, external_number = $6, external_url = $7,
                external_state_id = $8, external_state_name = $9, external_state_type = $10,
                external_updated_at = $11::timestamptz,
                assignee_id = $12, assignee_name = $13, assignee_email = $14,
                external_metadata = coalesce(external_metadata, '{}'::jsonb) || $15,
                sync_state = $16, last_synced_at = now(), updated_at = now()
          where id = $1
            and title is not distinct from $17 and objective is not distinct from $18
            and status = $19 and assignee_id is not distinct from $20",
    )
    .bind(text(task, "id"))
    .bind(&issue.title)
    .bind(issue.description.clone().unwrap_or_default())
    .bind(status)
    .bind(&issue.identifier)
    .bind(issue.number as i32)
    .bind(&issue.url)
    .bind(state_field(issue, |state| &state.id))
    .bind(state_field(issue, |state| &state.name))
    .bind(state_field(issue, |state| &state.kind))
    .bind(updated_at(issue))
    .bind(issue.assignee.as_ref().map(|user| user.id.clone()))
    .bind(issue.assignee.as_ref().map(|user| user.name.clone()))
    .bind(issue.assignee.as_ref().and_then(|user| user.email.clone()))
    .bind(metadata(&issue.id))
    .bind(next_snapshot(local, issue, "linear"))
    .bind(optional(task, "title"))
    .bind(optional(task, "objective"))
    .bind(text(task, "status"))
    .bind(optional(task, "assignee_id"))
    .execute(db)
    .await?;
    Ok(())
}

/// What Linear answered for a card the sync wrote to it.
async fn record_remote(db: &PgPool, task_id: &str, issue: &Issue, snapshot: Value, linked: bool) -> Result<()> {
    let link = if linked { "external_source = 'linear', external_id = $11," } else { "" };
    let sql = format!(
        "update project_tasks
            set {link} external_identifier = $2, external_number = $3, external_url = $4,
                external_state_id = $5, external_state_name = $6, external_state_type = $7,
                external_updated_at = $8::timestamptz,
                external_metadata = coalesce(external_metadata, '{{}}'::jsonb) || $9,
                sync_state = $10, last_synced_at = now(), updated_at = now()
          where id = $1"
    );
    let mut query = sqlx::query(&sql)
        .bind(task_id)
        .bind(&issue.identifier)
        .bind(issue.number as i32)
        .bind(&issue.url)
        .bind(state_field(issue, |state| &state.id))
        .bind(state_field(issue, |state| &state.name))
        .bind(state_field(issue, |state| &state.kind))
        .bind(updated_at(issue))
        .bind(metadata(&issue.id))
        .bind(snapshot);
    if linked {
        query = query.bind(&issue.id);
    }
    query.execute(db).await?;
    Ok(())
}

async fn record_sync_error(db: &PgPool, task_id: &str, message: &str) -> Result<()> {
    sqlx::query("update project_tasks set sync_state = coalesce(sync_state, '{}'::jsonb) || jsonb_build_object('lastError', $2::text), updated_at = now() where id = $1")
        .bind(task_id)
        .bind(message)
        .execute(db)
        .await?;
    Ok(())
}

async fn set_status(db: &PgPool, integration_id: &str, status: Value, synced: bool) -> Result<()> {
    let synced = if synced { ", last_synced_at = now()" } else { "" };
    sqlx::query(&format!("update project_integrations set status = $2::jsonb{synced}, updated_at = now() where id = $1"))
        .bind(integration_id)
        .bind(status)
        .execute(db)
        .await?;
    crate::domain::project_integrations::publish_native_views(db, &json!({ "id": integration_id }), &["linear".to_string()]).await
}

/// `syncLinearIntegration`: one connection's pass, its summary as the integration view counts it.
pub async fn sync_integration(db: &PgPool, graphql: &dyn Graphql, integration_id: &str, project_id: Option<&str>, env_key: Option<&str>) -> Result<Value> {
    sync_integration_capped(db, graphql, integration_id, project_id, env_key, None).await
}

pub(super) async fn sync_integration_capped(
    db: &PgPool,
    graphql: &dyn Graphql,
    integration_id: &str,
    project_id: Option<&str>,
    env_key: Option<&str>,
    max_issues: Option<usize>,
) -> Result<Value> {
    let row = task_row(db, "select * from project_integrations where id = $1", &[integration_id]).await?.ok_or_else(|| anyhow!("Unknown integration"))?;
    let owner = text(&row, "project_id");
    if project_id.is_some_and(|project| project != owner) {
        bail!("The integration does not belong to this project");
    }
    if text(&row, "provider") != "linear" {
        bail!("This integration is not a Linear connection");
    }
    if row.get("enabled") == Some(&Value::Bool(false)) {
        bail!("This Linear integration is disabled");
    }
    let config = parse_config(row.get("config").unwrap_or(&Value::Null), env_key);
    if config.api_key.is_empty() {
        bail!("Linear is not configured: add an API key to the project integration, or set LINEAR_API_KEY.");
    }
    if config.team_id.is_empty() && config.team_key.is_none() {
        bail!("Linear is not configured: add the team id (or team key) for this project.");
    }
    let client = LinearClient { api_key: config.api_key.clone(), graphql };
    let team_id = match (&config.team_id, &config.team_key) {
        (id, _) if !id.is_empty() => id.clone(),
        (_, Some(key)) => client.team_id(key).await.map_err(|err| anyhow!(err))?,
        _ => bail!("Linear did not resolve a team for this connection"),
    };

    let (states, issues, _viewer) = join3(
        client.workflow_states(&team_id),
        client.issues(&team_id, max_issues),
        // Read beside the rest as the TypeScript sync did; the claim asks again.
        async {
            if config.assignee_id.is_some() {
                None
            } else {
                client.viewer().await.ok()
            }
        },
    )
    .await;
    let (states, issues) = (states.map_err(|err| anyhow!(err))?, issues.map_err(|err| anyhow!(err))?);

    let mut summary = Summary::default();
    let local_rows: Vec<Row> = sqlx::query(
        "select * from project_tasks where project_id = $1 and (external_source = 'linear' or external_source is null) order by created_at asc",
    )
    .bind(&owner)
    .fetch_all(db)
    .await?
    .iter()
    .map(node_row)
    .collect();
    let find = |issue: &Issue| {
        local_rows
            .iter()
            .rev()
            .find(|task| optional(task, "external_id").as_deref() == Some(issue.id.as_str()))
            .or_else(|| local_rows.iter().rev().find(|task| optional(task, "external_identifier").as_deref() == Some(issue.identifier.as_str())))
            .cloned()
    };

    for issue in &issues {
        let remote_status = status_for_state(issue.state.as_ref(), &config);
        let existing = match find(issue) {
            Some(task) => task,
            None if !config.import_issues => {
                summary.unchanged += 1;
                continue;
            }
            None => match insert_imported(db, &owner, issue, &remote_status).await {
                Ok(()) => {
                    summary.imported += 1;
                    continue;
                }
                // A concurrent sync may have inserted the same issue: read it once instead of failing the pass.
                Err(err) => {
                    let raced = task_row(db, "select * from project_tasks where project_id = $1 and external_source = 'linear' and external_id = $2", &[&owner, &issue.id]).await?;
                    match raced {
                        Some(task) => task,
                        None => {
                            summary.errors.push(format!("{}: {err:#}", issue.identifier));
                            continue;
                        }
                    }
                }
            },
        };
        sync_one(db, &client, &config, &states, &existing, issue, &remote_status, &mut summary).await?;
    }

    // Export the cards with no ticket yet, when the connection opts in.
    if config.export_tasks {
        for task in local_rows.iter().filter(|task| !js::truthy(task.get("external_id"))) {
            let id = text(task, "id");
            let title = text(task, "title");
            let objective = text(task, "objective");
            let state = state_for_status(&text(task, "status"), &states, &config).map(|state| state.id.clone());
            let assignee = optional(task, "assignee_id");
            let created = client.create_issue(&team_id, &title, Some(objective.as_str()).filter(|text| !text.is_empty()), state.as_deref(), assignee.as_deref()).await;
            match created {
                Ok(created) => {
                    record_remote(db, &id, &created, next_snapshot(local_values(task), &created, "local"), true).await?;
                    summary.created_in_remote += 1;
                }
                Err(message) => {
                    summary.errors.push(format!("{title}: {message}"));
                    record_sync_error(db, &id, &message).await?;
                }
            }
        }
    }

    let failed = !summary.errors.is_empty();
    let status = json!({
        "state": if failed { "error" } else { "ok" },
        "message": if failed { Value::String(summary.errors.iter().take(3).cloned().collect::<Vec<_>>().join("; ")) } else { Value::Null },
        "stats": summary.stats(),
    });
    set_status(db, integration_id, status, true).await?;
    Ok(summary.json(integration_id, &owner))
}

/// One issue a card already holds: push the card, pull the issue, or refresh what Linear reports.
#[allow(clippy::too_many_arguments)]
async fn sync_one(db: &PgPool, client: &LinearClient<'_>, config: &LinearConfig, states: &[State], existing: &Row, issue: &Issue, remote_status: &str, summary: &mut Summary) -> Result<()> {
    let snapshot = stored_object(existing.get("sync_state").cloned());
    let local_now = local_values(existing);
    let remote_now = remote_values(issue);
    let local_keys = ["title", "objective", "status", "assigneeId"];
    let remote_keys = ["title", "description", "stateId", "assigneeId"];
    let local_changed = snapshot.get("local").is_some_and(|local| !same(&local_now, local, &local_keys));
    let remote_changed = snapshot.get("remote").is_none_or(|remote| !same(&remote_now, remote, &remote_keys));
    if local_changed && remote_changed {
        summary.conflicts += 1;
    }
    let push = local_changed && (config.conflict_policy == "local" || !remote_changed);
    let id = text(existing, "id");
    if push {
        let mut input = Map::new();
        input.insert("title".into(), json!(text(existing, "title")));
        let objective = text(existing, "objective");
        input.insert("description".into(), if objective.is_empty() { Value::Null } else { json!(objective) });
        // Only a state or assignee the connection mapped: sending null would clear it in Linear.
        if let Some(state) = state_for_status(&text(existing, "status"), states, config) {
            input.insert("stateId".into(), json!(state.id));
        }
        match optional(existing, "assignee_id") {
            Some(assignee) => {
                input.insert("assigneeId".into(), json!(assignee));
            }
            None if js::truthy(snapshot.get("local").and_then(|local| local.get("assigneeId"))) => {
                input.insert("assigneeId".into(), Value::Null);
            }
            None => {}
        }
        match client.update_issue(&issue.id, input).await {
            Ok(updated) => {
                record_remote(db, &id, &updated, next_snapshot(local_now, &updated, "local"), false).await?;
                summary.pushed_to_remote += 1;
            }
            Err(message) => {
                summary.errors.push(format!("{}: {message}", issue.identifier));
                record_sync_error(db, &id, &message).await?;
            }
        }
    } else if remote_changed {
        pull(db, existing, issue, remote_status).await?;
        summary.updated_from_remote += 1;
    } else {
        summary.unchanged += 1;
        // The agreed values did not change; the ticket's number, URL and state still follow Linear.
        sqlx::query(
            "update project_tasks
                set external_identifier = $2, external_number = $3, external_url = $4,
                    external_state_id = $5, external_state_name = $6, external_state_type = $7,
                    external_updated_at = $8::timestamptz, last_synced_at = now()
              where id = $1",
        )
        .bind(&id)
        .bind(&issue.identifier)
        .bind(issue.number as i32)
        .bind(&issue.url)
        .bind(state_field(issue, |state| &state.id))
        .bind(state_field(issue, |state| &state.name))
        .bind(state_field(issue, |state| &state.kind))
        .bind(updated_at(issue))
        .execute(db)
        .await?;
    }
    Ok(())
}

async fn integration_failed(db: &PgPool, integration_id: &str, message: &str) -> Result<()> {
    set_status(db, integration_id, json!({ "state": "error", "message": message }), false).await
}

/// `syncLinearProject`: every enabled Linear connection of a project (or the one named); one broken connection never stops another.
pub async fn sync_project(db: &PgPool, graphql: &dyn Graphql, project_id: &str, integration_id: Option<&str>, env_key: Option<&str>) -> Result<Value> {
    let ids: Vec<String> = match integration_id {
        Some(id) => sqlx::query_scalar("select id from project_integrations where id = $1 and project_id = $2 and provider = 'linear'").bind(id).bind(project_id).fetch_all(db).await?,
        None => {
            sqlx::query_scalar("select id from project_integrations where project_id = $1 and provider = 'linear' and enabled = true order by created_at asc")
                .bind(project_id)
                .fetch_all(db)
                .await?
        }
    };
    let (mut integrations, mut errors) = (Vec::new(), Vec::new());
    for id in ids {
        match sync_integration(db, graphql, &id, Some(project_id), env_key).await {
            Ok(summary) => integrations.push(summary),
            Err(err) => {
                let message = format!("{err:#}");
                integration_failed(db, &id, &message).await?;
                errors.push(message);
            }
        }
    }
    Ok(json!({ "projectId": project_id, "integrations": integrations, "errors": errors }))
}

/// `syncAllLinearIntegrations`: every enabled connection, for the background tick.
pub async fn sync_all(db: &PgPool, graphql: &dyn Graphql, env_key: Option<&str>) -> Result<Value> {
    let rows: Vec<(String, String)> = sqlx::query_as("select id, project_id from project_integrations where provider = 'linear' and enabled = true order by created_at asc").fetch_all(db).await?;
    let mut projects: Vec<String> = Vec::new();
    let (mut integrations, mut errors) = (0, Vec::new());
    for (id, project_id) in rows {
        match sync_integration(db, graphql, &id, Some(&project_id), env_key).await {
            Ok(_) => {
                if !projects.contains(&project_id) {
                    projects.push(project_id);
                }
                integrations += 1;
            }
            Err(err) => {
                let message = format!("{err:#}");
                integration_failed(db, &id, &message).await?;
                errors.push(message);
            }
        }
    }
    Ok(json!({ "projects": projects.len(), "integrations": integrations, "errors": errors }))
}

fn claim_result(ok: bool, claimed: bool, required: bool, assignee: Option<&User>, integration_id: Option<&str>, error: Option<String>) -> Value {
    json!({ "ok": ok, "claimed": claimed, "required": required, "assignee": assignee.map(User::json), "integrationId": integration_id, "error": error })
}

/// `claimLinearTask`: assign the ticket to the connection's user (or the
/// key's own) before work starts. A card that is not a Linear ticket has
/// nothing to claim; a failed claim on one is reported so the start can refuse.
pub async fn claim(db: &PgPool, graphql: &dyn Graphql, task_id: &str, env_key: Option<&str>) -> Result<Value> {
    let Some(task) = task_row(db, "select * from project_tasks where id = $1", &[task_id]).await? else {
        return Ok(claim_result(false, false, false, None, None, Some("Unknown planning task".into())));
    };
    if text(&task, "external_source") != "linear" || !js::truthy(task.get("external_id")) {
        return Ok(claim_result(true, false, false, None, None, None));
    }
    let integration = task_row(
        db,
        "select * from project_integrations where project_id = $1 and provider = 'linear' and enabled = true order by created_at asc limit 1",
        &[&text(&task, "project_id")],
    )
    .await?;
    let Some(integration) = integration else {
        let error = "This ticket has no enabled Linear connection; work can still start, but it was not claimed in Linear.";
        return Ok(claim_result(true, false, false, None, None, Some(error.into())));
    };
    let integration_id = text(&integration, "id");
    let config = parse_config(integration.get("config").unwrap_or(&Value::Null), env_key);
    if config.api_key.is_empty() {
        let error = "Linear is not configured for this project; the ticket could not be claimed.";
        return Ok(claim_result(false, false, true, None, Some(&integration_id), Some(error.into())));
    }
    let client = LinearClient { api_key: config.api_key.clone(), graphql };
    let claimed = async {
        let assignee = match &config.assignee_id {
            Some(id) => client.user(id).await?,
            None => Some(client.viewer().await?),
        };
        let assignee = assignee.ok_or_else(|| "Linear did not return an assignee to claim the ticket with".to_string())?;
        let mut input = Map::new();
        input.insert("assigneeId".into(), json!(assignee.id));
        let issue = client.update_issue(&text(&task, "external_id"), input).await?;
        Ok::<_, String>((assignee, issue))
    }
    .await;
    let (assignee, issue) = match claimed {
        Ok(claimed) => claimed,
        Err(message) => {
            record_sync_error(db, task_id, &message).await?;
            return Ok(claim_result(false, false, true, None, Some(&integration_id), Some(format!("Could not claim the Linear ticket: {message}"))));
        }
    };
    // The claim agrees only the assignee with Linear. The rest of the snapshot
    // stays as last synced, so the move that led to the claim still reads as a
    // local change and is pushed on the next sync instead of pulled back.
    let mut snapshot = stored_object(task.get("sync_state").cloned());
    let mut local = match snapshot.get("local") {
        Some(Value::Object(local)) => local.clone(),
        _ => local_values(&task).as_object().cloned().unwrap_or_default(),
    };
    local.insert("assigneeId".into(), json!(assignee.id));
    let mut remote = match snapshot.get("remote") {
        Some(Value::Object(remote)) => remote.clone(),
        _ => json!({ "title": issue.title, "description": issue.description.clone().unwrap_or_default(), "stateId": issue.state.as_ref().map(|state| state.id.clone()), "updatedAt": issue.updated_at })
            .as_object()
            .cloned()
            .unwrap_or_default(),
    };
    remote.insert("assigneeId".into(), json!(issue.assignee.as_ref().map_or(&assignee.id, |user| &user.id)));
    snapshot.insert("provider".into(), json!("linear"));
    snapshot.insert("local".into(), Value::Object(local));
    snapshot.insert("remote".into(), Value::Object(remote));
    snapshot.insert("lastOrigin".into(), json!("local"));
    snapshot.insert("lastError".into(), Value::Null);
    sqlx::query(
        "update project_tasks
            set assignee_id = $2, assignee_name = $3, assignee_email = $4,
                external_metadata = coalesce(external_metadata, '{}'::jsonb) || $5,
                sync_state = $6, last_synced_at = now(), updated_at = now()
          where id = $1",
    )
    .bind(task_id)
    .bind(&assignee.id)
    .bind(&assignee.name)
    .bind(&assignee.email)
    .bind(json!({ "provider": "linear", "claimedAt": js::now_iso() }))
    .bind(Value::Object(snapshot))
    .execute(db)
    .await?;
    Ok(claim_result(true, true, true, Some(&assignee), Some(&integration_id), None))
}
