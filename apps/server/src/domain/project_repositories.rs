//! Creating a project and adding a repository to one (`project.create`,
//! `project.addRepository`), and creating an empty repository on a forge
//! (`forge.repository.create`). Port of `createProject`, `addRepository`,
//! `prepareRepository` and `createForgeRepository` in
//! `apps/api/src/domain/commands.ts`: which forge owns a remote, the forge's
//! repository catalog and its git credential are the plugin host's.

use autopilot_contracts::commands::{ForgeRepositoryCreate, ProjectAddRepository, ProjectCreate, ProjectUpdate, RepositoryInput};
use autopilot_contracts::domain::ProjectStage;
use autopilot_contracts::project_workflow::keep_project_workflow;
use autopilot_contracts::tool_approval::project_auto_approves_tools;
use sqlx::Row;

use crate::domain::project_playbook::keep_playbook_records;
use autopilot_contracts::git_access::repository_name_from_remote;
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::PgConnection;

use crate::domain::conductor::{normalize_remote_url, organization_from_remote};
use crate::domain::ids::new_id;
use crate::domain::project_vault::{is_local_path, local_path_refusal, save_local_source};
use crate::domain::providers::LOCAL_PROVIDER;
use crate::domain::repo_manager::{mirror_path, Mirrors, WriteError, GIT_NETWORK_TIMEOUT_MS};
use crate::domain::slug::slugify;
use crate::domain::views::load_project_view;
use crate::domain::hosted_commands::Reach;
use crate::stream;

/// A repository row ready to insert once every repository of the command is prepared.
struct PreparedRepository {
    id: String,
    project_id: String,
    name: String,
    mirror_path: String,
    remote_url: Option<String>,
    source_path: Option<String>,
    default_branch: String,
    sort_order: i64,
    local_checkout: Option<autopilot_contracts::project_vault::LocalCheckoutInput>,
}

