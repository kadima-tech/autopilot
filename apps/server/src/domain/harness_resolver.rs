//! Which harnesses the online fleet can run, and which one a turn gets. Port
//! of `harnessAvailability`, `resolveHarness` for a fresh workstream turn and
//! for the planning and design surfaces, `resolveHarnessAccount`,
//! `checkHarnessAccess` and `openShellAvailable`, with each surface's
//! messages, from `apps/plugin-host/src/domain/chat/harness-resolver.ts` and
//! `chat/specs.ts`. Inherited follow-ups stay there with the workstream
//! turns that use them.

use std::collections::{BTreeMap, HashSet};

use autopilot_contracts::harness::{HarnessModelCatalog, HarnessModelStatus, HARNESS_DEFAULT_MODEL};
use autopilot_contracts::js;
use autopilot_contracts::views::{project_allows_harness, project_harness_account, project_harness_model, ProjectHarnessPolicy};
use indexmap::IndexMap;
use serde_json::{Map, Value};
use sqlx::PgPool;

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

/// A workstream turn that names its harness: it runs there or, with the
/// project's harness fallback on, on another allowed harness. `Ok` is the
/// adapter it runs on.
pub fn resolve_workstream_override(
    policy: &ProjectHarnessPolicy,
    adapter: &str,
    model: Option<&str>,
    availability: &HarnessAvailability,
) -> Result<String, String> {
    resolve_workstream_harness(policy, Some(adapter), model, availability, &[]).map(|resolved| resolved.adapter)
}

/// Where a resolved harness came from; its wording is the run's routing reason.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HarnessSource {
    Override,
    ScriptedOverride,
    ProjectDefault,
    Fallback,
    ScriptedFallback,
}

/// Where the model came from. `Default` is the only one a router may replace.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModelSource {
    Request,
    Saved,
    Default,
}

pub struct HarnessResolution {
    pub adapter: String,
    pub model: String,
    pub reason: String,
    pub model_source: ModelSource,
    pub catalog: Option<HarnessModelCatalog>,
    /// Set when the chosen harness could not run and the project's harness
    /// fallback picked this one: which harness was skipped and why, in words
    /// the run and the user see.
    pub fell_back: Option<String>,
}

/// What a fallback says: the harness it ran on, and why the chosen one was
/// skipped. Never silent: every surface records and shows this sentence.
pub fn harness_fallback_note(ran_on: &str, why: &str) -> String {
    format!("Fell back to \"{ran_on}\": {}.", why.trim().trim_end_matches('.'))
}

/// A chosen harness was unavailable and nothing else could take the work.
fn no_fallback_available(why: &str) -> String {
    format!("{}. No other allowed harness is available to fall back to.", why.trim().trim_end_matches('.'))
}

/// `defaultModelFor`: the harness's reported default, else its first live model, else the explicit default.
pub fn default_model_for(adapter: &str, catalog: &HarnessModelCatalog) -> String {
    if adapter == "scripted" {
        return "scripted/deterministic".into();
    }
    if catalog.status == HarnessModelStatus::Ok && !catalog.models.is_empty() {
        let chosen = &catalog.models.iter().find(|model| model.default == Some(true)).unwrap_or(&catalog.models[0]).id;
        return if chosen.starts_with(&format!("{adapter}/")) { chosen.clone() } else { format!("{adapter}/{chosen}") };
    }
    format!("{adapter}/{HARNESS_DEFAULT_MODEL}")
}

fn workstream_reason(source: HarnessSource, runtime_name: &str, policy: &ProjectHarnessPolicy) -> String {
    match source {
        HarnessSource::Override => format!("requested adapter, detected on {runtime_name}"),
        HarnessSource::ScriptedOverride => "explicitly requested adapter".into(),
        HarnessSource::ProjectDefault => format!("project default harness, detected on {runtime_name}"),
        HarnessSource::ScriptedFallback => "no harness detected; using scripted adapter".into(),
        HarnessSource::Fallback => {
            let kind = if policy.allowed_harnesses.is_none() { "detected" } else { "allowed" };
            format!("auto-routed to {kind} harness on {runtime_name}")
        }
    }
}

