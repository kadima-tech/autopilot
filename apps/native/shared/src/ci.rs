//! CI where it belongs: a workstream's branch runs and their logs
//! (`GET /api/workstreams/:id/ci`, `…/ci/runs/:id`), each workstream's CI in
//! one word for the selector (`GET /api/ci/summary`), and the default
//! branch's CI on the project that owns it (`GET /api/projects/:id/ci`).
//! These are the read models and the wording and rules that decide what each
//! surface shows. The server reads each provider through its registry, so
//! nothing here names a provider. Everything is read-only.

use crate::de;
use crate::present::{self, glyph, StateMark, Tone};
use serde::Deserialize;

pub const TITLE: &str = "Branch CI";
pub const PROJECT_TITLE: &str = "Default-branch CI";
pub const SOURCE_TITLE: &str = "Repository CI source";
/// A read older than this is shown with its age, never as current.
pub const STALE_AFTER_SECONDS: i64 = 5 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheckStatus {
    Passed,
    Failed,
    Running,
    #[default]
    Pending,
    Cancelled,
    Skipped,
}

impl CheckStatus {
    /// A status that will not change: the run finished.
    pub fn is_final(self) -> bool {
        !matches!(self, Self::Running | Self::Pending)
    }

    pub fn parse(key: &str) -> Self {
        match key {
            "passed" => Self::Passed,
            "failed" => Self::Failed,
            "running" => Self::Running,
            "cancelled" => Self::Cancelled,
            "skipped" => Self::Skipped,
            _ => Self::Pending,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "Passed",
            Self::Failed => "Failed",
            Self::Running => "In progress",
            Self::Pending => "Queued",
            Self::Cancelled => "Cancelled",
            Self::Skipped => "Skipped",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::Passed => Tone::Green,
            Self::Failed => Tone::Red,
            Self::Running | Self::Pending => Tone::Amber,
            Self::Cancelled | Self::Skipped => Tone::Faint,
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Self::Passed => glyph::DONE,
            Self::Failed => glyph::PROBLEM,
            Self::Running | Self::Pending => glyph::ACTIVE,
            Self::Cancelled => glyph::BLOCKED,
            Self::Skipped => glyph::NONE,
        }
    }

    /// The status as a mark, its label replaced by the provider's own
    /// conclusion when that says more ("Timed out" rather than "Failed").
    pub fn mark(self, conclusion: Option<&str>) -> StateMark {
        let label = conclusion
            .filter(|word| {
                !matches!(
                    *word,
                    "failure" | "failed" | "success" | "cancelled" | "canceled" | "skipped"
                )
            })
            .map(conclusion_label)
            .unwrap_or_else(|| self.label().to_owned());
        StateMark::new(self.glyph(), label, self.tone())
    }
}

/// A provider's conclusion word as a label: `timed_out` → "Timed out".
pub fn conclusion_label(word: &str) -> String {
    let spaced = word.replace(['_', '-'], " ");
    let mut chars = spaced.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// `31s`, `2m 41s`, `1h 02m`.
pub fn duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let (minutes, rest) = (seconds / 60, seconds % 60);
    if minutes < 60 {
        return format!("{minutes}m {rest:02}s");
    }
    format!("{}h {:02}m", minutes / 60, minutes % 60)
}

/// "2m 46s · Nov 20 · 02:19" / "18s elapsed · …": how long and when.
fn timing(status: CheckStatus, seconds: Option<f64>, started_at: Option<&str>) -> String {
    let took = seconds.map(|s| {
        let took = duration(s as i64);
        if status == CheckStatus::Running {
            format!("{took} elapsed")
        } else {
            took
        }
    });
    let at = started_at
        .map(present::day_clock)
        .filter(|at| !at.is_empty());
    match (took, at) {
        (Some(took), Some(at)) => format!("{took} · {at}"),
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => "Not started".to_owned(),
    }
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiCheck {
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub started_at: Option<String>,
    pub duration_seconds: Option<f64>,
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
}

/// The checks of the head of a repository's default branch.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiScope {
    #[serde(deserialize_with = "de::string")]
    pub branch: String,
    #[serde(deserialize_with = "de::string")]
    pub sha: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    pub checks: Vec<CiCheck>,
}

impl CiScope {
    pub fn status(&self) -> CheckStatus {
        CheckStatus::parse(&self.status)
    }

