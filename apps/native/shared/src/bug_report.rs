//! Report a bug from the screen it happened on: the context the report
//! carries, the wording, and `POST /api/bug-reports`, which files a GitHub
//! issue with the screenshot. The context mirrors `bugReportContextSchema` in
//! `packages/contracts/src/bug-report.ts`; its limits are the schema's.

use crate::api::{ApiClient, ApiResult, Harness, Project, Runtime, Workstream};
use crate::attachments::base64;
use crate::chat::tool::ToolCall;
use crate::chat::{ChatRef, ChatSurface};
use crate::present::plural;
pub use autopilot_contracts::bug_report::{
    BugReportCallerKind as CallerKind, BugReportComputer as Computer,
    BugReportComputerRuntime as ComputerRuntime, BugReportEarlierAttempt as EarlierAttempt,
    BugReportFailingCall as FailingCall, BUG_REPORT_MAX_EARLIER as MAX_EARLIER,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;

pub const TITLE: &str = "Report a bug";
pub const BUTTON: &str = "Report bug";
pub const BUTTON_BUSY: &str = "Capturing…";
pub const BUTTON_HINT: &str = "Report a bug from this screen";
pub const TITLE_PLACEHOLDER: &str = "What went wrong?";
pub const DESCRIPTION_PLACEHOLDER: &str =
    "What did you do, what did you expect, and what happened instead?";
pub const FOOT_HINT: &str = "Files a GitHub issue on the Autopilot repository.";
pub const EARLIER_LABEL: &str = "Still fails after";
pub const EARLIER_PLACEHOLDER: &str = "Earlier issue numbers, such as #573, #583 (optional)";
pub const REPORT_CALL: &str = "Report";
pub const REPORT_CALL_HINT: &str = "Report this failed call as a bug";
pub const DRY_RUN: &str =
    "Dry run: nothing was filed on GitHub. This is the issue that would have been created.";
pub const MAX_TITLE: usize = 200;
pub const MAX_DESCRIPTION: usize = 20_000;
pub const MAX_ERRORS: usize = 20;
/// `BUG_REPORT_MAX_SCREENSHOT_BYTES`, decoded.
pub const MAX_SCREENSHOT_BYTES: usize = 8 * 1024 * 1024;
const MAX_MESSAGE: usize = 2000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub reported_at: String,
    pub view: View,
    pub selection: Selection,
    pub app: AppInfo,
    pub runtime: RuntimeInfo,
    pub environment: Environment,
    pub errors: Vec<ClientError>,
    /// The computer the user is on; always sent by this client.
    pub computer: Computer,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failing_call: Option<FailingCall>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct View {
    pub name: String,
    pub label: String,
    pub route: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    pub project_filter: String,
    pub project: Option<NamedRef>,
    pub workstream: Option<WorkstreamRef>,
    pub project_task: Option<TaskRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NamedRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkstreamRef {
    pub id: String,
    pub title: String,
    pub status: String,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaskRef {
    pub id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub commit: String,
    pub branch: String,
    pub started_at: String,
    /// The contract's shell: always `native` here.
    pub shell: &'static str,
    pub desktop_platform: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub connection: String,
    pub runtimes_online: usize,
    pub runtimes: Vec<RuntimeRef>,
    pub harnesses: Vec<HarnessRef>,
    pub ui_stall: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRef {
    pub name: String,
    pub status: String,
    pub active_runs: i64,
    pub os: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HarnessRef {
    pub id: String,
    pub name: String,
    pub status: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Environment {
    pub user_agent: String,
    pub platform: String,
    pub language: String,
    pub viewport: String,
    pub pixel_ratio: f32,
    pub time_zone: String,
}

impl Environment {
    /// What the web reads from `navigator` and `Intl`, read from the OS, `LANG`,
    /// `TZ` and `/etc/localtime`; the window supplies its size and scale.
    pub fn detect(app_version: &str, (width, height): (f32, f32), pixel_ratio: f32) -> Self {
        let os = os_name(
            std::env::consts::OS,
            std::env::consts::ARCH,
            macos_version().as_deref(),
        );
        let localtime = std::fs::read_link("/etc/localtime")
            .ok()
            .map(|path| path.to_string_lossy().into_owned());
        Self {
            user_agent: user_agent(app_version, &os),
            platform: os,
            language: language(std::env::var("LANG").ok().as_deref()),
            viewport: viewport(width, height),
            pixel_ratio,
            time_zone: time_zone(std::env::var("TZ").ok().as_deref(), localtime.as_deref()),
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_version() -> Option<String> {
    let out = std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    String::from_utf8(out.stdout)
        .ok()
        .map(|v| v.trim().to_owned())
}

#[cfg(not(target_os = "macos"))]
fn macos_version() -> Option<String> {
    None
}

/// `1320x860`, the window's logical size in whole points.
pub fn viewport(width: f32, height: f32) -> String {
    format!("{}x{}", width.round(), height.round())
}

pub fn user_agent(app_version: &str, os: &str) -> String {
    format!("Autopilot native/{app_version} (GPUI; {os})")
}

/// `macOS 15.1 arm64`, or `linux x86_64` elsewhere.
pub fn os_name(os: &str, arch: &str, macos_version: Option<&str>) -> String {
    if os == "macos" {
        format!("macOS {} {arch}", macos_version.unwrap_or_default())
    } else {
        format!("{os} {arch}")
    }
}

/// `en_GB.UTF-8` → `en-GB`, as `navigator.language` spells it.
pub fn language(lang: Option<&str>) -> String {
    lang.and_then(|lang| lang.split('.').next().map(|tag| tag.replace('_', "-")))
        .filter(|tag| !tag.is_empty() && tag != "C" && tag != "POSIX")
        .unwrap_or_else(|| "en".to_owned())
}

/// `TZ` when set, else the zone `/etc/localtime` links to.
pub fn time_zone(tz: Option<&str>, localtime: Option<&str>) -> String {
    if let Some(tz) = tz.filter(|tz| !tz.is_empty()) {
        return tz.to_owned();
    }
    localtime
        .and_then(|path| path.split("zoneinfo/").nth(1).map(str::to_owned))
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClientError {
    pub at: String,
    /// The contract's kinds; native errors are all `error`.
    pub kind: &'static str,
    pub message: String,
}

/// `/api/version`: what the control plane is running.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Version {
    pub sha: String,
    pub branch: String,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filed {
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub issue: Option<Issue>,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Earlier reports of the symptom the issue links.
    #[serde(default)]
    pub earlier: Vec<EarlierAttempt>,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Issue {
    pub number: i64,
    pub url: String,
}

/// What a view has on show when a report is opened. The app has no router,
/// so each view states its own route.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    /// The view's name in reports (the former web view names for the
    /// built-in views) and its label.
    pub name: String,
    pub label: String,
    pub route: String,
    pub workstream: Option<Workstream>,
    /// The ticket on show, and what is loaded of it.
    pub task_id: Option<String>,
    pub task: Option<TaskOnShow>,
    /// The project the view itself has open, ahead of the window's scope.
    pub project_id: Option<String>,
}

impl Shown {
    /// A view with nothing more specific on show.
    pub fn view(id: &str, label: &str) -> Self {
        Self {
            name: id.to_owned(),
            label: label.to_owned(),
            route: id.to_owned(),
            ..Default::default()
        }
    }

    pub fn engineering(workstream: Option<Workstream>) -> Self {
        Self {
            name: "workspace".to_owned(),
            label: "Engineering".to_owned(),
            route: match &workstream {
                Some(ws) => format!("engineering/workstream/{}", ws.id),
                None => "engineering".to_owned(),
            },
            workstream,
            ..Default::default()
        }
    }

    pub fn design(task_id: Option<String>, task: Option<TaskOnShow>) -> Self {
        Self {
            name: "design".to_owned(),
            label: "Design".to_owned(),
            route: match &task_id {
                Some(id) => format!("design/task/{id}"),
                None => "design".to_owned(),
            },
            task_id,
            task,
            ..Default::default()
        }
    }

    pub fn planning(tab: &str) -> Self {
        Self {
            name: "board".to_owned(),
            label: "Planning".to_owned(),
            route: format!("planning/{tab}"),
            ..Default::default()
        }
    }

    pub fn projects(opened: Option<(&str, &str)>) -> Self {
        Self {
            name: "projects".to_owned(),
            label: "Projects".to_owned(),
            route: match opened {
                Some((id, tab)) => format!("projects/{id}/{tab}"),
                None => "projects".to_owned(),
            },
            project_id: opened.map(|(id, _)| id.to_owned()),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskOnShow {
    pub id: String,
    pub title: String,
    pub status: String,
    pub project_id: String,
}

/// What the window showed when the report was opened.
pub struct Snapshot<'a> {
    pub shown: Shown,
    /// The selected project tab; `None` is All Work.
    pub project_filter: Option<String>,
    pub projects: &'a [Project],
    pub runtimes: &'a [Runtime],
    pub harnesses: &'a [Harness],
    pub connection: &'a str,
    /// The window URL stand-in: the web deep link for this screen.
    pub url: String,
    pub version: Option<Version>,
    pub environment: Environment,
    pub errors: Vec<ClientError>,
    pub now: String,
    pub here: Here,
    /// The call the report starts from, when it starts from an error.
    pub failing_call: Option<FailingCall>,
}

/// What this computer calls itself: the machine id the app and its workers
/// both report, the host name, and the device name the app registers with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Here {
    pub machine_id: Option<String>,
    pub host: Option<String>,
    pub name: String,
}

impl Here {
    pub fn detect() -> Self {
        Self {
            machine_id: crate::machine::machine_id(),
            host: crate::machine::host_name(),
            name: crate::client_identity::device_name(),
        }
    }
}

impl Here {
    /// Whether `runtime` reports this computer's machine id.
    pub fn same_machine(&self, runtime: &Runtime) -> bool {
        self.machine_id
            .as_deref()
            .is_some_and(|id| runtime.machine_id.as_deref() == Some(id))
    }

    /// Whether `runtime`, a worker that predates machine ids, is on this host.
    pub fn same_host(&self, runtime: &Runtime) -> bool {
        let Some(host) = self.host.as_deref().filter(|host| !host.is_empty()) else {
            return false;
        };
        runtime.machine_id.is_none()
            && runtime
                .host
                .as_deref()
                .is_some_and(|h| h.eq_ignore_ascii_case(host))
    }

    /// Whether `runtime` runs on this computer, by machine id or else host.
    pub fn runs(&self, runtime: &Runtime) -> bool {
        self.same_machine(runtime) || self.same_host(runtime)
    }
}

/// The computer the user is on, with the runtime registered for it: the one
/// reporting the same machine id, else (for a worker that predates machine
/// ids) the one on the same host.
pub fn computer(here: &Here, runtimes: &[Runtime]) -> Computer {
    let runtime = runtimes
        .iter()
        .find(|r| here.same_machine(r))
        .or_else(|| runtimes.iter().find(|r| here.same_host(r)));
    let name = runtime
        .map(|r| r.name_or_id().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| here.name.clone());
    Computer {
        name: clip(&name, 500),
        machine_id: here.machine_id.as_deref().map(|id| clip(id, 80)),
        host: here.host.as_deref().map(|host| clip(host, 300)),
        runtime: runtime.map(|r| ComputerRuntime {
            id: clip(&r.id, 200),
            name: clip(r.name_or_id(), 500),
            status: clip(&r.status, 40),
        }),
    }
}

/// Who makes the calls in a chat on `surface`; `None` for a chat this client
/// does not know.
pub fn caller_kind(surface: ChatSurface) -> Option<CallerKind> {
    match surface {
        ChatSurface::Workstream => Some(CallerKind::Workstream),
        ChatSurface::Canvas => Some(CallerKind::Canvas),
        ChatSurface::Planning | ChatSurface::Breakout | ChatSurface::Supervisor => {
            Some(CallerKind::Pm)
        }
        ChatSurface::Design => Some(CallerKind::Design),
        ChatSurface::Unknown => None,
    }
}

/// The plugin tool a command calls (`autopilot tool <key> '<json>'`), if it
/// calls one.
pub fn plugin_tool_key(command: &str) -> Option<&str> {
    let mut words = command.split_whitespace();
    while let Some(word) = words.next() {
        if word.rsplit('/').next() == Some("autopilot") && words.next() == Some("tool") {
            return words
                .next()
                .map(|key| key.trim_matches(|c| c == '\'' || c == '"'))
                .filter(|key| !key.is_empty());
        }
    }
    None
}

/// The failing call a report from this tool call carries: the chat it was
/// made in, who made it, the tool (a plugin tool's key when the command
/// called one) and the error as recorded. `None` for a call that did not
/// fail or a chat this client does not know.
pub fn failing_call(chat: &ChatRef, call: &ToolCall) -> Option<FailingCall> {
    if call.ok() || call.started() {
        return None;
    }
    let caller_kind = caller_kind(chat.surface)?;
    let command = call.command();
    let tool_id = command
        .and_then(plugin_tool_key)
        .unwrap_or_else(|| call.name());
    let output = call.output().trim();
    let error = if output.is_empty() {
        call.outcome()
    } else {
        format!("{output}\n\n{}", call.outcome())
    };
    let surface = serde_json::to_value(chat.surface)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    Some(FailingCall {
        surface,
        surface_id: clip(&chat.id, 200),
        caller_kind,
        tool_id: clip(tool_id, 200),
        command: command.map(|command| clip(command, 4000)),
        error: clip_end(&error, 20_000),
    })
}

/// What made the call, in words: "canvas turn".
pub fn caller_label(kind: CallerKind) -> &'static str {
    match kind {
        CallerKind::Workstream => "workstream run",
        CallerKind::Canvas => "canvas turn",
        CallerKind::Pm => "PM turn",
        CallerKind::Design => "design turn",
    }
}

/// The title a report from a failing call starts with.
pub fn failing_call_title(call: &FailingCall) -> String {
    clip(
        &format!("{} failed in a {}", call.tool_id, caller_label(call.caller_kind)),
        MAX_TITLE,
    )
}

/// The line over a failing call's error in the dialog:
/// "Failing call · autopilot.canvas.capture · canvas turn".
pub fn failing_call_line(call: &FailingCall) -> String {
    format!("Failing call · {} · {}", call.tool_id, caller_label(call.caller_kind))
}

/// Issue numbers from what the user typed: `#573, 583 #590`. Duplicates and
/// anything that is not a number are dropped; at most [`MAX_EARLIER`].
pub fn issue_numbers(text: &str) -> Vec<i64> {
    let mut numbers = Vec::new();
    for word in text.split(|c: char| c == ',' || c.is_whitespace()) {
        let Ok(number) = word.trim_start_matches('#').parse::<i64>() else {
            continue;
        };
        if number > 0 && !numbers.contains(&number) && numbers.len() < MAX_EARLIER {
            numbers.push(number);
        }
    }
    numbers
}

/// The filed issue's line about earlier reports: "Linked #573 and #583 as
/// earlier attempts (1 pull request)."
pub fn earlier_line(earlier: &[EarlierAttempt]) -> Option<String> {
    if earlier.is_empty() {
        return None;
    }
    let issues = earlier
        .iter()
        .map(|attempt| format!("#{}", attempt.number))
        .collect::<Vec<_>>()
        .join(", ");
    let prs: usize = earlier.iter().map(|a| a.pull_requests.len()).sum();
    Some(format!(
        "Linked {issues} as earlier attempt{} ({prs} pull request{}).",
        plural(earlier.len()),
        plural(prs)
    ))
}

pub fn context(snapshot: Snapshot<'_>) -> Context {
    let shown = snapshot.shown;
    let workstream = shown.workstream.as_ref();
    let loaded = shown
        .task
        .as_ref()
        .filter(|task| shown.task_id.as_deref() == Some(task.id.as_str()));
    let task = shown.task_id.clone().map(|id| match loaded {
        Some(task) => TaskRef {
            id,
            title: clip(&task.title, 500),
            status: Some(clip(&task.status, 80)),
        },
        _ => TaskRef {
            id,
            title: "(not loaded)".to_owned(),
            status: None,
        },
    });
    let project_id = shown
        .project_id
        .clone()
        .or_else(|| workstream.map(|ws| ws.project_id.clone()))
        .or_else(|| loaded.map(|task| task.project_id.clone()))
        .or_else(|| snapshot.project_filter.clone())
        .filter(|id| !id.is_empty());
    let project = project_id.map(|id| {
        let name = snapshot
            .projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| clip(&p.name, 500))
            .unwrap_or_else(|| "(unknown)".to_owned());
        NamedRef { id, name }
    });
    let version = snapshot.version.unwrap_or_default();
    Context {
        reported_at: snapshot.now,
        view: View {
            name: clip(&shown.name, 80),
            label: clip(&shown.label, 80),
            route: clip(&shown.route, 500),
            url: clip(&snapshot.url, 2000),
        },
        selection: Selection {
            project_filter: snapshot
                .project_filter
                .clone()
                .unwrap_or_else(|| "all".to_owned()),
            project,
            workstream: workstream.map(|ws| WorkstreamRef {
                id: ws.id.clone(),
                title: clip(&ws.title, 500),
                status: clip(&ws.status, 80),
                branch: clip(&ws.branch, 300),
            }),
            project_task: task,
        },
        app: AppInfo {
            commit: clip(&version.sha, 64),
            branch: clip(&version.branch, 300),
            started_at: clip(&version.started_at, 40),
            shell: "native",
            desktop_platform: Some(autopilot_contracts::computers::process_platform(std::env::consts::OS)),
        },
        runtime: RuntimeInfo {
            connection: clip(snapshot.connection, 40),
            runtimes_online: snapshot
                .runtimes
                .iter()
                .filter(|r| r.status == "online")
                .count(),
            runtimes: snapshot
                .runtimes
                .iter()
                .take(50)
                .map(|r| RuntimeRef {
                    name: clip(&r.name, 500),
                    status: clip(&r.status, 40),
                    active_runs: r.active_runs.max(0),
                    os: r.os.as_deref().map(|os| clip(os, 80)),
                })
                .collect(),
            harnesses: snapshot
                .harnesses
                .iter()
                .filter(|h| h.installed)
                .take(50)
                .map(|h| HarnessRef {
                    id: clip(&h.id, 200),
                    name: clip(&h.name, 500),
                    status: clip(&h.status, 40),
                    version: h.version.as_deref().map(|v| clip(v, 80)),
                })
                .collect(),
            ui_stall: None,
        },
        environment: snapshot.environment,
        errors: snapshot.errors.into_iter().take(MAX_ERRORS).collect(),
        computer: computer(&snapshot.here, snapshot.runtimes),
        failing_call: snapshot.failing_call,
    }
}

fn clip(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

/// The last `max` characters: an error's end says what failed.
fn clip_end(value: &str, max: usize) -> String {
    let count = value.chars().count();
    value.chars().skip(count.saturating_sub(max)).collect()
}

/// The web's `formatBytes`.
pub fn format_bytes(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1024.0 / 1024.0)
    } else {
        format!("{} KB", ((bytes as f64 / 1024.0).round() as usize).max(1))
    }
}

/// The details line: "Engineering · Mac Studio · 2 recent errors", with the
/// failing tool first when the report starts from one.
pub fn summary(context: &Context) -> String {
    let count = context.errors.len();
    let call = context
        .failing_call
        .as_ref()
        .map(|call| format!("{} failed · ", call.tool_id))
        .unwrap_or_default();
    format!(
        "{call}{} · {} · {count} recent error{}",
        context.view.label,
        context.computer.name,
        plural(count)
    )
}

pub fn can_submit(title: &str) -> bool {
    !title.trim().is_empty()
}

pub fn request_body(
    title: &str,
    description: &str,
    context: &Context,
    screenshot_png: Option<&[u8]>,
    earlier_issues: &[i64],
) -> Value {
    json!({
        "title": clip(title.trim(), MAX_TITLE),
        "description": clip(description, MAX_DESCRIPTION),
        "context": context,
        "screenshot": screenshot_png.map(|png| format!("data:image/png;base64,{}", base64(png))),
        "earlierIssues": earlier_issues,
    })
}

pub fn version(client: &ApiClient) -> ApiResult<Version> {
    client.get_json("/api/version")
}

pub fn submit(client: &ApiClient, body: Value) -> ApiResult<Filed> {
    let value = client.send_json("POST", "/api/bug-reports", body)?;
    serde_json::from_value(value).map_err(|error| crate::api::ApiError::Decode(error.to_string()))
}

/* ------------------------------------------------------------------ */
/* Recent errors                                                       */
/* ------------------------------------------------------------------ */

static ERRORS: Mutex<VecDeque<ClientError>> = Mutex::new(VecDeque::new());

/// Keep an error for the next report (`clientErrors`): the newest
/// `MAX_ERRORS`, oldest first.
pub fn record_error(message: impl Into<String>) {
    let message: String = message.into();
    let message = clip(message.trim(), MAX_MESSAGE);
    if message.is_empty() {
        return;
    }
    let Ok(mut errors) = ERRORS.lock() else {
        return;
    };
    if errors.back().is_some_and(|last| last.message == message) {
        return;
    }
    if errors.len() == MAX_ERRORS {
        errors.pop_front();
    }
    errors.push_back(ClientError {
        at: now_iso(),
        kind: "error",
        message,
    });
}

pub fn recent_errors() -> Vec<ClientError> {
    ERRORS
        .lock()
        .map(|errors| errors.iter().cloned().collect())
        .unwrap_or_default()
}

/// UTC, `2026-11-12T18:04:05.000Z`, without a date crate.
pub fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    iso_from_millis(secs as i64)
}

pub fn iso_from_millis(millis: i64) -> String {
    let (days, rem) = (millis.div_euclid(86_400_000), millis.rem_euclid(86_400_000));
    let (year, month, day) = crate::present::civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_probes_spell_what_the_web_reports() {
        assert_eq!(
            os_name("macos", "aarch64", Some("15.1")),
            "macOS 15.1 aarch64"
        );
        assert_eq!(os_name("macos", "aarch64", None), "macOS  aarch64");
        assert_eq!(os_name("linux", "x86_64", None), "linux x86_64");
        assert_eq!(viewport(1319.6, 860.0), "1320x860");
        assert_eq!(
            user_agent("0.1.0", "linux x86_64"),
            "Autopilot native/0.1.0 (GPUI; linux x86_64)"
        );
        assert_eq!(language(Some("en_GB.UTF-8")), "en-GB");
        assert_eq!(language(Some("nl_NL")), "nl-NL");
        assert_eq!(language(Some("C")), "en");
        assert_eq!(language(Some("POSIX.UTF-8")), "en");
        assert_eq!(language(Some("")), "en");
        assert_eq!(language(None), "en");
        assert_eq!(
            time_zone(Some("Europe/Amsterdam"), Some("/x/zoneinfo/UTC")),
            "Europe/Amsterdam"
        );
        assert_eq!(
            time_zone(Some(""), Some("/var/db/timezone/zoneinfo/Europe/London")),
            "Europe/London"
        );
        assert_eq!(time_zone(None, Some("/etc/UTC")), "");
        assert_eq!(time_zone(None, None), "");
    }

    fn environment() -> Environment {
        Environment {
            user_agent: "Autopilot native".into(),
            platform: "darwin".into(),
            language: "en-GB".into(),
            viewport: "1320x860".into(),
            pixel_ratio: 2.0,
            time_zone: "Europe/Amsterdam".into(),
        }
    }

    fn snapshot(shown: Shown, projects: &[Project]) -> Snapshot<'_> {
        Snapshot {
            shown,
            project_filter: None,
            projects,
            runtimes: &[],
            harnesses: &[],
            connection: "live",
            url: "autopilot://engineering".into(),
            version: Some(Version {
                sha: "abc123".into(),
                branch: "main".into(),
                started_at: "2026-11-12T10:00:00.000Z".into(),
            }),
            environment: environment(),
            errors: Vec::new(),
            now: "2026-11-12T18:00:00.000Z".into(),
            here: Here {
                machine_id: Some("mach_here".into()),
                host: Some("studio".into()),
                name: "Studio app".into(),
            },
            failing_call: None,
        }
    }

    fn runtime(id: &str, name: &str, machine: Option<&str>, host: Option<&str>) -> Runtime {
        Runtime {
            id: id.into(),
            name: name.into(),
            status: "online".into(),
            machine_id: machine.map(Into::into),
            host: host.map(Into::into),
            ..Default::default()
        }
    }

    #[test]
    fn the_report_names_this_computer_and_its_runtime() {
        let runtimes = [
            runtime("rt_mbp", "MacBook Pro", Some("mach_other"), Some("mbp")),
            runtime("rt_studio", "Mac Studio", Some("mach_here"), Some("studio")),
        ];
        let mut snap = snapshot(Shown::engineering(None), &[]);
        snap.runtimes = &runtimes;
        let value = serde_json::to_value(context(snap)).expect("json");
        assert_eq!(
            value["computer"],
            json!({
                "name": "Mac Studio",
                "machineId": "mach_here",
                "host": "studio",
                "runtime": { "id": "rt_studio", "name": "Mac Studio", "status": "online" },
            })
        );
        assert!(value.get("failingCall").is_none(), "only a report from a call carries one");
        autopilot_contracts::parse::<autopilot_contracts::bug_report::BugReportContext>(&value)
            .expect("the context passes the contract");
    }

    #[test]
    fn a_computer_without_a_runtime_is_named_by_the_app() {
        let here = Here {
            machine_id: Some("mach_here".into()),
            host: Some("studio".into()),
            name: "Studio app".into(),
        };
        let other = [runtime("rt_mbp", "MacBook Pro", Some("mach_other"), Some("studio"))];
        let found = computer(&here, &other);
        assert_eq!(found.name, "Studio app");
        assert_eq!(found.runtime, None, "a runtime with another machine id is another computer");
        let older = [runtime("rt_old", "Old worker", None, Some("STUDIO"))];
        assert_eq!(
            computer(&here, &older).runtime.map(|r| r.id),
            Some("rt_old".to_owned()),
            "a worker without a machine id matches by host"
        );
    }

    #[test]
    fn a_failed_call_becomes_the_failing_call_of_a_report() {
        let chat = ChatRef {
            surface: ChatSurface::Canvas,
            id: "pchat_1".into(),
        };
        let data = json!({
            "name": "Bash", "ok": false, "exitCode": 1,
            "command": "autopilot tool autopilot.canvas.capture '{\"frame\":\"f1\"}'",
            "output": "{\"error\":\"No checkout is recorded\"}",
        });
        let call = failing_call(&chat, &ToolCall::from_data(&data)).expect("failed");
        assert_eq!(call.surface, "canvas");
        assert_eq!(call.surface_id, "pchat_1");
        assert_eq!(call.caller_kind, CallerKind::Canvas);
        assert_eq!(call.tool_id, "autopilot.canvas.capture");
        assert_eq!(
            call.error,
            "{\"error\":\"No checkout is recorded\"}\n\nCommand failed with exit code 1."
        );
        assert_eq!(failing_call_title(&call), "autopilot.canvas.capture failed in a canvas turn");
        assert_eq!(
            failing_call_line(&call),
            "Failing call · autopilot.canvas.capture · canvas turn"
        );

        let pm = ChatRef {
            surface: ChatSurface::Planning,
            id: "proj_1".into(),
        };
        let read = json!({ "name": "Read", "ok": false });
        let call = failing_call(&pm, &ToolCall::from_data(&read)).expect("failed");
        assert_eq!((call.caller_kind, call.tool_id.as_str()), (CallerKind::Pm, "Read"));
        assert_eq!(call.error, "Call failed.");
        assert_eq!(call.command, None);

        let ok = json!({ "name": "Read", "ok": true });
        assert!(failing_call(&pm, &ToolCall::from_data(&ok)).is_none());
        let unknown = ChatRef {
            surface: ChatSurface::Unknown,
            id: "x".into(),
        };
        assert!(failing_call(&unknown, &ToolCall::from_data(&read)).is_none());
    }

    #[test]
    fn a_report_from_a_call_passes_the_contract() {
        let mut snap = snapshot(Shown::engineering(None), &[]);
        snap.failing_call = Some(FailingCall {
            surface: "workstream".into(),
            surface_id: "ws_1".into(),
            caller_kind: CallerKind::Workstream,
            tool_id: "image.add".into(),
            command: None,
            error: "boom".into(),
        });
        let built = context(snap);
        assert_eq!(summary(&built), "image.add failed · Engineering · Studio app · 0 recent errors");
        let body = request_body("t", "", &built, None, &[573]);
        assert_eq!(body["context"]["failingCall"]["callerKind"], "workstream");
        assert_eq!(body["earlierIssues"], json!([573]));
        autopilot_contracts::parse::<autopilot_contracts::bug_report::BugReportRequest>(&body)
            .expect("the request passes the contract");
    }

    #[test]
    fn plugin_tool_keys_and_issue_numbers_are_read_from_what_was_typed() {
        assert_eq!(plugin_tool_key("autopilot tool image.add '{}'"), Some("image.add"));
        assert_eq!(
            plugin_tool_key("cd /x && /usr/local/bin/autopilot tool 'autopilot.canvas.read' '{}'"),
            Some("autopilot.canvas.read")
        );
        assert_eq!(plugin_tool_key("autopilot pr open --title x"), None);
        assert_eq!(plugin_tool_key("ls"), None);
        assert_eq!(issue_numbers("#573, 583 #573 abc -2 0"), vec![573, 583]);
        assert_eq!(issue_numbers(""), Vec::<i64>::new());
        assert_eq!(issue_numbers(&(1..30).map(|n| n.to_string()).collect::<Vec<_>>().join(" ")).len(), MAX_EARLIER);
    }

    #[test]
    fn the_filed_line_counts_earlier_attempts_and_their_pull_requests() {
        assert_eq!(earlier_line(&[]), None);
        let attempt = |number, prs: usize| EarlierAttempt {
            number,
            url: String::new(),
            title: String::new(),
            state: String::new(),
            pull_requests: (0..prs)
                .map(|n| autopilot_contracts::bug_report::BugReportPullRequest {
                    number: n as i64,
                    url: String::new(),
                    title: String::new(),
                    state: "merged".into(),
                })
                .collect(),
        };
        assert_eq!(
            earlier_line(&[attempt(573, 1), attempt(583, 0)]).as_deref(),
            Some("Linked #573, #583 as earlier attempts (1 pull request).")
        );
    }

    #[test]
    fn routes_name_the_native_screens() {
        let ws = Workstream {
            id: "ws_1".into(),
            ..Default::default()
        };
        assert_eq!(Shown::engineering(None).route, "engineering");
        assert_eq!(
            Shown::engineering(Some(ws)).route,
            "engineering/workstream/ws_1"
        );
        assert_eq!(Shown::design(None, None).route, "design");
        assert_eq!(
            Shown::design(Some("ptask_1".into()), None).route,
            "design/task/ptask_1"
        );
        assert_eq!(
            Shown::planning("conversation").route,
            "planning/conversation"
        );
        assert_eq!(Shown::projects(None).route, "projects");
        assert_eq!(
            Shown::projects(Some(("proj_1", "overview"))).route,
            "projects/proj_1/overview"
        );
        assert_eq!(Shown::view("acme.kanban", "Kanban").route, "acme.kanban");
    }

    #[test]
    fn context_matches_the_contract_shape() {
        let workstream = Workstream {
            id: "ws_1".into(),
            project_id: "proj_1".into(),
            title: "Fix login".into(),
            status: "running".into(),
            branch: "autopilot/fix-login".into(),
            ..Default::default()
        };
        let projects = [Project {
            id: "proj_1".into(),
            name: "Notes API".into(),
            ..Default::default()
        }];
        let value = serde_json::to_value(context(snapshot(
            Shown::engineering(Some(workstream)),
            &projects,
        )))
        .expect("json");
        assert_eq!(value["view"]["name"], "workspace");
        assert_eq!(value["view"]["label"], "Engineering");
        assert_eq!(value["view"]["route"], "engineering/workstream/ws_1");
        assert_eq!(value["selection"]["projectFilter"], "all");
        assert_eq!(value["selection"]["project"]["name"], "Notes API");
        assert_eq!(
            value["selection"]["workstream"]["branch"],
            "autopilot/fix-login"
        );
        assert_eq!(value["selection"]["projectTask"], Value::Null);
        assert_eq!(value["app"]["shell"], "native");
        assert_eq!(value["app"]["commit"], "abc123");
        assert_eq!(value["app"]["startedAt"], "2026-11-12T10:00:00.000Z");
        assert_eq!(value["runtime"]["runtimesOnline"], 0);
        assert_eq!(value["runtime"]["uiStall"], Value::Null);
        assert_eq!(value["environment"]["pixelRatio"], 2.0);
        assert_eq!(value["environment"]["timeZone"], "Europe/Amsterdam");
        assert_eq!(value["reportedAt"], "2026-11-12T18:00:00.000Z");
    }

    #[test]
    fn a_design_ticket_not_loaded_is_named_as_such() {
        let mut snapshot = snapshot(Shown::design(Some("ptask_9".into()), None), &[]);
        snapshot.project_filter = Some("proj_2".into());
        let built = context(snapshot);
        let task = built.selection.project_task.expect("task");
        assert_eq!(task.title, "(not loaded)");
        assert_eq!(built.selection.project_filter, "proj_2");
        assert_eq!(built.selection.project.expect("project").name, "(unknown)");
        assert_eq!(built.view.label, "Design");
    }

    #[test]
    fn the_project_a_view_has_open_comes_before_the_window_scope() {
        let mut snapshot = snapshot(Shown::projects(Some(("proj_1", "harnesses"))), &[]);
        snapshot.project_filter = Some("proj_2".into());
        assert_eq!(
            context(snapshot).selection.project.expect("project").id,
            "proj_1"
        );
    }

    #[test]
    fn the_request_carries_a_png_data_url_and_trims_the_title() {
        let built = context(snapshot(Shown::engineering(None), &[]));
        let body = request_body("  Broken  ", "desc", &built, Some(&[1, 2, 3]), &[]);
        assert_eq!(body["title"], "Broken");
        assert_eq!(body["screenshot"], "data:image/png;base64,AQID");
        assert_eq!(
            request_body("t", "", &built, None, &[])["screenshot"],
            Value::Null
        );
        assert!(!can_submit("   "));
    }

    #[test]
    fn filed_results_decode_with_and_without_an_issue() {
        let filed: Filed = serde_json::from_value(json!({
            "ok": true, "dryRun": false, "issue": { "number": 42, "url": "https://github.com/x/y/issues/42" },
            "screenshotUrl": null, "warnings": ["w"], "body": "b"
        }))
        .expect("filed");
        assert_eq!(filed.issue.expect("issue").number, 42);
        let dry: Filed = serde_json::from_value(
            json!({ "ok": true, "dryRun": true, "issue": null, "warnings": [], "body": "md" }),
        )
        .expect("dry");
        assert!(dry.dry_run && dry.issue.is_none());
    }

    #[test]
    fn wording_and_time() {
        assert_eq!(format_bytes(100), "1 KB");
        assert_eq!(format_bytes(300 * 1024), "300 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024 / 2), "1.5 MB");
        assert_eq!(iso_from_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso_from_millis(1_794_506_645_123),
            "2026-11-12T18:04:05.123Z"
        );
    }

    #[test]
    fn recent_errors_keep_the_newest_and_skip_repeats() {
        for ix in 0..25 {
            record_error(format!("boom {ix}"));
        }
        record_error("boom 24");
        let errors = recent_errors();
        assert_eq!(errors.len(), MAX_ERRORS);
        assert_eq!(errors.last().expect("last").message, "boom 24");
        assert_eq!(errors[0].message, "boom 5");
        assert_eq!(errors[0].kind, "error");
    }
}