fn none_available(policy: &ProjectHarnessPolicy) -> String {
    match policy.allowed_harnesses.as_ref().filter(|allowed| !allowed.is_empty()) {
        Some(allowed) => format!("None of this project's assigned harnesses ({}) is available on an online runtime", allowed.join(", ")),
        None => "This project has no harness assigned; choose one in its Harnesses tab before creating a task".into(),
    }
}

/// Why a named harness cannot run now: not allowed, not online or without an
/// account. `None` when it can.
fn unavailable_reason(adapter: &str, policy: &ProjectHarnessPolicy, availability: &HarnessAvailability) -> Option<String> {
    if availability.ready.contains_key(adapter) && project_allows_harness(policy, adapter) {
        return None;
    }
    if availability.without_account.contains(adapter) && project_allows_harness(policy, adapter) {
        return Some(account_required(adapter));
    }
    Some(override_unavailable(adapter, policy, availability))
}

/// The harness that takes the work without a usable choice: the project
/// default when it is online and allowed, else the first of `fallback_order`
/// that is, else any allowed one. `candidates` are the allowed, ready ones.
fn automatic_choice<'a, T>(policy: &ProjectHarnessPolicy, fallback_order: &[String], candidates: &'a [T], adapter_of: impl Fn(&T) -> &str) -> Option<(&'a T, bool)> {
    let find = |adapter: &str| candidates.iter().find(|candidate| adapter_of(candidate) == adapter);
    let preferred = policy.default_harness.as_deref().filter(|preferred| *preferred != "scripted" && project_allows_harness(policy, preferred));
    if let Some(candidate) = preferred.and_then(find) {
        return Some((candidate, true));
    }
    fallback_order.iter().find_map(|adapter| find(adapter)).or_else(|| candidates.first()).map(|candidate| (candidate, false))
}

/// `resolveHarness` for a fresh workstream turn: the requested harness (it
/// runs there; when it cannot, the project's harness fallback routes it as
/// below with the reason kept, or it is refused with fallback off), else the
/// project default when it is online, else the first of `fallback_order`
/// that is, else any; the scripted double only for a project that restricts
/// nothing and asked for no harness.
pub fn resolve_workstream_harness(
    policy: &ProjectHarnessPolicy,
    adapter: Option<&str>,
    model: Option<&str>,
    availability: &HarnessAvailability,
    fallback_order: &[String],
) -> Result<HarnessResolution, String> {
    let candidates: Vec<(&String, &String)> = availability.ready.iter().filter(|(adapter, _)| project_allows_harness(policy, adapter)).collect();
    let requested = model.filter(|model| !js::trim(model).is_empty());
    let pick = |(adapter, runtime_name): (&String, &String), source: HarnessSource, requested: Option<&str>| -> Result<HarnessResolution, String> {
        let catalog = catalog_for_adapter(&availability.catalogs, adapter);
        let saved = if requested.is_some() { None } else { project_harness_model(policy, adapter) };
        let chosen = validate_model_choice(adapter, Some(requested.or(saved.as_deref()).unwrap_or_default()), &catalog)
            .map_err(|error| model_invalid(requested.is_some(), &error))?;
        let model_source = match (requested, &saved) {
            (Some(_), _) => ModelSource::Request,
            (None, Some(_)) => ModelSource::Saved,
            (None, None) => ModelSource::Default,
        };
        Ok(HarnessResolution {
            adapter: adapter.clone(),
            model: chosen.unwrap_or_else(|| default_model_for(adapter, &catalog)),
            reason: workstream_reason(source, runtime_name, policy),
            model_source,
            catalog: Some(catalog),
            fell_back: None,
        })
    };
    let automatic = || automatic_choice(policy, fallback_order, &candidates, |(adapter, _)| adapter.as_str());

    if let Some(adapter) = adapter.filter(|adapter| !adapter.is_empty()) {
        if adapter == "scripted" {
            return Ok(HarnessResolution {
                adapter: adapter.to_string(),
                model: model.unwrap_or("scripted/deterministic").to_string(),
                reason: workstream_reason(HarnessSource::ScriptedOverride, "", policy),
                model_source: if model.is_some_and(|model| !model.is_empty()) { ModelSource::Request } else { ModelSource::Default },
                catalog: None,
                fell_back: None,
            });
        }
        let Some(why) = unavailable_reason(adapter, policy, availability) else {
            let candidate = candidates.iter().find(|(candidate, _)| candidate.as_str() == adapter).copied().expect("an available harness is a candidate");
            return pick(candidate, HarnessSource::Override, requested);
        };
        if !policy.harness_fallback {
            return Err(why);
        }
        // The requested model and account belong to the skipped harness; the
        // one that runs uses its own saved model, else its default.
        let Some((candidate, _)) = automatic() else { return Err(no_fallback_available(&why)) };
        let mut resolved = pick(*candidate, HarnessSource::Fallback, None)?;
        let note = harness_fallback_note(&resolved.adapter, &why);
        resolved.reason = format!("{note} {}", resolved.reason);
        resolved.fell_back = Some(note);
        return Ok(resolved);
    }

    if let Some((candidate, preferred)) = automatic() {
        return pick(*candidate, if preferred { HarnessSource::ProjectDefault } else { HarnessSource::Fallback }, requested);
    }
    if policy.allowed_harnesses.is_none() {
        return Ok(HarnessResolution {
            adapter: "scripted".into(),
            model: "scripted/deterministic".into(),
            reason: workstream_reason(HarnessSource::ScriptedFallback, "", policy),
            model_source: ModelSource::Default,
            catalog: None,
            fell_back: None,
        });
    }
    Err(none_available(policy))
}