    pub fn short_sha(&self) -> &str {
        short_sha(&self.sha)
    }

    /// "3 checks · 1 failed · Nov 20 · 02:12": what ran on the head commit and when it started.
    pub fn summary(&self) -> String {
        let failed = self
            .checks
            .iter()
            .filter(|check| CheckStatus::parse(&check.status) == CheckStatus::Failed)
            .count();
        let started = self
            .checks
            .iter()
            .filter_map(|check| check.started_at.as_deref())
            .min()
            .map(present::day_clock)
            .filter(|at| !at.is_empty());
        let mut parts = vec![present::count_noun(self.checks.len(), "check")];
        if failed > 0 {
            parts.push(format!("{failed} failed"));
        }
        parts.extend(started);
        parts.join(" · ")
    }
}

/// One run (a workflow run, a pipeline) of a branch or its change request.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiRun {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    pub number: Option<i64>,
    #[serde(deserialize_with = "de::string")]
    pub sha: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub conclusion: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub started_at: Option<String>,
    pub duration_seconds: Option<f64>,
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub trigger: String,
}

impl CiRun {
    pub fn status(&self) -> CheckStatus {
        CheckStatus::parse(&self.status)
    }

    pub fn mark(&self) -> StateMark {
        self.status().mark(self.conclusion.as_deref())
    }

    /// "Checks #581".
    pub fn title(&self) -> String {
        match self.number {
            Some(number) => format!("{} #{number}", self.name),
            None => self.name.clone(),
        }
    }

    pub fn short_sha(&self) -> &str {
        short_sha(&self.sha)
    }

