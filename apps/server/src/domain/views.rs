use std::collections::{HashMap, HashSet};

use autopilot_contracts::applications::project_applications;
use autopilot_contracts::change_request::ChangeRequestStatus;
use autopilot_contracts::credential_broker::BillingMode;
use autopilot_contracts::delegations::DelegatorKind;
use autopilot_contracts::domain::ProjectStage;
use autopilot_contracts::harness::{empty_harness_model_catalog, HarnessModelCatalog, HarnessUsage};
use autopilot_contracts::harness_settings::effective_project_configuration;
use autopilot_contracts::harnesses::{harness_catalog, harness_definition};
use autopilot_contracts::pending::{ChatPointer, WorkstreamParent};
use autopilot_contracts::run_steps::{live_step, RunStep};
use autopilot_contracts::schema::{js_string_to_number, js_to_number, json_number};
use autopilot_contracts::views::{ImportSource, ProjectRepositoryView, ProjectView, RuntimeStatus, WorkstreamKind};
use autopilot_contracts::workstream_presentation::{workstream_presentation, CiObservation, PresentationInput, ACTIVE_WORKSTREAM_STATUSES};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt, stored_json, stored_object};
use crate::domain::conductor::organization_from_remote;
use crate::domain::harness_instances::{
    annotate_credential_readiness, annotate_profile_credential_status, build_harness_instances, offline_usage, preferred_usage, safe_usage,
    CredentialReadinessReport, HarnessRef,
};
use crate::domain::harness_profiles::{list_profiles, setting_fields};
use crate::domain::delegations::HANDED_OVER_BY;
use crate::domain::model_selection::safe_model_catalog;
use crate::domain::providers::provider_for_remote;
use crate::domain::{accounts, app_settings, jev_routing, project_activity, project_integrations, project_vault, run_steps, runtimes};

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
            "models": to_value(&empty_harness_model_catalog(Some(&format!("{} has not reported a live model list yet.", spec.name)), None)),
        });
        let Value::Object(view) = view else { unreachable!() };
        by_id.push((spec.id.clone(), view));
    }

    for runtime in &runtimes {
        let caps = &runtime.capabilities;
        let online = runtime.status == RuntimeStatus::Online;
        let list = |key: &str| caps.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        let signed_in = |key: &str| if runtime.made_by.is_none() { list(key) } else { Vec::new() };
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
        for instance in signed_in("instances") {
            let Some(harness_id) = instance.get("harnessId").and_then(Value::as_str).map(str::to_string) else { continue };
            let marked = if !online && instance.get("usage").is_some_and(truthy) { offline_raw_usage(&instance) } else { instance };
            let list = instances_by_id.entry(harness_id).or_default();
            if !list.iter().any(|existing| existing.get("id") == marked.get("id")) {
                list.push(marked);
            }
        }
        for candidate in signed_in("configCandidates") {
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

const WORKSTREAM_SELECT: &str = "
  select w.*,
         r.id as latest_run_id, r.task_id as latest_run_task_id, r.attempt as latest_run_attempt,
         r.status as latest_run_status, r.adapter as latest_run_adapter, r.model as latest_run_model,
         r.profile_id as latest_run_profile_id, r.runtime_id as latest_run_runtime_id, r.branch as latest_run_branch,
         r.base_sha as latest_run_base_sha, r.worktree_path as latest_run_worktree_path, r.summary as latest_run_summary,
         r.error as latest_run_error, r.started_at as latest_run_started_at, r.finished_at as latest_run_finished_at,
         r.input_tokens as latest_run_input_tokens, r.output_tokens as latest_run_output_tokens,
         r.cost_usd::text as latest_run_cost_usd, r.duration_ms as latest_run_duration_ms,
         r.usage_source as latest_run_usage_source, r.usage_detail as latest_run_usage_detail,
         r.usage_recorded_at as latest_run_usage_recorded_at, r.billing_mode as latest_run_billing_mode,
         r.billing_label as latest_run_billing_label, r.billing_source as latest_run_billing_source,
         r.created_at as latest_run_created_at, r.steps as latest_run_steps, r.waiting as latest_run_waiting,
         planned.steps as plan_steps, planned.status as plan_status, planned.finished_at as plan_finished_at,
         (select r.remote_url from repos r where r.id = w.repo_id) as repo_remote_url,
         (select r.name from repos r where r.id = w.repo_id) as repo_name,
         (select r.provider from repos r where r.id = w.repo_id) as repo_provider,
         (select count(*)::int from runs where workstream_id = w.id) as run_count,
         -- A step workstream keeps no ticket of its own: its turn's, or that of the work it judges.
         (select coalesce(n.project_task_id, jw.project_task_id) from node_turns n
            left join workstreams jw on jw.id = n.workstream_id where n.step_workstream_id = w.id limit 1) as step_task_id
    from workstreams w
    left join lateral (
      select * from runs where workstream_id = w.id order by created_at desc limit 1
    ) r on true
    left join lateral (
      select steps, status, finished_at from runs where workstream_id = w.id and steps is not null order by created_at desc limit 1
    ) planned on true
";

type Timestamp = Option<chrono::DateTime<chrono::Utc>>;

fn finite_number(raw: Option<f64>) -> Value {
    raw.filter(|number| number.is_finite()).map_or(Value::Null, json_number)
}

fn run_usage(row: &PgRow, prefix: &str) -> sqlx::Result<Value> {
    let column = |name: &str| format!("{prefix}{name}");
    let Some(source) = row.try_get::<Option<String>, _>(column("usage_source").as_str())? else { return Ok(Value::Null) };
    let count = |name: &str| -> sqlx::Result<Value> { Ok(finite_number(row.try_get::<Option<i64>, _>(column(name).as_str())?.map(|n| n as f64))) };
    let cost: Option<String> = row.try_get(column("cost_usd").as_str())?;
    let source = if source == "harness" || source == "platform" { source } else { "unavailable".to_string() };
    Ok(json!({
        "inputTokens": count("input_tokens")?,
        "outputTokens": count("output_tokens")?,
        "costUsd": finite_number(cost.filter(|text| !text.is_empty()).map(|text| js_string_to_number(&text))),
        "durationMs": count("duration_ms")?,
        "source": source,
        "detail": row.try_get::<Option<String>, _>(column("usage_detail").as_str())?,
        "recordedAt": iso_opt(row.try_get::<Timestamp, _>(column("usage_recorded_at").as_str())?),
    }))
}

fn plan_of(row: &PgRow, prefix: &str) -> sqlx::Result<Vec<RunStep>> {
    let column = |name: &str| format!("{prefix}{name}");
    let steps: Option<Value> = row.try_get(column("steps").as_str())?;
    let status: Option<String> = row.try_get(column("status").as_str())?;
    Ok(run_steps::plan(steps.as_ref(), status.as_deref(), iso_opt(row.try_get(column("finished_at").as_str())?).as_deref()))
}

fn run_view(row: &PgRow, prefix: &str, workstream_id: &str) -> sqlx::Result<Value> {
    let column = |name: &str| format!("{prefix}{name}");
    let text = |name: &str| row.try_get::<Option<String>, _>(column(name).as_str());
    let billing = match text("billing_mode")?.as_deref() {
        Some(mode @ ("subscription" | "credits")) => {
            let label = text("billing_label")?.filter(|label| !label.is_empty()).unwrap_or_else(|| {
                if mode == "subscription" { BillingMode::Subscription } else { BillingMode::Credits }.label().to_string()
            });
            let source = match text("billing_source")?.as_deref() {
                Some(source @ ("profile" | "project")) => source.to_string(),
                _ => "default".to_string(),
            };
            json!({ "mode": mode, "label": label, "source": source })
        }
        _ => Value::Null,
    };
    let created_at: Timestamp = row.try_get(column("created_at").as_str())?;
    let mut view = json!({
        "id": text("id")?,
        "taskId": text("task_id")?,
        "workstreamId": workstream_id,
        "attempt": row.try_get::<Option<i32>, _>(column("attempt").as_str())?.unwrap_or(1),
        "status": text("status")?,
        "adapter": text("adapter")?,
        "model": text("model")?,
        "profileId": text("profile_id")?,
        "runtimeId": text("runtime_id")?,
        "branch": text("branch")?,
        "baseSha": text("base_sha")?,
        "worktreePath": text("worktree_path")?,
        "summary": text("summary")?,
        "error": text("error")?,
        "startedAt": iso_opt(row.try_get(column("started_at").as_str())?),
        "finishedAt": iso_opt(row.try_get(column("finished_at").as_str())?),
        "createdAt": iso(created_at.unwrap_or_else(chrono::Utc::now)),
        "billing": billing,
        "usage": run_usage(row, prefix)?,
    });
    let steps = plan_of(row, prefix)?;
    if !steps.is_empty() {
        view["steps"] = to_value(&steps);
    }
    if let Some(waiting) = text("waiting")?.filter(|waiting| matches!(view["status"].as_str(), Some("queued" | "recovering")) && !waiting.is_empty()) {
        view["waiting"] = json!(waiting);
    }
    Ok(view)
}

fn attention_item(row: &PgRow) -> sqlx::Result<Value> {
    let mut item = json!({
        "id": row.try_get::<String, _>("id")?,
        "workstreamId": row.try_get::<String, _>("workstream_id")?,
        "dedupeKey": row.try_get::<String, _>("dedupe_key")?,
        "kind": row.try_get::<String, _>("kind")?,
        "severity": row.try_get::<String, _>("severity")?,
        "title": row.try_get::<String, _>("title")?,
        "detail": row.try_get::<Option<String>, _>("detail")?.unwrap_or_default(),
        "action": row.try_get::<String, _>("action")?,
    });
    for (key, column) in [("approvalId", "approval_id"), ("approvalAction", "approval_action"), ("approvalRule", "approval_rule")] {
        if let Some(value) = row.try_get::<Option<String>, _>(column)? {
            item[key] = json!(value);
        }
    }
    if row.try_get("with_project_manager")? {
        item["withProjectManager"] = json!(true);
    }
    item["createdAt"] = json!(iso(row.try_get::<Timestamp, _>("created_at")?.unwrap_or_else(chrono::Utc::now)));
    Ok(item)
}

async fn load_attentions(db: &PgPool, workstream_ids: &[String]) -> sqlx::Result<HashMap<String, Vec<Value>>> {
    let mut grouped: HashMap<String, Vec<Value>> = HashMap::new();
    if workstream_ids.is_empty() {
        return Ok(grouped);
    }
    let rows = sqlx::query(&format!(
        "select a.*, ap.action as approval_action, ap.scope->>'rule' as approval_rule, {} as with_project_manager
           from attention_items a left join approvals ap on ap.id = a.approval_id
          where a.workstream_id = any($1)
          order by case a.severity when 'urgent' then 0 when 'normal' then 1 else 2 end, a.created_at asc",
        crate::domain::wakes::with_the_project_manager()
    ))
    .bind(workstream_ids)
    .fetch_all(db)
    .await?;
    for row in &rows {
        grouped.entry(row.try_get("workstream_id")?).or_default().push(attention_item(row)?);
    }
    Ok(grouped)
}

pub fn parse_json(value: Option<Value>) -> Value {
    match value {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or_else(|_| json!({})),
        Some(other) => other,
    }
}

fn stored_record(value: Option<Value>) -> Option<Map<String, Value>> {
    match stored_json(&value.filter(truthy)?) {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

pub fn parse_stored_change(value: Option<Value>) -> Option<Map<String, Value>> {
    let mut record = stored_record(value)?;
    let well_formed = record.get("provider").is_some_and(Value::is_string)
        && record.get("number").is_some_and(Value::is_number)
        && record.get("state").is_some_and(Value::is_string)
        && record.get("merged").is_some_and(Value::is_boolean)
        && record.get("mergeableState").is_some_and(Value::is_string);
    if !well_formed {
        return None;
    }
    let draft = record.get("draft") == Some(&Value::Bool(true));
    record.insert("draft".to_string(), json!(draft));
    Some(record)
}

pub fn parse_imported_session(value: Option<Value>) -> Value {
    let Some(record) = stored_record(value) else { return Value::Null };
    let text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_string);
    if text("id").is_none() || text("harness").is_none() {
        return Value::Null;
    }
    json!({ "id": text("id"), "harness": text("harness"), "adapter": text("adapter"), "model": text("model"), "sessionId": text("sessionId") })
}

pub fn parse_ci_observation(value: Option<Value>) -> Option<CiObservation> {
    let record = parse_json(value);
    let text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_string);
    Some(CiObservation { state: text("state")?, status: text("status"), conclusion: text("conclusion"), verified_at: text("verifiedAt"), checks: record.get("checks").and_then(|checks| serde_json::from_value(checks.clone()).ok()) })
}

pub fn presented_change(record: &Map<String, Value>) -> ChangeRequestStatus {
    let text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_string);
    ChangeRequestStatus {
        provider: text("provider").unwrap_or_default(),
        number: record.get("number").and_then(Value::as_f64).unwrap_or_default() as i64,
        url: text("url").unwrap_or_default(),
        state: text("state").unwrap_or_default(),
        merged: record.get("merged") == Some(&Value::Bool(true)),
        draft: Some(record.get("draft") == Some(&Value::Bool(true))),
        mergeable: record.get("mergeable").and_then(Value::as_bool),
        mergeable_state: text("mergeableState").unwrap_or_default(),
        head_branch: text("headBranch"),
        head_sha: text("headSha"),
        base_sha: text("baseSha"),
        merge_commit_sha: text("mergeCommitSha"),
    }
}

/// Who handed over the work of each of these workstreams; a step has the parent of the work it judges, or of its ticket's.
async fn parents_of(db: &PgPool, ids: &[String]) -> sqlx::Result<HashMap<String, WorkstreamParent>> {
    let rows = sqlx::query(&format!(
        "select w.id, d.id as delegation_id, d.asker_kind, d.asker_id, d.asker_surface, d.asker_chat_id, coalesce(c.title, asker.title) as title
           from workstreams w
           {HANDED_OVER_BY}
           left join planning_conversations c on d.asker_kind = 'chat' and c.id = d.asker_id
           left join workstreams asker on d.asker_kind = 'workstream' and asker.id = d.asker_id
          where w.id = any($1)"
    ))
    .bind(ids)
    .fetch_all(db)
    .await?;
    let mut parents = HashMap::new();
    for row in &rows {
        let text = |name: &str| row.try_get::<Option<String>, _>(name);
        let Some(kind) = DelegatorKind::from_wire(&row.try_get::<String, _>("asker_kind")?) else { continue };
        let chat = text("asker_surface")?.zip(text("asker_chat_id")?).map(|(surface, id)| ChatPointer { surface, id });
        parents.insert(row.try_get("id")?, WorkstreamParent { delegation_id: row.try_get("delegation_id")?, kind, id: row.try_get("asker_id")?, title: text("title")?, chat });
    }
    Ok(parents)
}

fn workstream_view(row: &PgRow, attentions: Vec<Value>, links: (Vec<Value>, Vec<Value>), parent: Option<WorkstreamParent>) -> sqlx::Result<Value> {
    let text = |name: &str| row.try_get::<Option<String>, _>(name);
    let id: String = row.try_get("id")?;
    let stats = parse_json(row.try_get("stats")?);
    let stat = |key: &str| json_number(stats.get(key).map_or(0.0, |value| js_to_number(Some(value))));
    let change = parse_stored_change(row.try_get("pr_status")?);
    let ci = parse_ci_observation(row.try_get("ci_status")?);
    let latest_run = if text("latest_run_id")?.is_some() { run_view(row, "latest_run_", &id)? } else { Value::Null };
    let pr_url = text("pr_url")?;
    let pr_number = row.try_get::<Option<i32>, _>("pr_number")?.map(i64::from);
    let archived = row.try_get::<Option<bool>, _>("archived")?.unwrap_or(false);
    let status = text("status")?.unwrap_or_default();
    let branch = text("branch")?.unwrap_or_default();
    let kind = WorkstreamKind::from_stored(text("kind")?.as_deref());
    let presentation = workstream_presentation(&PresentationInput {
        status: status.clone(),
        archived,
        branch: branch.clone(),
        pr_number,
        pr_url: pr_url.clone(),
        change_request: change.as_ref().map(presented_change),
        ci: ci.clone(),
        attention_count: attentions.len() as i64,
        latest_run_status: latest_run.get("status").and_then(Value::as_str).map(str::to_string),
        investigation: kind.read_only(),
    });
    let now = chrono::Utc::now;
    let mut view = json!({
        "id": id,
        "projectId": text("project_id")?,
        "projectTaskId": text("project_task_id")?.or(text("step_task_id")?),
        "title": text("title")?,
        "objective": text("objective")?.unwrap_or_default(),
        "status": status,
        "branch": branch,
        "baseBranch": text("base_branch")?,
        "repoId": text("repo_id")?,
        "repoName": text("repo_name")?,
        "repoUrl": text("repo_remote_url")?,
        "repoProvider": text("repo_provider")?,
        "source": (text("external_source")?.as_deref() == Some("conductor")).then_some("conductor"),
        "importedSession": parse_imported_session(row.try_get("imported_session")?),
        "createdAt": iso(row.try_get::<Timestamp, _>("created_at")?.unwrap_or_else(now)),
        "updatedAt": iso(row.try_get::<Timestamp, _>("updated_at")?.unwrap_or_else(now)),
        "version": row.try_get::<Option<i64>, _>("version")?.unwrap_or(0),
        "prUrl": pr_url,
        "prNumber": pr_number,
        "prProvider": text("pr_provider")?,
        "changeRequest": change,
        "ci": ci,
        "archived": archived,
        "latestRun": latest_run,
        "runCount": row.try_get::<Option<i32>, _>("run_count")?.unwrap_or(0),
        "attentions": attentions,
        "stats": {
            "filesChanged": stat("filesChanged"),
            "additions": stat("additions"),
            "deletions": stat("deletions"),
            "commits": stat("commits"),
            "testsPassed": stat("testsPassed"),
            "testsFailed": stat("testsFailed"),
            "stepsDone": stat("stepsDone"),
            "stepsTotal": stat("stepsTotal"),
        },
        "presentation": to_value(&presentation),
        "previous": links.0,
        "next": links.1,
    });
    if kind != WorkstreamKind::Work {
        view["kind"] = json!(kind.as_str());
    }
    if let Some(parent) = parent {
        view["parent"] = to_value(&parent);
    }
    let steps = plan_of(row, "plan_")?;
    if !steps.is_empty() {
        view["steps"] = to_value(&steps);
    }
    if let Some(step) = live_step(&plan_of(row, "latest_run_")?) {
        view["liveStep"] = to_value(step);
    }
    Ok(view)
}

async fn workstream_views(db: &PgPool, rows: Vec<PgRow>) -> sqlx::Result<Vec<Value>> {
    let ids = rows.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<Vec<String>>>()?;
    let mut attentions = load_attentions(db, &ids).await?;
    let mut links = crate::domain::workstream_steps::links_of(db, &ids).await?;
    let mut parents = parents_of(db, &ids).await?;
    rows.iter()
        .zip(&ids)
        .map(|(row, id)| workstream_view(row, attentions.remove(id).unwrap_or_default(), links.remove(id).unwrap_or_default(), parents.remove(id)))
        .collect()
}

pub async fn load_workstream_view(db: &PgPool, id: &str) -> sqlx::Result<Option<Value>> {
    let Some(row) = sqlx::query(&format!("{WORKSTREAM_SELECT} where w.id = $1")).bind(id).fetch_optional(db).await? else { return Ok(None) };
    Ok(workstream_views(db, vec![row]).await?.pop())
}

pub async fn list_workstreams_for_project_tasks(db: &PgPool, project_task_ids: &[String]) -> sqlx::Result<Vec<Value>> {
    if project_task_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(&format!("{WORKSTREAM_SELECT} where w.project_task_id = any($1) and w.archived = false order by w.updated_at desc"))
        .bind(project_task_ids)
        .fetch_all(db)
        .await?;
    workstream_views(db, rows).await
}

pub async fn list_workstream_views(db: &PgPool, archived: bool, owner: &str) -> sqlx::Result<Vec<Value>> {
    let rows = sqlx::query(&format!("{WORKSTREAM_SELECT} where w.archived = $1 and w.owner_profile_id = $2 order by w.updated_at desc"))
        .bind(archived)
        .bind(owner)
        .fetch_all(db)
        .await?;
    workstream_views(db, rows).await
}

pub async fn list_project_views(db: &PgPool, project_ids: &[String], owner: Option<&str>) -> anyhow::Result<Vec<ProjectView>> {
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
          where $1::text is null or p.owner_profile_id = $1
          order by p.sort_order asc, p.created_at asc"
    ))
    .bind(owner)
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

    let ids: Vec<String> = rows.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<_>>()?;
    let mut activities = project_activity::of_projects(db, owner, &ids).await?;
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
            activity: activities.remove(&id),
            id,
        });
    }
    Ok(views)
}

pub async fn load_project_view(db: &PgPool, id: &str) -> anyhow::Result<Option<ProjectView>> {
    Ok(list_project_views(db, &[id.to_string()], None).await?.into_iter().next())
}

pub async fn load_snapshot(db: &PgPool, owner: &str) -> anyhow::Result<Value> {
    crate::plugins::refresh_harness_registry(db).await?;
    let cursor: i32 = sqlx::query_scalar("select coalesce(max(seq), 0)::int from events").fetch_one(db).await?;
    let projects = list_project_views(db, &[], Some(owner)).await?;
    let workstreams = list_workstream_views(db, false, owner).await?;
    let runtimes = crate::domain::runtimes::list(db).await?;
    Ok(json!({ "cursor": cursor, "projects": projects, "workstreams": workstreams, "runtimes": runtimes, "now": iso(chrono::Utc::now()) }))
}