/// A harness profile as the account checks read it (`profilePayload`'s harness and settings).
struct ProfileLike {
    harness_id: String,
    settings: Map<String, Value>,
}

async fn load_profile(db: &PgPool, profile_id: &str) -> sqlx::Result<Option<ProfileLike>> {
    let row: Option<(String, Option<Value>)> =
        sqlx::query_as("select harness_id, settings from harness_profiles where id = $1").bind(profile_id).fetch_optional(db).await?;
    Ok(row.map(|(harness_id, settings)| ProfileLike {
        harness_id,
        settings: settings.map(|settings| crate::db::stored_json(&settings)).and_then(|settings| settings.as_object().cloned()).unwrap_or_default(),
    }))
}

pub struct HarnessAccount {
    pub profile_id: Option<String>,
    pub sandbox_requested: bool,
}

/// What a surface says when its account check refuses (the account half of `HarnessMessages`).
pub struct AccessMessages {
    pub not_allowed: fn(&str) -> String,
    pub account_missing: fn(&str, bool) -> String,
    pub account_mismatch: fn(&str, &str, bool) -> String,
    /// Refuses an account that asks for an OpenShell sandbox; `None` allows it.
    pub open_shell_refused: Option<&'static str>,
}

pub const WORKSTREAM_ACCESS: AccessMessages = AccessMessages {
    not_allowed: |adapter| {
        format!("\"{adapter}\" is no longer assigned to this project. Assign it in the project's Harnesses tab, or send a follow-up to run on an assigned harness.")
    },
    account_missing: |adapter, explicit| {
        if explicit {
            "Unknown harness profile".into()
        } else {
            format!("The account this project assigns to \"{adapter}\" no longer exists. Choose another account in the project's Harnesses tab.")
        }
    },
    account_mismatch: |adapter, harness, explicit| {
        if explicit {
            format!("Profile belongs to \"{harness}\" but this task routes to \"{adapter}\"")
        } else {
            format!("The account this project assigns to \"{adapter}\" belongs to \"{harness}\". Update the project's Harnesses tab.")
        }
    },
    open_shell_refused: None,
};

const DESIGN_ACCOUNT_ERROR: &str = "The project's design harness account is missing or belongs to another harness.";

pub const DESIGN_ACCESS: AccessMessages = AccessMessages {
    not_allowed: |_| "This design harness is no longer allowed by the project.".into(),
    account_missing: |_, _| DESIGN_ACCOUNT_ERROR.into(),
    account_mismatch: |_, _, _| DESIGN_ACCOUNT_ERROR.into(),
    open_shell_refused: Some("Design stages require a native harness account. Choose a native account in project Harnesses settings."),
};

