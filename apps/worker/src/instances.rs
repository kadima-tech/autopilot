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
use autopilot_worker_kit::usage::{empty_usage, read_noting_rate_limit, unavailable, RateLimitNote};

use crate::detect::config_layout;
use crate::registry::harness;

const USAGE_CACHE: Duration = Duration::from_secs(5 * 60);
const MISSING_CACHE: Duration = Duration::from_secs(60);
/// The longest a failing provider is left alone between reads.
const BACKOFF_CAP: Duration = Duration::from_secs(30 * 60);
/// The longest a provider's own `Retry-After` is honoured.
const RETRY_AFTER_CAP: Duration = Duration::from_secs(60 * 60);

struct Cached {
    at: Instant,
    /// How long this entry answers before the provider is asked again.
    ttl: Duration,
    /// Failed reads in a row; each one doubles the wait.
    failures: u32,
    rate_limited: bool,
    usage: HarnessUsage,
}

static CACHE: Mutex<Option<HashMap<String, Cached>>> = Mutex::new(None);

/// How long a read answers before the provider is asked again.
///
/// A good reading is stable for the provider's cooldown, and a missing
/// sign-in is asked again soon so a new login shows up quickly. A failed or
/// rate-limited read backs off: the wait doubles with every failure in a row,
/// from the cooldown when a last-known reading is kept, and is never shorter
/// than the `Retry-After` the provider sent.
fn next_read_in(usage: &HarnessUsage, failures: u32, kept_reading: bool, rate_limit: RateLimitNote) -> Duration {
    let failing = rate_limit.is_some() || usage.status == HarnessUsageStatus::Error;
    if !failing {
        return if usage.status == HarnessUsageStatus::Ok { USAGE_CACHE } else { MISSING_CACHE };
    }
    let base = if kept_reading { USAGE_CACHE } else { MISSING_CACHE };
    let backoff = base.saturating_mul(1 << failures.saturating_sub(1).min(16)).min(BACKOFF_CAP);
    let asked = rate_limit.flatten().unwrap_or_default().min(RETRY_AFTER_CAP);
    backoff.max(asked)
}

/// One allowance read through the shared cache, so each account costs at
/// most one provider call per wait however often the runtime rescans. A
/// failed refresh keeps the last good numbers, marked stale with the time
/// they were read: blanking a meter is worse than showing an older value
/// with its age.
pub async fn cached_usage<F>(key: &str, probe: F) -> HarnessUsage
where
    F: std::future::Future<Output = anyhow::Result<HarnessUsage>>,
{
    let previous = {
        let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
        let cached = cache.get_or_insert_with(HashMap::new).get(key);
        if let Some(cached) = cached.filter(|cached| cached.at.elapsed() < cached.ttl) {
            return cached.usage.clone();
        }
        cached.map(|cached| (cached.failures, cached.usage.clone()))
    };
    let (read, rate_limit) = read_noting_rate_limit(probe).await;
    let mut usage = read.unwrap_or_else(|err| empty_usage(&format!("Usage probe failed: {err:#}"), HarnessUsageStatus::Error));
    let failed = usage.status != HarnessUsageStatus::Ok;
    let failures = match &previous {
        Some((failures, _)) if failed && (rate_limit.is_some() || usage.status == HarnessUsageStatus::Error) => failures + 1,
        _ if failed && (rate_limit.is_some() || usage.status == HarnessUsageStatus::Error) => 1,
        _ => 0,
    };
    // Only a real reading is kept; an earlier failure has nothing worth showing.
    let last = previous.map(|(_, last)| last).filter(|last| failed && last.status == HarnessUsageStatus::Ok);
    let kept = last.is_some();
    if let Some(last) = last {
        usage = HarnessUsage { stale: true, detail: usage.detail, ..last };
    }
    let ttl = next_read_in(&usage, failures, kept, rate_limit);
    let entry = Cached { at: Instant::now(), ttl, failures, rate_limited: rate_limit.is_some(), usage: usage.clone() };
    CACHE.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(key.to_owned(), entry);
    usage
}

