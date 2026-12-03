//! Which repository a ticket's work goes to through its application. Port of
//! `ticketApplication` and `resolvedApplication` in
//! `apps/api/src/domain/applications.ts`, for the run start.

use autopilot_contracts::applications::project_application;
use serde_json::Value;
use sqlx::PgPool;

/// The repository of the application a ticket belongs to (its own, or for a
/// design ticket without one, its feature's), when that application names one
/// of the project's repositories.
pub async fn ticket_application_repo(db: &PgPool, task_id: &str) -> sqlx::Result<Option<String>> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "select t.project_id, coalesce(t.application_id, f.application_id) as application_id
           from project_tasks t left join project_tasks f on f.id = t.design_for_task_id
          where t.id = $1",
    )
    .bind(task_id)
    .fetch_optional(db)
    .await?;
    let Some((project_id, Some(application_id))) = row.filter(|(_, id)| id.as_deref().is_some_and(|id| !id.is_empty())) else { return Ok(None) };
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&project_id).fetch_optional(db).await?;
    let configuration = configuration.map(|configuration| crate::db::stored_json(&configuration)).unwrap_or(Value::Null);
    let Some(repo_id) = project_application(&configuration, Some(&application_id)).and_then(|application| application.repo_id).filter(|id| !id.is_empty())
    else {
        return Ok(None);
    };
    sqlx::query_scalar("select id from repos where id = $1 and project_id = $2").bind(&repo_id).bind(&project_id).fetch_optional(db).await
}
