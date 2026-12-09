//! Lookups on the project a request names, and the project writes ported
//! from `CommandService` (`apps/api/src/domain/commands.ts`).

use autopilot_contracts::applications::{new_application_id, project_applications, ProjectApplication, APPLICATIONS_MAX};
use autopilot_contracts::commands::{ProjectApplicationSave, ProjectRepositoryRef};
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::domain::conductor::{normalize_remote_url, organization_from_remote};
use crate::domain::views::load_project_view;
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

/// Store the acting profile's complete tab order: the given ids first
/// (unknown and repeated ones skipped), then every other project of the
/// profile in its current order. Answers
/// every project's view.
pub async fn reorder(db: &PgPool, project_ids: &[String]) -> anyhow::Result<Result<Value, String>> {
    let existing: Vec<String> = sqlx::query_scalar("select id from projects where owner_profile_id = $1 order by sort_order asc, created_at asc")
        .bind(crate::profile_scope::current())
        .fetch_all(db)
        .await?;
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
    Ok(Ok(json!({ "projects": crate::domain::views::list_project_views(db, &[], Some(&crate::profile_scope::current())).await? })))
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

/// `project.assignRepository`: move a repository from another project here,
/// with the workstreams that use it. A planning link into the old project is
/// cleared, and an imported placeholder project left empty is removed.
pub async fn assign_repository(db: &PgPool, input: &ProjectRepositoryRef) -> anyhow::Result<Result<Value, String>> {
    let (project_id, repo_id) = (&input.project_id, &input.repo_id);
    if !exists(db, project_id).await? {
        return Ok(Err("Unknown project".into()));
    }
    let repo: Option<(String, Option<String>)> =
        sqlx::query_as("select project_id, remote_url from repos where id = $1").bind(repo_id).fetch_optional(db).await?;
    let Some((source_id, remote_url)) = repo else { return Ok(Err("Unknown repository".into())) };
    if &source_id == project_id {
        return Ok(Err("That repository is already part of this project".into()));
    }
    let source_external: Option<Option<String>> =
        sqlx::query_scalar("select external_source from projects where id = $1").bind(&source_id).fetch_optional(db).await?;
    if let Some(normalized) = normalize_remote_url(remote_url.as_deref()) {
        let siblings: Vec<Option<String>> = sqlx::query_scalar("select remote_url from repos where project_id = $1").bind(project_id).fetch_all(db).await?;
        if siblings.iter().any(|sibling| normalize_remote_url(sibling.as_deref()).as_ref() == Some(&normalized)) {
            return Ok(Err(format!("The repository {} is already part of this project", remote_url.unwrap_or_default())));
        }
    }
    let (next_order, total): (i32, i32) =
        sqlx::query_as("select coalesce(max(sort_order), -1) + 1, count(*)::int from repos where project_id = $1").bind(project_id).fetch_one(db).await?;
    let moved: i32 = sqlx::query_scalar("select count(*)::int from workstreams where repo_id = $1").bind(repo_id).fetch_one(db).await?;
    let detached: i32 = sqlx::query_scalar(
        "select count(*)::int from workstreams w
          where w.repo_id = $1 and w.project_task_id is not null
            and not exists (select 1 from project_tasks t where t.id = w.project_task_id and t.project_id = $2)",
    )
    .bind(repo_id)
    .bind(project_id)
    .fetch_one(db)
    .await?;
    let mut tx = db.begin().await?;
    sqlx::query("update repos set project_id = $2, sort_order = $3, updated_at = now() where id = $1")
        .bind(repo_id)
        .bind(project_id)
        .bind(next_order)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "update workstreams w
            set project_id = $2,
                project_task_id = case
                  when w.project_task_id is null then null
                  when exists (select 1 from project_tasks t where t.id = w.project_task_id and t.project_id = $2) then w.project_task_id
                  else null
                end
          where w.repo_id = $1",
    )
    .bind(repo_id)
    .bind(project_id)
    .execute(&mut *tx)
    .await?;
    // A project created empty takes its organisation from the first repository it is given.
    if total == 0 {
        sqlx::query("update projects set organization = coalesce($2, organization), updated_at = now() where id = $1")
            .bind(project_id)
            .bind(organization_from_remote(remote_url.as_deref()))
            .execute(&mut *tx)
            .await?;
    }
    let mut source_removed = false;
    if source_external.flatten().as_deref() == Some("conductor") {
        let (repos, tasks, workstreams): (i32, i32, i32) = sqlx::query_as(
            "select (select count(*)::int from repos where project_id = $1),
                    (select count(*)::int from project_tasks where project_id = $1),
                    (select count(*)::int from workstreams where project_id = $1)",
        )
        .bind(&source_id)
        .fetch_one(&mut *tx)
        .await?;
        if repos == 0 && tasks == 0 && workstreams == 0 {
            sqlx::query("delete from projects where id = $1").bind(&source_id).execute(&mut *tx).await?;
            source_removed = true;
        }
    }
    publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    Ok(Ok(json!({
        "projectId": project_id,
        "repoId": repo_id,
        "sourceProjectId": source_id,
        "sourceProjectRemoved": source_removed,
        "movedWorkstreams": moved,
        "clearedPlanningLinks": detached,
        "project": load_project_view(db, project_id).await?,
    })))
}

/// `project.removeRepository`: detach a repository no work ever used.
pub async fn remove_repository(db: &PgPool, input: &ProjectRepositoryRef) -> anyhow::Result<Result<Value, String>> {
    let (project_id, repo_id) = (&input.project_id, &input.repo_id);
    if !exists(db, project_id).await? {
        return Ok(Err("Unknown project".into()));
    }
    let repo: Option<i32> =
        sqlx::query_scalar("select 1 from repos where id = $1 and project_id = $2").bind(repo_id).bind(project_id).fetch_optional(db).await?;
    if repo.is_none() {
        return Ok(Err("The repository does not belong to this project".into()));
    }
    let workstreams: i32 = sqlx::query_scalar("select count(*)::int from workstreams where repo_id = $1").bind(repo_id).fetch_one(db).await?;
    if workstreams > 0 {
        let plural = if workstreams == 1 { "" } else { "s" };
        return Ok(Err(format!("This repository is used by {workstreams} workstream{plural}; archive or move that work before removing it.")));
    }
    let mut tx = db.begin().await?;
    sqlx::query("delete from repos where id = $1").bind(repo_id).execute(&mut *tx).await?;
    publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "projectId": project_id, "repoId": repo_id, "project": load_project_view(db, project_id).await? })))
}
