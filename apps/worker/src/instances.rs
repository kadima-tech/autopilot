//! Harness accounts and their allowances.
//!
//! Each identity a harness can run as (Claude keeps one config directory per
//! account) is an instance, with the allowance its own sign-in knows about.
//! Probes are read-only; tokens are never logged or returned, and nothing
//! here refreshes a credential.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use autopilot_contracts::harness::{DetectedHarness, HarnessConfigCandidate, HarnessConfigCandidateKind, HarnessInstance, HarnessUsage, HarnessUsageStatus};
use autopilot_worker_kit::paths::{home_dir, same_path};
use autopilot_worker_kit::usage::{empty_usage, unavailable};

use crate::detect::config_layout;
use crate::registry::harness;

const USAGE_CACHE: Duration = Duration::from_secs(5 * 60);
const MISSING_CACHE: Duration = Duration::from_secs(60);

static CACHE: Mutex<Option<HashMap<String, (Instant, HarnessUsage)>>> = Mutex::new(None);

/// One allowance read through the shared cache. A good reading is stable for
/// the provider's cooldown; a missing sign-in should recover quickly once the
/// user logs in. A failed refresh keeps the last good numbers, marked stale:
/// blanking a meter is worse than showing yesterday's value with a warning.
pub async fn cached_usage<F>(key: &str, probe: F) -> HarnessUsage
where
    F: std::future::Future<Output = anyhow::Result<HarnessUsage>>,
{
    let cached = CACHE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).get(key).cloned();
    if let Some((at, usage)) = cached.as_ref() {
        let ttl = if usage.status == HarnessUsageStatus::Ok { USAGE_CACHE } else { MISSING_CACHE };
        if at.elapsed() < ttl {
            return usage.clone();
        }
    }
    let mut usage = match probe.await {
        Ok(usage) => usage,
        Err(err) => empty_usage(&format!("Usage probe failed: {err:#}"), HarnessUsageStatus::Error),
    };
    if let Some((_, previous)) = cached.as_ref().filter(|_| usage.status != HarnessUsageStatus::Ok) {
        usage = HarnessUsage { stale: true, detail: usage.detail, ..previous.clone() };
    }
    CACHE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(key.to_owned(), (Instant::now(), usage.clone()));
    usage
}

/// Drop a cached allowance, so the next read asks the provider again.
pub fn forget_usage(key: &str) {
    if let Some(cache) = CACHE.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        cache.remove(key);
    }
}

pub const NO_USAGE_SOURCE: &str = "No usage source for this harness yet.";

async fn usage_for(instance: &HarnessInstance) -> HarnessUsage {
    let key = format!("{}:{}", instance.harness_id, instance.config_path.as_deref().unwrap_or(&instance.id));
    cached_usage(&key, async {
        let probed = match harness(&instance.harness_id) {
            Some(module) => module.usage(instance).await,
            None => None,
        };
        probed.unwrap_or_else(|| Ok(unavailable(NO_USAGE_SOURCE)))
    })
    .await
}

async fn account_for(harness_id: &str, config_path: Option<&Path>) -> Option<String> {
    let dir = match config_path {
        Some(path) => path.to_path_buf(),
        None => home_dir().join(config_layout(harness_id).dirs.first()?),
    };
    harness(harness_id)?.account(&dir).await
}

fn display(path: Option<&Path>) -> String {
    path.map(|p| p.display().to_string()).unwrap_or_default()
}

fn variant_name(default_path: Option<&Path>, config_path: Option<&Path>) -> String {
    let Some(config) = config_path else { return "Default".into() };
    if default_path.is_some_and(|default| same_path(&display(Some(config)), &display(Some(default)))) {
        return "Default".into();
    }
    let base = config.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let default_base = default_path.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !default_base.is_empty() {
        if let Some(rest) = base.strip_prefix(&format!("{default_base}-")) {
            return rest.to_owned();
        }
    }
    base
}

