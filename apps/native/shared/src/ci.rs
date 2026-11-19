//! Live CI for the repository of the work on screen: the read model of
//! `GET /api/workstreams/:id/ci`, and the wording and rules that decide what
//! the CI surface shows. The server reads each provider through its registry,
//! so nothing here names a provider; a new one is only more data.

use crate::de;
use crate::present::{self, Tone};
use serde::Deserialize;

/// Said where a check has nothing to open.
pub const NOT_RUN: &str = "Not run yet";
pub const TITLE: &str = "Repository checks";
pub const SOURCE_TITLE: &str = "Repository CI source";
pub const LOGS_TITLE: &str = "Run and logs";
pub const UNAVAILABLE_OVERVIEW: &str = "○ CI status unavailable";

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
            Self::Running => "Running",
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

    /// The word a status pill colours by (`Pill::new`).
    pub fn pill(self) -> &'static str {
        match self {
            Self::Passed => "done",
            Self::Failed => "failed",
            Self::Running | Self::Pending => "running",
            Self::Cancelled | Self::Skipped => "idle",
        }
    }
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
    pub run_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
}

impl CiCheck {
    pub fn status(&self) -> CheckStatus {
        CheckStatus::parse(&self.status)
    }

    /// A check with a run to open: only a failing one is offered it.
    pub fn openable(&self) -> bool {
        self.status() == CheckStatus::Failed && self.run_id.is_some()
    }

