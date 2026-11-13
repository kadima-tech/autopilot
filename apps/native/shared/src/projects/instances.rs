//! The accounts a task can run on: `harnessInstanceOptions`,
//! `harnessInstanceKey` and `harnessInstanceLabel` from
//! `packages/contracts/src/harness-instances.ts`, with
//! `projectAllowsHarness` / `projectHarnessAccount`.

use super::harness::HarnessPolicy;
use crate::api::{Harness, HarnessUsage};

impl HarnessPolicy {
    /// `projectAllowsHarness`: the scripted adapter is always allowed.
    pub fn allows_harness(&self, adapter: &str) -> bool {
        adapter == "scripted"
            || self
                .allowed
                .as_ref()
                .is_none_or(|allowed| allowed.iter().any(|a| a == adapter))
    }

    /// `projectHarnessAccount`: the profile id this project pins for an adapter.
    pub fn account(&self, adapter: &str) -> Option<&str> {
        self.accounts.get(adapter).map(String::as_str)
    }
}

/// One account a task can run on: a ready harness plus the imported config
/// it reads, or the machine's ambient config when `profile_id` is `None`.
#[derive(Debug, Clone)]
pub struct HarnessInstanceOption {
    /// `adapter` or `adapter:profileId`.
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
    match profile_id {
        Some(id) if !id.is_empty() => format!("{adapter}:{id}"),
        _ => adapter.to_owned(),
    }
}

/// "Claude Code · sjaak@kadima.tech".
pub fn harness_instance_label(option: &HarnessInstanceOption) -> String {
    format!("{} · {}", option.harness_name, option.account)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// Harness by harness, in the harnesses' order: imported configs (the
/// project's assigned one first), then the ambient config. A harness the
/// project pins an account for has no ambient option, since the server would
/// apply the pinned account anyway. Harnesses that are not ready or that the
/// project does not allow are left out.
pub fn harness_instance_options(
    harnesses: &[Harness],
    policy: &HarnessPolicy,
) -> Vec<HarnessInstanceOption> {
    let mut options = Vec::new();
    for harness in harnesses {
        let Some(adapter) = non_empty(harness.adapter.as_deref()) else {
            continue;
        };
        if harness.status != "ready" || !policy.allows_harness(adapter) {
            continue;
        }
        let pinned = policy.account(adapter);
        let option = |profile_id: Option<&str>, account: String, usage, project_account| {
            HarnessInstanceOption {
                key: harness_instance_key(adapter, profile_id),
                adapter: adapter.to_owned(),
                profile_id: profile_id.map(str::to_owned),
                harness_name: harness.name.clone(),
                version: harness.version.clone(),
                account,
                usage,
                project_account,
            }
        };

        let mut imported: Vec<HarnessInstanceOption> = harness
            .profiles
            .iter()
            .map(|profile| {
                let instance = harness
                    .instances
                    .iter()
                    .find(|row| row.profile_id.as_deref() == Some(profile.id.as_str()));
                option(
                    Some(&profile.id),
                    non_empty(instance.and_then(|i| i.account.as_deref()))
                        .map_or_else(|| profile.name.clone(), str::to_owned),
                    instance.map(|i| i.usage.clone()),
                    pinned == Some(profile.id.as_str()),
                )
            })
            .collect();
        imported.sort_by_key(|o| !o.project_account);
        options.extend(imported);

        if pinned.is_none() {
            let ambient = harness.instances.iter().find(|row| {
                non_empty(row.config_path.as_deref()).is_none()
                    && non_empty(row.profile_id.as_deref()).is_none()
            });
            options.push(option(
                None,
                non_empty(ambient.and_then(|i| i.account.as_deref()))
                    .unwrap_or("ambient config")
                    .to_owned(),
                ambient.map(|i| i.usage.clone()),
                false,
            ));
        }
    }
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{HarnessInstance, HarnessProfile};
    use serde_json::json;

    fn harness(id: &str, name: &str, adapter: &str) -> Harness {
        Harness {
            id: id.into(),
            name: name.into(),
            installed: true,
            status: "ready".into(),
            version: Some("2.1.0".into()),
            adapter: Some(adapter.into()),
            runtime_id: Some("rt_1".into()),
            ..Default::default()
        }
    }

    fn usage() -> HarnessUsage {
        HarnessUsage {
            status: "ok".into(),
            subscription: Some("max".into()),
            plan: Some("Claude Max".into()),
            ..Default::default()
        }
    }

    fn claude() -> Harness {
        let profile = |id: &str, name: &str| HarnessProfile {
            id: id.into(),
            name: name.into(),
            file_count: 3,
        };
        Harness {
            profiles: vec![profile("prof_work", "work"), profile("prof_home", "home")],
            instances: vec![
                HarnessInstance {
                    id: "i1".into(),
                    harness_id: "claude".into(),
                    runtime_id: Some("rt_1".into()),
                    name: "work".into(),
                    account: Some("sjaak@kadima.tech".into()),
                    config_path: Some("~/.claude-work".into()),
                    profile_id: Some("prof_work".into()),
                    usage: usage(),
                },
                HarnessInstance {
                    id: "i0".into(),
                    harness_id: "claude".into(),
                    runtime_id: Some("rt_1".into()),
                    name: "ambient".into(),
                    account: Some("me@example.com".into()),
                    usage: usage(),
                    ..Default::default()
                },
            ],
            ..harness("claude", "Claude Code", "claude")
        }
    }

    fn policy(configuration: serde_json::Value) -> HarnessPolicy {
        HarnessPolicy::read(configuration.as_object().unwrap())
    }

    #[test]
    fn each_imported_config_and_the_ambient_config_is_an_option() {
        let options = harness_instance_options(
            &[claude(), harness("codex", "Codex", "codex")],
            &policy(json!({})),
        );
        let rows: Vec<(String, String)> = options
            .iter()
            .map(|o| (o.key.clone(), harness_instance_label(o)))
            .collect();
        let expected = [
            ("claude:prof_work", "Claude Code · sjaak@kadima.tech"),
            ("claude:prof_home", "Claude Code · home"),
            ("claude", "Claude Code · me@example.com"),
            ("codex", "Codex · ambient config"),
        ];
        assert_eq!(
            rows,
            expected.map(|(k, l)| (k.to_owned(), l.to_owned())).to_vec()
        );
        assert_eq!(
            options[0].usage.as_ref().and_then(|u| u.plan.as_deref()),
            Some("Claude Max")
        );
    }

    #[test]
    fn a_projects_assigned_account_comes_first_and_replaces_the_ambient_option() {
        let policy = policy(json!({
            "allowedHarnesses": ["claude"],
            "harnessAccounts": {"claude": "prof_home"},
        }));
        let options =
            harness_instance_options(&[claude(), harness("codex", "Codex", "codex")], &policy);
        let keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["claude:prof_home", "claude:prof_work"]);
        assert!(options[0].project_account);
    }

    #[test]
    fn harnesses_that_are_not_ready_are_left_out() {
        let missing = Harness {
            status: "missing".into(),
            ..harness("claude", "Claude Code", "claude")
        };
        assert!(harness_instance_options(&[missing], &policy(json!({}))).is_empty());
    }

    #[test]
    fn the_key_names_the_profile_when_there_is_one() {
        assert_eq!(harness_instance_key("claude", Some("p1")), "claude:p1");
        assert_eq!(harness_instance_key("claude", None), "claude");
        assert_eq!(harness_instance_key("claude", Some("")), "claude");
    }
}
