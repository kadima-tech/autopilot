//! The accounts a task can run on (`harness-instances.ts`).

use crate::harness::{HarnessStatus, HarnessUsage, HarnessView};
use crate::view;
use crate::views::{project_allows_harness, project_harness_account, ProjectHarnessPolicy};

/// A ready harness plus the imported config it reads, or the ambient config
/// when `profile_id` is `None`.
#[view]
pub struct HarnessInstanceOption {
    /// Stable select value: `adapter` or `adapter:profileId`.
    pub key: String,
    pub adapter: String,
    pub profile_id: Option<String>,
    pub harness_name: String,
    pub version: Option<String>,
    /// The signed-in account or the config's name.
    pub account: String,
    pub usage: Option<HarnessUsage>,
    /// The project assigns this account to the harness.
    pub project_account: bool,
}

pub fn harness_instance_key(adapter: &str, profile_id: Option<&str>) -> String {
    match profile_id.filter(|id| !id.is_empty()) {
        Some(id) => format!("{adapter}:{id}"),
        None => adapter.to_string(),
    }
}

/// "Claude Code · sjaak@kadima.tech".
pub fn harness_instance_label(option: &HarnessInstanceOption) -> String {
    format!("{} · {}", option.harness_name, option.account)
}

/// The accounts a project's task may run on, harness by harness: imported
/// configs (the project's assigned one first), then the ambient config unless
/// the project pins an account.
pub fn harness_instance_options(harnesses: &[HarnessView], policy: &ProjectHarnessPolicy) -> Vec<HarnessInstanceOption> {
    let mut options = Vec::new();
    for harness in harnesses {
        let detected = &harness.detected;
        let Some(adapter) = detected.adapter.as_deref().map(crate::js::trim).filter(|adapter| !adapter.is_empty()) else { continue };
        if detected.status != HarnessStatus::Ready || !project_allows_harness(policy, adapter) {
            continue;
        }
        let pinned = project_harness_account(policy, adapter);
        let option = |profile_id: Option<String>, account: String, usage: Option<HarnessUsage>, project_account: bool| HarnessInstanceOption {
            key: harness_instance_key(adapter, profile_id.as_deref()),
            adapter: adapter.to_string(),
            profile_id,
            harness_name: detected.name.clone(),
            version: detected.version.clone(),
            account,
            usage,
            project_account,
        };
        let account_of = |account: Option<&String>| account.map(|a| crate::js::trim(a).to_string()).filter(|a| !a.is_empty());
        let mut imported: Vec<HarnessInstanceOption> = harness
            .profiles
            .iter()
            .map(|profile| {
                let instance = harness.instances.iter().find(|row| row.profile_id.as_deref() == Some(profile.id.as_str()));
                option(
                    Some(profile.id.clone()),
                    account_of(instance.and_then(|row| row.account.as_ref())).unwrap_or_else(|| profile.name.clone()),
                    instance.map(|row| row.usage.clone()),
                    Some(profile.id.as_str()) == pinned,
                )
            })
            .collect();
        imported.sort_by_key(|option| !option.project_account);
        options.extend(imported);
        if pinned.is_none() {
            let ambient = harness
                .instances
                .iter()
                .find(|row| row.config_path.as_deref().is_none_or(str::is_empty) && row.profile_id.as_deref().is_none_or(str::is_empty));
            options.push(option(
                None,
                account_of(ambient.and_then(|row| row.account.as_ref())).unwrap_or_else(|| "ambient config".to_string()),
                ambient.map(|row| row.usage.clone()),
                false,
            ));
        }
    }
    options
}