/// `resolveHarnessAccount` for the workstream surface: an explicit profile,
/// then the project's account for the harness, then its first configured one.
pub async fn resolve_harness_account(
    db: &PgPool,
    adapter: &str,
    explicit_profile_id: Option<&str>,
    project_profile_id: Option<&str>,
    accounts: &HarnessAccounts,
) -> sqlx::Result<Result<HarnessAccount, String>> {
    resolve_harness_account_for(&WORKSTREAM_ACCESS, db, adapter, explicit_profile_id, project_profile_id, accounts).await
}

/// `resolveHarnessAccount` with a surface's messages.
pub async fn resolve_harness_account_for(
    messages: &AccessMessages,
    db: &PgPool,
    adapter: &str,
    explicit_profile_id: Option<&str>,
    project_profile_id: Option<&str>,
    accounts: &HarnessAccounts,
) -> sqlx::Result<Result<HarnessAccount, String>> {
    let explicit_profile_id = explicit_profile_id.filter(|id| !id.is_empty());
    let explicit = explicit_profile_id.is_some();
    let configured = accounts.get(adapter).map(Vec::as_slice).unwrap_or_default();
    let profile_id =
        explicit_profile_id.or(project_profile_id.filter(|id| !id.is_empty())).map(str::to_string).or_else(|| configured.first().cloned());
    let Some(profile_id) = profile_id else {
        if adapter == "scripted" {
            return Ok(Ok(HarnessAccount { profile_id: None, sandbox_requested: false }));
        }
        return Ok(Err(account_required(adapter)));
    };
    let Some(profile) = load_profile(db, &profile_id).await? else {
        return Ok(Err((messages.account_missing)(adapter, explicit)));
    };
    if profile.harness_id != adapter {
        return Ok(Err((messages.account_mismatch)(adapter, &profile.harness_id, explicit)));
    }
    if adapter != "scripted" && !configured.contains(&profile_id) {
        return Ok(Err(account_not_configured(adapter)));
    }
    let openshell = profile.settings.get("openshell");
    let sandbox_requested = openshell == Some(&Value::Bool(true)) || js::to_string(openshell).as_deref() == Some("true");
    if let (true, Some(refused)) = (sandbox_requested, messages.open_shell_refused) {
        return Ok(Err(refused.into()));
    }
    Ok(Ok(HarnessAccount { profile_id: Some(profile_id), sandbox_requested }))
}

/// `checkHarnessAccess` for the workstream surface: the project still allows
/// the harness and the account still exists, belongs to it and is configured.
pub async fn check_harness_access(
    db: &PgPool,
    policy: &ProjectHarnessPolicy,
    adapter: &str,
    profile_id: Option<&str>,
    accounts: &HarnessAccounts,
) -> sqlx::Result<Result<HarnessAccount, String>> {
    check_harness_access_for(&WORKSTREAM_ACCESS, db, policy, adapter, profile_id, accounts).await
}

/// `checkHarnessAccess` with a surface's messages.
pub async fn check_harness_access_for(
    messages: &AccessMessages,
    db: &PgPool,
    policy: &ProjectHarnessPolicy,
    adapter: &str,
    profile_id: Option<&str>,
    accounts: &HarnessAccounts,
) -> sqlx::Result<Result<HarnessAccount, String>> {
    if !project_allows_harness(policy, adapter) {
        return Ok(Err((messages.not_allowed)(adapter)));
    }
    let explicit = profile_id.is_some() && profile_id != project_harness_account(policy, adapter);
    if explicit {
        resolve_harness_account_for(messages, db, adapter, profile_id, None, accounts).await
    } else {
        resolve_harness_account_for(messages, db, adapter, None, profile_id, accounts).await
    }
}

/* The planning surface (`HARNESS_SPECS.planning`): PM, breakout and canvas turns. */

const PLANNING_ACCOUNT_ERROR: &str = "The project's PM harness account is missing or belongs to another harness. Update the project's Harnesses settings.";

