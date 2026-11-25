//! Harness instances: a ready harness × the account it reads.
//! `harnessInstanceOptions`, `harnessInstanceKey` and `harnessInstanceLabel`
//! from `packages/contracts/src/harness-instances.ts`, plus `usageSummary`
//! (`HarnessUsage.tsx`). Every native surface labels an instance through
//! [`HarnessInstanceOption::label`].

use super::policy::HarnessPolicy;
use crate::api::{Harness, HarnessUsage, UsageWindow};
use crate::present::{relative_time, Tone};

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
    /// `none`, `ready`, `unreadable` or `unavailable` for the profile's vault credential.
    pub credential_status: Option<String>,
    /// The account/credential this allowance belongs to, shared across runtimes.
    pub usage_key: Option<String>,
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
        if self.credential_ready() {
            return "Profile credential (vault)";
        }
        match self.config_path.as_deref() {
            Some(path) if !path.trim().is_empty() => path,
            _ => "Credential stored with the account",
        }
    }

    /// Whether this account is ready from the profile's credential, not a login.
    pub fn credential_ready(&self) -> bool {
        self.credential_status.as_deref() == Some("ready")
    }

    /// The short readiness label for a picker/inspector row, if any.
    pub fn credential_note(&self) -> Option<&'static str> {
        match self.credential_status.as_deref() {
            Some("ready") => Some("credential ready"),
            Some("unreadable") => Some("credential cannot be decrypted"),
            Some("unavailable") => Some("credential not checked"),
            _ => None,
        }
    }

    /// The plan, or what the web says when usage is not reported.
    pub fn plan(&self) -> String {
        match self.usage.as_ref().and_then(HarnessUsage::plan_label) {
            Some(plan) => plan.to_owned(),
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

/// The accounts a run may use, harness by harness in the harnesses' order,
/// the project's assigned one first. Only configured accounts are listed
/// ([`HarnessProfile::is_configured`]): what a machine is merely signed in
/// to is not offered, because a run on it works on that machine at best.
/// Harnesses that are not ready or that the project does not allow are left
/// out, and so is one with no configured account.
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
                      credential_status: Option<String>,
                      usage_key: Option<String>,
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
            credential_status: instance
                .and_then(|i| i.credential_status.clone())
                .or(credential_status),
            usage_key: instance.and_then(|i| i.usage_key.clone()).or(usage_key),
            project_account,
        };

        let mut accounts: Vec<HarnessInstanceOption> = harness
            .profiles
            .iter()
            .filter(|profile| profile.is_configured())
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
                    profile.credential_status.clone(),
                    None,
                    pinned == Some(profile.id.as_str()),
                )
            })
            .collect();
        accounts.sort_by_key(|o| !o.project_account);
        options.extend(accounts);
    }
    options
}

/// A sign-in or config folder found on a computer that is not a configured
/// account: something to set up, never something to run on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundCandidate {
    pub harness_id: String,
    pub harness_name: String,
    /// The signed-in identity when the machine reported one, else its name.
    pub title: String,
    /// Where it is: the folder, or that it is the machine's own sign-in, and the runtime.
    pub detail: String,
}

/// What the computers have that no account covers yet, harness by harness.
/// Only harnesses that accept accounts are listed: there is nothing to set
/// up for the others.
pub fn found_candidates(harnesses: &[Harness]) -> Vec<FoundCandidate> {
    harnesses
        .iter()
        .filter(|harness| {
            harness
                .definition
                .as_ref()
                .is_some_and(|definition| !definition.credentials.is_empty())
        })
        .flat_map(|harness| {
            harness.found.iter().map(|found| {
                let place = non_empty(found.config_path.as_deref())
                    .map_or_else(|| "This computer's own sign-in".to_owned(), str::to_owned);
                let detail = match non_empty(found.runtime_id.as_deref()) {
                    Some(runtime) => format!("{place} · {runtime}"),
                    None => place,
                };
                FoundCandidate {
                    harness_id: harness.id.clone(),
                    harness_name: harness.name.clone(),
                    title: non_empty(found.account.as_deref())
                        .unwrap_or(found.name.as_str())
                        .to_owned(),
                    detail,
                }
            })
        })
        .collect()
}

