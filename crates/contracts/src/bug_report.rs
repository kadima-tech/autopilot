//! The bug report a user files from the app (`bug-report.ts`).

use crate::{contract, view};

pub const BUG_REPORT_MAX_ERRORS: usize = 20;
pub const BUG_REPORT_MAX_SCREENSHOT_BYTES: usize = 8 * 1024 * 1024;
/// The label a filed report carries; a ticket with it is a bug.
pub const BUG_REPORT_LABEL: &str = "bug";
/// The first line of a filed report's body, so a ticket made from one is known as a bug.
pub const BUG_REPORT_MARKER: &str = "<!-- autopilot:bug-report v1 -->";
/// How many earlier reports a follow-up may name.
pub const BUG_REPORT_MAX_EARLIER: usize = 10;

#[contract]
pub struct BugReportNamedRef {
    #[contract(max = 200)]
    pub id: String,
    #[contract(max = 500)]
    pub name: String,
}

#[contract]
pub struct BugReportTitledRef {
    #[contract(max = 200)]
    pub id: String,
    #[contract(max = 500)]
    pub title: String,
    #[contract(max = 80)]
    pub status: Option<String>,
}

#[contract]
pub struct BugReportWorkstreamRef {
    #[contract(flatten)]
    pub titled: BugReportTitledRef,
    #[contract(max = 300)]
    pub branch: Option<String>,
}

#[contract(rename_all = "kebab-case")]
pub enum BugReportErrorKind {
    #[contract(rename = "error")]
    Error,
    #[contract(rename = "unhandledrejection")]
    UnhandledRejection,
    #[contract(rename = "console.error")]
    ConsoleError,
}

#[contract]
pub struct BugReportClientError {
    #[contract(max = 40)]
    pub at: String,
    pub kind: BugReportErrorKind,
    #[contract(max = 2000)]
    pub message: String,
    #[contract(max = 4000)]
    pub stack: Option<String>,
}

#[contract]
pub struct BugReportView {
    #[contract(max = 40)]
    pub name: String,
    #[contract(max = 80)]
    pub label: String,
    #[contract(max = 500)]
    pub route: String,
    #[contract(max = 2000)]
    pub url: String,
}

#[contract]
pub struct BugReportSelection {
    #[contract(max = 200)]
    pub project_filter: String,
    #[contract(nullable)]
    pub project: Option<BugReportNamedRef>,
    #[contract(nullable)]
    pub workstream: Option<BugReportWorkstreamRef>,
    #[contract(nullable)]
    pub project_task: Option<BugReportTitledRef>,
}

/// Which client filed the report. The shells that no longer exist stay
/// accepted so older reports still read.
#[contract]
pub enum BugReportShell {
    Tauri,
    Electron,
    Browser,
    Native,
}

#[contract]
pub struct BugReportApp {
    #[contract(max = 64)]
    pub commit: String,
    #[contract(max = 300)]
    pub branch: String,
    #[contract(max = 40)]
    pub started_at: String,
    pub shell: BugReportShell,
    #[contract(max = 40, nullable)]
    pub desktop_platform: Option<String>,
}

#[contract]
pub struct BugReportRuntime {
    #[contract(max = 500)]
    pub name: String,
    #[contract(max = 40)]
    pub status: String,
    #[contract(nonnegative)]
    pub active_runs: i64,
    #[contract(max = 80, nullable)]
    pub os: Option<String>,
}

#[contract]
pub struct BugReportHarness {
    #[contract(max = 200)]
    pub id: String,
    #[contract(max = 500)]
    pub name: String,
    #[contract(max = 40)]
    pub status: String,
    #[contract(max = 80, nullable)]
    pub version: Option<String>,
}

#[contract]
pub struct BugReportUiStall {
    pub ms: f64,
    #[contract(max = 40)]
    pub view: String,
}

#[contract]
pub struct BugReportRuntimeState {
    #[contract(max = 40)]
    pub connection: String,
    #[contract(nonnegative)]
    pub runtimes_online: i64,
    #[contract(max = 50)]
    pub runtimes: Vec<BugReportRuntime>,
    #[contract(max = 50)]
    pub harnesses: Vec<BugReportHarness>,
    #[contract(nullable)]
    pub ui_stall: Option<BugReportUiStall>,
}

