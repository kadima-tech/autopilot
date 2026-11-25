//! Presentation of recorded run usage and harness health.
//!
//! These are pure data-to-text rules so the status bar, the workstream header
//! and the tests agree about the wording. A missing number is never rendered
//! as zero: it is `—` in a compact line and an explicit absence beside it.

use crate::api::{Harness, HarnessUsage, RunUsage, UsageReport, UsageTotals};
use crate::harness::instances::{
    active_usage_group, allowance_meters, allowance_summary, stale_label, AllowanceMeter,
};
use crate::harness::is_harness_default_model;
use crate::present::{plural, Tone};

/// The three states the status bar distinguishes for a harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessHealth {
    Healthy,
    NeedsAttention,
    Unavailable,
}

impl HarnessHealth {
    pub fn label(self) -> &'static str {
        match self {
            HarnessHealth::Healthy => "healthy",
            HarnessHealth::NeedsAttention => "needs attention",
            HarnessHealth::Unavailable => "unavailable",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            HarnessHealth::Healthy => Tone::Green,
            HarnessHealth::NeedsAttention => Tone::Amber,
            HarnessHealth::Unavailable => Tone::Red,
        }
    }
}

/// The status bar's usage dot: stale or unmeasured runs warn; no runs is idle.
pub fn report_tone(report: &UsageReport, stale: bool) -> Tone {
    let measured = token_count(report.totals.input_tokens, report.totals.output_tokens).is_some()
        || report.totals.cost_usd.is_some();
    if stale {
        Tone::Amber
    } else if report.totals.runs == 0 {
        Tone::Faint
    } else if measured {
        Tone::Green
    } else {
        Tone::Amber
    }
}

/// An account's dot in the usage inspector, from its reported usage.
pub fn account_tone(usage: &HarnessUsage) -> Tone {
    if usage.needs_sign_in() || usage.stale {
        Tone::Amber
    } else if usage.status == "ok" {
        Tone::Green
    } else if usage.status == "error" {
        Tone::Red
    } else {
        Tone::Faint
    }
}

/// The harness the current context runs (or will run) with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveHarness {
    /// `None` is automatic routing.
    pub adapter: Option<String>,
    /// The account, when known; `Some(None)` is the ambient config.
    pub profile: Option<Option<String>>,
    pub model: Option<String>,
}

impl ActiveHarness {
    pub fn status(&self, harnesses: &[Harness]) -> HarnessStatusView {
        harness_status(
            harnesses,
            self.adapter.as_deref(),
            self.profile.as_ref().map(|p| p.as_deref()),
            self.model.as_deref(),
        )
    }

    /// The one instance whose allowance the compact bar shows: the active
    /// account's own plan and windows, or the harness's first account when the
    /// exact profile is unknown. `None` while routing is automatic. `now` is
    /// unix seconds, for the age of a reading that could not be refreshed.
    pub fn allowance(&self, harnesses: &[Harness], now: i64) -> Option<ActiveAllowance> {
        let adapter = self.adapter.as_deref().map(str::trim)?;
        if adapter.is_empty() {
            return None;
        }
        let harness = harnesses.iter().find(|harness| {
            harness.installed
                && (harness.adapter.as_deref() == Some(adapter) || harness.id == adapter)
        })?;
        let profile = self.profile.as_ref().and_then(|profile| profile.as_deref());
        let group = active_usage_group(harness, profile)?;
        Some(ActiveAllowance {
            summary: allowance_summary(&group.usage),
            tone: account_tone(&group.usage),
            stale: stale_label(&group.usage, now),
            meters: allowance_meters(&group.usage),
        })
    }
}

/// The compact bar's allowance for the active instance.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveAllowance {
    pub summary: String,
    pub tone: Tone,
    /// The age of a reading that could not be refreshed; `None` while live.
    pub stale: Option<String>,
    pub meters: Vec<AllowanceMeter>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessStatusView {
    /// The harness name, or "Auto-routing" when the project lets routing pick.
    pub label: String,
    pub model: Option<String>,
    pub health: HarnessHealth,
    pub detail: String,
}

