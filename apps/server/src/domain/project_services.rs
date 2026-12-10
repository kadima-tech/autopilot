//! A project's services (`autopilot_contracts::project_services`): what its
//! compose file declares, read from the control plane's copy of the
//! repository, with the state each computer that runs them reports
//! (`services.report`). The control plane stores only that runtime state;
//! the settings live in the committed file and the credentials on the
//! computer that generated them.

use autopilot_contracts::project_services::{declaration, merge_reports, ProjectServicesView, COMPOSE_FILES};
use autopilot_contracts::stream::StreamHintKind;
use serde_json::Value;
use sqlx::PgPool;

use crate::domain::repo_manager::git;

/// Keep what a computer reported about one project's services, and tell open clients.
pub async fn record_report(db: &PgPool, runtime_id: &str, message: &Value) -> anyhow::Result<()> {
    let report: ProjectServicesView = serde_json::from_value(message.clone())?;
    if report.project_id.is_empty() {
        return Ok(());
    }
    // A report names no credential by construction; it is stored as the contract shapes it, nothing more.
    let stored = serde_json::to_value(&report)?;
    let written = sqlx::query(
        "insert into project_service_reports (project_id, runtime_id, report, updated_at)
         select $1, $2, $3::jsonb, now() where exists (select 1 from projects where id = $1)
         on conflict (project_id, runtime_id) do update set report = excluded.report, updated_at = now()",
    )
    .bind(&report.project_id)
    .bind(runtime_id)
    .bind(stored)
    .execute(db)
    .await?;
    if written.rows_affected() > 0 {
        let mut conn = db.acquire().await?;
        crate::stream::publish_hint(&mut conn, StreamHintKind::Runtime).await?;
    }
    Ok(())
}

/// The compose file of the project's first repository that has one, on its default branch.
async fn declared(db: &PgPool, project_id: &str) -> anyhow::Result<Option<ProjectServicesView>> {
    let repos: Vec<(String, String)> = sqlx::query_as("select mirror_path, default_branch from repos where project_id = $1 order by sort_order, created_at")
        .bind(project_id)
        .fetch_all(db)
        .await?;
    for (mirror, branch) in repos {
        if mirror.is_empty() || !std::path::Path::new(&mirror).exists() {
            continue;
        }
        for reference in [format!("refs/remotes/origin/{branch}"), format!("refs/heads/{branch}"), "HEAD".to_owned()] {
            for file in COMPOSE_FILES {
                let Ok(text) = git(&["-C", &mirror, "show", &format!("{reference}:{file}")]).await else { continue };
                let dotenv = git(&["-C", &mirror, "show", &format!("{reference}:.env")]).await.ok();
                return Ok(Some(declaration(project_id, file, &text, dotenv.as_deref()).0));
            }
        }
    }
    Ok(None)
}

/// `GET /api/projects/{id}/services`; `None` for an unknown project.
pub async fn project_services(db: &PgPool, project_id: &str) -> anyhow::Result<Option<ProjectServicesView>> {
    let known: Option<i32> = sqlx::query_scalar("select 1 from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    if known.is_none() {
        return Ok(None);
    }
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "select coalesce(nullif(r.name, ''), s.runtime_id), s.report from project_service_reports s
         left join runtimes r on r.id = s.runtime_id where s.project_id = $1 order by s.updated_at desc",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let reports: Vec<(String, ProjectServicesView)> =
        rows.into_iter().filter_map(|(runtime, report)| serde_json::from_value(crate::db::stored_json(&report)).ok().map(|report| (runtime, report))).collect();
    Ok(Some(merge_reports(project_id, declared(db, project_id).await?, &reports)))
}
