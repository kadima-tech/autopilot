//! Harnesses as observed on a machine: detection, live model catalogs, subscription usage, instances, profiles.

use serde_json::{Map, Value};

use crate::harness_credentials::{HarnessCredentialStatus, HarnessCredentialSummary};
use crate::harnesses::{HarnessDefinition, HarnessSettingField};
use crate::view;

/// A harness as observed on one machine. `broken` is a real outcome.
#[crate::contract(derive(Default))]
pub enum HarnessStatus {
    Ready,
    #[default]
    Missing,
    Broken,
}

/// One model a harness currently reports as usable.
#[view]
pub struct HarnessModel {
    /// The harness-native string the run passes back (`sonnet`, `opencode/big-pickle`).
    pub id: String,
    pub label: String,
    #[contract(optional)]
    pub description: Option<Option<String>>,
    /// The harness itself reports this as its default.
    #[contract(optional)]
    pub default: Option<bool>,
}

#[crate::contract]
pub enum HarnessModelStatus {
    Ok,
    Unavailable,
    Error,
}

/// `stale` keeps the last good list after a failed refresh.
#[view]
pub struct HarnessModelCatalog {
    pub status: HarnessModelStatus,
    pub models: Vec<HarnessModel>,
    pub stale: bool,
    pub checked_at: Option<String>,
    pub detail: Option<String>,
}

/// The explicit "use whatever this harness is configured with" choice.
pub const HARNESS_DEFAULT_MODEL: &str = "default";

/// True for an explicit harness-default choice, as opposed to no choice at all.
pub fn is_harness_default_model(value: Option<&str>) -> bool {
    let raw = crate::js::trim(value.unwrap_or_default());
    if raw.is_empty() {
        return false;
    }
    let tail = raw.rsplit('/').next().unwrap_or(raw);
    tail == HARNESS_DEFAULT_MODEL || tail == "harness-default"
}

/// `<adapter>/<model>` equals the native id, defaults collapse to [`HARNESS_DEFAULT_MODEL`], empty is "not chosen".
pub fn normalize_harness_model(value: Option<&str>, adapter: Option<&str>) -> Option<String> {
    let raw = crate::js::trim(value.unwrap_or_default());
    if raw.is_empty() {
        return None;
    }
    if is_harness_default_model(Some(raw)) {
        return Some(HARNESS_DEFAULT_MODEL.to_string());
    }
    if let Some(adapter) = adapter.filter(|adapter| !adapter.is_empty()) {
        if let Some(rest) = raw.strip_prefix(&format!("{adapter}/")) {
            return (!rest.is_empty()).then(|| rest.to_string());
        }
    }
    Some(raw.to_string())
}

/// The value stored on a run/lease for a choice made for `adapter`.
pub fn qualified_harness_model(adapter: &str, value: Option<&str>) -> String {
    match normalize_harness_model(value, Some(adapter)) {
        None => String::new(),
        Some(model) if model == HARNESS_DEFAULT_MODEL => format!("{adapter}/{HARNESS_DEFAULT_MODEL}"),
        Some(model) => model,
    }
}

/// An empty catalog, used when a runtime old enough to predate discovery reports.
pub fn empty_harness_model_catalog(detail: Option<&str>, status: Option<HarnessModelStatus>) -> HarnessModelCatalog {
    HarnessModelCatalog {
        status: status.unwrap_or(HarnessModelStatus::Unavailable),
        models: Vec::new(),
        stale: false,
        checked_at: None,
        detail: Some(detail.unwrap_or("No model list has been reported for this harness.").to_string()),
    }
}

#[view]
pub struct DetectedHarness {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub status: HarnessStatus,
    pub path: Option<String>,
    /// Other installations found on PATH, in precedence order.
    pub others: Vec<String>,
    pub version: Option<String>,
    pub adapter: Option<String>,
    pub detail: String,
    pub homepage: String,
    pub checked_at: String,
    /// Optional so an older runtime still parses; missing is `unavailable`.
    #[contract(optional)]
    pub models: Option<HarnessModelCatalog>,
    /// Whether the CLI has its own sign-in here; absent when it cannot tell, which reads as signed in.
    #[contract(optional)]
    pub signed_in: Option<bool>,
}

#[crate::contract]
pub enum SandboxId {
    Openshell,
}

/// A sandbox runtime the worker can put a harness inside, reported separately from harness detection.
#[view]
pub struct DetectedSandbox {
    pub id: SandboxId,
    pub name: String,
    pub installed: bool,
    pub status: HarnessStatus,
    pub path: Option<String>,
    pub version: Option<String>,
    /// Human-readable gateway state, as `openshell status` reports it.
    pub gateway: Option<String>,
    pub detail: String,
    pub homepage: String,
    pub checked_at: String,
}

/// How a harness meters a subscription.
#[crate::contract]
pub enum HarnessAllowanceKind {
    Windowed,
    Weekly,
    Total,
    Unknown,
}

/// One meter in a harness's allowance; one of `used_percent` and `remaining` is set.
#[view]
pub struct HarnessUsageWindow {
    pub key: String,
    pub label: String,
    /// Percentage of the window consumed, 0–100.
    pub used_percent: Option<f64>,
    /// When this window resets, RFC3339. Null for balances that do not reset.
    pub resets_at: Option<String>,
    /// Length of the rolling window, when the provider reports it.
    pub window_seconds: Option<f64>,
    /// Remaining credits/balance for total allowances.
    pub remaining: Option<f64>,
    pub limit: Option<f64>,
    /// Currency, credits, tokens, requests…
    pub unit: Option<String>,
    /// A plan with no capped balance (e.g. Codex unlimited credits).
    #[contract(optional)]
    pub unlimited: Option<bool>,
}

