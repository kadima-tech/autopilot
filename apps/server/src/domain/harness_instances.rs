//! The accounts a harness view lists: what the user set up, merged with the
//! sign-ins and config folders runtimes reported. Port of
//! `apps/plugin-host/src/domain/harness-instances.ts`, which the TypeScript API keeps
//! for choosing an account for a run.

use std::collections::{HashMap, HashSet};

use autopilot_contracts::accounts::is_configured_account;
use autopilot_contracts::harness::{
    HarnessAllowanceKind, HarnessInstance, HarnessProfile, HarnessUsage, HarnessUsageStatus, HarnessUsageWindow,
};
use autopilot_contracts::harness_credentials::HarnessCredentialStatus;
use autopilot_contracts::js;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::domain::harness_credentials::credential_key_for_profile;

fn number_or_null(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|number| number.is_finite())
}

fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_string)
}

fn non_empty(row: &Map<String, Value>, key: &str) -> Option<String> {
    text(row, key).filter(|value| !value.is_empty())
}

fn window_of(value: &Value) -> Option<HarnessUsageWindow> {
    let row = value.as_object()?;
    let key = non_empty(row, "key")?;
    let label = non_empty(row, "label").unwrap_or_else(|| key.clone());
    Some(HarnessUsageWindow {
        key,
        label,
        used_percent: number_or_null(row.get("usedPercent")).map(|percent| percent.clamp(0.0, 100.0)),
        resets_at: text(row, "resetsAt"),
        window_seconds: number_or_null(row.get("windowSeconds")),
        remaining: number_or_null(row.get("remaining")),
        limit: number_or_null(row.get("limit")),
        unit: text(row, "unit"),
        unlimited: (row.get("unlimited") == Some(&Value::Bool(true))).then_some(true),
    })
}

fn one_of<T: DeserializeOwned>(value: Option<&Value>) -> Option<T> {
    value.filter(|value| value.is_string()).and_then(|value| serde_json::from_value(value.clone()).ok())
}

pub fn unavailable_usage(detail: &str) -> HarnessUsage {
    HarnessUsage {
        status: HarnessUsageStatus::Unavailable,
        allowance: HarnessAllowanceKind::Unknown,
        subscription: None,
        plan: None,
        windows: Vec::new(),
        stale: false,
        detail: Some(detail.to_string()),
        fetched_at: None,
    }
}

/// Runtime capabilities are JSON from another process, so every field is checked.
pub fn safe_usage(value: Option<&Value>) -> HarnessUsage {
    let Some(row) = value.and_then(Value::as_object) else {
        return unavailable_usage("No usage was reported by the runtime.");
    };
    HarnessUsage {
        status: one_of(row.get("status")).unwrap_or(HarnessUsageStatus::Unavailable),
        allowance: one_of(row.get("allowance")).unwrap_or(HarnessAllowanceKind::Unknown),
        subscription: text(row, "subscription"),
        plan: text(row, "plan"),
        windows: row.get("windows").and_then(Value::as_array).map(|windows| windows.iter().filter_map(window_of).collect()).unwrap_or_default(),
        stale: row.get("stale") == Some(&Value::Bool(true)),
        detail: text(row, "detail"),
        fetched_at: text(row, "fetchedAt"),
    }
}

/// An allowance from a runtime that is offline: the last report, no longer live.
pub fn offline_usage(usage: HarnessUsage) -> HarnessUsage {
    if usage.status != HarnessUsageStatus::Ok {
        return usage;
    }
    HarnessUsage {
        stale: true,
        detail: Some(usage.detail.unwrap_or_else(|| "The runtime is offline; showing the last reported allowance.".to_string())),
        ..usage
    }
}

/// A live reading beats a stale one, any reading beats none, and the newer of two alike wins.
pub fn preferred_usage(a: Option<HarnessUsage>, b: HarnessUsage) -> HarnessUsage {
    let Some(a) = a else { return b };
    let rank = |usage: &HarnessUsage| match usage.status {
        HarnessUsageStatus::Ok if usage.stale => 2,
        HarnessUsageStatus::Ok => 3,
        HarnessUsageStatus::Error => 1,
        HarnessUsageStatus::Unavailable => 0,
    };
    if rank(&a) != rank(&b) {
        return if rank(&a) > rank(&b) { a } else { b };
    }
    if b.fetched_at.as_deref().unwrap_or_default() > a.fetched_at.as_deref().unwrap_or_default() {
        b
    } else {
        a
    }
}