/// Drop a cached allowance, so the next read asks the provider again. A
/// provider that is rate limiting is still waited out: asking sooner only
/// earns another refusal.
pub fn forget_usage(key: &str) {
    if let Some(cache) = CACHE.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        if cache.get(key).is_some_and(|cached| !cached.rate_limited || cached.at.elapsed() >= cached.ttl) {
            cache.remove(key);
        }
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

    fn reading(percent: f64) -> HarnessUsage {
        HarnessUsage {
            status: HarnessUsageStatus::Ok,
            windows: vec![autopilot_contracts::harness::HarnessUsageWindow {
                key: "five_hour".into(),
                label: "5-hour window".into(),
                used_percent: Some(percent),
                resets_at: None,
                window_seconds: Some(18000.0),
                remaining: None,
                limit: None,
                unit: None,
                unlimited: None,
            }],
            fetched_at: Some("2026-11-21T10:00:00.000Z".into()),
            ..unavailable("")
        }
    }

    fn rate_limited(retry_after: Option<&str>) -> HarnessUsage {
        let result = autopilot_worker_kit::http::FetchJsonResult {
            status: 429,
            body: serde_json::Value::Null,
            retry_after: retry_after.map(str::to_owned),
            error: Some("HTTP 429".into()),
        };
        autopilot_worker_kit::usage::usage_failure("Claude", &result)
    }

    fn expire(key: &str) {
        if let Some(cached) = CACHE.lock().unwrap().as_mut().and_then(|cache| cache.get_mut(key)) {
            cached.ttl = Duration::ZERO;
        }
    }

    fn ttl(key: &str) -> Duration {
        CACHE.lock().unwrap().as_ref().and_then(|cache| cache.get(key)).map(|cached| cached.ttl).unwrap()
    }

    #[tokio::test]
    async fn a_rate_limited_refresh_keeps_the_last_reading_with_its_age_and_backs_off() {
        let key = "test:rate-limited";
        let calls = std::sync::atomic::AtomicU32::new(0);
        // The reading is made inside the read, as a probe makes it.
        let read = |make: fn() -> HarnessUsage| {
            let calls = &calls;
            async move {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(make())
            }
        };
        assert_eq!(cached_usage(key, read(|| reading(42.0))).await.windows[0].used_percent, Some(42.0));

        expire(key);
        let kept = cached_usage(key, read(|| rate_limited(Some("900")))).await;
        assert!(kept.stale, "{kept:?}");
        assert_eq!(kept.status, HarnessUsageStatus::Ok);
        assert_eq!(kept.windows[0].used_percent, Some(42.0));
        // The age is the original reading's, never the failed refresh's.
        assert_eq!(kept.fetched_at.as_deref(), Some("2026-11-21T10:00:00.000Z"));
        assert!(kept.detail.as_deref().unwrap().contains("rate limiting"));
        assert_eq!(ttl(key), Duration::from_secs(900), "the provider's Retry-After wins over the first backoff");

        // A rescan, a poll or a vault update inside the wait does not ask again.
        for _ in 0..5 {
            forget_usage(key);
            assert!(cached_usage(key, read(|| reading(99.0))).await.stale);
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);

        // Every further refusal doubles the wait, up to the cap.
        expire(key);
        cached_usage(key, read(|| rate_limited(None))).await;
        assert_eq!(ttl(key), USAGE_CACHE * 2);
        for _ in 0..8 {
            expire(key);
            cached_usage(key, read(|| rate_limited(None))).await;
        }
        assert_eq!(ttl(key), BACKOFF_CAP);

        // The first good read clears the backoff and the stale mark.
        expire(key);
        let fresh = cached_usage(key, read(|| reading(50.0))).await;
        assert!(!fresh.stale);
        assert_eq!(ttl(key), USAGE_CACHE);
    }

    #[tokio::test]
    async fn a_first_rate_limited_read_is_unavailable_not_an_error() {
        let key = "test:first-rate-limited";
        let usage = cached_usage(key, async { Ok(rate_limited(None)) }).await;
        assert_eq!(usage.status, HarnessUsageStatus::Unavailable);
        assert!(!usage.stale && usage.windows.is_empty());
        assert_eq!(ttl(key), MISSING_CACHE);
        expire(key);
        cached_usage(key, async { Ok(rate_limited(None)) }).await;
        assert_eq!(ttl(key), MISSING_CACHE * 2);
    }

    #[test]
    fn a_missing_sign_in_is_asked_again_soon_without_backoff() {
        let missing = unavailable("Not signed in.");
        assert_eq!(next_read_in(&missing, 0, false, None), MISSING_CACHE);
        assert_eq!(next_read_in(&reading(1.0), 0, false, None), USAGE_CACHE);
    }
}
