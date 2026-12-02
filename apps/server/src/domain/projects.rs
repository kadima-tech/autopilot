//! Lookups on the project a request names, and the project writes ported
//! from `CommandService` (`apps/api/src/domain/commands.ts`).

use autopilot_contracts::applications::{new_application_id, project_applications, ProjectApplication, APPLICATIONS_MAX};
use autopilot_contracts::commands::ProjectApplicationSave;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::stream::publish_hint;

/// Whether a project with this id exists.
pub async fn exists(db: &PgPool, id: &str) -> sqlx::Result<bool> {
    let found: Option<i32> = sqlx::query_scalar("select 1 from projects where id = $1").bind(id).fetch_optional(db).await?;
    Ok(found.is_some())
}

/// The project's stored configuration as an object (`{}` when it is not
/// one), or `None` when there is no such project.
pub async fn stored_configuration(db: &PgPool, id: &str) -> sqlx::Result<Option<Map<String, Value>>> {
    let stored: Option<Option<Value>> =
        sqlx::query_scalar("select configuration from projects where id = $1").bind(id).fetch_optional(db).await?;
    Ok(stored.map(|value| match value {
        Some(Value::Object(map)) => map,
        Some(Value::String(text)) => serde_json::from_str::<Value>(&text).ok().and_then(|value| value.as_object().cloned()).unwrap_or_default(),
        _ => Map::new(),
    }))
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Store the complete tab order: the given ids first (unknown and repeated
/// ones skipped), then every other project in its current order. Answers
/// every project's view.
pub async fn reorder(db: &PgPool, project_ids: &[String]) -> anyhow::Result<Result<Value, String>> {
    let existing: Vec<String> = sqlx::query_scalar("select id from projects order by sort_order asc, created_at asc").fetch_all(db).await?;
    let mut ordered: Vec<&String> = Vec::new();
    for id in project_ids.iter().chain(&existing) {
        if existing.contains(id) && !ordered.contains(&id) {
            ordered.push(id);
        }
    }
    if ordered.is_empty() {
        return Ok(Err("There are no projects to reorder".into()));
    }
    let mut tx = db.begin().await?;
    for (index, id) in ordered.iter().enumerate() {
        sqlx::query("update projects set sort_order = $2 where id = $1").bind(id).bind(index as i32).execute(&mut *tx).await?;
    }
    publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "projects": crate::domain::views::list_project_views(db, &[]).await? })))
}

/// Add (no `application_id`), rename, relink or remove one of a project's
/// applications; the project's applications after the change.
pub async fn save_application(db: &PgPool, input: &ProjectApplicationSave) -> sqlx::Result<Result<Value, String>> {
    let project_id = input.project_id.as_str();
    let Some(mut configuration) = stored_configuration(db, project_id).await? else { return Ok(Err("Unknown project".into())) };
    if let Some(Some(repo_id)) = &input.repo_id {
        let linked: Option<String> = sqlx::query_scalar("select id from repos where id = $1 and project_id = $2")
            .bind(repo_id)
            .bind(project_id)
            .fetch_optional(db)
            .await?;
        if linked.is_none() {
            return Ok(Err("That repository is not linked to this project. Link it to the project first.".into()));
        }
    }
    let with_repo = |app: ProjectApplication| match &input.repo_id {
        None => app,
        Some(repo_id) => ProjectApplication { repo_id: repo_id.clone(), ..app },
    };
    let name = input.name.as_deref().filter(|name| !name.is_empty());
    let mut applications = project_applications(&Value::Object(configuration.clone()));
    let mut removed: Option<String> = None;
    if let Some(application_id) = input.application_id.as_deref().filter(|id| !id.is_empty()) {
        let Some(index) = applications.iter().position(|app| app.id == application_id) else {
            return Ok(Err("Unknown application".into()));
        };
        if input.remove == Some(true) {
            removed = Some(applications.remove(index).id);
        } else {
            if let Some(name) = name {
                if applications.iter().enumerate().any(|(i, app)| i != index && same_name(&app.name, name)) {
                    return Ok(Err("The project already has an application with that name.".into()));
                }
            }
            let app = applications.remove(index);
            let renamed = match name {
                Some(name) => ProjectApplication { name: name.to_string(), ..app },
                None => app,
            };
            applications.insert(index, with_repo(renamed));
        }
    } else {
        let Some(name) = name else { return Ok(Err("Name the application.".into())) };
        if applications.len() >= APPLICATIONS_MAX {
            return Ok(Err(format!("A project holds at most {APPLICATIONS_MAX} applications.")));
        }
        if applications.iter().any(|app| same_name(&app.name, name)) {
            return Ok(Err("The project already has an application with that name.".into()));
        }
        let id = new_application_id(name, &applications);
        applications.push(with_repo(ProjectApplication { id, name: name.to_string(), repo_id: None }));
    }
    let listed = serde_json::to_value(&applications).map_err(|err| sqlx::Error::Protocol(err.to_string()))?;
    configuration.insert("applications".to_string(), listed.clone());
    let mut tx = db.begin().await?;
    sqlx::query("update projects set configuration = $2::jsonb, updated_at = now() where id = $1")
        .bind(project_id)
        .bind(Value::Object(configuration))
        .execute(&mut *tx)
        .await?;
    if let Some(removed) = &removed {
        sqlx::query("update project_tasks set application_id = null where project_id = $1 and application_id = $2")
            .bind(project_id)
            .bind(removed)
            .execute(&mut *tx)
            .await?;
    }
    publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "applications": listed })))
}