pub const PLANNING_ACCESS: AccessMessages = AccessMessages {
    not_allowed: |_| "The queued PM harness is no longer allowed by this project.".into(),
    account_missing: |_, _| PLANNING_ACCOUNT_ERROR.into(),
    account_mismatch: |_, _, _| PLANNING_ACCOUNT_ERROR.into(),
    open_shell_refused: Some(
        "PM conversations currently require a native harness account; the selected account requires OpenShell. Choose a native account in the project's Harnesses settings.",
    ),
};

/// What a planning turn asks for: a per-turn harness and model, and the PM settings' own pin.
pub struct PlanningHarnessRequest<'a> {
    pub adapter: Option<&'a str>,
    pub model: Option<&'a str>,
    pub surface_adapter: Option<&'a str>,
    pub surface_model: Option<&'a str>,
}

/// The harness and model a planning turn runs on.
#[derive(Debug, PartialEq)]
pub struct PlanningResolution {
    pub adapter: String,
    pub model: String,
    /// Set when the chosen or pinned PM harness could not run and the
    /// project's harness fallback picked this one ([`harness_fallback_note`]).
    pub fell_back: Option<String>,
}

/// `resolveHarness` with the planning spec: the per-turn harness, else the
/// PM settings' pin, else the project default, else the fallback order;
/// never the scripted double. A chosen or pinned harness that cannot run is
/// refused, or with the project's harness fallback on, routed like an
/// unpinned turn with the reason kept.
pub fn resolve_planning_harness(
    policy: &ProjectHarnessPolicy,
    request: &PlanningHarnessRequest<'_>,
    availability: &HarnessAvailability,
    fallback_order: &[String],
) -> Result<PlanningResolution, String> {
    let candidates: Vec<&String> = availability.ready.keys().filter(|adapter| project_allows_harness(policy, adapter)).collect();
    let find = |adapter: &str| candidates.iter().find(|candidate| candidate.as_str() == adapter).map(|adapter| adapter.to_string());
    let requested = request.model.filter(|model| !js::trim(model).is_empty());
    let pick = |adapter: String, requested: Option<&str>, surface_model: Option<&str>| -> Result<PlanningResolution, String> {
        let catalog = catalog_for_adapter(&availability.catalogs, &adapter);
        let saved = match requested {
            Some(_) => None,
            None => match surface_model.filter(|model| !model.is_empty()) {
                Some(model) if request.surface_adapter.is_none_or(|pinned| pinned.is_empty() || pinned == adapter) => Some(model.to_string()),
                _ => project_harness_model(policy, &adapter),
            },
        };
        let chosen = validate_model_choice(&adapter, Some(requested.or(saved.as_deref()).unwrap_or_default()), &catalog).map_err(|error| match requested {
            Some(_) => format!("The chosen PM model cannot be used: {error}"),
            None => format!("The model saved for this project's PM harness is no longer supported: {error}. Update it in Project manager settings."),
        })?;
        let model = chosen.unwrap_or_else(|| default_model_for(&adapter, &catalog));
        Ok(PlanningResolution { adapter, model, fell_back: None })
    };
    let automatic = || automatic_choice(policy, fallback_order, &candidates, |adapter| adapter.as_str()).map(|(adapter, _)| adapter.to_string());
    // A chosen harness that cannot run: refused, or routed elsewhere with the
    // reason kept. Its model belongs to it, so the fallback uses its own.
    let unavailable = |why: String| -> Result<PlanningResolution, String> {
        if !policy.harness_fallback {
            return Err(why);
        }
        let Some(adapter) = automatic() else { return Err(no_fallback_available(&why)) };
        let mut resolved = pick(adapter, None, None)?;
        resolved.fell_back = Some(harness_fallback_note(&resolved.adapter, &why));
        Ok(resolved)
    };
    if let Some(adapter) = request.adapter.filter(|adapter| !adapter.is_empty()) {
        return match find(adapter) {
            Some(candidate) => pick(candidate, requested, request.surface_model),
            None if availability.without_account.contains(adapter) && project_allows_harness(policy, adapter) => unavailable(account_required(adapter)),
            None => unavailable(format!("The chosen PM harness ({adapter}) is not available on an online runtime or is not allowed by this project.")),
        };
    }
    if let Some(pinned) = request.surface_adapter.filter(|adapter| !adapter.is_empty()) {
        return match find(pinned) {
            Some(candidate) => pick(candidate, requested, request.surface_model),
            None if availability.without_account.contains(pinned) => unavailable(account_required(pinned)),
            None => unavailable(format!("The configured PM harness ({pinned}) is not available on an online runtime.")),
        };
    }
    match automatic() {
        Some(candidate) => pick(candidate, requested, request.surface_model),
        None => Err("No supported PM harness is available. Connect a runtime and allow a harness in the project's Harnesses settings.".into()),
    }
}