/// Every account of one harness, whatever the project allows: the choices
/// a project's Harnesses tab assigns from.
pub fn harness_accounts(harness: &Harness) -> Vec<HarnessInstanceOption> {
    harness_instance_options(std::slice::from_ref(harness), &HarnessPolicy::default())
}

/// The labels a tight row (the composer's picker) gives `options`: the
/// harness alone, with the account only where the harness is offered on
/// more than one.
pub fn short_instance_labels(options: &[HarnessInstanceOption]) -> Vec<String> {
    options
        .iter()
        .map(|option| {
            let several = options
                .iter()
                .filter(|o| o.adapter == option.adapter)
                .count()
                > 1;
            if several {
                option.label()
            } else {
                option.harness_name.clone()
            }
        })
        .collect()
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

/// The short label a status bar or popover meter carries: `5h`, `wk`, or a
/// four-letter fallback.
pub fn window_short_label(window: &UsageWindow) -> String {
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
                .map(|w| format!("{} {}", window_short_label(w), usage_value(w))),
        )
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The compact allowance sentence for one instance: its plan and windows, or a
/// plain statement that it reported none. A plan without windows never reads
/// as if meters existed, and a detail says why nothing was reported.
pub fn allowance_summary(usage: &HarnessUsage) -> String {
    let summary = usage_summary(usage);
    if !summary.is_empty() {
        if usage.windows.is_empty() {
            return format!("{summary} · no usage windows reported");
        }
        return summary;
    }
    match non_empty(usage.detail.as_deref()) {
        Some(detail) => format!("usage not reported — {detail}"),
        None => "no usage reported".to_owned(),
    }
}

/// How one of an instance's windows is shown: a percentage bar, or a credit
/// balance when the provider meters money/credits instead of a percentage.
#[derive(Debug, Clone, PartialEq)]
pub struct AllowanceMeter {
    /// `5h`, `wk`, or the window's short label.
    pub label: String,
    /// `None` for a credit/balance window.
    pub percent: Option<f64>,
    /// `67%` for a percentage window, `$12.50 left` for a credit window.
    pub line: String,
    pub tone: Tone,
}

/// The tones a percentage window earns as it fills.
pub fn percent_tone(percent: f64) -> Tone {
    if percent >= 100. {
        Tone::Red
    } else if percent >= 80. {
        Tone::Amber
    } else {
        Tone::Green
    }
}

fn money(value: f64, unit: Option<&str>) -> String {
    match unit.map(str::trim).filter(|unit| !unit.is_empty()) {
        Some(unit) if unit.eq_ignore_ascii_case("usd") || unit == "$" => {
            format!("${value:.2}")
        }
        Some(unit) => format!("{} {unit}", number(value)),
        None => format!("{} credits", number(value)),
    }
}

/// A credit window's own wording: what is left, or the limit when that is all
/// the provider reports.
pub fn credit_line(window: &UsageWindow) -> Option<String> {
    if window.unlimited {
        return Some("unlimited".to_owned());
    }
    if let Some(remaining) = window.remaining {
        return Some(format!("{} left", money(remaining, window.unit.as_deref())));
    }
    window
        .limit
        .map(|limit| format!("limit {}", money(limit, window.unit.as_deref())))
}

/// Every window that carries a percentage or a balance, in the provider's
/// order. A plan alone has no meter.
pub fn allowance_meters(usage: &HarnessUsage) -> Vec<AllowanceMeter> {
    let meters = usage
        .windows
        .iter()
        .filter_map(|window| {
            if let Some(used) = window.used_percent {
                let percent = used.clamp(0., 100.);
                return Some(AllowanceMeter {
                    label: window_short_label(window),
                    percent: Some(percent),
                    line: format!("{}%", percent.round()),
                    tone: percent_tone(percent),
                });
            }
            credit_line(window).map(|line| AllowanceMeter {
                label: window_short_label(window),
                percent: None,
                line,
                tone: Tone::Faint,
            })
        })
        .collect::<Vec<_>>();
    // A reading that could not be refreshed is muted: it is never coloured as live.
    if usage.stale {
        return meters
            .into_iter()
            .map(|meter| AllowanceMeter {
                tone: Tone::Faint,
                ..meter
            })
            .collect();
    }
    meters
}

/// A reading that could not be refreshed, labelled with its age (`read 12m
/// ago`) so an older value never passes for a live one. `None` while live.
pub fn stale_label(usage: &HarnessUsage, now: i64) -> Option<String> {
    usage.stale.then(|| {
        match usage
            .fetched_at
            .as_deref()
            .map(|at| relative_time(at, now))
            .filter(|age| !age.is_empty())
        {
            Some(age) => format!("read {age}"),
            None => "last known reading".to_owned(),
        }
    })
}

/// The sentence a stale reading gets where there is room for one.
pub fn stale_sentence(usage: &HarnessUsage, now: i64) -> Option<String> {
    stale_label(usage, now)
        .map(|label| format!("Showing the last known reading ({label}) until a refresh succeeds."))
}

/// One account/credential's allowance, however many runtimes report it.
#[derive(Debug, Clone, PartialEq)]
pub struct SharedUsageGroup {
    /// `usage_key` from the control plane, or the local fallback that names the account.
    pub key: String,
    /// The account label the harness reports; the grouping key uses it.
    pub account: String,
    /// The title the user set for this account, for display. Never the email
    /// the harness reports.
    pub title: String,
    pub usage: HarnessUsage,
    /// Runtimes that reported this same account/credential.
    pub runtimes: Vec<String>,
    pub credential_ready: bool,
    pub credential_status: Option<String>,
    /// The first config directory behind this account, for a login hint.
    pub config_path: Option<String>,
    /// A local sign-in is still missing and no credential covers it.
    pub needs_sign_in: bool,
}

impl SharedUsageGroup {
    /// One row can stand for several workers on the same provider window.
    pub fn shared(&self) -> bool {
        self.runtimes.len() > 1
    }

    /// "Shared by 3 runtimes" or "One runtime".
    pub fn runtime_note(&self) -> String {
        match self.runtimes.len() {
            0 => "No runtime reported".to_owned(),
            1 => self.runtimes[0].clone(),
            count => format!("Shared by {count} runtimes"),
        }
    }

    /// The plan followed by up to two meters, the same wording as a picker row.
    pub fn summary(&self) -> String {
        usage_summary(&self.usage)
    }

    /// One compact line: the harness and account, then this instance's own
    /// plan and windows. Never empty, so an instance that reported nothing is
    /// still listed.
    pub fn allowance_line(&self, harness: &Harness) -> String {
        format!(
            "{} · {} — {}",
            harness.name,
            self.title,
            allowance_summary(&self.usage)
        )
    }

    /// Extra state appended to the line when it matters at a glance. Sharing
    /// is shown as a small badge beside the line, not repeated here.
    pub fn allowance_note(&self, now: i64) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        parts.extend(stale_label(&self.usage, now));
        if self.needs_sign_in {
            parts.push("sign-in needed".to_owned());
        }
        if self.credential_status.as_deref() == Some("unreadable") {
            parts.push("cannot decrypt".to_owned());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

fn instance_usage_key(instance: &crate::api::HarnessInstance) -> String {
    if let Some(key) = non_empty(instance.usage_key.as_deref()) {
        return key.to_owned();
    }
    if let Some(account) = non_empty(instance.account.as_deref()) {
        return format!("account:{}:{}", instance.harness_id, account.to_lowercase());
    }
    if let Some(path) = non_empty(instance.config_path.as_deref()) {
        return format!("config:{}:{}", instance.harness_id, path.to_lowercase());
    }
    format!(
        "runtime:{}",
        instance.runtime_id.as_deref().unwrap_or("unknown")
    )
}

fn merge_window(left: &mut UsageWindow, right: &UsageWindow) {
    left.used_percent = match (left.used_percent, right.used_percent) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    left.remaining = match (left.remaining, right.remaining) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    left.limit = left.limit.or(right.limit);
    left.resets_at = left.resets_at.clone().or_else(|| right.resets_at.clone());
    left.window_seconds = left.window_seconds.or(right.window_seconds);
    left.unit = left.unit.clone().or_else(|| right.unit.clone());
    left.unlimited |= right.unlimited;
}

fn merge_usage(left: &HarnessUsage, right: &HarnessUsage) -> HarnessUsage {
    // Another runtime's live reading of the same account is the truth; an
    // older stale one must neither mark it stale nor mix its numbers in.
    let live = |usage: &HarnessUsage| usage.status == "ok" && !usage.stale;
    if live(left) && right.stale {
        return left.clone();
    }
    if live(right) && left.stale {
        return right.clone();
    }
    let mut merged = left.clone();
    merged.status = if left.status == "ok" || right.status == "ok" {
        "ok".into()
    } else if left.status == "error" || right.status == "error" {
        "error".into()
    } else {
        "unavailable".into()
    };
    merged.stale &= right.stale;
    if merged.plan.is_none() {
        merged.plan = right.plan.clone();
    }
    if merged.subscription.is_none() {
        merged.subscription = right.subscription.clone();
    }
    if merged.detail.is_none() {
        merged.detail = right.detail.clone();
    }
    // The newest reading's time; ISO times in one format order as text.
    merged.fetched_at = left.fetched_at.clone().max(right.fetched_at.clone());
    for window in &right.windows {
        match merged
            .windows
            .iter_mut()
            .find(|existing| existing.key == window.key)
        {
            Some(existing) => merge_window(existing, window),
            None => merged.windows.push(window.clone()),
        }
    }
    merged
}

/// One shared allowance window per account/credential, not one per runtime.
///
/// The control plane supplies `usage_key` (a credential id when the profile has
/// a vault credential, otherwise the signed-in account). Two workers using the
/// same key therefore render one row and one meter, which is what the provider
/// actually meters.
pub fn shared_usage_groups(harness: &Harness) -> Vec<SharedUsageGroup> {
    let mut groups: Vec<SharedUsageGroup> = Vec::new();
    for instance in &harness.instances {
        let key = instance_usage_key(instance);
        let account = non_empty(instance.account.as_deref())
            .map(str::to_owned)
            .unwrap_or_else(|| instance.name.clone());
        let title = non_empty(Some(instance.name.as_str()))
            .map(str::to_owned)
            .unwrap_or_else(|| account.clone());
        let ready = instance.credential_status.as_deref() == Some("ready");
        if let Some(group) = groups.iter_mut().find(|group| group.key == key) {
            group.usage = merge_usage(&group.usage, &instance.usage);
            group.credential_ready |= ready;
            group.needs_sign_in |= instance.usage.needs_sign_in() && !ready;
            if group.config_path.is_none() {
                group.config_path = instance.config_path.clone();
            }
            if group.credential_status.as_deref() != Some("ready") {
                group.credential_status = group
                    .credential_status
                    .clone()
                    .or_else(|| instance.credential_status.clone());
            }
            let runtime = instance
                .runtime_id
                .clone()
                .unwrap_or_else(|| "unknown".into());
            if !group.runtimes.contains(&runtime) {
                group.runtimes.push(runtime);
            }
            continue;
        }
        groups.push(SharedUsageGroup {
            key,
            account,
            title,
            usage: instance.usage.clone(),
            runtimes: vec![instance
                .runtime_id
                .clone()
                .unwrap_or_else(|| "unknown".into())],
            credential_ready: ready,
            credential_status: instance.credential_status.clone(),
            config_path: instance.config_path.clone(),
            needs_sign_in: instance.usage.needs_sign_in() && !ready,
        });
    }
    groups.sort_by(|left, right| {
        left.account
            .cmp(&right.account)
            .then_with(|| left.key.cmp(&right.key))
    });
    groups
}

/// The shared group the active account's allowance belongs to: the profile's
/// own instance when it is known, otherwise the harness's first account. The
/// status bar shows this one group; the inspector lists every group.
pub fn active_usage_group(harness: &Harness, profile_id: Option<&str>) -> Option<SharedUsageGroup> {
    let groups = shared_usage_groups(harness);
    let instance = match profile_id {
        Some(profile_id) => harness
            .instances
            .iter()
            .find(|instance| instance.profile_id.as_deref() == Some(profile_id)),
        // The ambient config is the instance without a profile.
        None => harness
            .instances
            .iter()
            .find(|instance| instance.profile_id.is_none()),
    };
    if let Some(instance) = instance {
        let key = instance_usage_key(instance);
        if let Some(group) = groups.iter().find(|group| group.key == key) {
            return Some(group.clone());
        }
    }
    groups.into_iter().next()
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

    /// A configured account: a profile with a working stored credential.
    pub(crate) fn account(id: &str, name: &str) -> HarnessProfile {
        HarnessProfile {
            id: id.into(),
            name: name.into(),
            file_count: 3,
            account: Some(crate::api::AccountState {
                kind: "vault".into(),
                status: "ready".into(),
            }),
            ..Default::default()
        }
    }

    /// Two configured accounts, one with usage a machine reported, beside
    /// the machine's own sign-in, which is only a candidate.
    pub(crate) fn claude() -> Harness {
        Harness {
            profiles: vec![account("prof_work", "work"), account("prof_home", "home")],
            instances: vec![HarnessInstance {
                id: "i1".into(),
                harness_id: "claude".into(),
                runtime_id: Some("rt_1".into()),
                name: "work".into(),
                account: Some("sjaak@kadima.tech".into()),
                config_path: Some("~/.claude-work".into()),
                profile_id: Some("prof_work".into()),
                usage: usage(),
                ..Default::default()
            }],
            found: vec![HarnessInstance {
                id: "i0".into(),
                harness_id: "claude".into(),
                runtime_id: Some("rt_1".into()),
                name: "Default".into(),
                account: Some("me@example.com".into()),
                usage: usage(),
                ..Default::default()
            }],
            ..harness("claude", "Claude Code", "claude")
        }
    }

    fn policy(configuration: serde_json::Value) -> HarnessPolicy {
        HarnessPolicy::read(configuration.as_object().unwrap())
    }

    #[test]
    fn short_labels_name_the_account_only_where_a_harness_has_several() {
        let harnesses = [
            claude(),
            Harness {
                profiles: vec![account("prof_codex", "team")],
                ..harness("codex", "Codex", "codex")
            },
        ];
        let options = harness_instance_options(&harnesses, &HarnessPolicy::default());
        assert_eq!(
            short_instance_labels(&options),
            [
                "Claude Code · sjaak@kadima.tech",
                "Claude Code · home",
                "Codex"
            ]
        );
        assert_eq!(short_instance_labels(&options[..1]), ["Claude Code"]);
    }

    #[test]
    fn only_configured_accounts_are_options() {
        // Codex is ready on a machine but has no account, so it offers nothing.
        let imported = HarnessProfile {
            account: Some(crate::api::AccountState {
                kind: "local".into(),
                status: "ready".into(),
            }),
            ..account("prof_imported", "imported")
        };
        let mut with_import = claude();
        with_import.profiles.push(imported);
        let options = harness_instance_options(
            &[with_import, harness("codex", "Codex", "codex")],
            &policy(json!({})),
        );
        let rows: Vec<(String, String)> =
            options.iter().map(|o| (o.key.clone(), o.label())).collect();
        let expected = [
            ("claude:prof_work", "Claude Code · sjaak@kadima.tech"),
            ("claude:prof_home", "Claude Code · home"),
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
        assert_eq!(options[1].identity(), "Credential stored with the account");
        assert_eq!(options[1].plan(), "usage not reported");
        assert_eq!(options[0].harness_line(), "Claude Code v2.1.0 · rt_1");
    }

    #[test]
    fn an_account_that_needs_attention_is_not_offered() {
        let state = |kind: &str, status: &str| HarnessProfile {
            account: Some(crate::api::AccountState {
                kind: kind.into(),
                status: status.into(),
            }),
            ..account("p", "p")
        };
        assert!(state("broker", "ready").is_configured());
        assert!(!state("broker", "needs_reconnect").is_configured());
        assert!(!state("vault", "no_credential").is_configured());
        assert!(!state("local", "ready").is_configured());
        let unknown = HarnessProfile {
            account: None,
            ..account("p", "p")
        };
        assert!(
            !unknown.is_configured(),
            "an older server says nothing, so nothing is offered"
        );
    }

    #[test]
    fn a_projects_assigned_account_comes_first() {
        let policy = policy(json!({
            "allowedHarnesses": ["claude"],
            "harnessAccounts": {"claude": "prof_home"},
        }));
        let options =
            harness_instance_options(&[claude(), harness("codex", "Codex", "codex")], &policy);
        let keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["claude:prof_home", "claude:prof_work"]);
        assert!(options[0].project_account);
        // The settings tab offers every account in its own order.
        let accounts: Vec<String> = harness_accounts(&claude())
            .into_iter()
            .map(|o| o.key)
            .collect();
        assert_eq!(accounts, ["claude:prof_work", "claude:prof_home"]);
    }

    #[test]
    fn what_a_computer_has_is_listed_as_a_candidate_for_harnesses_that_take_accounts() {
        let takes_accounts = |mut harness: Harness| {
            harness.definition = Some(
                serde_json::from_value(json!({
                    "id": harness.id,
                    "name": harness.name,
                    "credentials": [{ "id": "token", "label": "Token", "billing": "credits", "storage": "vault" }],
                }))
                .expect("a definition"),
            );
            harness
        };
        let mut found_folder = claude();
        found_folder.found.push(HarnessInstance {
            name: "personal".into(),
            config_path: Some("~/.claude-personal".into()),
            ..Default::default()
        });
        // The same sign-ins on a harness with no way to add an account are not offered for setup.
        let no_methods = Harness {
            found: found_folder.found.clone(),
            ..harness("dsh", "DSH", "dsh")
        };
        let rows: Vec<(String, String)> =
            found_candidates(&[takes_accounts(found_folder), no_methods])
                .into_iter()
                .map(|candidate| (candidate.title, candidate.detail))
                .collect();
        assert_eq!(
            rows,
            [
                (
                    "me@example.com".to_owned(),
                    "This computer's own sign-in · rt_1".to_owned()
                ),
                ("personal".to_owned(), "~/.claude-personal".to_owned()),
            ]
        );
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
        // A run from before accounts were required names only its harness.
        assert_eq!(run_label(&list, "claude", None), "Claude Code");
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

    #[test]
    fn an_instance_that_reports_nothing_still_says_so() {
        assert_eq!(
            allowance_summary(&HarnessUsage::default()),
            "no usage reported"
        );
        let with_detail = HarnessUsage {
            status: "error".into(),
            detail: Some("sign in again".into()),
            ..Default::default()
        };
        assert_eq!(
            allowance_summary(&with_detail),
            "usage not reported — sign in again"
        );
        let plan_only = HarnessUsage {
            plan: Some("Claude Max".into()),
            ..Default::default()
        };
        assert_eq!(
            allowance_summary(&plan_only),
            "Claude Max · no usage windows reported"
        );
        let windows = HarnessUsage {
            plan: Some("Claude Max".into()),
            windows: vec![UsageWindow {
                key: "five_hour".into(),
                label: "5-hour window".into(),
                used_percent: Some(42.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(allowance_summary(&windows), "Claude Max · 5h 42%");
    }

    #[test]
    fn one_line_names_the_harness_account_plan_and_note() {
        let mut harness = claude();
        harness.instances[0].usage = HarnessUsage {
            plan: Some("Claude Max".into()),
            windows: vec![UsageWindow {
                key: "five_hour".into(),
                label: "5-hour window".into(),
                used_percent: Some(42.0),
                ..Default::default()
            }],
            ..Default::default()
        };
        let group = shared_usage_groups(&harness).remove(0);
        assert_eq!(
            group.allowance_line(&harness),
            "Claude Code · work — Claude Max · 5h 42%"
        );
        assert_eq!(group.title, "work");
        assert!(!group.allowance_line(&harness).contains('@'));
        let now = crate::present::parse_iso_seconds("2026-11-21T10:12:00Z").unwrap();
        assert_eq!(group.allowance_note(now), None);

        harness.instances[0].usage.stale = true;
        harness.instances[0].usage.detail = Some("last refresh failed".into());
        let stale = shared_usage_groups(&harness).remove(0);
        assert_eq!(
            stale.allowance_note(now).as_deref(),
            Some("last known reading")
        );
        harness.instances[0].usage.fetched_at = Some("2026-11-21T10:00:00Z".into());
        let aged = shared_usage_groups(&harness).remove(0);
        assert_eq!(aged.allowance_note(now).as_deref(), Some("read 12m ago"));
        assert!(!stale
            .allowance_line(&harness)
            .contains("last refresh failed"));
    }

    #[test]
    fn a_stale_reading_carries_its_age_and_is_never_coloured_as_live() {
        let now = crate::present::parse_iso_seconds("2026-11-21T10:12:00Z").unwrap();
        let mut usage = HarnessUsage {
            status: "ok".into(),
            fetched_at: Some("2026-11-21T10:00:00Z".into()),
            windows: vec![UsageWindow {
                key: "five_hour".into(),
                label: "5-hour window".into(),
                used_percent: Some(100.),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(stale_label(&usage, now), None);
        assert_eq!(allowance_meters(&usage)[0].tone, Tone::Red);

        usage.stale = true;
        assert_eq!(stale_label(&usage, now).as_deref(), Some("read 12m ago"));
        assert_eq!(
            stale_sentence(&usage, now).as_deref(),
            Some("Showing the last known reading (read 12m ago) until a refresh succeeds.")
        );
        assert_eq!(allowance_meters(&usage)[0].tone, Tone::Faint);
        assert_eq!(allowance_meters(&usage)[0].line, "100%");
    }

    #[test]
    fn a_fresh_report_of_an_account_outranks_a_stale_one_from_another_runtime() {
        let fresh = HarnessUsage {
            status: "ok".into(),
            fetched_at: Some("2026-11-21T10:10:00Z".into()),
            ..Default::default()
        };
        let stale = HarnessUsage {
            status: "ok".into(),
            stale: true,
            fetched_at: Some("2026-11-21T09:00:00Z".into()),
            ..Default::default()
        };
        for merged in [merge_usage(&fresh, &stale), merge_usage(&stale, &fresh)] {
            assert!(!merged.stale);
            assert_eq!(merged.fetched_at.as_deref(), Some("2026-11-21T10:10:00Z"));
        }
        assert!(merge_usage(&stale, &stale).stale);
    }

    #[test]
    fn allowance_meters_are_percentage_bars_or_credit_balances() {
        let window = |key: &str, used: Option<f64>, remaining: Option<f64>, unit: Option<&str>| {
            UsageWindow {
                key: key.into(),
                label: key.into(),
                used_percent: used,
                remaining,
                unit: unit.map(str::to_owned),
                ..Default::default()
            }
        };
        let usage = HarnessUsage {
            windows: vec![
                window("five_hour", Some(42.), None, None),
                window("seven_day", Some(85.), None, None),
                window("credits", None, Some(12.5), Some("USD")),
                window("credits", None, Some(3.), Some("credits")),
            ],
            ..Default::default()
        };
        let meters = allowance_meters(&usage);
        assert_eq!(meters[0].label, "5h");
        assert_eq!(meters[0].percent, Some(42.));
        assert_eq!(meters[0].line, "42%");
        assert_eq!(meters[0].tone, Tone::Green);
        assert_eq!(meters[1].label, "wk");
        assert_eq!(meters[1].tone, Tone::Amber);
        assert_eq!(meters[2].percent, None);
        assert_eq!(meters[2].line, "$12.50 left");
        assert_eq!(meters[3].line, "3 credits left");
        assert_eq!(percent_tone(100.), Tone::Red);
    }

    #[test]
    fn the_active_account_picks_its_own_shared_group() {
        let mut harness = claude();
        harness.instances.push(HarnessInstance {
            id: "i2".into(),
            name: "home".into(),
            account: Some("home@kadima.tech".into()),
            profile_id: Some("prof_home".into()),
            usage_key: Some("credential:prof_home".into()),
            usage: HarnessUsage {
                plan: Some("Claude Pro".into()),
                ..Default::default()
            },
            ..harness.instances[0].clone()
        });
        let work = active_usage_group(&harness, Some("prof_work")).unwrap();
        assert_eq!(work.account, "sjaak@kadima.tech");
        let home = active_usage_group(&harness, Some("prof_home")).unwrap();
        assert_eq!(home.account, "home@kadima.tech");
        // An unknown profile falls back to a reported account rather than
        // hiding the compact summary.
        let fallback = active_usage_group(&harness, Some("gone")).unwrap();
        assert_eq!(fallback.account, "home@kadima.tech");
        assert!(active_usage_group(&Harness::default(), None).is_none());
    }

    #[test]
    fn usage_is_one_shared_window_per_account_or_credential() {
        let window = |key: &str, used: f64| UsageWindow {
            key: key.into(),
            label: key.into(),
            used_percent: Some(used),
            window_seconds: Some(18000.),
            ..Default::default()
        };
        let mut harness = claude();
        harness.instances[0].usage_key = Some("credential:prof_work".into());
        harness.instances[0].credential_status = Some("ready".into());
        harness.instances[0].usage = HarnessUsage {
            plan: Some("Claude Max".into()),
            windows: vec![window("five_hour", 41.)],
            ..Default::default()
        };
        // The same account as a second runtime reports it.
        let second = HarnessInstance {
            id: "i2".into(),
            ..harness.instances[0].clone()
        };
        harness.instances.push(second);
        harness.instances[1].usage_key = Some("credential:prof_work".into());
        harness.instances[1].credential_status = Some("ready".into());
        harness.instances[1].runtime_id = Some("rt_2".into());
        harness.instances[1].usage = HarnessUsage {
            plan: Some("Claude Max".into()),
            windows: vec![window("five_hour", 67.)],
            ..Default::default()
        };
        let groups = shared_usage_groups(&harness);
        assert_eq!(
            groups.len(),
            1,
            "two runtimes on one credential are one account"
        );
        assert_eq!(groups[0].runtimes.len(), 2);
        assert_eq!(groups[0].runtime_note(), "Shared by 2 runtimes");
        assert_eq!(
            groups[0].usage.windows[0].used_percent,
            Some(67.),
            "the worst reading wins"
        );
        assert!(groups[0].credential_ready);
        assert_eq!(groups[0].summary(), "Claude Max · 5h 67%");
    }

    #[test]
    fn a_credential_ready_account_is_not_an_ambient_login() {
        let mut harness = claude();
        harness.instances[0].credential_status = Some("ready".into());
        harness.instances[0].config_path = None;
        let options = harness_instance_options(&[harness], &policy(json!({})));
        let work = options
            .iter()
            .find(|o| o.profile_id.as_deref() == Some("prof_work"))
            .unwrap();
        assert!(work.credential_ready());
        assert_eq!(work.identity(), "Profile credential (vault)");
        assert_eq!(work.credential_note(), Some("credential ready"));
    }
}
