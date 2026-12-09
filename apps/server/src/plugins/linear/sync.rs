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

use super::client::{Graphql, Issue, LinearClient, State};
use super::{parse_config, state_for_status, status_for_state, LinearConfig};
use crate::db::{node_row, stored_object};
use crate::domain::tracker_sync::{self, claim_result, decide, first_connection, local_values, optional, record_claim, record_sync_error, task_row, text, Decision, Failure, Row, Summary, Ticket};

const PROVIDER: &str = "linear";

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

const REMOTE_KEYS: [&str; 4] = ["title", "description", "stateId", "assigneeId"];

fn next_snapshot(local: Value, issue: &Issue, origin: &str) -> Value {
    tracker_sync::next_snapshot(PROVIDER, local, remote_values(issue), origin)
}

/// The fields a card keeps of a Linear issue.
fn ticket(issue: &Issue) -> Ticket<'_> {
    Ticket {
        provider: PROVIDER,
        id: &issue.id,
        identifier: &issue.identifier,
        number: issue.number as i32,
        url: &issue.url,
        title: &issue.title,
        body: issue.description.as_deref().unwrap_or_default(),
        state_id: issue.state.as_ref().map(|state| state.id.as_str()),
        state_name: issue.state.as_ref().map(|state| state.name.as_str()),
        state_type: issue.state.as_ref().map(|state| state.kind.as_str()),
        updated_at: Some(issue.updated_at.as_str()).filter(|at| !at.is_empty()),
        assignee: issue.assignee.as_ref().map(|user| (user.id.as_str(), user.name.as_str(), user.email.as_deref())),
    }
}

async fn insert_imported(db: &PgPool, project_id: &str, issue: &Issue, status: &str) -> Result<()> {
    let ticket = ticket(issue);
    let imported = json!({
        "provider": PROVIDER,
        "issueId": issue.id,
        "identifier": issue.identifier,
        "number": js::number_value(issue.number),
        "priority": issue.priority.map(js::number_value),
        "team": issue.team,
        "syncedAt": js::now_iso(),
    });
    ticket.insert(db, project_id, status, imported, next_snapshot(ticket.local(status), issue, PROVIDER)).await
}

async fn set_status(db: &PgPool, integration_id: &str, status: Value, synced: bool) -> Result<()> {
    tracker_sync::set_status(db, PROVIDER, integration_id, status, synced).await
}

fn failure(err: &anyhow::Error) -> Failure {
    Failure { message: format!("{err:#}"), needs_reauth: false }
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
                    ticket(&created).record(db, &id, next_snapshot(local_values(task), &created, "local"), true).await?;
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
    Ok(summary.json(PROVIDER, integration_id, &owner))
}

/// One issue a card already holds: push the card, pull the issue, or refresh what Linear reports.
#[allow(clippy::too_many_arguments)]
async fn sync_one(db: &PgPool, client: &LinearClient<'_>, config: &LinearConfig, states: &[State], existing: &Row, issue: &Issue, remote_status: &str, summary: &mut Summary) -> Result<()> {
    let snapshot = stored_object(existing.get("sync_state").cloned());
    let local_now = local_values(existing);
    let (decision, conflict) = decide(&snapshot, &local_now, &remote_values(issue), &REMOTE_KEYS, &config.conflict_policy);
    if conflict {
        summary.conflicts += 1;
    }
    let id = text(existing, "id");
    if decision == Decision::Push {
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
                ticket(&updated).record(db, &id, next_snapshot(local_now, &updated, "local"), false).await?;
                summary.pushed_to_remote += 1;
            }
            Err(message) => {
                summary.errors.push(format!("{}: {message}", issue.identifier));
                record_sync_error(db, &id, &message).await?;
            }
        }
    } else if decision == Decision::Pull {
        let ticket = ticket(issue);
        ticket.pull(db, existing, remote_status, next_snapshot(ticket.local(remote_status), issue, PROVIDER)).await?;
        summary.updated_from_remote += 1;
    } else {
        summary.unchanged += 1;
        ticket(issue).refresh(db, &id).await?;
    }
    Ok(())
}

/// `syncLinearProject`: every enabled Linear connection of a project (or the one named); one broken connection never stops another.
pub async fn sync_project(db: &PgPool, graphql: &dyn Graphql, project_id: &str, integration_id: Option<&str>, env_key: Option<&str>) -> Result<Value> {
    tracker_sync::sync_project(db, PROVIDER, project_id, integration_id, |id| async move { sync_integration(db, graphql, &id, Some(project_id), env_key).await }, failure).await
}

/// `syncAllLinearIntegrations`: every enabled connection, for the background tick.
pub async fn sync_all(db: &PgPool, graphql: &dyn Graphql, env_key: Option<&str>) -> Result<Value> {
    tracker_sync::sync_all(db, PROVIDER, |id, project_id| async move { sync_integration(db, graphql, &id, Some(&project_id), env_key).await }, failure).await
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
    let integration = first_connection(db, PROVIDER, &text(&task, "project_id")).await?;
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
    let remote = json!({ "title": issue.title, "description": issue.description.clone().unwrap_or_default(), "stateId": issue.state.as_ref().map(|state| state.id.clone()), "updatedAt": issue.updated_at });
    let remote_assignee = issue.assignee.as_ref().map_or(&assignee.id, |user| &user.id);
    record_claim(db, PROVIDER, &task, (&assignee.id, &assignee.name, assignee.email.as_deref()), remote_assignee, remote).await?;
    Ok(claim_result(true, true, true, Some(assignee.json()), Some(&integration_id), None))
}
