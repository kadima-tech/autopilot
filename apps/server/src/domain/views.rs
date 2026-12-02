//! Read models. Port of `listHarnessViews` in `apps/api/src/domain/views.ts`;
//! the project, workstream and snapshot views are still the TypeScript API's.

use std::collections::{HashMap, HashSet};

use autopilot_contracts::harness::{empty_harness_model_catalog, HarnessModelCatalog, HarnessUsage};
use autopilot_contracts::harnesses::{harness_catalog, harness_definition};
use autopilot_contracts::views::RuntimeStatus;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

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
