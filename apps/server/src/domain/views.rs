//! Read models. Port of `listHarnessViews`, `listProjectViews` and
//! `loadProjectView` in `apps/api/src/domain/views.ts`, which keeps its own
//! project views for its in-process callers (commands answering with a
//! project, planning, the MCP endpoint and the snapshot).

use std::collections::{HashMap, HashSet};

use autopilot_contracts::harness::{empty_harness_model_catalog, HarnessModelCatalog, HarnessUsage};
use autopilot_contracts::harnesses::{harness_catalog, harness_definition};
use autopilot_contracts::applications::project_applications;
use autopilot_contracts::domain::ProjectStage;
use autopilot_contracts::harness_settings::effective_project_configuration;
use autopilot_contracts::views::{ImportSource, ProjectRepositoryView, ProjectView, RuntimeStatus};
use autopilot_contracts::workstream_presentation::ACTIVE_WORKSTREAM_STATUSES;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::domain::harness_instances::{
    annotate_credential_readiness, annotate_profile_credential_status, build_harness_instances, offline_usage, preferred_usage, safe_usage,
    CredentialReadinessReport, HarnessRef,
};
use crate::domain::harness_profiles::{list_profiles, setting_fields};
use crate::domain::model_selection::safe_model_catalog;
use crate::db::{iso_opt, stored_object};
use crate::domain::conductor::organization_from_remote;
use crate::domain::providers::provider_for_remote;
use crate::domain::{accounts, app_settings, jev_routing, project_integrations, project_vault, runtimes};

fn status_rank(status: Option<&Value>) -> u8 {
    match status.and_then(Value::as_str) {
        Some("ready") => 3,
        Some("broken") => 2,
        Some("missing") => 1,
        _ => 0,
    }
}