fn present(value: Option<&str>) -> Option<String> {
    value.map(js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

fn has_identity(input: &RepositoryInput) -> bool {
    present(input.name.as_deref()).is_some()
        || present(input.remote_url.as_deref()).is_some()
        || present(input.source_path.as_deref()).is_some()
        || input.local_checkout.is_some()
}

/// `projectRepositoryInputs`: `repository` first, then `repositories`, else the flat form.
fn project_repository_inputs(payload: &ProjectCreate) -> Vec<RepositoryInput> {
    let mut list: Vec<RepositoryInput> = payload.repository.iter().cloned().chain(payload.repositories.iter().cloned()).collect();
    if list.is_empty() && (present(payload.remote_url.as_deref()).is_some() || present(payload.source_path.as_deref()).is_some()) {
        list.push(RepositoryInput {
            name: None,
            remote_url: payload.remote_url.clone(),
            default_branch: payload.default_branch.clone(),
            source_path: payload.source_path.clone(),
            local_checkout: None,
        });
    }
    list.into_iter().filter(has_identity).collect()
}

/// git's failure in the three lines that say why, as the TypeScript side reports it.
fn last_lines(message: &str) -> String {
    let lines: Vec<&str> = message.split('\n').collect();
    lines[lines.len().saturating_sub(3)..].join(" ")
}

/// `prepareRepository`: resolve one repository and seed its mirror when it is
/// local; a forge repository is cloned only once a workstream needs it.
async fn prepare_repository(
    reach: &Reach<'_>,
    project_id: &str,
    input: &RepositoryInput,
    sort_order: i64,
    fallback_name: &str,
) -> Result<PreparedRepository, String> {
    let remote_url = present(input.remote_url.as_deref());
    let source_path = present(input.source_path.as_deref());
    let name = present(input.name.as_deref())
        .or_else(|| repository_name_from_remote(remote_url.as_deref()).filter(|name| !name.is_empty()))
        .unwrap_or_else(|| fallback_name.to_string());
    if name.is_empty() {
        return Err("A repository name or remote URL is required".into());
    }
    let default_branch = present(input.default_branch.as_deref()).unwrap_or_else(|| "main".into());
    if input.local_checkout.is_some() && remote_url.is_none() && source_path.is_none() {
        return Err(format!(
            "\"{name}\" has no remote, so no other computer could fetch it. Create a repository for it first (the app offers to), then add it."
        ));
    }
    let remote_path = remote_url.clone().filter(|url| is_local_path(Some(url)));
    for local in [source_path.clone(), remote_path].into_iter().flatten() {
        if let Some(refusal) = local_path_refusal(&local) {
            return Err(refusal);
        }
    }
    let repo_id = new_id("repo");
    let mut mirror = mirror_path(reach.data_dir, &repo_id);
    let on_forge = remote_url.is_some() && source_path.is_none() && reach.host.provider_for_remote(remote_url.as_deref(), None).id() != LOCAL_PROVIDER;
    if (remote_url.is_some() || source_path.is_some()) && !on_forge {
        let mirrors = Mirrors { db: reach.db, data_dir: reach.data_dir, hub: reach.hub, network_timeout_ms: GIT_NETWORK_TIMEOUT_MS };
        mirror = match mirrors.prepare_mirror(&repo_id, source_path.as_deref(), remote_url.as_deref()).await {
            Ok(mirror) => mirror,
            Err(error) => {
                let detail = match error {
                    WriteError::Failed(message) => last_lines(&message),
                    WriteError::Unlinked => "the control plane could not reach the forge's credential".into(),
                };
                let source = source_path.as_deref().or(remote_url.as_deref()).unwrap_or_default();
                return Err(format!("Could not prepare repository \"{name}\" from {source}: {detail}"));
            }
        };
    }
    Ok(PreparedRepository {
        id: repo_id,
        project_id: project_id.to_string(),
        name,
        mirror_path: mirror.display().to_string(),
        remote_url,
        source_path,
        default_branch,
        sort_order,
        local_checkout: input.local_checkout.clone(),
    })
}

/// `insertRepository`: the row and, when it was added from a checkout, where that checkout is.
async fn insert_repository(conn: &mut PgConnection, repo: &PreparedRepository) -> sqlx::Result<()> {
    sqlx::query(
        "insert into repos (id, project_id, name, mirror_path, remote_url, source_path, default_branch, sort_order)
         values ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(&repo.id)
    .bind(&repo.project_id)
    .bind(&repo.name)
    .bind(&repo.mirror_path)
    .bind(&repo.remote_url)
    .bind(&repo.source_path)
    .bind(&repo.default_branch)
    .bind(repo.sort_order as i32)
    .execute(&mut *conn)
    .await?;
    if let Some(checkout) = &repo.local_checkout {
        save_local_source(conn, &repo.id, checkout).await?;
    }
    Ok(())
}

/// What node-postgres puts in a failed query's `message`.
fn database_message(error: &sqlx::Error) -> String {
    error.as_database_error().map_or_else(|| error.to_string(), |db| db.message().to_string())
}

/// `project.update`: the row, keeping the stored workflow and the agent's
/// playbook marks; turning on tool auto-approval releases the project's
/// waiting tool calls (`releasePendingToolApprovals`).
pub async fn update_project(reach: &Reach<'_>, payload: &ProjectUpdate, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let Some(project) = sqlx::query("select name, description, stage, configuration from projects where id = $1").bind(&payload.project_id).fetch_optional(db).await? else {
        return Ok(Err("Unknown project".into()));
    };
    let stored: Option<Value> = project.try_get("configuration")?;
    let stored = stored.unwrap_or(Value::Null);
    let name = match &payload.name {
        Some(name) => js::trim(name).to_string(),
        None => project.try_get::<String, _>("name")?,
    };
    if name.is_empty() {
        return Ok(Err("A project name is required".into()));
    }
    let description = match &payload.description {
        Some(description) => description.clone(),
        None => project.try_get::<Option<String>, _>("description")?.unwrap_or_default(),
    };
    let stage = match payload.stage {
        Some(stage) => serde_json::to_value(stage)?.as_str().unwrap_or("active").to_string(),
        None => project
            .try_get::<Option<String>, _>("stage")?
            .filter(|stage| serde_json::from_value::<ProjectStage>(json!(stage)).is_ok())
            .unwrap_or_else(|| "active".into()),
    };
    let previous = crate::db::stored_json(&stored);
    let configuration = match &payload.configuration {
        None => match &previous {
            Value::Object(_) => previous.clone(),
            _ => json!({}),
        },
        Some(next) => Value::Object(keep_project_workflow(&stored, keep_playbook_records(&stored, next.clone()))),
    };
    let updated = sqlx::query("update projects set name = $2, description = $3, stage = $4, configuration = $5::jsonb, updated_at = now() where id = $1")
        .bind(&payload.project_id)
        .bind(&name)
        .bind(&description)
        .bind(&stage)
        .bind(&configuration)
        .execute(db)
        .await;
    if let Err(err) = updated {
        return Ok(Err(err.to_string()));
    }
    if project_auto_approves_tools(&configuration) && !project_auto_approves_tools(&previous) {
        crate::domain::approval_resolution::release_pending_tool_approvals(reach, &payload.project_id, actor_id).await?;
    }
    let mut conn = db.acquire().await?;
    stream::publish_hint(&mut conn, StreamHintKind::Projects).await?;
    drop(conn);
    Ok(Ok(json!({ "projectId": payload.project_id, "project": load_project_view(db, &payload.project_id).await? })))
}

/// `project.create`: the project row, then its repositories as a collection (none, one or several).
pub async fn create_project(reach: &Reach<'_>, payload: &ProjectCreate) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let name = js::trim(&payload.name).to_string();
    if name.is_empty() {
        return Ok(Err("A project name is required".into()));
    }
    let owner = crate::profile_scope::current();
    let base_slug = slugify(&name);
    let existing: Option<String> = sqlx::query_scalar("select id from projects where slug = $1 and owner_profile_id = $2")
        .bind(&base_slug)
        .bind(&owner)
        .fetch_optional(db)
        .await?;
    if existing.is_some() {
        return Ok(Err(format!("A project named \"{name}\" already exists")));
    }
    let slug = crate::profile_scope::free_slug(db, &base_slug).await?;
    let inputs = project_repository_inputs(payload);
    let project_id = new_id("proj");
    let sort_order: i32 = sqlx::query_scalar("select (coalesce(max(sort_order), -1) + 1)::int from projects where owner_profile_id = $1")
        .bind(&owner)
        .fetch_one(db)
        .await?;

    let mut seen_remotes = std::collections::HashSet::new();
    let mut prepared: Vec<PreparedRepository> = Vec::new();
    for input in &inputs {
        if let Some(normalized) = normalize_remote_url(present(input.remote_url.as_deref()).as_deref()) {
            if !seen_remotes.insert(normalized) {
                return Ok(Err(format!("The repository {} is already part of this project", input.remote_url.as_deref().unwrap_or_default())));
            }
        }
        match prepare_repository(reach, &project_id, input, prepared.len() as i64, &name).await {
            Ok(repo) => prepared.push(repo),
            Err(error) => return Ok(Err(error)),
        }
    }

    let organization = organization_from_remote(prepared.first().and_then(|repo| repo.remote_url.as_deref()));
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into projects (id, name, slug, description, stage, organization, sort_order, configuration, owner_profile_id)
         values ($1,$2,$3,$4,$5,$6,$7,$8::jsonb,$9)",
    )
    .bind(&project_id)
    .bind(&name)
    .bind(&slug)
    .bind(&payload.description)
    .bind(serde_json::to_value(payload.stage)?.as_str().unwrap_or("active"))
    .bind(&organization)
    .bind(sort_order)
    .bind(Value::Object(payload.configuration.clone()))
    .bind(&owner)
    .execute(&mut *tx)
    .await?;
    for repo in &prepared {
        insert_repository(&mut tx, repo).await?;
    }
    stream::publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;

    Ok(Ok(json!({
        "projectId": project_id,
        "project": load_project_view(db, &project_id).await?,
        "repoId": prepared.first().map(|repo| repo.id.clone()),
        "repositories": prepared.iter().map(|repo| repo.id.clone()).collect::<Vec<_>>(),
        "organization": organization,
    })))
}

/// `project.addRepository`: one more repository for an existing project.
pub async fn add_repository(reach: &Reach<'_>, payload: &ProjectAddRepository) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let project: Option<(String, String)> =
        sqlx::query_as("select id, name from projects where id = $1").bind(&payload.project_id).fetch_optional(db).await?;
    let Some((_, project_name)) = project else { return Ok(Err("Unknown project".into())) };
    let input = payload.repository.clone().unwrap_or_else(|| RepositoryInput {
        name: payload.name.clone(),
        remote_url: payload.remote_url.clone(),
        default_branch: payload.default_branch.clone(),
        source_path: payload.source_path.clone(),
        local_checkout: None,
    });
    if !has_identity(&input) {
        return Ok(Err("A repository remote URL, source path, or name is required".into()));
    }
    if let Some(normalized) = normalize_remote_url(present(input.remote_url.as_deref()).as_deref()) {
        let remotes: Vec<Option<String>> =
            sqlx::query_scalar("select remote_url from repos where project_id = $1").bind(&payload.project_id).fetch_all(db).await?;
        if remotes.iter().any(|remote| normalize_remote_url(remote.as_deref()).as_ref() == Some(&normalized)) {
            return Ok(Err(format!("The repository {} is already part of this project", input.remote_url.as_deref().unwrap_or_default())));
        }
    }
    let sort_order: i32 = sqlx::query_scalar("select (coalesce(max(sort_order), -1) + 1)::int from repos where project_id = $1")
        .bind(&payload.project_id)
        .fetch_one(db)
        .await?;
    let repo = match prepare_repository(reach, &payload.project_id, &input, i64::from(sort_order), &project_name).await {
        Ok(repo) => repo,
        Err(error) => return Ok(Err(error)),
    };
    let mut tx = db.begin().await?;
    if let Err(error) = insert_repository(&mut tx, &repo).await {
        return Ok(Err(database_message(&error)));
    }
    stream::publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    Ok(Ok(json!({
        "projectId": payload.project_id,
        "repoId": repo.id,
        "project": load_project_view(db, &payload.project_id).await?,
    })))
}

/// `forge.repository.create`: an empty private repository on a forge, and
/// the calling device's sealed push credential for it. Nothing is linked to
/// a project: the app adds the repository once its push has landed.
pub async fn create_forge_repository(reach: &Reach<'_>, payload: &ForgeRepositoryCreate) -> anyhow::Result<Result<Value, String>> {
    if !reach.host.creates_repositories(&payload.forge) {
        return Ok(Err(format!("The forge \"{}\" cannot create repositories here.", payload.forge)));
    }
    let mut input = serde_json::Map::new();
    if let Some(owner) = payload.owner.as_deref().filter(|owner| !owner.is_empty()) {
        input.insert("owner".into(), json!(owner));
    }
    input.insert("name".into(), json!(payload.name));
    input.insert("visibility".into(), json!("private"));
    let repository = match reach.host.forge_call(&payload.forge, "repositories.create", serde_json::Value::Array(vec![Value::Object(input)])).await {
        Ok(repository) => repository,
        Err(error) => return Ok(Err(format!("The repository was not created: {}", error.message))),
    };
    let public_key: Option<String> = match payload.device_id.as_deref().filter(|id| !id.is_empty()) {
        Some(device_id) => sqlx::query_scalar(
            "select public_key from client_devices where id = $1 and approval_state = 'approved' and public_key is not null",
        )
        .bind(device_id)
        .fetch_optional(reach.db)
        .await?
        .flatten(),
        None => None,
    };
    let remote_url = repository.get("remoteUrl").and_then(Value::as_str).unwrap_or_default().to_string();
    let access = reach.host.sealed_forge_access(&remote_url, public_key.as_deref().filter(|key| !key.is_empty())).await;
    Ok(Ok(json!({ "repository": repository, "access": access })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_git_failure_keeps_its_last_three_lines() {
        assert_eq!(last_lines("Command failed: git clone\nfatal: one\nfatal: two\nfatal: three"), "fatal: one fatal: two fatal: three");
        assert_eq!(last_lines("only"), "only");
    }
}
