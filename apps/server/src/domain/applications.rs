//! Which application a ticket's work belongs to, and its repository. Port of
//! `ticketApplication` and `resolvedApplication` in
//! `apps/plugin-host/src/domain/applications.ts`, for the run start and the canvas agent.

use autopilot_contracts::applications::{project_application, ProjectApplication};
use serde_json::Value;
use sqlx::PgPool;

/// An application with the project repository it names, when it names one of the project's.
pub struct ResolvedApplication {
    pub application: ProjectApplication,
    /// `(id, name)`.
    pub repo: Option<(String, String)>,
}

/// The application of a ticket: its own, or for a design ticket without one, its feature's.
pub async fn ticket_application(db: &PgPool, task_id: &str) -> sqlx::Result<Option<ResolvedApplication>> {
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
    let Some(application) = project_application(&configuration, Some(&application_id)) else { return Ok(None) };
    let repo = match application.repo_id.as_deref().filter(|id| !id.is_empty()) {
        Some(repo_id) => {
            sqlx::query_as("select id, name from repos where id = $1 and project_id = $2").bind(repo_id).bind(&project_id).fetch_optional(db).await?
        }
        None => None,
    };
    Ok(Some(ResolvedApplication { application, repo }))
}

/// The repository of the application a ticket belongs to, when that
/// application names one of the project's repositories.
pub async fn ticket_application_repo(db: &PgPool, task_id: &str) -> sqlx::Result<Option<String>> {
    Ok(ticket_application(db, task_id).await?.and_then(|resolved| resolved.repo).map(|(id, _)| id))
}

async fn configuration(db: &PgPool, project_id: &str) -> sqlx::Result<Value> {
    let configuration: Option<Option<Value>> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    Ok(configuration.flatten().map(|configuration| crate::db::stored_json(&configuration)).unwrap_or(Value::Null))
}

/// A project's applications (`resolvedApplications`, without their repositories).
pub async fn project_applications_of(db: &PgPool, project_id: &str) -> sqlx::Result<Vec<ProjectApplication>> {
    Ok(autopilot_contracts::applications::project_applications(&configuration(db, project_id).await?))
}

/// One of a project's applications (`resolvedApplication`, without its repository).
pub async fn project_application_of(db: &PgPool, project_id: &str, application_id: &str) -> sqlx::Result<Option<ProjectApplication>> {
    if application_id.is_empty() {
        return Ok(None);
    }
    Ok(project_application(&configuration(db, project_id).await?, Some(application_id)))
}