fn to_value(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// An `ok` report that is no longer live, as an offline runtime's last word.
fn offline_raw_usage(instance: &Value) -> Value {
    let mut instance = instance.clone();
    if let Some(usage) = instance.get_mut("usage").and_then(Value::as_object_mut) {
        if usage.get("status").and_then(Value::as_str) == Some("ok") {
            usage.insert("stale".to_string(), Value::Bool(true));
            if usage.get("detail").is_none_or(Value::is_null) {
                usage.insert("detail".to_string(), json!("The runtime is offline; showing the last reported allowance."));
            }
        }
    }
    instance
}

fn offline_models(catalog: HarnessModelCatalog) -> HarnessModelCatalog {
    if catalog.models.is_empty() || catalog.stale {
        return catalog;
    }
    HarnessModelCatalog {
        stale: true,
        detail: Some(catalog.detail.unwrap_or_else(|| "The runtime is offline; showing the last reported model list, which may be stale.".to_string())),
        ..catalog
    }
}

/// Every harness in effect: the catalogue is the spine, so one nothing has
/// installed is still listed, and each runtime's report is overlaid,
/// preferring the healthiest. Every reported instance is kept, since several
/// runtimes can run the same account.
pub async fn list_harness_views(db: &PgPool) -> anyhow::Result<Vec<Value>> {
    crate::plugins::refresh_harness_registry(db).await?;
    let runtimes = runtimes::list(db).await?;
    let states: HashMap<String, _> =
        accounts::list(db).await?.into_iter().filter_map(|account| Some((account.profile_id?, (account.kind, account.status)))).collect();
    let profiles: Vec<_> = list_profiles(db)
        .await?
        .into_iter()
        .map(|mut profile| {
            profile.account = states.get(&profile.id).map(|(kind, status)| autopilot_contracts::accounts::AccountState { kind: *kind, status: *status });
            profile
        })
        .collect();
    let catalog = harness_catalog();
    let mut by_id: Vec<(String, Map<String, Value>)> = Vec::new();
    let mut candidates_by_id: HashMap<String, Vec<Value>> = HashMap::new();
    let imported: HashSet<&str> = profiles.iter().filter_map(|profile| profile.source_path.as_deref()).filter(|path| !path.is_empty()).collect();
    let mut instances_by_id: HashMap<String, Vec<Value>> = HashMap::new();
    let mut readiness: HashMap<String, HashMap<String, CredentialReadinessReport>> = HashMap::new();
    let mut profile_usage: HashMap<String, HarnessUsage> = HashMap::new();
    let profiles_of = |id: &str| profiles.iter().filter(|profile| profile.harness_id == id).cloned().collect::<Vec<_>>();

    for spec in &catalog {
        let view = json!({
            "id": spec.id,
            "name": spec.name,
            "installed": false,
            "status": "missing",
            "path": null,
            "others": [],
            "version": null,
            "adapter": spec.adapter,
            "detail": "not detected on any runtime",
            "homepage": spec.homepage,
            "checkedAt": "1970-01-01T00:00:00.000Z",
            "runtimeId": null,
            "configCandidates": [],
            "profiles": to_value(&profiles_of(&spec.id)),
            "instances": [],
            "settingsFields": to_value(&setting_fields(&spec.id)),
            "sandbox": null,
            "models": to_value(&empty_harness_model_catalog(Some(&format!("{} has not reported a live model list yet.", spec.name)), None)),
        });
        let Value::Object(view) = view else { unreachable!() };
        by_id.push((spec.id.clone(), view));
    }

    for runtime in &runtimes {
        let caps = &runtime.capabilities;
        let online = runtime.status == RuntimeStatus::Online;
        let list = |key: &str| caps.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        let sandbox = caps.get("sandbox").cloned().unwrap_or(Value::Null);
        if let Some(Value::Object(raw)) = caps.get("credentialProfiles") {
            let reports = raw
                .iter()
                .filter(|(_, value)| value.is_object() || value.is_array())
                .map(|(profile_id, value)| {
                    let report = CredentialReadinessReport {
                        ready: value.get("ready") == Some(&Value::Bool(true)),
                        detail: value.get("detail").and_then(Value::as_str).map(str::to_string),
                    };
                    (profile_id.clone(), report)
                })
                .collect();
            readiness.insert(runtime.id.clone(), reports);
        }
        if let Some(Value::Object(raw)) = caps.get("profileUsage") {
            for (profile_id, value) in raw {
                let usage = safe_usage(Some(value));
                let usage = if online { usage } else { offline_usage(usage) };
                let preferred = preferred_usage(profile_usage.remove(profile_id), usage);
                profile_usage.insert(profile_id.clone(), preferred);
            }
        }
        for instance in list("instances") {
            let Some(harness_id) = instance.get("harnessId").and_then(Value::as_str).map(str::to_string) else { continue };
            let marked = if !online && instance.get("usage").is_some_and(truthy) { offline_raw_usage(&instance) } else { instance };
            let list = instances_by_id.entry(harness_id).or_default();
            if !list.iter().any(|existing| existing.get("id") == marked.get("id")) {
                list.push(marked);
            }
        }
        for candidate in list("configCandidates") {
            let Some(harness_id) = candidate.get("harnessId").and_then(Value::as_str).map(str::to_string) else { continue };
            let list = candidates_by_id.entry(harness_id).or_default();
            if !list.iter().any(|existing| existing.get("path") == candidate.get("path")) {
                list.push(candidate);
            }
        }
        for harness in list("harnesses") {
            let Some(id) = harness.get("id").and_then(Value::as_str).map(str::to_string) else { continue };
            let Some(slot) = by_id.iter_mut().find(|(key, _)| *key == id) else { continue };
            let current = if slot.1.get("runtimeId").is_some_and(truthy) { status_rank(slot.1.get("status")) } else { 0 };
            if status_rank(harness.get("status")) < current {
                continue;
            }
            let models = safe_model_catalog(harness.get("models").unwrap_or(&Value::Null), None);
            let models = if online { models } else { offline_models(models) };
            let mut view = harness.as_object().cloned().unwrap_or_default();
            view.insert("runtimeId".to_string(), json!(runtime.id));
            view.insert("configCandidates".to_string(), json!([]));
            view.insert("profiles".to_string(), to_value(&profiles_of(&id)));
            view.insert("instances".to_string(), Value::Array(instances_by_id.get(&id).cloned().unwrap_or_default()));
            view.insert("settingsFields".to_string(), to_value(&setting_fields(&id)));
            view.insert("sandbox".to_string(), sandbox.clone());
            view.insert("models".to_string(), to_value(&models));
            slot.1 = view;
        }
    }

    let mut views = Vec::with_capacity(by_id.len());
    for (id, mut view) in by_id {
        let harness_profiles = profiles_of(&id);
        let runtime_id = view.get("runtimeId").and_then(Value::as_str).map(str::to_string);
        let harness = HarnessRef { id: &id, runtime_id: runtime_id.as_deref() };
        let built = build_harness_instances(&harness, instances_by_id.get(&id).map_or(&[][..], Vec::as_slice), &harness_profiles, &profile_usage);
        let instances = annotate_credential_readiness(built.instances, &harness_profiles, &readiness);
        let candidates: Vec<Value> = candidates_by_id
            .get(&id)
            .map(|list| {
                list.iter()
                    .map(|candidate| {
                        let mut candidate = candidate.clone();
                        let already = candidate.get("path").and_then(Value::as_str).is_some_and(|path| imported.contains(path));
                        if let Some(map) = candidate.as_object_mut() {
                            map.insert("alreadyImported".to_string(), Value::Bool(already));
                        }
                        candidate
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(definition) = harness_definition(&id) {
            view.insert("definition".to_string(), to_value(&definition));
        }
        view.insert("profiles".to_string(), to_value(&annotate_profile_credential_status(harness_profiles, &instances)));
        view.insert("instances".to_string(), to_value(&instances));
        view.insert("found".to_string(), to_value(&built.found));
        view.insert("configCandidates".to_string(), Value::Array(candidates));
        views.push(Value::Object(view));
    }
    Ok(views)
}

fn truthy(value: &Value) -> bool {
    autopilot_contracts::js::truthy(Some(value))
}

/// The project read model: each project with its ordered repositories, its
/// configuration resolved against the global harness defaults, its routing
/// and its tracker connections. Every project when `project_ids` is empty.
pub async fn list_project_views(db: &PgPool, project_ids: &[String]) -> anyhow::Result<Vec<ProjectView>> {
    let harness_defaults = app_settings::load_app_settings(db).await?.harness_defaults;
    let active = ACTIVE_WORKSTREAM_STATUSES.iter().map(|status| format!("'{status}'")).collect::<Vec<_>>().join(",");
    let project_rows = sqlx::query(&format!(
        "select p.id, p.name, p.slug, p.description, p.stage, p.configuration, p.created_at, p.updated_at,
                p.organization, p.sort_order::float8 as sort_order,
                p.external_source, p.workspace_count, p.open_workspace_count, p.last_active_at,
                (select r.remote_url from repos r where r.project_id = p.id order by r.created_at asc limit 1) as remote_url,
                (select r.provider from repos r where r.project_id = p.id order by r.created_at asc limit 1) as provider,
                (select count(*)::int from workstreams w
                  where w.project_id = p.id and w.archived = false and w.status in ({active})) as active_workstreams
           from projects p
          order by p.sort_order asc, p.created_at asc"
    ))
    .fetch_all(db)
    .await?;
    let rows: Vec<&PgRow> =
        project_rows.iter().filter(|row| project_ids.is_empty() || row.try_get::<String, _>("id").is_ok_and(|id| project_ids.contains(&id))).collect();
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let scope: Option<&[String]> = (!project_ids.is_empty()).then_some(project_ids);
    let repo_rows = sqlx::query(&format!(
        "select r.id, r.project_id, r.name, r.remote_url, r.provider, r.default_branch, r.sort_order::float8 as sort_order,
                (select count(*)::int from workstreams w where w.repo_id = r.id and w.archived = false) as workstream_count,
                (select count(*)::int from workstreams w
                  where w.repo_id = r.id and w.archived = false and w.status in ({active})) as repo_active_workstreams
           from repos r
          where $1::text[] is null or r.project_id = any($1)
          order by r.project_id asc, r.sort_order asc, r.created_at asc"
    ))
    .bind(scope)
    .fetch_all(db)
    .await?;
    let task_counts: HashMap<String, i64> =
        sqlx::query_as::<_, (String, i32)>("select project_id, count(*)::int from project_tasks group by project_id")
            .fetch_all(db)
            .await?
            .into_iter()
            .map(|(project, count)| (project, i64::from(count)))
            .collect();
    let repo_ids = repo_rows.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<Vec<String>>>()?;
    let mut local_sources = project_vault::local_sources_by_repo(db, &repo_ids).await?;
    let in_effect = crate::plugins::plugins_in_effect(db).await?;
    let forges = &in_effect.forges;

    let mut repositories_by_project: HashMap<String, Vec<ProjectRepositoryView>> = HashMap::new();
    for repo in &repo_rows {
        let id: String = repo.try_get("id")?;
        let remote_url: Option<String> = repo.try_get("remote_url")?;
        let explicit: Option<String> = repo.try_get("provider")?;
        let view = ProjectRepositoryView {
            name: repo.try_get("name")?,
            has_remote: remote_url.as_deref().is_some_and(|url| !url.is_empty()),
            provider: provider_for_remote(forges, remote_url.as_deref(), explicit.as_deref()),
            organization: organization_from_remote(remote_url.as_deref()),
            default_branch: repo.try_get::<Option<String>, _>("default_branch")?.unwrap_or_else(|| "main".to_string()),
            sort_order: repo.try_get::<Option<f64>, _>("sort_order")?.unwrap_or(0.0),
            workstream_count: i64::from(repo.try_get::<Option<i32>, _>("workstream_count")?.unwrap_or(0)),
            active_workstreams: i64::from(repo.try_get::<Option<i32>, _>("repo_active_workstreams")?.unwrap_or(0)),
            local_sources: local_sources.remove(&id).unwrap_or_default(),
            remote_url,
            id,
        };
        repositories_by_project.entry(repo.try_get("project_id")?).or_default().push(view);
    }

    let mut views = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("id")?;
        let repositories = repositories_by_project.remove(&id).unwrap_or_default();
        let primary = repositories.first();
        let primary_provider = match primary {
            Some(repo) => repo.provider.clone(),
            None => {
                let remote_url: Option<String> = row.try_get("remote_url")?;
                let explicit: Option<String> = row.try_get("provider")?;
                provider_for_remote(forges, remote_url.as_deref(), explicit.as_deref())
            }
        };
        let configuration = stored_object(row.try_get("configuration")?);
        let stored = Value::Object(configuration.clone());
        let effective = effective_project_configuration(harness_defaults.as_ref(), &stored);
        let routing = jev_routing::project_routing_view(db, &id, &Value::Object(effective.configuration.clone())).await;
        let integrations = project_integrations::list_project_integration_views(db, &id, &in_effect.trackers).await?;
        let open_workspaces = i64::from(row.try_get::<Option<i32>, _>("open_workspace_count")?.unwrap_or(0));
        let active_workstreams = i64::from(row.try_get::<Option<i32>, _>("active_workstreams")?.unwrap_or(0));
        let stage: Option<String> = row.try_get("stage")?;
        views.push(ProjectView {
            name: row.try_get("name")?,
            slug: row.try_get("slug")?,
            stage: stage.and_then(|stage| serde_json::from_value(Value::String(stage)).ok()).unwrap_or(ProjectStage::Active),
            description: Some(row.try_get::<Option<String>, _>("description")?.unwrap_or_default()),
            repository_count: Some(repositories.len() as i64),
            repo_name: primary.map(|repo| repo.name.clone()),
            has_remote: repositories.iter().any(|repo| repo.has_remote),
            provider: Some(primary_provider),
            organization: row.try_get::<Option<String>, _>("organization")?.or_else(|| primary.and_then(|repo| repo.organization.clone())),
            sort_order: row.try_get::<Option<f64>, _>("sort_order")?.unwrap_or(0.0),
            source: (row.try_get::<Option<String>, _>("external_source")?.as_deref() == Some("conductor")).then_some(ImportSource::Conductor),
            active: open_workspaces > 0 || active_workstreams > 0,
            active_workstreams,
            task_count: Some(task_counts.get(&id).copied().unwrap_or(0)),
            applications: Some(project_applications(&stored)),
            configuration: Some(configuration),
            effective_configuration: Some(effective.configuration),
            configuration_sources: Some(effective.sources),
            routing: Some(routing),
            integrations: Some(integrations),
            open_workspaces,
            total_workspaces: i64::from(row.try_get::<Option<i32>, _>("workspace_count")?.unwrap_or(0)),
            last_active_at: iso_opt(row.try_get("last_active_at")?),
            created_at: iso_opt(row.try_get("created_at")?),
            updated_at: iso_opt(row.try_get("updated_at")?),
            repositories: Some(repositories),
            id,
        });
    }
    Ok(views)
}

/// One project with its repository collection.
pub async fn load_project_view(db: &PgPool, id: &str) -> anyhow::Result<Option<ProjectView>> {
    Ok(list_project_views(db, &[id.to_string()]).await?.into_iter().next())
}