    /// "branch" / "change request": what started it.
    pub fn origin(&self) -> &'static str {
        if self.trigger == "change" {
            "change request"
        } else {
            "branch"
        }
    }

    pub fn timing(&self) -> String {
        timing(
            self.status(),
            self.duration_seconds,
            self.started_at.as_deref(),
        )
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiStep {
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub conclusion: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub started_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub completed_at: Option<String>,
}

impl CiStep {
    pub fn status(&self) -> CheckStatus {
        CheckStatus::parse(&self.status)
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiJob {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub conclusion: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub started_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub completed_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
    pub steps: Vec<CiStep>,
    #[serde(deserialize_with = "de::opt_string")]
    pub log: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub log_state: String,
}

impl CiJob {
    pub fn status(&self) -> CheckStatus {
        CheckStatus::parse(&self.status)
    }

    pub fn mark(&self) -> StateMark {
        self.status().mark(self.conclusion.as_deref())
    }

    /// The step that failed the job: its first failing step.
    pub fn failing_step(&self) -> Option<usize> {
        self.steps
            .iter()
            .position(|step| step.status() == CheckStatus::Failed)
    }

    /// "Tests · Run suite": the job, and the step that failed it when one did.
    pub fn heading(&self) -> String {
        match self.failing_step() {
            Some(ix) => format!("{} · {}", self.name, self.steps[ix].name),
            None => self.name.clone(),
        }
    }

    /// "Failed · 02:19:02": its state and when it started.
    pub fn when(&self) -> String {
        let at = self
            .started_at
            .as_deref()
            .map(present::clock_seconds)
            .unwrap_or_default();
        if at.is_empty() {
            self.mark().label
        } else {
            format!("{} · {at}", self.mark().label)
        }
    }

    /// Why the log is not shown, or `None` when it is.
    pub fn log_note(&self) -> Option<&'static str> {
        match (self.log_state.as_str(), &self.log) {
            ("ok", Some(_)) => None,
            ("expired", _) => Some(LOG_EXPIRED),
            ("denied", _) => Some(LOG_DENIED),
            _ => Some(LOG_MISSING),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiRunDetail {
    pub run: CiRun,
    pub jobs: Vec<CiJob>,
}

impl CiRunDetail {
    /// The job to open first: the first that failed, else the first.
    pub fn first_open(&self) -> usize {
        self.jobs
            .iter()
            .position(|job| job.status() == CheckStatus::Failed)
            .unwrap_or(0)
    }
}

/// One line of a log: its time, when the provider stamped it, its text, and
/// whether it is where the run failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub time: Option<String>,
    pub text: String,
    pub failing: bool,
}

/// Lines of a log the inspector draws; a longer log shows its end and says so.
pub const LOG_LINES: usize = 600;

/// Split a log into lines, reading a leading ISO timestamp (GitHub stamps
/// each line) as local time and marking the lines that report the failure.
pub fn log_lines(text: &str) -> Vec<LogLine> {
    text.lines()
        .map(|raw| {
            let raw = raw.trim_end_matches('\r');
            let (time, rest) = match raw.split_once(' ') {
                Some((stamp, rest))
                    if stamp.len() >= 20
                        && stamp.ends_with('Z')
                        && present::parse_iso_seconds(stamp).is_some() =>
                {
                    (Some(present::clock_seconds(stamp)), rest)
                }
                _ => (None, raw),
            };
            let text = rest
                .replace("##[group]", "▸ ")
                .replace("##[endgroup]", "")
                .replace("##[error]", "");
            LogLine {
                time,
                failing: failing_line(rest),
                text,
            }
        })
        .collect()
}

fn failing_line(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    text.contains("##[error]")
        || lower.starts_with("error:")
        || lower.starts_with("error ")
        || lower.contains("job failed")
        || (lower.contains("exited with code") || lower.contains("exit code"))
            && !lower.trim_end().ends_with("code 0")
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiSource {
    #[serde(deserialize_with = "de::string")]
    pub provider: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::string")]
    pub target: String,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiProviderChoice {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::string")]
    pub default_target: String,
}

/// A workstream's CI: the runs of its own branch and its change request.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BranchCiView {
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::string")]
    pub repository: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub host: Option<String>,
    pub source: Option<CiSource>,
    pub providers: Vec<CiProviderChoice>,
    #[serde(deserialize_with = "de::opt_string")]
    pub verified_at: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub branch: String,
    pub change: Option<i64>,
    /// The commits whose runs the server looked up by commit (the pushed head,
    /// the change request's head): every run of these is in `runs`.
    pub commits: Vec<String>,
    pub runs: Vec<CiRun>,
    #[serde(deserialize_with = "de::opt_string")]
    pub message: Option<String>,
}

impl BranchCiView {
    /// Whether this read holds every run of `sha`. One that does not must be
    /// read from the server, which reads the provider when it lacks it too.
    pub fn covers(&self, sha: &str) -> bool {
        self.commits.iter().any(|commit| commit == sha)
    }

    /// What the branch's CI says now: the newest commit's runs, rolled up.
    pub fn summary(&self, workstream_id: &str) -> CiSummary {
        let sha = self.runs.first().map(|run| run.sha.as_str());
        let latest: Vec<&CiRun> = self
            .runs
            .iter()
            .filter(|run| Some(run.sha.as_str()) == sha)
            .collect();
        let status = rollup(latest.iter().map(|run| run.status()));
        let conclusion = latest
            .iter()
            .find(|run| Some(run.status()) == status && run.conclusion.is_some())
            .and_then(|run| run.conclusion.clone());
        CiSummary {
            workstream_id: workstream_id.to_owned(),
            state: self.state.clone(),
            status: status.map(|status| status_key(status).to_owned()),
            conclusion,
            verified_at: self.verified_at.clone(),
            message: self.message.clone(),
        }
    }
}

fn status_key(status: CheckStatus) -> &'static str {
    match status {
        CheckStatus::Passed => "passed",
        CheckStatus::Failed => "failed",
        CheckStatus::Running => "running",
        CheckStatus::Pending => "pending",
        CheckStatus::Cancelled => "cancelled",
        CheckStatus::Skipped => "skipped",
    }
}

/// The server's `rollupStatus`: any failure fails a set, then running, then
/// queued; `None` when nothing ran.
pub fn rollup(statuses: impl IntoIterator<Item = CheckStatus>) -> Option<CheckStatus> {
    let all: Vec<CheckStatus> = statuses.into_iter().collect();
    if all.is_empty() {
        return None;
    }
    let has = |status| all.contains(&status);
    Some(if has(CheckStatus::Failed) {
        CheckStatus::Failed
    } else if has(CheckStatus::Running) {
        CheckStatus::Running
    } else if has(CheckStatus::Pending) {
        CheckStatus::Pending
    } else if has(CheckStatus::Passed) {
        CheckStatus::Passed
    } else if has(CheckStatus::Cancelled) {
        CheckStatus::Cancelled
    } else {
        CheckStatus::Skipped
    })
}

/// A workstream's CI in one word, for the selector and the header.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiSummary {
    #[serde(deserialize_with = "de::string")]
    pub workstream_id: String,
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub status: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub conclusion: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub verified_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct CiSummaries {
    pub items: Vec<CiSummary>,
}

/// Whether a read made at `verified_at` is too old to call current.
pub fn is_stale(verified_at: Option<&str>, now: i64) -> bool {
    verified_at
        .and_then(present::parse_iso_seconds)
        .is_some_and(|at| now - at > STALE_AFTER_SECONDS)
}

/// The CI state as a mark: one vocabulary (labels without "CI", which the
/// surface names beside them) for the header, the selector and
/// the project. `state` is the server's (`ok`, `unconfigured`, …); `stale`
/// adds the read's age, so an old result is never presented as live.
pub fn mark(
    state: &str,
    status: Option<CheckStatus>,
    conclusion: Option<&str>,
    stale_age: Option<String>,
) -> StateMark {
    let mut mark = match state {
        "ok" => match status {
            None => StateMark::new(glyph::NONE, "No runs yet", Tone::Faint),
            Some(status) => status.mark(conclusion),
        },
        "unconfigured" => StateMark::new(glyph::NONE, "Not configured", Tone::Faint),
        "connection_required" => StateMark::new(glyph::BLOCKED, "Needs a connection", Tone::Amber),
        "denied" => StateMark::new(glyph::BLOCKED, "No permission", Tone::Amber),
        "loading" => StateMark::new(glyph::NONE, "Reading…", Tone::Faint),
        _ => StateMark::new(glyph::NONE, "Unavailable", Tone::Faint),
    };
    if let Some(age) = stale_age {
        mark.label = format!("{} · {age} old", mark.label);
        mark.tone = Tone::Faint;
    }
    mark
}

impl CiSummary {
    pub fn mark(&self, now: i64) -> StateMark {
        let stale = is_stale(self.verified_at.as_deref(), now)
            .then(|| present::age_words(self.verified_at.as_deref().unwrap_or_default(), now));
        mark(
            &self.state,
            self.status.as_deref().map(CheckStatus::parse),
            self.conclusion.as_deref(),
            stale,
        )
    }
}

/// One repository's default-branch CI, on the project that owns it.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct DefaultBranchCi {
    #[serde(deserialize_with = "de::string")]
    pub repository_id: String,
    #[serde(deserialize_with = "de::string")]
    pub repository: String,
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    pub source: Option<CiSource>,
    #[serde(deserialize_with = "de::opt_string")]
    pub verified_at: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub branch: String,
    pub scope: Option<CiScope>,
    #[serde(deserialize_with = "de::opt_string")]
    pub message: Option<String>,
}

impl DefaultBranchCi {
    pub fn mark(&self, stale_age: Option<String>) -> StateMark {
        let status = self
            .scope
            .as_ref()
            .filter(|scope| !scope.checks.is_empty())
            .map(CiScope::status);
        mark(&self.state, status, None, stale_age)
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProjectCi {
    pub repositories: Vec<DefaultBranchCi>,
}

/// What the branch CI inspector shows. Results appear only in
/// [`Display::Results`], marked stale when the last refresh failed or the
/// read is old, so a result is never presented as live when it is not.
#[derive(Debug, Clone, PartialEq)]
pub enum Display {
    Loading,
    /// The workstream has no branch yet, so there is nothing to read.
    Unresolved,
    Unconfigured(String),
    ConnectionRequired(String),
    Denied(String),
    Error(String),
    Empty,
    Results {
        stale: bool,
    },
}

pub const LOADING: &str = "Loading branch run history…";
pub const UNRESOLVED: &str =
    "Build branch has not been resolved. CI history will appear when the branch is known.";
pub const UNCONFIGURED: &str =
    "CI is not configured for this repository. Choose a provider and target in CI source.";
pub const CONNECTION_REQUIRED: &str =
    "Connection required. Open Provider connections to connect the CI provider.";
pub const DENIED: &str = "You do not have permission to view CI for this repository.";
pub const EMPTY: &str = "No runs yet for this build branch or change request.";
pub const LOG_EXPIRED: &str =
    "This execution log expired. The recorded run conclusion is still available.";
pub const LOG_DENIED: &str = "You have permission to view the run result. Viewing execution logs requires additional access.";
pub const LOG_MISSING: &str = "The provider did not return this execution log.";
pub const NO_JOBS: &str = "The provider reported no jobs for this run.";
pub const PROJECT_EMPTY: &str = "This project has no repositories yet.";
pub const PROJECT_NO_CHECKS: &str = "No checks have run on the default branch's head commit.";

/// Decide the display from the last read, whether one is in flight, the
/// error of the last refresh, and the workstream's branch.
pub fn display(
    view: Option<&BranchCiView>,
    loading: bool,
    refresh_error: Option<&str>,
    branch: &str,
    now: i64,
) -> Display {
    if branch.trim().is_empty() {
        return Display::Unresolved;
    }
    let Some(view) = view else {
        return match refresh_error {
            Some(error) => Display::Error(error.to_owned()),
            None => Display::Loading,
        };
    };
    let message = |fallback: &str| view.message.clone().unwrap_or_else(|| fallback.to_owned());
    let stale = refresh_error.is_some() || is_stale(view.verified_at.as_deref(), now);
    match view.state.as_str() {
        "ok" if view.runs.is_empty() => {
            if loading && !stale {
                Display::Loading
            } else {
                Display::Empty
            }
        }
        "ok" => Display::Results { stale },
        "unconfigured" => Display::Unconfigured(message(UNCONFIGURED)),
        "connection_required" => Display::ConnectionRequired(message(CONNECTION_REQUIRED)),
        "denied" => Display::Denied(message(DENIED)),
        _ => Display::Error(message("The provider could not be read.")),
    }
}

/// "Cached results · Last refreshed 43 minutes ago. Run states may have changed."
pub fn stale_note(verified_at: Option<&str>, now: i64) -> String {
    match verified_at
        .map(|at| present::age_words(at, now))
        .filter(|age| !age.is_empty())
    {
        Some(age) => {
            format!("Cached results · Last refreshed {age} ago. Run states may have changed.")
        }
        None => "Cached results. Run states may have changed.".to_owned(),
    }
}

/// "Read 02:21": when the provider last answered.
pub fn freshness(verified_at: Option<&str>) -> String {
    match verified_at.map(present::clock).filter(|at| !at.is_empty()) {
        Some(at) => format!("Read {at}"),
        None => "Not read yet".to_owned(),
    }
}

/// The run details this client already holds, so opening a run asks the
/// server only for what is missing. A finished run does not change, so it is
/// kept; a running one is always read again.
#[derive(Debug, Default)]
pub struct HeldRuns {
    held: std::collections::HashMap<String, CiRunDetail>,
}

impl HeldRuns {
    pub fn get(&self, run_id: &str) -> Option<&CiRunDetail> {
        self.held.get(run_id)
    }

    /// Keep a detail the server answered, when its run finished.
    pub fn keep(&mut self, detail: &CiRunDetail) {
        if detail.run.status().is_final() {
            self.held.insert(detail.run.id.clone(), detail.clone());
        }
    }

    /// Runs the server just listed. One running again (a re-run keeps its id)
    /// drops what was held of it.
    pub fn observe(&mut self, runs: &[CiRun]) {
        for run in runs.iter().filter(|run| !run.status().is_final()) {
            self.held.remove(&run.id);
        }
    }

    pub fn clear(&mut self) {
        self.held.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_795_660_000; // 2026-11-20T…

    fn iso(seconds_ago: i64) -> String {
        crate::bug_report::iso_from_millis((NOW - seconds_ago) * 1000)
    }

    fn run(id: &str, sha: &str, status: &str, conclusion: Option<&str>) -> CiRun {
        CiRun {
            id: id.into(),
            name: "Checks".into(),
            number: id.parse().ok(),
            sha: sha.into(),
            status: status.into(),
            conclusion: conclusion.map(Into::into),
            duration_seconds: Some(166.0),
            trigger: "branch".into(),
            ..Default::default()
        }
    }

    fn ok(runs: Vec<CiRun>) -> BranchCiView {
        BranchCiView {
            state: "ok".into(),
            verified_at: Some(iso(10)),
            runs,
            ..Default::default()
        }
    }

    #[test]
    fn durations_read_like_the_chat() {
        assert_eq!(duration(31), "31s");
        assert_eq!(duration(161), "2m 41s");
        assert_eq!(duration(3720), "1h 02m");
    }

    #[test]
    fn a_run_names_itself_its_commit_and_what_started_it() {
        let mut r = run("581", "9fa23c1aaaa", "failed", Some("timed_out"));
        assert_eq!(r.title(), "Checks #581");
        assert_eq!(r.short_sha(), "9fa23c1");
        assert_eq!(r.origin(), "branch");
        r.trigger = "change".into();
        assert_eq!(r.origin(), "change request");
        assert_eq!(r.mark().label, "Timed out");
        assert_eq!(r.mark().glyph, glyph::PROBLEM);
        assert_eq!(
            run("1", "a", "failed", Some("failure")).mark().label,
            "Failed"
        );
        assert_eq!(run("1", "a", "running", None).timing(), "2m 46s elapsed");
    }

    #[test]
    fn a_failing_job_names_its_failing_step() {
        let job = CiJob {
            name: "Tests".into(),
            status: "failed".into(),
            steps: vec![
                CiStep {
                    name: "Checkout".into(),
                    status: "passed".into(),
                    ..Default::default()
                },
                CiStep {
                    name: "Run suite".into(),
                    status: "failed".into(),
                    ..Default::default()
                },
            ],
            log_state: "denied".into(),
            ..Default::default()
        };
        assert_eq!(job.failing_step(), Some(1));
        assert_eq!(job.heading(), "Tests · Run suite");
        assert_eq!(job.log_note(), Some(LOG_DENIED));
        let detail = CiRunDetail {
            jobs: vec![CiJob::default(), job],
            ..Default::default()
        };
        assert_eq!(detail.first_open(), 1);
    }

    #[test]
    fn a_log_says_why_it_is_not_shown() {
        let job = |state: &str, log: Option<&str>| CiJob {
            log_state: state.into(),
            log: log.map(Into::into),
            ..Default::default()
        };
        assert_eq!(job("ok", Some("x")).log_note(), None);
        assert_eq!(job("expired", None).log_note(), Some(LOG_EXPIRED));
        assert_eq!(job("missing", None).log_note(), Some(LOG_MISSING));
        assert_eq!(job("ok", None).log_note(), Some(LOG_MISSING));
    }

    #[test]
    fn log_lines_keep_their_time_and_mark_the_failure() {
        let lines = log_lines("2026-11-20T02:19:02.1234567Z ##[group]Run cargo test\r\nplain line\n##[error]Process completed with exit code 101.\nexit code 0");
        assert!(lines[0].time.is_some());
        assert_eq!(lines[0].text, "▸ Run cargo test");
        assert_eq!(
            lines[1],
            LogLine {
                time: None,
                text: "plain line".into(),
                failing: false
            }
        );
        assert!(lines[2].failing);
        assert_eq!(lines[2].text, "Process completed with exit code 101.");
        assert!(!lines[3].failing);
    }

    #[test]
    fn the_summary_rolls_up_the_newest_commit_only() {
        let view = ok(vec![
            run("582", "new", "running", None),
            run("581", "new", "failed", Some("timed_out")),
            run("580", "old", "passed", None),
        ]);
        let summary = view.summary("ws1");
        assert_eq!(summary.status.as_deref(), Some("failed"));
        assert_eq!(summary.conclusion.as_deref(), Some("timed_out"));
        assert_eq!(summary.mark(NOW).label, "Timed out");
        assert_eq!(ok(vec![]).summary("ws1").mark(NOW).label, "No runs yet");
    }

    #[test]
    fn every_state_has_its_own_words_and_a_shape_beside_its_colour() {
        let words: Vec<String> = ["unconfigured", "connection_required", "denied", "error"]
            .iter()
            .map(|state| mark(state, None, None, None).label)
            .collect();
        assert_eq!(
            words,
            [
                "Not configured",
                "Needs a connection",
                "No permission",
                "Unavailable"
            ]
        );
        assert_eq!(
            mark("ok", Some(CheckStatus::Passed), None, None).glyph,
            glyph::DONE
        );
        assert_eq!(
            mark("ok", Some(CheckStatus::Running), None, None).label,
            "In progress"
        );
    }

    #[test]
    fn an_old_read_says_its_age_and_is_never_live() {
        let summary = CiSummary {
            state: "ok".into(),
            status: Some("passed".into()),
            verified_at: Some(iso(43 * 60)),
            ..Default::default()
        };
        let mark = summary.mark(NOW);
        assert_eq!(mark.label, "Passed · 43 minutes old");
        assert_eq!(mark.tone, Tone::Faint);
        let view = BranchCiView {
            verified_at: Some(iso(43 * 60)),
            ..ok(vec![run("1", "a", "passed", None)])
        };
        assert_eq!(
            display(Some(&view), false, None, "b", NOW),
            Display::Results { stale: true }
        );
        assert_eq!(
            stale_note(view.verified_at.as_deref(), NOW),
            "Cached results · Last refreshed 43 minutes ago. Run states may have changed."
        );
    }

    #[test]
    fn the_display_follows_the_server_state_and_the_branch() {
        assert_eq!(display(None, true, None, "", NOW), Display::Unresolved);
        assert_eq!(display(None, true, None, "b", NOW), Display::Loading);
        assert_eq!(
            display(None, false, Some("down"), "b", NOW),
            Display::Error("down".into())
        );
        let fresh = ok(vec![run("1", "a", "passed", None)]);
        assert_eq!(
            display(Some(&fresh), false, None, "b", NOW),
            Display::Results { stale: false }
        );
        assert_eq!(
            display(Some(&fresh), false, Some("down"), "b", NOW),
            Display::Results { stale: true }
        );
        assert_eq!(
            display(Some(&ok(vec![])), false, None, "b", NOW),
            Display::Empty
        );
        let unconfigured = BranchCiView {
            state: "unconfigured".into(),
            ..Default::default()
        };
        assert_eq!(
            display(Some(&unconfigured), false, None, "b", NOW),
            Display::Unconfigured(UNCONFIGURED.into())
        );
        let denied = BranchCiView {
            state: "denied".into(),
            message: Some("GitHub said no".into()),
            ..Default::default()
        };
        assert_eq!(
            display(Some(&denied), false, None, "b", NOW),
            Display::Denied("GitHub said no".into())
        );
    }

    #[test]
    fn the_default_branch_scope_reads_as_one_line() {
        let scope = CiScope {
            branch: "main".into(),
            sha: "a017fe2bbbb".into(),
            status: "failed".into(),
            checks: vec![
                CiCheck {
                    status: "failed".into(),
                    ..Default::default()
                },
                CiCheck {
                    status: "passed".into(),
                    ..Default::default()
                },
            ],
        };
        assert_eq!(scope.summary(), "2 checks · 1 failed");
        assert_eq!(scope.short_sha(), "a017fe2");
        let repo = DefaultBranchCi {
            state: "ok".into(),
            scope: Some(scope),
            ..Default::default()
        };
        assert_eq!(repo.mark(None).label, "Failed");
        let none = DefaultBranchCi {
            state: "ok".into(),
            scope: Some(CiScope::default()),
            ..Default::default()
        };
        assert_eq!(none.mark(None).label, "No runs yet");
    }

    #[test]
    fn conclusions_read_as_words() {
        assert_eq!(conclusion_label("timed_out"), "Timed out");
        assert_eq!(conclusion_label("action_required"), "Action required");
    }

    #[test]
    fn a_read_covers_only_the_commits_it_looked_up() {
        let view = BranchCiView {
            commits: vec!["c0ffee1".into()],
            runs: vec![run("590", "c0ffee1", "running", None), run("580", "aaa", "passed", None)],
            ..ok(vec![])
        };
        assert!(view.covers("c0ffee1"));
        // A commit seen only in the branch's history may be cut off by its window.
        assert!(!view.covers("aaa"));
        assert!(!view.covers("d00d"));
    }

    #[test]
    fn finished_runs_are_held_and_a_rerun_drops_them() {
        let mut held = HeldRuns::default();
        let detail = |status: &str| CiRunDetail { run: run("581", "aaa", status, None), jobs: vec![] };
        held.keep(&detail("running"));
        assert!(held.get("581").is_none(), "a running run is read again");
        held.keep(&detail("failed"));
        assert_eq!(held.get("581").map(|d| d.run.status.as_str()), Some("failed"));
        held.observe(&[run("581", "aaa", "failed", None)]);
        assert!(held.get("581").is_some());
        held.observe(&[run("581", "aaa", "running", None)]);
        assert!(held.get("581").is_none(), "a re-run is read again");
    }
}