#[crate::contract]
pub enum HarnessUsageStatus {
    Ok,
    Unavailable,
    Error,
}

/// What a harness reports about its own subscription and remaining allowance.
#[view]
pub struct HarnessUsage {
    pub status: HarnessUsageStatus,
    pub allowance: HarnessAllowanceKind,
    /// Raw plan id from the provider, e.g. "max", "pro", "plus".
    pub subscription: Option<String>,
    /// Display label for the plan, e.g. "Claude Max".
    pub plan: Option<String>,
    pub windows: Vec<HarnessUsageWindow>,
    pub stale: bool,
    pub detail: Option<String>,
    pub fetched_at: Option<String>,
}

/// One runnable account/config for a harness on one machine.
#[view]
pub struct HarnessInstance {
    pub id: String,
    pub harness_id: String,
    pub runtime_id: Option<String>,
    pub name: String,
    /// Signed-in account, when the harness exposes one (email, organization…).
    pub account: Option<String>,
    /// Config directory this instance reads, or null for the ambient config.
    pub config_path: Option<String>,
    /// Imported profile pointed at this config, filled by the control plane.
    pub profile_id: Option<String>,
    /// How this instance's profile credential stands on this runtime. `none` when the profile
    /// carries no vault credential; `ready` when the runtime decrypted it; `unreadable` when it
    /// could not; `unavailable` while no approved runtime has reported yet. Older control planes
    /// omit it.
    #[contract(optional)]
    pub credential_status: Option<HarnessCredentialStatus>,
    #[contract(optional)]
    pub credential_detail: Option<Option<String>>,
    /// The account/credential this instance's allowance belongs to.
    #[contract(optional)]
    pub usage_key: Option<Option<String>>,
    pub usage: HarnessUsage,
}

#[crate::contract]
pub enum HarnessConfigCandidateKind {
    Dir,
    File,
}

/// A config location found on a machine that the user could import.
#[view]
pub struct HarnessConfigCandidate {
    pub harness_id: String,
    pub path: String,
    pub label: String,
    pub kind: HarnessConfigCandidateKind,
    pub files: i64,
    pub already_imported: bool,
}

/// An imported harness configuration, snapshotted at import time.
#[view]
pub struct HarnessProfile {
    pub id: String,
    pub harness_id: String,
    pub name: String,
    pub source_path: Option<String>,
    pub config_dir_env: Option<String>,
    pub file_count: i64,
    /// Values for this harness's settings fields.
    pub settings: Map<String, Value>,
    /// Metadata only, never ciphertext or a value.
    pub credentials: Vec<HarnessCredentialSummary>,
    /// Where this profile's credential stands across the fleet. `none` when no credential is
    /// attached; `ready` when at least one runtime decrypted it; `unreadable` when a runtime
    /// reported a failure; `unavailable` until an approved runtime has checked.
    #[contract(optional)]
    pub credential_status: Option<HarnessCredentialStatus>,
    #[contract(optional)]
    pub credential_detail: Option<Option<String>>,
    /// What kind of account this is and whether it is usable.
    #[contract(optional)]
    pub account: Option<crate::accounts::AccountState>,
    pub created_at: String,
}

/// A detected harness as the control plane presents it, with provenance.
#[view]
pub struct HarnessView {
    #[contract(flatten)]
    pub detected: DetectedHarness,
    /// Runtime that reported it; null when it is catalogue-only.
    pub runtime_id: Option<String>,
    /// Existing config locations on the reporting machines.
    pub config_candidates: Vec<HarnessConfigCandidate>,
    /// Configurations already imported for this harness.
    pub profiles: Vec<HarnessProfile>,
    /// The configured accounts a run can use, with usage where a machine reported it.
    pub instances: Vec<HarnessInstance>,
    /// Sign-ins and config folders that are not configured accounts; never offered for a run.
    #[contract(optional)]
    pub found: Option<Vec<HarnessInstance>>,
    /// Fields this harness accepts, common + specific.
    pub settings_fields: Vec<HarnessSettingField>,
    /// Sandbox runtime available on the machine that reported this harness.
    #[contract(optional)]
    pub sandbox: Option<Option<DetectedSandbox>>,
    /// The harness's declaration, so clients keep no copies of their own.
    #[contract(optional)]
    pub definition: Option<Option<HarnessDefinition>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_normalise_per_adapter() {
        assert_eq!(normalize_harness_model(Some("claude/sonnet"), Some("claude")).as_deref(), Some("sonnet"));
        assert_eq!(normalize_harness_model(Some("codex/harness-default"), None).as_deref(), Some("default"));
        assert_eq!(normalize_harness_model(Some("  "), Some("claude")), None);
        assert_eq!(normalize_harness_model(Some("claude/"), Some("claude")), None);
        assert_eq!(qualified_harness_model("codex", Some("default")), "codex/default");
        assert_eq!(qualified_harness_model("codex", None), "");
        assert!(!is_harness_default_model(Some("")));
    }
}
