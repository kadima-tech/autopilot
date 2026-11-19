//! Live model discovery.
//!
//! A harness's supported set changes with its CLI release and the signed-in
//! plan, so it cannot be a compiled list. Each harness asks its own CLI or the
//! provider endpoint its existing credential authorises; the answer is cached
//! with a real `checkedAt`. A failed refresh keeps the last good list, marked
//! stale, rather than inventing or blanking one.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use autopilot_contracts::harness::{empty_harness_model_catalog, DetectedHarness, HarnessInstance, HarnessModelCatalog, HarnessModelStatus, HarnessStatus};
use autopilot_worker_kit::binaries::record_verified_binaries;
use autopilot_worker_kit::models::{error_catalog, sanitize_detail, LiveProbe, ModelProbe};
use indexmap::IndexMap;

use crate::registry::harness;

const CACHE_TTL: Duration = Duration::from_secs(5 * 60);

static CACHE: Mutex<Option<HashMap<String, (Instant, HarnessModelCatalog)>>> = Mutex::new(None);

fn cache_get(key: &str) -> Option<(Instant, HarnessModelCatalog)> {
    CACHE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).get(key).cloned()
}

fn cache_put(key: String, at: Instant, catalog: HarnessModelCatalog) {
    CACHE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(key, (at, catalog));
}

async fn probe(harness_info: &DetectedHarness, config_path: Option<&Path>, probe: &dyn ModelProbe) -> HarnessModelCatalog {
    let probed = match harness(&harness_info.id) {
        Some(module) => module.models(harness_info, config_path, probe).await,
        None => None,
    };
    match probed {
        Some(Ok(catalog)) => catalog,
        Some(Err(err)) => error_catalog(format!(
            "{}'s model list could not be read: {}",
            harness_info.name,
            sanitize_detail(&format!("{err:#}"), "unexpected discovery failure")
        )),
        None => empty_harness_model_catalog(
            Some(&format!(
                "{} does not expose a model list to this runtime yet. You can still use its default, and retry once its CLI adds discovery.",
                harness_info.name
            )),
            None,
        ),
    }
}

/// One config directory's catalog, through the cache.
pub async fn discover_model_catalog(harness: &DetectedHarness, config_path: Option<&Path>, force: bool, model_probe: &dyn ModelProbe) -> HarnessModelCatalog {
    let key = format!("{}:{}", harness.id, config_path.map(|p| p.display().to_string()).unwrap_or_default());
    let cached = cache_get(&key);
    if let Some((at, catalog)) = cached.as_ref() {
        if !force && at.elapsed() < CACHE_TTL {
            return catalog.clone();
        }
    }
    let mut catalog = probe(harness, config_path, model_probe).await;
    if catalog.status != HarnessModelStatus::Ok {
        if let Some((_, previous)) = cached.as_ref().filter(|(_, previous)| !previous.models.is_empty()) {
            catalog = HarnessModelCatalog {
                status: catalog.status,
                stale: true,
                detail: Some(format!(
                    "{} Showing the last known list, which may be stale.",
                    catalog.detail.as_deref().unwrap_or("The model list could not be refreshed.")
                )),
                ..previous.clone()
            };
        }
    }
    if catalog.status == HarnessModelStatus::Ok {
        cache_put(key, Instant::now(), catalog.clone());
    } else if let Some((at, _)) = cached {
        cache_put(key, at, catalog.clone());
    }
    catalog
}

/// Every config directory that can answer for a harness, most likely first;
/// `None` is the ambient config.
fn config_paths_for(harness_id: &str, instances: &[HarnessInstance]) -> Vec<Option<String>> {
    let mut paths: Vec<Option<String>> = Vec::new();
    for instance in instances.iter().filter(|instance| instance.harness_id == harness_id) {
        if !paths.contains(&instance.config_path) {
            paths.push(instance.config_path.clone());
        }
    }
    if paths.is_empty() {
        paths.push(None);
    }
    paths
}

/// Probe the instances in order, keeping the first live list. A cached list
/// (an account once signed in) is only a fallback behind a live one.
async fn catalog_for_instances(harness: &DetectedHarness, paths: &[Option<String>], force: bool, model_probe: &dyn ModelProbe) -> HarnessModelCatalog {
    let rank = |catalog: &HarnessModelCatalog| (if catalog.status == HarnessModelStatus::Ok { 2 } else { 0 }) + usize::from(!catalog.models.is_empty());
    let mut fallback: Option<HarnessModelCatalog> = None;
    for path in paths {
        let catalog = discover_model_catalog(harness, path.as_deref().map(Path::new), force, model_probe).await;
        if catalog.status == HarnessModelStatus::Ok && !catalog.stale {
            return catalog;
        }
        if fallback.as_ref().is_none_or(|best| rank(&catalog) > rank(best)) {
            fallback = Some(catalog);
        }
    }
    fallback.unwrap_or_else(|| empty_harness_model_catalog(Some(&format!("No model list was reported for {}.", harness.name)), None))
}

/// Every ready harness's catalog attached to the detection report; with
/// `only`, the other harnesses keep what they had.
pub async fn attach_model_catalogs(
    harnesses: Vec<DetectedHarness>,
    instances: &[HarnessInstance],
    force: bool,
    only: Option<&str>,
) -> (Vec<DetectedHarness>, IndexMap<String, HarnessModelCatalog>) {
    record_verified_binaries(&harnesses);
    let model_probe = LiveProbe;
    let results = futures::future::join_all(harnesses.into_iter().map(|mut detected| {
        let model_probe = &model_probe;
        async move {
            if only.is_some_and(|only| only != detected.id) {
                let existing = detected.models.clone();
                return (detected, existing);
            }
            let catalog = if detected.status != HarnessStatus::Ready {
                let detail = if detected.status == HarnessStatus::Missing {
                    format!("{} is not installed on this runtime, so its models cannot be listed.", detected.name)
                } else {
                    format!("{} is installed but cannot be started ({}), so its models cannot be listed.", detected.name, detected.detail)
                };
                empty_harness_model_catalog(Some(&detail), None)
            } else {
                catalog_for_instances(&detected, &config_paths_for(&detected.id, instances), force, model_probe).await
            };
            detected.models = Some(catalog.clone());
            (detected, Some(catalog))
        }
    }))
    .await;
    let mut catalogs = IndexMap::new();
    let mut next = Vec::new();
    for (detected, catalog) in results {
        if let Some(catalog) = catalog {
            catalogs.insert(detected.id.clone(), catalog);
        }
        next.push(detected);
    }
    (next, catalogs)
}