/// `checkHarnessAccess` with the planning spec: the account a planning turn
/// runs on (`None` only for the scripted double) and its `profilePayload`.
pub async fn check_planning_access(
    db: &PgPool,
    policy: &ProjectHarnessPolicy,
    adapter: &str,
    profile_id: Option<&str>,
    accounts: &HarnessAccounts,
) -> sqlx::Result<Result<(Option<String>, Option<Value>), String>> {
    let account = match check_harness_access_for(&PLANNING_ACCESS, db, policy, adapter, profile_id, accounts).await? {
        Ok(account) => account,
        Err(error) => return Ok(Err(error)),
    };
    let profile = match &account.profile_id {
        Some(id) => crate::domain::harness_profiles::profile_payload(db, id).await?,
        None => None,
    };
    Ok(Ok((account.profile_id, profile)))
}

/* The design surface (`HARNESS_SPECS.design`): its candidates are the harnesses qualified for the review's mode and pack. */

/// A harness qualified for a design stage, with an account configured.
pub struct DesignCandidate {
    pub adapter: String,
    pub name: String,
    pub catalog: HarnessModelCatalog,
}

pub struct DesignResolution {
    pub adapter: String,
    /// `None` leaves the model to the harness.
    pub model: Option<String>,
    pub reason: String,
}

/// What a design stage asks for and the labels its reasons use.
pub struct DesignHarnessRequest<'a> {
    pub adapter: Option<&'a str>,
    pub model: Option<&'a str>,
    pub stage_label: &'a str,
    pub mode_label: &'a str,
}

/// `resolveHarness` with the design spec: the per-turn harness, else the
/// project default, else the fallback order over the qualified candidates.
pub fn resolve_design_harness(
    policy: &ProjectHarnessPolicy,
    request: &DesignHarnessRequest<'_>,
    candidates: &[DesignCandidate],
    fallback_order: &[String],
) -> Result<DesignResolution, String> {
    let find = |adapter: &str| candidates.iter().find(|candidate| candidate.adapter == adapter);
    let requested = request.model.filter(|model| !js::trim(model).is_empty());
    let pick = |candidate: &DesignCandidate, source: &str| -> Result<DesignResolution, String> {
        let saved = match requested {
            Some(_) => None,
            None => project_harness_model(policy, &candidate.adapter),
        };
        let model = validate_model_choice(&candidate.adapter, Some(requested.or(saved.as_deref()).unwrap_or_default()), &candidate.catalog).map_err(|error| match requested {
            Some(_) => error,
            None => format!("The model saved for this project cannot be used for design: {error}"),
        })?;
        let (name, mode) = (&candidate.name, request.mode_label);
        let reason = match source {
            "override" => format!("User override: {name} chosen for {} ({mode}).", request.stage_label),
            "project-default" => format!("Project default harness {name} is qualified for {mode}."),
            _ => format!("Auto-selected {name}: first qualified harness for {mode}."),
        };
        Ok(DesignResolution { adapter: candidate.adapter.clone(), model, reason })
    };
    if let Some(adapter) = request.adapter.filter(|adapter| !adapter.is_empty()) {
        return match find(adapter) {
            Some(candidate) => pick(candidate, "override"),
            None if candidates.is_empty() => Err(format!("\"{adapter}\" cannot be used: no harness is qualified for this review.")),
            None => Err(format!(
                "\"{adapter}\" is not a qualified design harness; choose one of: {}. A harness qualifies when an online, approved computer has it installed (Settings → Computers) and the project allows it.",
                candidates.iter().map(|candidate| candidate.adapter.as_str()).collect::<Vec<_>>().join(", ")
            )),
        };
    }
    match automatic_choice(policy, fallback_order, candidates, |candidate| candidate.adapter.as_str()) {
        Some((candidate, true)) => pick(candidate, "project-default"),
        Some((candidate, false)) => pick(candidate, "fallback"),
        None => Err("No harness is qualified for this design review.".into()),
    }
}

