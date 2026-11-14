//! Harness instances: a ready harness × the account it reads.
//! `harnessInstanceOptions`, `harnessInstanceKey` and `harnessInstanceLabel`
//! from `packages/contracts/src/harness-instances.ts`, plus `usageSummary`
//! (`HarnessUsage.tsx`). Every native surface labels an instance through
//! [`HarnessInstanceOption::label`].

use super::policy::HarnessPolicy;
use crate::api::{Harness, HarnessUsage, UsageWindow};

/// One account a run can use: a ready harness plus the imported config it
/// reads, or the machine's ambient config when `profile_id` is `None`.
#[derive(Debug, Clone)]
pub struct HarnessInstanceOption {
    /// `adapter` or `adapter:profileId`.
    pub key: String,
    pub adapter: String,
    pub profile_id: Option<String>,
    pub harness_id: String,
    pub harness_name: String,
    pub version: Option<String>,
    pub runtime_id: Option<String>,
    /// The signed-in account or the config's name.
    pub account: String,
    pub config_path: Option<String>,
    pub usage: Option<HarnessUsage>,
    /// The project assigns this account to the harness.
    pub project_account: bool,
}

impl HarnessInstanceOption {
    /// `harnessInstanceLabel`: "Claude Code · sjaak@kadima.tech".
    pub fn label(&self) -> String {
        format!("{} · {}", self.harness_name, self.account)
    }

    /// The label with its usage summary after an em dash, when reported.
    pub fn label_with_usage(&self) -> String {
        match self.usage.as_ref().map(usage_summary) {
            Some(summary) if !summary.is_empty() => format!("{} — {summary}", self.label()),
            _ => self.label(),
        }
    }

    /// "Claude Code v1.2 · runtime-1".
    pub fn harness_line(&self) -> String {
        let mut text = self.harness_name.clone();
        if let Some(version) = &self.version {
            text.push_str(&format!(" v{version}"));
        }
        if let Some(runtime) = &self.runtime_id {
            text.push_str(&format!(" · {runtime}"));
        }
        text
    }

    /// Where the account's credentials come from.
    pub fn identity(&self) -> &str {
        match (&self.profile_id, self.config_path.as_deref()) {
            (_, Some(path)) if !path.trim().is_empty() => path,
            (None, _) => "Uses the ambient sign-in",
            (Some(_), _) => "Imported config",
        }
    }

    /// The plan, or what the web says when usage is not reported.
    pub fn plan(&self) -> String {
        match self.usage.as_ref().and_then(HarnessUsage::plan_label) {
            Some(plan) => plan.to_owned(),
            None if self.profile_id.is_none() => "ambient configuration".to_owned(),
            None => "usage not reported".to_owned(),
        }
    }
}

pub fn harness_instance_key(adapter: &str, profile_id: Option<&str>) -> String {
    match profile_id {
        Some(id) if !id.is_empty() => format!("{adapter}:{id}"),
        _ => adapter.to_owned(),
    }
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
        let option = |profile_id: Option<&str>,
                      account: String,
                      instance: Option<&crate::api::HarnessInstance>,
                      project_account| HarnessInstanceOption {
            key: harness_instance_key(adapter, profile_id),
            adapter: adapter.to_owned(),
            profile_id: profile_id.map(str::to_owned),
            harness_id: harness.id.clone(),
            harness_name: harness.name.clone(),
            version: harness.version.clone(),
            runtime_id: instance
                .and_then(|i| i.runtime_id.clone())
                .or_else(|| harness.runtime_id.clone()),
            account,
            config_path: instance.and_then(|i| i.config_path.clone()),
            usage: instance.map(|i| i.usage.clone()),
            project_account,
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
                    instance,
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
                ambient,
                false,
            ));
        }
    }
    options
}

/// Every account of one harness, whatever the project allows: the choices
/// a project's Harnesses tab assigns from.
pub fn harness_accounts(harness: &Harness) -> Vec<HarnessInstanceOption> {
    harness_instance_options(std::slice::from_ref(harness), &HarnessPolicy::default())
}

/// The instance a run or turn used, labelled as every picker labels it.
pub fn find_instance(
    harnesses: &[Harness],
    adapter: &str,
    profile_id: Option<&str>,
) -> Option<HarnessInstanceOption> {
    let key = harness_instance_key(adapter, profile_id);
    harness_instance_options(harnesses, &HarnessPolicy::default())
        .into_iter()
        .find(|o| o.key == key)
}

/// "Claude Code · work" when the account is known, else the harness name,
/// else the adapter.
pub fn run_label(harnesses: &[Harness], adapter: &str, profile_id: Option<&str>) -> String {
    if let Some(option) = find_instance(harnesses, adapter, profile_id) {
        return option.label();
    }
    super::harness_for(harnesses, adapter)
        .map(|h| h.name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| adapter.to_owned())
}

