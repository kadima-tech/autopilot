//! Which harnesses the online fleet can run, and whether a requested one can.
//! Port of `harnessAvailability` and the per-turn override path of
//! `resolveHarness` for the workstream surface, with its messages, from
//! `apps/api/src/domain/chat/harness-resolver.ts` and `chat/specs.ts`. The
//! rest of the resolver (fallbacks, inheritance, accounts, the planning and
//! design surfaces) stays there with the run starts and chat turns that use it.

use std::collections::{BTreeMap, HashSet};

use autopilot_contracts::harness::HarnessModelCatalog;
use autopilot_contracts::js;
use autopilot_contracts::views::{project_allows_harness, project_harness_model, ProjectHarnessPolicy};
use indexmap::IndexMap;
use serde_json::Value;

use crate::domain::model_selection::{catalog_for_adapter, catalogs_from_runtimes, validate_model_choice};
use crate::domain::runtime_capabilities::offered_capabilities;

/// The configured accounts of each harness (`accounts::configured`).
pub type HarnessAccounts = BTreeMap<String, Vec<String>>;

pub struct HarnessReport {
    pub status: String,
    pub detail: String,
    pub has_adapter: bool,
}

/// What the online fleet reported, most recently seen runtime first.
pub struct HarnessAvailability {
    /// Harnesses a run can use, with the runtime that drives each.
    pub ready: IndexMap<String, String>,
    pub without_account: HashSet<String>,
    /// Keyed by harness id and adapter id.
    pub reported: IndexMap<String, HarnessReport>,
    pub catalogs: IndexMap<String, HarnessModelCatalog>,
}

/// `runtimes` are `(name, capabilities)` of the online runtimes.
pub fn harness_availability(runtimes: &[(String, Value)], accounts: &HarnessAccounts) -> HarnessAvailability {
    let mut availability = HarnessAvailability {
        ready: IndexMap::new(),
        without_account: HashSet::new(),
        reported: IndexMap::new(),
        catalogs: catalogs_from_runtimes(&runtimes.iter().map(|(_, caps)| caps.clone()).collect::<Vec<_>>()),
    };
    for (name, capabilities) in runtimes {
        let caps = offered_capabilities(capabilities);
        if let Some(Value::Array(adapters)) = caps.get("adapters") {
            for adapter in adapters.iter().filter_map(Value::as_str).filter(|adapter| *adapter != "scripted") {
                if accounts.get(adapter).is_none_or(Vec::is_empty) {
                    availability.without_account.insert(adapter.to_string());
                } else if !availability.ready.contains_key(adapter) {
                    availability.ready.insert(adapter.to_string(), name.clone());
                }
            }
        }
        if let Some(Value::Array(harnesses)) = caps.get("harnesses") {
            for harness in harnesses {
                if !js::truthy(harness.get("id")) {
                    continue;
                }
                let field = |key: &str, fallback: &str| js::to_string(harness.get(key)).unwrap_or_else(|| fallback.to_string());
                let report = || HarnessReport { status: field("status", "missing"), detail: field("detail", ""), has_adapter: js::truthy(harness.get("adapter")) };
                availability.reported.insert(field("id", ""), report());
                if js::truthy(harness.get("adapter")) {
                    availability.reported.insert(field("adapter", ""), report());
                }
            }
        }
    }
    availability
}

/// Why nothing can run on a harness that has no configured account.
pub fn account_required(adapter: &str) -> String {
    format!("\"{adapter}\" has no account set up. Add one in Settings → Accounts, then try again.")
}

/// Why a chosen account cannot be used: it has no working stored credential.
pub fn account_not_configured(adapter: &str) -> String {
    format!(
        "The account chosen for \"{adapter}\" has no working stored credential, so it cannot be relied on. Finish setting it up in Settings → Accounts, or choose another account."
    )
}

fn override_unavailable(adapter: &str, policy: &ProjectHarnessPolicy, availability: &HarnessAvailability) -> String {
    if let Some(allowed) = policy.allowed_harnesses.as_ref().filter(|allowed| adapter != "scripted" && !allowed.iter().any(|a| a == adapter)) {
        return if allowed.is_empty() {
            format!("\"{adapter}\" is not assigned to this project; choose a harness in its Harnesses tab")
        } else {
            format!("\"{adapter}\" is not assigned to this project (allowed: {})", allowed.join(", "))
        };
    }
    let available: Vec<&str> = availability.ready.keys().map(String::as_str).collect();
    let suffix = if available.is_empty() { String::new() } else { format!(" (available: {})", available.join(", ")) };
    match availability.reported.get(adapter) {
        Some(seen) if seen.status == "broken" => format!("\"{adapter}\" is installed but unusable: {}", seen.detail),
        Some(seen) if seen.status == "ready" && !seen.has_adapter => {
            format!("\"{adapter}\" is detected on a runtime, but no adapter drives it yet{suffix}")
        }
        _ => format!("\"{adapter}\" is not installed on any online runtime{suffix}"),
    }
}

fn model_invalid(requested: bool, error: &str) -> String {
    let source = if requested { "The requested model" } else { "The model saved for this project" };
    format!("{source} cannot be used: {error}. Choose a supported model in the harness settings.")
}

/// A workstream turn that names its harness: it runs there or is refused,
/// never routed elsewhere. `Ok` is the adapter it runs on.
pub fn resolve_workstream_override(
    policy: &ProjectHarnessPolicy,
    adapter: &str,
    model: Option<&str>,
    availability: &HarnessAvailability,
) -> Result<String, String> {
    if adapter == "scripted" {
        return Ok(adapter.to_string());
    }
    let candidate = availability.ready.contains_key(adapter) && project_allows_harness(policy, adapter);
    if !candidate && availability.without_account.contains(adapter) && project_allows_harness(policy, adapter) {
        return Err(account_required(adapter));
    }
    if !candidate {
        return Err(override_unavailable(adapter, policy, availability));
    }
    let catalog = catalog_for_adapter(&availability.catalogs, adapter);
    let requested = model.filter(|model| !js::trim(model).is_empty());
    let saved = if requested.is_some() { None } else { project_harness_model(policy, adapter) };
    validate_model_choice(adapter, Some(requested.or(saved.as_deref()).unwrap_or_default()), &catalog)
        .map_err(|error| model_invalid(requested.is_some(), &error))?;
    Ok(adapter.to_string())
}