fn path_key(value: Option<&str>) -> Option<String> {
    let slashed = value?.replace('\\', "/");
    let slashed = slashed.trim_end_matches('/');
    if slashed.is_empty() {
        return None;
    }
    Some(if cfg!(target_os = "linux") { slashed.to_string() } else { slashed.to_lowercase() })
}

/// What one runtime reported about decrypting one profile's credential.
pub struct CredentialReadinessReport {
    pub ready: bool,
    pub detail: Option<String>,
}

pub struct HarnessRef<'a> {
    pub id: &'a str,
    pub runtime_id: Option<&'a str>,
}

fn normalize_key_part(value: &str) -> String {
    js::trim(value).to_lowercase().split(char::is_whitespace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The account/credential a reported allowance belongs to.
pub fn usage_key_for_instance(instance: &HarnessInstance, profile: Option<&HarnessProfile>) -> String {
    if let Some(profile) = profile.filter(|profile| !profile.credentials.is_empty()) {
        return credential_key_for_profile(&profile.id).unwrap_or_else(|| format!("credential:{}", profile.id));
    }
    let account = instance.account.as_deref().map(js::trim).unwrap_or_default();
    if !account.is_empty() {
        return format!("account:{}:{}", instance.harness_id, normalize_key_part(account));
    }
    let config_path = instance.config_path.as_deref().map(js::trim).unwrap_or_default();
    if !config_path.is_empty() {
        return format!("config:{}:{}", instance.harness_id, normalize_key_part(config_path));
    }
    format!("runtime:{}", instance.runtime_id.as_deref().unwrap_or("unknown"))
}

/// Each instance with where its profile's credential stands on its runtime,
/// and the key its allowance belongs to.
pub fn annotate_credential_readiness(
    instances: Vec<HarnessInstance>,
    profiles: &[HarnessProfile],
    reports: &HashMap<String, HashMap<String, CredentialReadinessReport>>,
) -> Vec<HarnessInstance> {
    instances
        .into_iter()
        .map(|instance| {
            let profile = instance.profile_id.as_deref().and_then(|id| profiles.iter().find(|profile| profile.id == id));
            let usage_key = Some(Some(usage_key_for_instance(&instance, profile)));
            let Some(profile) = profile.filter(|profile| !profile.credentials.is_empty()) else {
                return HarnessInstance { credential_status: Some(HarnessCredentialStatus::None), credential_detail: Some(None), usage_key, ..instance };
            };
            let report = instance.runtime_id.as_deref().and_then(|runtime| reports.get(runtime)).and_then(|reports| reports.get(&profile.id));
            let status = match report {
                Some(report) if report.ready => HarnessCredentialStatus::Ready,
                Some(_) => HarnessCredentialStatus::Unreadable,
                None => HarnessCredentialStatus::Unavailable,
            };
            let detail = report.and_then(|report| report.detail.clone()).unwrap_or_else(|| {
                match status {
                    HarnessCredentialStatus::Unavailable => "No approved runtime has checked this credential yet.",
                    HarnessCredentialStatus::Ready => "A runtime decrypted this credential and will receive it for the run.",
                    _ => "A runtime could not decrypt this credential.",
                }
                .to_string()
            });
            HarnessInstance { credential_status: Some(status), credential_detail: Some(Some(detail)), usage_key, ..instance }
        })
        .collect()
}

/// Per-runtime instance readiness, rolled up to the profile the user selects.
pub fn annotate_profile_credential_status(profiles: Vec<HarnessProfile>, instances: &[HarnessInstance]) -> Vec<HarnessProfile> {
    profiles
        .into_iter()
        .map(|profile| {
            if profile.credentials.is_empty() {
                return HarnessProfile { credential_status: Some(HarnessCredentialStatus::None), credential_detail: Some(None), ..profile };
            }
            let mine: Vec<&HarnessInstance> = instances.iter().filter(|instance| instance.profile_id.as_deref() == Some(&profile.id)).collect();
            let with = |status: HarnessCredentialStatus| mine.iter().find(|instance| instance.credential_status == Some(status));
            let detail_of = |instance: &HarnessInstance, fallback: &str| instance.credential_detail.clone().flatten().unwrap_or_else(|| fallback.to_string());
            let (status, detail) = if let Some(ready) = with(HarnessCredentialStatus::Ready) {
                (HarnessCredentialStatus::Ready, detail_of(ready, "A runtime decrypted this credential."))
            } else if let Some(unreadable) = with(HarnessCredentialStatus::Unreadable) {
                (HarnessCredentialStatus::Unreadable, detail_of(unreadable, "A runtime could not decrypt this credential."))
            } else {
                (
                    HarnessCredentialStatus::Unavailable,
                    "No approved runtime has checked this credential yet. Approve a runtime and rewrap the vault key for it.".to_string(),
                )
            };
            HarnessProfile { credential_status: Some(status), credential_detail: Some(Some(detail)), ..profile }
        })
        .collect()
}

fn safe_instance(value: &Value, harness: &HarnessRef) -> Option<HarnessInstance> {
    let row = value.as_object()?;
    if row.get("harnessId").and_then(Value::as_str) != Some(harness.id) {
        return None;
    }
    Some(HarnessInstance {
        id: non_empty(row, "id")?,
        harness_id: harness.id.to_string(),
        runtime_id: text(row, "runtimeId").or_else(|| harness.runtime_id.map(str::to_string)),
        name: non_empty(row, "name").unwrap_or_else(|| "Default".to_string()),
        account: text(row, "account"),
        config_path: text(row, "configPath"),
        profile_id: text(row, "profileId"),
        credential_status: None,
        credential_detail: None,
        usage_key: None,
        usage: safe_usage(row.get("usage")),
    })
}

/// A harness's accounts: what a run can use, and what was only found.
pub struct BuiltInstances {
    pub instances: Vec<HarnessInstance>,
    pub found: Vec<HarnessInstance>,
}

/// Only a configured account is offered for a run; what a machine merely has
/// (its default sign-in, a config folder) is a candidate, listed apart.
pub fn build_harness_instances(
    harness: &HarnessRef,
    reported: &[Value],
    profiles: &[HarnessProfile],
    profile_usage: &HashMap<String, HarnessUsage>,
) -> BuiltInstances {
    let mut by_path: HashMap<String, &HarnessProfile> = HashMap::new();
    for profile in profiles {
        if let Some(key) = path_key(profile.source_path.as_deref()) {
            by_path.entry(key).or_insert(profile);
        }
    }
    let mut instances: Vec<HarnessInstance> = Vec::new();
    let mut found: Vec<HarnessInstance> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut reported_for: HashSet<String> = HashSet::new();
    for raw in reported {
        let Some(instance) = safe_instance(raw, harness) else { continue };
        if !seen.insert(instance.id.clone()) {
            continue;
        }
        let profile = instance.config_path.as_deref().and_then(|path| by_path.get(&path_key(Some(path)).unwrap_or_default()).copied());
        let row = HarnessInstance {
            name: profile.map_or_else(|| instance.name.clone(), |profile| profile.name.clone()),
            profile_id: profile.map(|profile| profile.id.clone()),
            ..instance
        };
        match profile.filter(|profile| is_configured_account(profile.account.as_ref())) {
            Some(profile) => {
                reported_for.insert(profile.id.clone());
                instances.push(match profile_usage.get(&profile.id) {
                    Some(own) => HarnessInstance { usage: preferred_usage(Some(row.usage.clone()), own.clone()), ..row },
                    None => row,
                });
            }
            None => found.push(row),
        }
    }
    // A vault or broker account has no folder on a machine, so no machine reports it.
    for profile in profiles {
        if !is_configured_account(profile.account.as_ref()) || reported_for.contains(&profile.id) {
            continue;
        }
        instances.push(HarnessInstance {
            id: format!("{}:profile:{}", harness.id, profile.id),
            harness_id: harness.id.to_string(),
            runtime_id: harness.runtime_id.map(str::to_string),
            name: profile.name.clone(),
            account: None,
            config_path: profile.source_path.clone(),
            profile_id: Some(profile.id.clone()),
            credential_status: None,
            credential_detail: None,
            usage_key: None,
            usage: profile_usage.get(&profile.id).cloned().unwrap_or_else(|| unavailable_usage("No usage has been reported for this account yet.")),
        });
    }
    instances.sort_by(|a, b| js::locale_compare(&a.name, &b.name));
    // The machine's default sign-in leads the candidates, then its other folders.
    let rank = |instance: &HarnessInstance| instance.config_path.as_deref().is_some_and(|path| !path.is_empty());
    found.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| js::locale_compare(&a.name, &b.name)));
    BuiltInstances { instances, found }
}