fn short_label(window: &UsageWindow) -> String {
    let seconds = window.window_seconds;
    let key = window.key.as_str();
    if key == "five_hour" {
        return "5h".into();
    }
    if key == "primary" {
        return match seconds {
            None => "5h".into(),
            Some(s) if s >= 6. * 86400. => "wk".into(),
            Some(s) if s <= 6. * 3600. => format!("{}h", (s / 3600.).round().max(1.)),
            Some(_) => "now".into(),
        };
    }
    if key == "seven_day" || key == "secondary" {
        return "wk".into();
    }
    if key.contains("opus") {
        return "opus".into();
    }
    if key.contains("sonnet") {
        return "sonnet".into();
    }
    if key == "extra_usage" {
        return "extra".into();
    }
    if key == "credits" || key.starts_with("balance") {
        return "bal".into();
    }
    match seconds {
        Some(s) if s >= 6. * 86400. => "wk".into(),
        Some(s) if s <= 6. * 3600. => "5h".into(),
        _ => window
            .label
            .chars()
            .take(4)
            .collect::<String>()
            .to_lowercase(),
    }
}

fn number(value: f64) -> String {
    if value.fract() == 0.0 {
        return format!("{value}");
    }
    let text = format!("{value:.1}");
    text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

fn usage_value(window: &UsageWindow) -> String {
    let unit = window
        .unit
        .as_ref()
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    if window.unlimited {
        "unlimited".into()
    } else if let Some(used) = window.used_percent {
        format!("{}%", used.round())
    } else if let Some(remaining) = window.remaining {
        format!("{}{unit}", number(remaining))
    } else if let Some(limit) = window.limit {
        format!("{}{unit}", number(limit))
    } else {
        "—".into()
    }
}

/// `usageSummary`: the plan, then up to two meters.
pub fn usage_summary(usage: &HarnessUsage) -> String {
    usage
        .plan_label()
        .map(str::to_owned)
        .into_iter()
        .chain(
            usage
                .windows
                .iter()
                .take(2)
                .map(|w| format!("{} {}", short_label(w), usage_value(w))),
        )
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::api::{HarnessInstance, HarnessProfile};
    use serde_json::json;

    pub(crate) fn harness(id: &str, name: &str, adapter: &str) -> Harness {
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

    pub(crate) fn claude() -> Harness {
        let profile = |id: &str, name: &str| HarnessProfile {
            id: id.into(),
            name: name.into(),
            file_count: 3,
            credentials: Vec::new(),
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
        let rows: Vec<(String, String)> =
            options.iter().map(|o| (o.key.clone(), o.label())).collect();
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
        assert_eq!(
            options[0].label_with_usage(),
            "Claude Code · sjaak@kadima.tech — Claude Max"
        );
        assert_eq!(options[0].identity(), "~/.claude-work");
        assert_eq!(options[2].identity(), "Uses the ambient sign-in");
        assert_eq!(options[3].plan(), "ambient configuration");
        assert_eq!(options[1].plan(), "usage not reported");
        assert_eq!(options[0].harness_line(), "Claude Code v2.1.0 · rt_1");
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
        // The settings tab still offers every account, ambient included.
        let accounts: Vec<String> = harness_accounts(&claude())
            .into_iter()
            .map(|o| o.key)
            .collect();
        assert_eq!(accounts, ["claude:prof_work", "claude:prof_home", "claude"]);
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

    #[test]
    fn a_run_is_labelled_by_its_instance_then_its_harness() {
        let list = [claude()];
        assert_eq!(
            run_label(&list, "claude", Some("prof_work")),
            "Claude Code · sjaak@kadima.tech"
        );
        assert_eq!(
            run_label(&list, "claude", None),
            "Claude Code · me@example.com"
        );
        assert_eq!(run_label(&list, "claude", Some("gone")), "Claude Code");
        assert_eq!(run_label(&list, "codex", None), "codex");
    }

    #[test]
    fn usage_reads_plan_then_two_meters() {
        let window = |key: &str, used: Option<f64>, remaining: Option<f64>| UsageWindow {
            key: key.into(),
            label: key.into(),
            used_percent: used,
            remaining,
            unit: Some("credits".into()),
            ..Default::default()
        };
        let usage = HarnessUsage {
            plan: Some("Max".into()),
            windows: vec![
                window("five_hour", Some(41.6), None),
                window("seven_day", Some(12.), None),
                window("credits", None, Some(3.5)),
            ],
            ..Default::default()
        };
        assert_eq!(usage_summary(&usage), "Max · 5h 42% · wk 12%");
        let balance = HarnessUsage {
            windows: vec![
                window("credits", None, Some(3.0)),
                window("Monthly", None, None),
            ],
            ..Default::default()
        };
        assert_eq!(usage_summary(&balance), "bal 3 credits · mont —");
        assert_eq!(usage_summary(&HarnessUsage::default()), "");
    }
}
