//! Read models. Port of `listHarnessViews`, `loadWorkstreamView` and
//! `listWorkstreamViews` in `apps/api/src/domain/views.ts`. The project and
//! snapshot views, and the workstream views the board and the stream build
//! in process, are still the TypeScript API's.

use std::collections::{HashMap, HashSet};

use autopilot_contracts::change_request::ChangeRequestStatus;
use autopilot_contracts::credential_broker::BillingMode;
use autopilot_contracts::harness::{empty_harness_model_catalog, HarnessModelCatalog, HarnessUsage};
use autopilot_contracts::harnesses::{harness_catalog, harness_definition};
use autopilot_contracts::schema::{js_string_to_number, js_to_number, json_number};
use autopilot_contracts::views::RuntimeStatus;
use autopilot_contracts::workstream_presentation::{workstream_presentation, CiObservation, PresentationInput};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt, stored_json};

use crate::domain::harness_instances::{
    annotate_credential_readiness, annotate_profile_credential_status, build_harness_instances, offline_usage, preferred_usage, safe_usage,
    CredentialReadinessReport, HarnessRef,
};
use crate::domain::harness_profiles::{list_profiles, setting_fields};
use crate::domain::model_selection::safe_model_catalog;
use crate::domain::{accounts, runtimes};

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
         r.created_at as latest_run_created_at,
         (select r.remote_url from repos r where r.id = w.repo_id) as repo_remote_url,
         (select r.name from repos r where r.id = w.repo_id) as repo_name,
         (select r.provider from repos r where r.id = w.repo_id) as repo_provider,
         (select count(*)::int from runs where workstream_id = w.id) as run_count
    from workstreams w
    left join lateral (
      select * from runs where workstream_id = w.id order by created_at desc limit 1
    ) r on true
";

type Timestamp = Option<chrono::DateTime<chrono::Utc>>;

/// `Number(raw)` when finite, else null.
fn finite_number(raw: Option<f64>) -> Value {
    raw.filter(|number| number.is_finite()).map_or(Value::Null, json_number)
}

/// A run's stored consumption, or null for a run from before usage tracking.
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

/// `mapRun` over the columns named `<prefix><column>`.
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
    Ok(json!({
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
    }))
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
    item["createdAt"] = json!(iso(row.try_get::<Timestamp, _>("created_at")?.unwrap_or_else(chrono::Utc::now)));
    Ok(item)
}

/// Every attention row the workstreams own, most urgent first, in one query.
async fn load_attentions(db: &PgPool, workstream_ids: &[String]) -> sqlx::Result<HashMap<String, Vec<Value>>> {
    let mut grouped: HashMap<String, Vec<Value>> = HashMap::new();
    if workstream_ids.is_empty() {
        return Ok(grouped);
    }
    let rows = sqlx::query(
        "select a.*, ap.action as approval_action, ap.scope->>'rule' as approval_rule
           from attention_items a left join approvals ap on ap.id = a.approval_id
          where a.workstream_id = any($1)
          order by case a.severity when 'urgent' then 0 when 'normal' then 1 else 2 end, a.created_at asc",
    )
    .bind(workstream_ids)
    .fetch_all(db)
    .await?;
    for row in &rows {
        grouped.entry(row.try_get("workstream_id")?).or_default().push(attention_item(row)?);
    }
    Ok(grouped)
}

/// A JSON column as `parseJson` read it: absent or unparsable is `{}`.
fn parse_json(value: Option<Value>) -> Value {
    match value {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or_else(|_| json!({})),
        Some(other) => other,
    }
}

/// A jsonb column that may hold JSON text; a falsy or unparsable value is `None`.
fn stored_record(value: Option<Value>) -> Option<Map<String, Value>> {
    match stored_json(&value.filter(truthy)?) {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// `parseStoredChange`: the cached provider reading, with `draft` defaulted.
fn parse_stored_change(value: Option<Value>) -> Option<Map<String, Value>> {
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

fn parse_imported_session(value: Option<Value>) -> Value {
    let Some(record) = stored_record(value) else { return Value::Null };
    let text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_string);
    if text("id").is_none() || text("harness").is_none() {
        return Value::Null;
    }
    json!({ "id": text("id"), "harness": text("harness"), "adapter": text("adapter"), "model": text("model"), "sessionId": text("sessionId") })
}

fn parse_ci_observation(value: Option<Value>) -> Option<CiObservation> {
    let record = parse_json(value);
    let text = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_string);
    Some(CiObservation { state: text("state")?, status: text("status"), conclusion: text("conclusion"), verified_at: text("verifiedAt") })
}

/// The stored reading as `workstreamPresentation` reads it.
fn presented_change(record: &Map<String, Value>) -> ChangeRequestStatus {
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

fn workstream_view(row: &PgRow, attentions: Vec<Value>) -> sqlx::Result<Value> {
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
    });
    let now = chrono::Utc::now;
    Ok(json!({
        "id": id,
        "projectId": text("project_id")?,
        "projectTaskId": text("project_task_id")?,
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
    }))
}

async fn workstream_views(db: &PgPool, rows: Vec<PgRow>) -> sqlx::Result<Vec<Value>> {
    let ids = rows.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<Vec<String>>>()?;
    let mut attentions = load_attentions(db, &ids).await?;
    rows.iter().zip(&ids).map(|(row, id)| workstream_view(row, attentions.remove(id).unwrap_or_default())).collect()
}

pub async fn load_workstream_view(db: &PgPool, id: &str) -> sqlx::Result<Option<Value>> {
    let Some(row) = sqlx::query(&format!("{WORKSTREAM_SELECT} where w.id = $1")).bind(id).fetch_optional(db).await? else { return Ok(None) };
    Ok(workstream_views(db, vec![row]).await?.pop())
}

/// The normal list leaves archived workstreams out; `archived` reads the archive instead.
pub async fn list_workstream_views(db: &PgPool, archived: bool) -> sqlx::Result<Vec<Value>> {
    let rows = sqlx::query(&format!("{WORKSTREAM_SELECT} where w.archived = $1 order by w.updated_at desc")).bind(archived).fetch_all(db).await?;
    workstream_views(db, rows).await
}