    /// "2m 41s · 12:41": how long it ran and when it started.
    pub fn timing(&self) -> String {
        let took = self.duration_seconds.map(|s| duration(s as i64));
        let at = self.started_at.as_deref().map(present::clock);
        let running = self.status() == CheckStatus::Running;
        match (took, at) {
            (Some(took), Some(at)) if !at.is_empty() => {
                format!("{took}{} · {at}", if running { " elapsed" } else { "" })
            }
            (Some(took), _) => took,
            (None, Some(at)) if !at.is_empty() => at,
            _ => NOT_RUN.to_owned(),
        }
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

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiScope {
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub reference: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub branch: String,
    #[serde(deserialize_with = "de::string")]
    pub sha: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    pub checks: Vec<CiCheck>,
}

impl CiScope {
    pub fn is_default(&self) -> bool {
        self.kind == "default"
    }

    pub fn status(&self) -> CheckStatus {
        CheckStatus::parse(&self.status)
    }

    pub fn short_sha(&self) -> &str {
        self.sha.get(..7).unwrap_or(&self.sha)
    }

    pub fn failed(&self) -> usize {
        self.checks
            .iter()
            .filter(|check| check.status() == CheckStatus::Failed)
            .count()
    }

    /// "Default branch · main" / "PR #397 · Port and process isolation".
    pub fn heading(&self) -> String {
        if self.is_default() {
            format!("Default branch · {}", self.branch)
        } else if self.title.is_empty() {
            self.reference.clone()
        } else {
            format!("{} · {}", self.reference, self.title)
        }
    }

    /// What closes the heading: "1 failed", or the status when nothing failed.
    pub fn summary(&self) -> String {
        match self.failed() {
            0 => self.status().label().to_owned(),
            n => format!("{n} failed"),
        }
    }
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

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiView {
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
    pub scopes: Vec<CiScope>,
    pub denied: Vec<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CiLogs {
    #[serde(deserialize_with = "de::string")]
    pub text: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
}

/// What the surface shows. Results appear only in [`Display::Results`], and
/// only a refresh that failed after a good read is marked stale, so a result
/// is never presented as live when it was not just read.
#[derive(Debug, Clone, PartialEq)]
pub enum Display {
    Loading,
    Unconfigured(String),
    ConnectionRequired(String),
    Denied(String),
    Error(String),
    /// Read, and nothing ran: no checks for the default branch, no open changes.
    Empty,
    Results { stale: bool },
}

pub const UNCONFIGURED: &str =
    "No CI source is assigned. Choose a provider and target in CI source.";
pub const CONNECTION_REQUIRED: &str =
    "Connection required. Open CI source to reach Provider connections.";
pub const EMPTY: &str = "No runs for the current default branch commit. There are no open pull requests.";

/// Decide the display from the last read, whether one is in flight, and the
/// error of the last refresh (a request that never got an answer).
pub fn display(view: Option<&CiView>, loading: bool, refresh_error: Option<&str>) -> Display {
    let Some(view) = view else {
        return match refresh_error {
            Some(error) => Display::Error(error.to_owned()),
            None => Display::Loading,
        };
    };
    let message = |fallback: &str| view.message.clone().unwrap_or_else(|| fallback.to_owned());
    match view.state.as_str() {
        "ok" if view.scopes.iter().all(|scope| scope.checks.is_empty()) && view.denied.is_empty() => {
            if refresh_error.is_some() {
                Display::Results { stale: true }
            } else if loading {
                Display::Loading
            } else {
                Display::Empty
            }
        }
        "ok" => Display::Results {
            stale: refresh_error.is_some(),
        },
        "unconfigured" => Display::Unconfigured(message(UNCONFIGURED)),
        "connection_required" => Display::ConnectionRequired(message(CONNECTION_REQUIRED)),
        "denied" => Display::Denied(message("The provider did not allow reading checks.")),
        _ => Display::Error(message("The provider could not be read.")),
    }
}

/// The default branch's state for the entry point: "● main failed".
/// `None` when nothing live is known, so the caller shows [`UNAVAILABLE_OVERVIEW`].
pub fn overview(view: &CiView, display: &Display) -> Option<(String, Tone)> {
    if !matches!(display, Display::Results { stale: false }) {
        return None;
    }
    let scope = view.scopes.iter().find(|scope| scope.is_default())?;
    let word = match scope.status() {
        CheckStatus::Skipped | CheckStatus::Cancelled if scope.checks.is_empty() => return None,
        status => status.label().to_lowercase(),
    };
    Some((format!("● {} {word}", scope.branch), scope.status().tone()))
}

/// "Verified at 12:43", "Stale · Last verified 12:43" or "Current verification unavailable".
pub fn freshness(view: Option<&CiView>, display: &Display) -> String {
    let at = view
        .and_then(|view| view.verified_at.as_deref())
        .map(present::clock)
        .filter(|at| !at.is_empty());
    match (display, at) {
        (Display::Results { stale: true }, Some(at)) => format!("Stale · Last verified {at}"),
        (Display::Results { stale: false } | Display::Empty, Some(at)) => format!("Verified at {at}"),
        _ => "Current verification unavailable".to_owned(),
    }
}

pub fn stale_note(view: &CiView) -> String {
    let at = view.verified_at.as_deref().map(present::clock).unwrap_or_default();
    format!("Refresh failed. Showing results last verified at {at}.")
}

pub fn denied_note(view: &CiView) -> Option<String> {
    (!view.denied.is_empty()).then(|| {
        format!(
            "Permission denied for {}. Other scopes remain available.",
            view.denied.join(", ")
        )
    })
}

pub const LOGS_DENIED: &str = "Check status is available. Run logs require additional permission.";

#[cfg(test)]
mod tests {
    use super::*;

    fn check(status: &str) -> CiCheck {
        CiCheck {
            name: "integration".into(),
            status: status.into(),
            run_id: Some("804".into()),
            duration_seconds: Some(161.0),
            ..Default::default()
        }
    }

    fn scope(kind: &str, status: &str, checks: Vec<CiCheck>) -> CiScope {
        CiScope {
            kind: kind.into(),
            branch: "main".into(),
            sha: "c840ae1aaaa".into(),
            status: status.into(),
            reference: "PR #397".into(),
            title: "Port".into(),
            checks,
            ..Default::default()
        }
    }

    fn ok(scopes: Vec<CiScope>) -> CiView {
        CiView {
            state: "ok".into(),
            verified_at: Some("2026-11-18T12:43:00Z".into()),
            scopes,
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
    fn only_a_failing_check_with_a_run_opens_it() {
        assert!(check("failed").openable());
        assert!(!check("passed").openable());
        assert!(!CiCheck { run_id: None, ..check("failed") }.openable());
    }

    #[test]
    fn timing_says_when_nothing_ran() {
        assert_eq!(CiCheck::default().timing(), NOT_RUN);
        let running = CiCheck { started_at: Some("2026-11-18T12:41:00Z".into()), ..check("running") };
        assert!(running.timing().starts_with("2m 41s elapsed · "));
        assert_eq!(check("passed").timing(), "2m 41s");
    }

    #[test]
    fn a_scope_names_its_branch_or_change_and_what_failed() {
        let main = scope("default", "failed", vec![check("failed"), check("passed")]);
        assert_eq!(main.heading(), "Default branch · main");
        assert_eq!(main.summary(), "1 failed");
        assert_eq!(main.short_sha(), "c840ae1");
        let change = scope("change", "passed", vec![check("passed")]);
        assert_eq!(change.heading(), "PR #397 · Port");
        assert_eq!(change.summary(), "Passed");
    }

    #[test]
    fn no_view_is_loading_or_the_error_that_stopped_it() {
        assert_eq!(display(None, true, None), Display::Loading);
        assert_eq!(display(None, false, Some("down")), Display::Error("down".into()));
    }

    #[test]
    fn the_server_states_are_never_shown_with_results() {
        for (state, expect) in [
            ("unconfigured", Display::Unconfigured(UNCONFIGURED.into())),
            ("connection_required", Display::ConnectionRequired(CONNECTION_REQUIRED.into())),
        ] {
            let view = CiView { state: state.into(), scopes: vec![scope("default", "passed", vec![check("passed")])], ..Default::default() };
            assert_eq!(display(Some(&view), false, None), expect);
        }
    }

    #[test]
    fn a_failed_refresh_marks_the_last_good_read_stale() {
        let view = ok(vec![scope("default", "passed", vec![check("passed")])]);
        assert_eq!(display(Some(&view), false, None), Display::Results { stale: false });
        assert_eq!(display(Some(&view), false, Some("down")), Display::Results { stale: true });
        assert_eq!(freshness(Some(&view), &Display::Results { stale: true }).starts_with("Stale · Last verified"), true);
    }

    #[test]
    fn a_read_with_no_checks_is_empty_not_loading() {
        let view = ok(vec![scope("default", "skipped", vec![])]);
        assert_eq!(display(Some(&view), false, None), Display::Empty);
    }

    #[test]
    fn the_overview_is_only_given_for_a_live_read() {
        let view = ok(vec![scope("default", "failed", vec![check("failed")])]);
        let live = display(Some(&view), false, None);
        assert_eq!(overview(&view, &live), Some(("● main failed".into(), Tone::Red)));
        let stale = display(Some(&view), false, Some("down"));
        assert_eq!(overview(&view, &stale), None);
    }

    #[test]
    fn denied_scopes_are_named() {
        let view = CiView { denied: vec!["PR #397".into()], ..ok(vec![]) };
        assert_eq!(
            denied_note(&view).as_deref(),
            Some("Permission denied for PR #397. Other scopes remain available.")
        );
    }
}