/// `queuedWithoutAccount`: a run queued without an account cannot take another's at lease time.
pub fn queued_without_account(adapter: &str) -> String {
    format!("This run was queued without an account for \"{adapter}\". Send it again to run on a configured account.")
}

pub const OPENSHELL_UNAVAILABLE: &str = "This profile requests an OpenShell sandbox, but no online runtime reports a usable OpenShell gateway. Install it from the harness panel's OpenShell row (or run NVIDIA's installer and confirm `openshell status` succeeds), or turn the setting off.";

/// `openShellAvailable`: some online runtime reports a ready gateway.
pub fn open_shell_available(capabilities: &[Value]) -> bool {
    capabilities.iter().any(|caps| crate::db::stored_json(caps).pointer("/sandbox/status").and_then(Value::as_str) == Some("ready"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn policy(allowed: Option<Vec<&str>>, default: Option<&str>) -> ProjectHarnessPolicy {
        ProjectHarnessPolicy {
            allowed_harnesses: allowed.map(|list| list.into_iter().map(str::to_string).collect()),
            default_harness: default.map(str::to_string),
            harness_accounts: IndexMap::new(),
            harness_models: IndexMap::new(),
            auto_route_models: true,
            harness_fallback: true,
        }
    }

    fn no_fallback(mut policy: ProjectHarnessPolicy) -> ProjectHarnessPolicy {
        policy.harness_fallback = false;
        policy
    }

    fn fleet() -> HarnessAvailability {
        crate::plugins::register_builtin_harnesses();
        let accounts: HarnessAccounts = [("claude".to_string(), vec!["prof_a".to_string()]), ("codex".to_string(), vec!["prof_b".to_string()])].into();
        harness_availability(
            &[(
                "box".into(),
                json!({ "adapters": ["claude", "codex", "opencode"], "harnesses": [
                    { "id": "claude", "adapter": "claude", "status": "ready", "models": { "status": "ok", "models": ["sonnet", { "id": "opus", "default": true }] } }
                ] }),
            )],
            &accounts,
        )
    }

    #[test]
    fn a_fresh_turn_falls_back_through_the_order_then_the_scripted_double() {
        let fleet = fleet();
        let order = vec!["codex".to_string(), "claude".to_string()];
        let picked = resolve_workstream_harness(&policy(None, None), None, None, &fleet, &order).unwrap();
        assert_eq!((picked.adapter.as_str(), picked.model.as_str()), ("codex", "codex/default"));
        assert_eq!(picked.reason, "auto-routed to detected harness on box");
        let default = resolve_workstream_harness(&policy(None, Some("claude")), None, None, &fleet, &order).unwrap();
        assert_eq!((default.model.as_str(), default.reason.as_str()), ("claude/opus", "project default harness, detected on box"));
        let none = harness_availability(&[], &HarnessAccounts::new());
        assert_eq!(resolve_workstream_harness(&policy(None, None), None, None, &none, &order).ok().unwrap().adapter, "scripted");
        assert_eq!(
            resolve_workstream_harness(&policy(Some(vec!["claude"]), None), None, None, &none, &order).err().unwrap(),
            "None of this project's assigned harnesses (claude) is available on an online runtime"
        );
        assert_eq!(
            resolve_workstream_harness(
                &no_fallback(policy(None, None)),
                Some("opencode"),
                None,
                &fleet,
                &order
            )
            .err()
            .unwrap(),
            account_required("opencode")
        );
        let scripted =
            resolve_workstream_harness(&policy(None, None), Some("scripted"), None, &fleet, &order)
                .ok()
                .unwrap();
        assert_eq!(
            (scripted.model.as_str(), scripted.model_source),
            ("scripted/deterministic", ModelSource::Default)
        );
    }

    #[test]
    fn an_unavailable_worker_harness_falls_back_with_the_reason_when_the_project_allows_it() {
        let fleet = fleet();
        let order = vec!["codex".to_string(), "claude".to_string()];
        // Not assigned to the project.
        let unassigned = resolve_workstream_harness(
            &policy(Some(vec!["claude", "codex"]), Some("claude")),
            Some("dsh"),
            None,
            &fleet,
            &order,
        )
        .unwrap();
        assert_eq!(unassigned.adapter, "claude");
        let note = unassigned.fell_back.as_deref().unwrap();
        assert!(note.starts_with("Fell back to \"claude\": "), "{note}");
        assert!(note.contains("dsh"), "{note}");
        assert!(unassigned.reason.contains(note));
        // No account on the chosen harness; the requested model is not carried over.
        let accountless = resolve_workstream_harness(
            &policy(None, None),
            Some("opencode"),
            Some("opencode/x"),
            &fleet,
            &order,
        )
        .unwrap();
        assert_eq!(accountless.adapter, "codex");
        assert_eq!(accountless.model, "codex/default");
        assert!(accountless.fell_back.is_some());
    }

    #[test]
    fn with_fallback_off_or_nothing_to_fall_back_to_the_run_is_refused() {
        let fleet = fleet();
        let order = vec!["codex".to_string()];
        let off = resolve_workstream_harness(
            &no_fallback(policy(Some(vec!["claude"]), None)),
            Some("dsh"),
            None,
            &fleet,
            &order,
        )
        .err()
        .unwrap();
        assert!(off.contains("dsh"), "{off}");
        assert!(!off.contains("fall back"), "{off}");
        let none = harness_availability(&[], &HarnessAccounts::new());
        let alone = resolve_workstream_harness(
            &policy(Some(vec!["claude"]), None),
            Some("claude"),
            None,
            &none,
            &order,
        )
        .err()
        .unwrap();
        assert!(
            alone.contains("No other allowed harness is available to fall back to"),
            "{alone}"
        );
    }

    #[test]
    fn an_available_explicit_choice_is_respected_and_not_marked_as_a_fallback() {
        let fleet = fleet();
        let order = vec!["codex".to_string()];
        let explicit = resolve_workstream_harness(
            &policy(None, Some("codex")),
            Some("claude"),
            None,
            &fleet,
            &order,
        )
        .unwrap();
        assert_eq!(explicit.adapter, "claude");
        assert!(explicit.fell_back.is_none());
    }

    #[test]
    fn a_planning_turn_on_an_unavailable_pm_harness_falls_back_or_is_refused() {
        let fleet = fleet();
        let order = vec!["claude".to_string()];
        let pinned = PlanningHarnessRequest {
            adapter: None,
            model: None,
            surface_adapter: Some("dsh"),
            surface_model: Some("dsh/x"),
        };
        let resolved =
            resolve_planning_harness(&policy(None, None), &pinned, &fleet, &order).unwrap();
        assert_eq!(resolved.adapter, "claude");
        assert_ne!(resolved.model, "dsh/x");
        let note = resolved.fell_back.unwrap();
        assert!(note.contains("configured PM harness (dsh)"), "{note}");
        let refused =
            resolve_planning_harness(&no_fallback(policy(None, None)), &pinned, &fleet, &order)
                .unwrap_err();
        assert_eq!(
            refused,
            "The configured PM harness (dsh) is not available on an online runtime."
        );
        let none = harness_availability(&[], &HarnessAccounts::new());
        assert!(
            resolve_planning_harness(&policy(None, None), &pinned, &none, &order)
                .unwrap_err()
                .contains("No other allowed harness")
        );
        let chosen = PlanningHarnessRequest {
            adapter: Some("codex"),
            model: None,
            surface_adapter: Some("dsh"),
            surface_model: None,
        };
        let explicit =
            resolve_planning_harness(&policy(None, None), &chosen, &fleet, &order).unwrap();
        assert_eq!(
            (explicit.adapter.as_str(), explicit.fell_back.is_none()),
            ("codex", true)
        );
    }

    #[test]
    fn openshell_needs_a_ready_gateway() {
        assert!(open_shell_available(&[json!({}), json!({ "sandbox": { "status": "ready" } })]));
        assert!(!open_shell_available(&[json!({ "sandbox": { "status": "missing" } })]));
    }
}