#[contract]
pub struct BugReportEnvironment {
    #[contract(max = 1000)]
    pub user_agent: String,
    #[contract(max = 200)]
    pub platform: String,
    #[contract(max = 40)]
    pub language: String,
    #[contract(max = 40)]
    pub viewport: String,
    pub pixel_ratio: f64,
    #[contract(max = 80)]
    pub time_zone: String,
}

/// Who made a call that failed: an engineering run, a canvas turn, a PM turn
/// or a design turn (`BUG_REPORT_CALLER_KINDS`).
#[contract]
pub enum BugReportCallerKind {
    Workstream,
    Canvas,
    Pm,
    Design,
}

#[contract]
pub struct BugReportComputerRuntime {
    #[contract(max = 200)]
    pub id: String,
    #[contract(max = 500)]
    pub name: String,
    #[contract(max = 40)]
    pub status: String,
}

/// The computer the user was on when they reported, named the way an
/// investigation target names it: the machine id both the app and a worker
/// report, and the runtime registered for that machine when there is one.
#[contract]
pub struct BugReportComputer {
    #[contract(max = 500)]
    pub name: String,
    #[contract(max = 80, nullable)]
    pub machine_id: Option<String>,
    #[contract(max = 300, nullable)]
    pub host: Option<String>,
    #[contract(nullable)]
    pub runtime: Option<BugReportComputerRuntime>,
}

/// The call a report starts from, when it starts from an error.
#[contract]
pub struct BugReportFailingCall {
    /// The chat the call was made in: `workstream`, `canvas`, `planning`, …
    #[contract(max = 40)]
    pub surface: String,
    #[contract(max = 200)]
    pub surface_id: String,
    pub caller_kind: BugReportCallerKind,
    /// The tool's id: a plugin tool's key, else the harness tool's name.
    #[contract(max = 200)]
    pub tool_id: String,
    #[contract(max = 4000)]
    pub command: Option<String>,
    #[contract(max = 20_000)]
    pub error: String,
}

#[contract]
pub struct BugReportContext {
    #[contract(max = 40)]
    pub reported_at: String,
    pub view: BugReportView,
    pub selection: BugReportSelection,
    pub app: BugReportApp,
    pub runtime: BugReportRuntimeState,
    pub environment: BugReportEnvironment,
    #[contract(max = BUG_REPORT_MAX_ERRORS)]
    pub errors: Vec<BugReportClientError>,
    /// Optional so reports from older clients still read.
    pub computer: Option<BugReportComputer>,
    pub failing_call: Option<BugReportFailingCall>,
}

#[contract]
pub struct BugReportRequest {
    #[contract(trim, min(1, "A title is required"), max = 200)]
    pub title: String,
    #[contract(max = 20_000, default)]
    pub description: String,
    pub context: BugReportContext,
    #[contract(regex("^data:image\\/(png|jpeg|webp);base64,[A-Za-z0-9+/=]+$", "", "The screenshot must be a PNG, JPEG or WebP data URL"))]
    pub screenshot: Option<Option<String>>,
    /// Earlier reports of the same symptom ("still fails after #573"), by issue number.
    #[contract(max = BUG_REPORT_MAX_EARLIER, items(positive), default)]
    pub earlier_issues: Vec<i64>,
}

#[view]
pub struct BugReportIssue {
    pub number: i64,
    pub url: String,
}

#[view]
pub struct BugReportPullRequest {
    pub number: i64,
    pub url: String,
    pub title: String,
    pub state: String,
}

/// An earlier report of the same symptom, with the pull requests that tried to fix it.
#[view]
pub struct BugReportEarlierAttempt {
    pub number: i64,
    pub url: String,
    pub title: String,
    pub state: String,
    pub pull_requests: Vec<BugReportPullRequest>,
}

#[view]
pub struct BugReportResult {
    /// Always true.
    pub ok: bool,
    pub dry_run: bool,
    pub issue: Option<BugReportIssue>,
    pub screenshot_url: Option<String>,
    pub warnings: Vec<String>,
    /// Earlier reports of this symptom the issue links, with their pull requests.
    #[contract(default)]
    pub earlier: Vec<BugReportEarlierAttempt>,
    /// The Markdown that was (or, in a dry run, would have been) filed.
    pub body: String,
}