/// The model's display title from the harness's live catalog, falling back to
/// the short model id.
fn model_title(harness: &Harness, model: Option<&str>) -> Option<String> {
    let raw = model?.trim();
    if raw.is_empty() || is_harness_default_model(raw) {
        return None;
    }
    let id = raw.rsplit('/').next().unwrap_or(raw).trim();
    if let Some(catalog) = &harness.models {
        if let Some(entry) = catalog.models.iter().find(|entry| {
            entry.id == id || entry.id == raw || (!entry.label.is_empty() && entry.label == id)
        }) {
            let label = entry.label.trim();
            if !label.is_empty() {
                return Some(label.to_owned());
            }
        }
    }
    model_label(Some(raw))
}

/// Describe the harness a run in the current context used.
///
/// `adapter` is the run's adapter (or the project's default). `None` means
/// automatic routing, which is healthy while at least one harness is ready.
/// `profile` is the run's account when it is known (`Some(None)` is the
/// ambient config); it selects the credential state but never appears in the
/// label. The label is the harness's own name and, when one is set, the
/// model's catalog title — never the account's email address.
pub fn harness_status(
    harnesses: &[Harness],
    adapter: Option<&str>,
    profile: Option<Option<&str>>,
    model: Option<&str>,
) -> HarnessStatusView {
    let model_id = model;
    let mut model = model_label(model_id);
    let Some(adapter) = adapter.map(str::trim).filter(|adapter| !adapter.is_empty()) else {
        let ready = harnesses
            .iter()
            .filter(|harness| harness.installed && harness.status == "ready")
            .count();
        let installed = harnesses.iter().filter(|harness| harness.installed).count();
        let (health, detail) = if ready > 0 {
            (
                HarnessHealth::Healthy,
                format!(
                    "{ready} harness{} ready; the next run picks one.",
                    plural(ready)
                ),
            )
        } else if installed > 0 {
            (
                HarnessHealth::NeedsAttention,
                "No detected harness is ready.".to_owned(),
            )
        } else {
            (
                HarnessHealth::Unavailable,
                "No harness is detected on a connected runtime.".to_owned(),
            )
        };
        return HarnessStatusView {
            label: "Auto-routing".to_owned(),
            model,
            health,
            detail,
        };
    };

    if adapter == "scripted" {
        return HarnessStatusView {
            label: "Scripted".to_owned(),
            model: None,
            health: HarnessHealth::Healthy,
            detail: "Deterministic adapter; no model or provider limits.".to_owned(),
        };
    }

    let Some(harness) = harnesses.iter().find(|harness| {
        harness.installed && (harness.adapter.as_deref() == Some(adapter) || harness.id == adapter)
    }) else {
        return HarnessStatusView {
            label: adapter.to_owned(),
            model,
            health: HarnessHealth::Unavailable,
            detail: "This harness is not detected on a connected runtime.".to_owned(),
        };
    };

    model = model_title(harness, model_id).or(model);
    let label = harness.name.clone();
    if harness.status != "ready" {
        let detail = if harness.detail.trim().is_empty() {
            format!("The harness reports {}.", harness.status)
        } else {
            harness.detail.clone()
        };
        return HarnessStatusView {
            label,
            model,
            health: HarnessHealth::NeedsAttention,
            detail,
        };
    }

    let selected = profile.flatten().and_then(|profile_id| {
        harness
            .instances
            .iter()
            .find(|row| row.profile_id.as_deref() == Some(profile_id))
    });
    if selected.and_then(|row| row.credential_status.as_deref()) == Some("unreadable") {
        return HarnessStatusView {
            label,
            model,
            health: HarnessHealth::NeedsAttention,
            detail: selected
                .and_then(|row| row.credential_detail.clone())
                .unwrap_or_else(|| {
                    "The profile credential cannot be decrypted; rewrap the vault for this runtime."
                        .to_owned()
                }),
        };
    }
    // A credential-ready profile is ready even when no local login exists: the
    // vault is the account, and the machine does not have to be signed in.
    let credential_ready = selected
        .map(|row| row.credential_status.as_deref() == Some("ready"))
        .unwrap_or_else(|| {
            harness
                .instances
                .iter()
                .any(|row| row.credential_status.as_deref() == Some("ready"))
        });
    let sign_in: Vec<&str> = harness
        .instances
        .iter()
        .filter(|instance| {
            instance.usage.needs_sign_in()
                && !(credential_ready && instance.credential_status.as_deref() == Some("ready"))
        })
        .map(|instance| instance.name.as_str())
        .collect();
    if !sign_in.is_empty() {
        return HarnessStatusView {
            label,
            model,
            health: HarnessHealth::NeedsAttention,
            detail: format!("Sign-in needed: {}.", sign_in.join(", ")),
        };
    }

    let version = harness
        .version
        .as_ref()
        .map(|version| format!("v{version}"))
        .unwrap_or_default();
    let accounts = harness.instances.len();
    let detail = [
        (!version.is_empty()).then_some(version),
        credential_ready.then(|| "profile credential ready".to_owned()),
        (accounts > 0).then(|| format!("{accounts} account{}", plural(accounts))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    HarnessStatusView {
        label,
        model,
        health: HarnessHealth::Healthy,
        detail: if detail.is_empty() {
            "Ready.".to_owned()
        } else {
            detail
        },
    }
}

/// The short model name a status bar can carry: no adapter prefix, no sentinel.
pub fn model_label(model: Option<&str>) -> Option<String> {
    let raw = model?.trim();
    if raw.is_empty() || is_harness_default_model(raw) {
        return None;
    }
    let tail = raw.rsplit('/').next().unwrap_or(raw).trim();
    (!tail.is_empty()).then(|| tail.to_owned())
}

/// 1.2k / 3.4M / 987, without a trailing `.0`.
pub fn compact_count(value: f64) -> String {
    let value = value.max(0.0);
    if value < 1_000.0 {
        return format!("{}", value.round() as i64);
    }
    if value < 1_000_000.0 {
        return trim_zero(format!("{:.1}k", value / 1_000.0));
    }
    trim_zero(format!("{:.1}M", value / 1_000_000.0))
}

fn trim_zero(text: String) -> String {
    text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

/// Input and output tokens together; `None` when neither was reported.
pub fn token_count(input: Option<f64>, output: Option<f64>) -> Option<f64> {
    match (input, output) {
        (None, None) => None,
        (input, output) => Some(input.unwrap_or(0.0) + output.unwrap_or(0.0)),
    }
}

/// A compact tokens/cost/time line. Every missing value is labelled `—`.
pub fn meters_line(
    input: Option<f64>,
    output: Option<f64>,
    cost: Option<f64>,
    duration_ms: Option<f64>,
) -> String {
    let tokens = match token_count(input, output) {
        Some(total) => format!("{} tok", compact_count(total)),
        None => "tokens —".to_owned(),
    };
    let cost = match cost {
        Some(cost) => format!("${cost:.2}"),
        None => "cost —".to_owned(),
    };
    let duration = match duration_ms {
        Some(ms) => format_duration(ms),
        None => "time —".to_owned(),
    };
    format!("{tokens} · {cost} · {duration}")
}

/// The compact status-bar sentence for one report.
pub fn usage_summary(report: &UsageReport) -> String {
    if report.totals.runs == 0 {
        return "no recorded runs".to_owned();
    }
    let line = meters_line(
        report.totals.input_tokens,
        report.totals.output_tokens,
        report.totals.cost_usd,
        report.totals.duration_ms,
    );
    format!(
        "{line} · {} run{}",
        report.totals.runs,
        plural(report.totals.runs as usize)
    )
}

/// What is missing from a report, said plainly for the detail view.
pub fn missing_note(totals: &UsageTotals) -> Option<String> {
    if totals.runs == 0 {
        return None;
    }
    let mut missing: Vec<&str> = Vec::new();
    if token_count(totals.input_tokens, totals.output_tokens).is_none() {
        missing.push("token usage");
    }
    if totals.cost_usd.is_none() {
        missing.push("cost");
    }
    if totals.duration_ms.is_none() {
        missing.push("duration");
    }
    if missing.is_empty() {
        return None;
    }
    Some(if totals.unavailable_runs > 0 {
        format!(
            "{} run{} recorded no {}; those values are shown as unavailable, not zero.",
            totals.unavailable_runs,
            plural(totals.unavailable_runs as usize),
            missing.join(" or ")
        )
    } else {
        format!(
            "Not every run reported {}; missing values are shown as unavailable, not zero.",
            missing.join(" or ")
        )
    })
}

/// One workstream's recorded usage, summed over every run the report holds for
/// it. The report already comes from persisted runs, so this adds no numbers:
/// a run that reported nothing stays in `runs` and in `unavailable_runs`.
pub fn workstream_usage(report: &UsageReport, workstream_id: &str) -> Option<UsageTotals> {
    let mut totals = UsageTotals::default();
    let mut found = false;
    for run in report
        .runs
        .iter()
        .filter(|run| run.workstream_id == workstream_id)
    {
        found = true;
        totals.input_tokens = sum_missing(totals.input_tokens, run.input_tokens);
        totals.output_tokens = sum_missing(totals.output_tokens, run.output_tokens);
        totals.cost_usd = sum_missing(totals.cost_usd, run.cost_usd);
        totals.duration_ms = sum_missing(totals.duration_ms, run.duration_ms);
        totals.runs += 1;
        if token_count(run.input_tokens, run.output_tokens).is_some() || run.cost_usd.is_some() {
            totals.measured_runs += 1;
        } else {
            totals.unavailable_runs += 1;
        }
    }
    found.then_some(totals)
}

/// Add two optional measurements, keeping "not reported" distinct from zero.
fn sum_missing(left: Option<f64>, right: Option<f64>) -> Option<f64> {
    match (left, right) {
        (None, None) => None,
        (left, right) => Some(left.unwrap_or(0.0) + right.unwrap_or(0.0)),
    }
}

/// A workstream's usage line: the sum of its runs, or an honest absence. The
/// runs count always appears, so an unmeasured run is never hidden.
pub fn workstream_usage_line(totals: Option<&UsageTotals>) -> String {
    let Some(totals) = totals.filter(|totals| totals.runs > 0) else {
        return "No runs recorded yet.".to_owned();
    };
    let runs = format!("{} run{}", totals.runs, plural(totals.runs as usize));
    if totals.measured_runs == 0 {
        return format!("No usage reported for {runs}.");
    }
    let mut line = format!(
        "{} · {runs}",
        meters_line(
            totals.input_tokens,
            totals.output_tokens,
            totals.cost_usd,
            totals.duration_ms,
        )
    );
    if totals.unavailable_runs > 0 {
        line.push_str(&format!(" · {} without usage", totals.unavailable_runs));
    }
    line
}

/// Whether that line carries measured numbers rather than an absence.
pub fn workstream_usage_measured(totals: Option<&UsageTotals>) -> bool {
    totals.is_some_and(|totals| totals.measured_runs > 0)
}

/// One run's compact line, e.g. `1.2k tok · $0.02 · 1m 4s`.
pub fn run_usage_line(usage: Option<&RunUsage>) -> String {
    match usage {
        Some(usage) => meters_line(
            usage.input_tokens,
            usage.output_tokens,
            usage.cost_usd,
            usage.duration_ms,
        ),
        None => "usage not recorded".to_owned(),
    }
}

/// Milliseconds to `1s`, `2m 4s`, `3h 12m`.
pub fn format_duration(ms: f64) -> String {
    let seconds = (ms.max(0.0) / 1_000.0).round() as i64;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let (minutes, rest) = (seconds / 60, seconds % 60);
    if minutes < 60 {
        return if rest > 0 {
            format!("{minutes}m {rest}s")
        } else {
            format!("{minutes}m")
        };
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

/// A run harness/model label: `Claude Code · opus` or just the harness.
pub fn harness_model_label(harness: &str, model: Option<&str>) -> String {
    match model_label(model) {
        Some(model) => format!("{harness} · {model}"),
        None => harness.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::UsageTotals;
    use serde_json::json;

    fn harnesses() -> Vec<Harness> {
        serde_json::from_value(json!([
            {
                "id": "claude", "name": "Claude Code", "installed": true, "status": "ready",
                "adapter": "claude", "version": "2.1",
                "models": { "status": "ok", "models": [
                    { "id": "opus", "label": "Opus 4.5" }
                ] },
                "instances": [{ "id": "i1", "harnessId": "claude", "name": "Work",
                                "usage": { "status": "ok", "plan": "Max" } }]
            },
            {
                "id": "codex", "name": "Codex CLI", "installed": true, "status": "ready",
                "adapter": "codex",
                "instances": [{ "id": "i2", "harnessId": "codex", "name": "Default",
                                "usage": { "status": "error", "detail": "sign in again" } }]
            },
            { "id": "grok", "name": "Grok", "installed": false, "adapter": "grok" }
        ]))
        .unwrap()
    }

    #[test]
    fn health_is_derived_from_the_detected_harness() {
        let status = harness_status(&harnesses(), Some("claude"), None, Some("claude/opus"));
        assert_eq!(status.label, "Claude Code");
        assert_eq!(status.model.as_deref(), Some("Opus 4.5"));
        assert_eq!(status.health, HarnessHealth::Healthy);
        assert_eq!(status.detail, "v2.1 · 1 account");

        let attention = harness_status(&harnesses(), Some("codex"), None, None);
        assert_eq!(attention.health, HarnessHealth::NeedsAttention);
        assert!(attention.detail.contains("Sign-in"));

        let missing = harness_status(&harnesses(), Some("grok"), None, None);
        assert_eq!(missing.health, HarnessHealth::Unavailable);
        assert!(missing.detail.contains("not detected"));

        let auto = harness_status(&harnesses(), None, None, None);
        assert_eq!(auto.label, "Auto-routing");
        assert_eq!(auto.health, HarnessHealth::Healthy);

        let ambient = harness_status(
            &harnesses(),
            Some("claude"),
            Some(None),
            Some("claude/default"),
        );
        // A run from before accounts were required names only its harness.
        assert_eq!(ambient.label, "Claude Code");
        assert_eq!(
            ambient.model, None,
            "the default sentinel is not a model name"
        );
    }

    #[test]
    fn the_active_instance_has_one_compact_allowance() {
        let mut harnesses = harnesses();
        harnesses[0].instances[0].usage.windows = vec![crate::api::UsageWindow {
            key: "five_hour".into(),
            label: "5-hour window".into(),
            used_percent: Some(42.0),
            ..Default::default()
        }];
        let active = ActiveHarness {
            adapter: Some("claude".into()),
            profile: Some(Some("prof_work".into())),
            model: Some("claude/opus".into()),
        };
        // The profile is unknown to this fixture, so the harness's first
        // account stands in rather than hiding the summary.
        let allowance = active.allowance(&harnesses, 0).unwrap();
        assert_eq!(allowance.summary, "Max · 5h 42%");
        assert_eq!(allowance.tone, Tone::Green);
        assert_eq!(allowance.meters.len(), 1);
        assert_eq!(allowance.meters[0].line, "42%");

        let auto = ActiveHarness::default();
        assert!(auto.allowance(&harnesses, 0).is_none());
        let missing = ActiveHarness {
            adapter: Some("grok".into()),
            ..Default::default()
        };
        assert!(missing.allowance(&harnesses, 0).is_none());
    }

    #[test]
    fn a_credential_ready_profile_is_healthy_without_a_local_login() {
        let mut harnesses = harnesses();
        harnesses[0].instances[0].credential_status = Some("ready".into());
        harnesses[0].instances[0].usage = crate::api::HarnessUsage {
            status: "unavailable".into(),
            detail: Some("No Claude sign-in found — run `claude /login` to enable usage.".into()),
            ..Default::default()
        };
        let status = harness_status(&harnesses, Some("claude"), Some(Some("prof_work")), None);
        assert_eq!(status.health, HarnessHealth::Healthy);
        assert!(status.detail.contains("profile credential ready"));

        harnesses[0].instances[0].profile_id = Some("prof_work".into());
        harnesses[0].instances[0].credential_status = Some("unreadable".into());
        harnesses[0].instances[0].credential_detail =
            Some("Rewrap the vault for this runtime.".into());
        let attention = harness_status(&harnesses, Some("claude"), Some(Some("prof_work")), None);
        assert_eq!(attention.health, HarnessHealth::NeedsAttention);
        assert_eq!(attention.detail, "Rewrap the vault for this runtime.");
    }

    #[test]
    fn a_missing_number_is_never_rendered_as_zero() {
        assert_eq!(
            meters_line(None, None, None, None),
            "tokens — · cost — · time —"
        );
        assert_eq!(
            meters_line(Some(1200.0), Some(300.0), None, Some(64_000.0)),
            "1.5k tok · cost — · 1m 4s"
        );
        assert_eq!(token_count(None, None), None);
        assert_eq!(token_count(Some(0.0), Some(0.0)), Some(0.0));
    }

    #[test]
    fn report_summary_counts_runs_and_names_what_is_missing() {
        let report: UsageReport = serde_json::from_value(json!({
            "totals": { "inputTokens": 1200, "outputTokens": 300, "costUsd": null,
                        "durationMs": 64000, "runs": 2, "measuredRuns": 1, "unavailableRuns": 1 },
            "runs": [], "byTask": [], "byHarness": []
        }))
        .unwrap();
        assert_eq!(usage_summary(&report), "1.5k tok · cost — · 1m 4s · 2 runs");
        let note = missing_note(&report.totals).unwrap();
        assert!(note.contains("cost"));
        assert!(note.contains("not zero"));
        let empty = UsageReport::default();
        assert_eq!(usage_summary(&empty), "no recorded runs");
        assert_eq!(missing_note(&UsageTotals::default()), None);
    }

    #[test]
    fn tones_for_reports_accounts_and_health() {
        let mut report = UsageReport::default();
        assert_eq!(report_tone(&report, false), Tone::Faint);
        assert_eq!(report_tone(&report, true), Tone::Amber);
        report.totals.runs = 2;
        assert_eq!(report_tone(&report, false), Tone::Amber);
        report.totals.cost_usd = Some(0.1);
        assert_eq!(report_tone(&report, false), Tone::Green);

        let usage = |status: &str, stale: bool| HarnessUsage {
            status: status.to_owned(),
            stale,
            ..Default::default()
        };
        assert_eq!(account_tone(&usage("ok", false)), Tone::Green);
        assert_eq!(account_tone(&usage("ok", true)), Tone::Amber);
        assert_eq!(account_tone(&usage("error", false)), Tone::Red);
        assert_eq!(account_tone(&usage("unavailable", false)), Tone::Faint);

        assert_eq!(HarnessHealth::Healthy.tone(), Tone::Green);
        assert_eq!(HarnessHealth::NeedsAttention.tone(), Tone::Amber);
        assert_eq!(HarnessHealth::Unavailable.tone(), Tone::Red);
    }

    #[test]
    fn run_usage_line_labels_an_unrecorded_run() {
        assert_eq!(run_usage_line(None), "usage not recorded");
        let usage: RunUsage = serde_json::from_value(json!({
            "inputTokens": 10, "outputTokens": 5, "costUsd": 0.25, "durationMs": 500
        }))
        .unwrap();
        assert_eq!(run_usage_line(Some(&usage)), "15 tok · $0.25 · 1s");
    }

    #[test]
    fn a_workstream_sums_its_runs_and_never_invents_a_zero() {
        let report: UsageReport = serde_json::from_value(json!({
            "totals": { "runs": 0 },
            "runs": [
                { "runId": "r1", "taskId": "t1", "workstreamId": "ws_1", "harness": "claude",
                  "inputTokens": 1200, "outputTokens": 300, "costUsd": 0.02, "durationMs": 64000,
                  "source": "harness" },
                { "runId": "r2", "taskId": "t1", "workstreamId": "ws_1", "harness": "claude",
                  "source": "unavailable" },
                { "runId": "r3", "taskId": "t2", "workstreamId": "ws_2", "harness": "codex",
                  "inputTokens": null, "outputTokens": null, "costUsd": null, "durationMs": null,
                  "source": "unavailable" }
            ],
            "byTask": [], "byHarness": []
        }))
        .unwrap();
        let totals = workstream_usage(&report, "ws_1").unwrap();
        assert_eq!(totals.runs, 2);
        assert_eq!(totals.measured_runs, 1);
        assert_eq!(totals.unavailable_runs, 1);
        assert_eq!(totals.input_tokens, Some(1200.0));
        assert_eq!(totals.cost_usd, Some(0.02));
        assert_eq!(
            workstream_usage_line(Some(&totals)),
            "1.5k tok · $0.02 · 1m 4s · 2 runs · 1 without usage"
        );
        assert!(workstream_usage_measured(Some(&totals)));

        let absent = workstream_usage(&report, "ws_2").unwrap();
        assert_eq!(
            workstream_usage_line(Some(&absent)),
            "No usage reported for 1 run."
        );
        assert!(!workstream_usage_measured(Some(&absent)));

        assert!(workstream_usage(&report, "ws_missing").is_none());
        assert_eq!(workstream_usage_line(None), "No runs recorded yet.");
        assert!(!workstream_usage_measured(None));
    }
}