async fn make_instance(runtime_id: &str, harness: &DetectedHarness, config_path: Option<&Path>, default_path: Option<&Path>) -> HarnessInstance {
    HarnessInstance {
        id: format!("{runtime_id}:{}:{}", harness.id, config_path.map(|p| p.display().to_string()).unwrap_or_else(|| "default".into())),
        harness_id: harness.id.clone(),
        runtime_id: Some(runtime_id.to_owned()),
        name: variant_name(default_path, config_path),
        account: account_for(&harness.id, config_path).await,
        config_path: config_path.map(|p| p.display().to_string()),
        profile_id: None,
        credential_status: None,
        credential_detail: None,
        usage_key: None,
        usage: unavailable("Usage not refreshed yet."),
    }
}

/// One instance per config directory the harness can run as, plus the ambient
/// config when nothing was discovered: two Claude accounts are two rows.
pub async fn detect_instances(harnesses: &[DetectedHarness], candidates: &[HarnessConfigCandidate], runtime_id: &str) -> Vec<HarnessInstance> {
    let mut instances = Vec::new();
    for detected in harnesses.iter().filter(|h| h.installed) {
        let default_path: Option<PathBuf> = config_layout(&detected.id).dirs.first().map(|dir| home_dir().join(dir));
        let default_ref = default_path.as_deref();
        let dirs: Vec<&HarnessConfigCandidate> =
            candidates.iter().filter(|c| c.harness_id == detected.id && c.kind == HarnessConfigCandidateKind::Dir).collect();
        if dirs.is_empty() {
            if let Some(ambient) = harness(&detected.id).and_then(|module| module.ambient_instance(runtime_id)) {
                instances.push(ambient);
            } else {
                instances.push(make_instance(runtime_id, detected, default_ref, default_ref).await);
            }
            continue;
        }
        // A machine may only have variants (~/.claude-work). The ambient config
        // is still a runnable identity, so it keeps its own row.
        let has_default = dirs.iter().any(|c| default_ref.is_some_and(|d| same_path(&c.path, &display(Some(d)))));
        if default_ref.is_some() && !has_default {
            instances.push(make_instance(runtime_id, detected, default_ref, default_ref).await);
        }
        for candidate in dirs {
            instances.push(make_instance(runtime_id, detected, Some(Path::new(&candidate.path)), default_ref).await);
        }
    }
    instances
}

/// Each instance with its allowance.
pub async fn attach_usage(instances: Vec<HarnessInstance>) -> Vec<HarnessInstance> {
    futures::future::join_all(instances.into_iter().map(|mut instance| async move {
        instance.usage = usage_for(&instance).await;
        instance
    }))
    .await
}

fn opt(value: Option<f64>) -> String {
    value.map(autopilot_contracts::js::number).unwrap_or_default()
}

fn word<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// Change signature of one allowance: ignores probe timestamps but moves when a meter does.
pub fn usage_signature(usage: &HarnessUsage) -> String {
    let windows = usage
        .windows
        .iter()
        .map(|w| {
            format!(
                "{}:{}:{}:{}:{}:{}",
                w.key,
                opt(w.used_percent),
                opt(w.remaining),
                opt(w.limit),
                w.resets_at.as_deref().unwrap_or_default(),
                if w.unlimited == Some(true) { "unlimited" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    [
        word(&usage.status),
        usage.subscription.clone().unwrap_or_default(),
        usage.plan.clone().unwrap_or_default(),
        word(&usage.allowance),
        if usage.stale { "stale".into() } else { String::new() },
        usage.detail.clone().unwrap_or_default(),
        windows,
    ]
    .join(":")
}

/// Change signature that ignores probe timestamps but moves when a meter does.
pub fn instance_signature(instances: &[HarnessInstance]) -> String {
    let mut rows: Vec<String> = instances
        .iter()
        .map(|instance| [instance.id.clone(), instance.name.clone(), instance.account.clone().unwrap_or_default(), usage_signature(&instance.usage)].join(":"))
        .collect();
    rows.sort();
    rows.join("|")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_are_named_after_their_suffix() {
        let default = PathBuf::from("/Users/me/.claude");
        assert_eq!(variant_name(Some(&default), None), "Default");
        assert_eq!(variant_name(Some(&default), Some(Path::new("/Users/me/.claude/"))), "Default");
        assert_eq!(variant_name(Some(&default), Some(Path::new("/Users/me/.claude-work"))), "work");
        assert_eq!(variant_name(Some(&default), Some(Path::new("/elsewhere/cfg"))), "cfg");
    }
}
