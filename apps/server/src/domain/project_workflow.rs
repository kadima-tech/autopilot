//! A project's stored workflow (`configuration.workflow`). The TypeScript
//! module is `apps/api/src/domain/project-workflow.ts`; the contract and its
//! rules (one Project Lead, which is the entry) are
//! `autopilot_contracts::project_workflow`.
//!
//! The TypeScript `project.update` keeps the stored workflow when it saves a
//! configuration as a whole (`keepProjectWorkflow`), so this is the only
//! writer.

use autopilot_contracts::project_workflow::{
    project_workflow, ProjectWorkflow, ProjectWorkflowSource, ProjectWorkflowView, PROJECT_WORKFLOW_KEY,
};
use serde_json::Value;
use sqlx::PgPool;

/// The project's workflow, or `None` when there is no such project.
pub async fn load_project_workflow(db: &PgPool, project_id: &str) -> sqlx::Result<Option<ProjectWorkflowView>> {
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1")
        .bind(project_id)
        .fetch_optional(db)
        .await?;
    Ok(configuration.map(|configuration| project_workflow(&configuration)))
}

/// Store a validated workflow with the project, leaving the rest of its
/// configuration untouched. `None` when there is no such project.
pub async fn save_project_workflow(
    db: &PgPool,
    project_id: &str,
    workflow: ProjectWorkflow,
) -> anyhow::Result<Option<ProjectWorkflowView>> {
    let document = serde_json::to_value(&workflow)?;
    let mut tx = db.begin().await?;
    let saved: Option<String> = sqlx::query_scalar(
        "update projects
            set configuration = jsonb_set(
                  case when jsonb_typeof(configuration) = 'object' then configuration else '{}'::jsonb end,
                  array[$2::text], $3::jsonb),
                updated_at = now()
          where id = $1
        returning id",
    )
    .bind(project_id)
    .bind(PROJECT_WORKFLOW_KEY)
    .bind(&document)
    .fetch_optional(&mut *tx)
    .await?;
    // Open clients re-read projects, as after any other project change.
    if saved.is_some() {
        crate::stream::publish_hint(&mut tx, autopilot_contracts::stream::StreamHintKind::Projects).await?;
    }
    tx.commit().await?;
    Ok(saved.map(|_| ProjectWorkflowView { workflow, source: ProjectWorkflowSource::Saved }))
}
