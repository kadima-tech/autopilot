//! The app's bug reporter (`bug-report.ts`): a report becomes an issue in
//! Autopilot's own repository, its screenshot committed to an orphan branch
//! beside it, linked to the earlier reports of the same failing call.

use std::sync::LazyLock;

use autopilot_contracts::bug_report::{BugReportRequest, BUG_REPORT_LABEL, BUG_REPORT_MARKER, BUG_REPORT_MAX_EARLIER, BUG_REPORT_MAX_SCREENSHOT_BYTES};
use autopilot_contracts::js;
use autopilot_contracts::repeat_report::BUG_REPORT_EARLIER_HEADING;
use autopilot_contracts::schema::{Contract, PathSegment};
use base64::Engine;
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::account::{parse_config, Env};
use super::api::{api_request, redact_secrets, Credential, GithubError, Http};
use super::AUTOPILOT_REPOSITORY;
use crate::auth::encode_uri_component;

pub const BUG_REPORT_ASSET_BRANCH: &str = "bug-report-assets";
/// The prefix of a symptom key (`BUG_REPORT_SYMPTOM_PREFIX`).
pub const SYMPTOM_PREFIX: &str = "sym_";
/// GitHub rejects issue bodies longer than 65,536 characters.
const MAX_BODY_CHARS: usize = 65_000;

/// Where reports go: `AUTOPILOT_BUG_REPORT_REPO`, else Autopilot's own; a dry run files nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct BugReportOptions {
    pub repository: String,
    pub dry_run: bool,
}

/// `bugReportOptionsFromEnv`.
pub fn options_from_env(repository: Option<&str>, dry_run: Option<&str>) -> BugReportOptions {
    let repository = repository.map(js::trim).filter(|repository| !repository.is_empty()).unwrap_or(AUTOPILOT_REPOSITORY).to_string();
    let dry_run = matches!(js::trim(dry_run.unwrap_or_default()).to_lowercase().as_str(), "1" | "true" | "yes");
    BugReportOptions { repository, dry_run }
}

impl BugReportOptions {
    pub fn from_process() -> BugReportOptions {
        options_from_env(std::env::var("AUTOPILOT_BUG_REPORT_REPO").ok().as_deref(), std::env::var("AUTOPILOT_BUG_REPORT_DRY_RUN").ok().as_deref())
    }
}

/// Why a report was not filed: the request itself (a 400), or GitHub.
#[derive(Debug, Clone, PartialEq)]
pub enum BugReportError {
    Input(String),
    Github(GithubError),
}

impl From<GithubError> for BugReportError {
    fn from(err: GithubError) -> BugReportError {
        BugReportError::Github(err)
    }
}

/* ------------------------------------------------------------------ */
/* Markdown                                                            */
/* ------------------------------------------------------------------ */

static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn squashed(value: Option<&str>) -> String {
    js::trim(&SPACE.replace_all(value.unwrap_or_default(), " ")).to_string()
}

fn cell(value: Option<&str>) -> String {
    let text = squashed(value);
    if text.is_empty() {
        "—".into()
    } else {
        text.replace('|', "\\|")
    }
}

fn code(value: Option<&str>) -> String {
    let text = squashed(value);
    if text.is_empty() {
        return "—".into();
    }
    format!("`{}`", text.replace('`', "'").replace('|', "\\|"))
}

/// A fence one backtick longer than any run inside the content, so the block can't be closed early.
fn fenced(content: &str, lang: &str) -> String {
    static TICKS: LazyLock<Regex> = LazyLock::new(|| Regex::new("`+").unwrap());
    let longest = TICKS.find_iter(content).map(|run| run.as_str().len()).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    format!("{fence}{lang}\n{content}\n{fence}")
}

fn table(rows: &[(&str, String)]) -> String {
    let mut lines = vec!["| | |".to_string(), "|---|---|".to_string()];
    lines.extend(rows.iter().map(|(key, value)| format!("| **{key}** | {value} |")));
    lines.join("\n")
}

fn str_at<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value.pointer(pointer).and_then(Value::as_str)
}

fn reference(name: Option<&str>, id: Option<&str>, extra: Option<&str>) -> String {
    let Some(id) = id.filter(|id| !id.is_empty()) else { return "—".into() };
    let extra = extra.filter(|extra| !extra.is_empty()).map(|extra| format!(" · {}", cell(Some(extra)))).unwrap_or_default();
    format!("{} ({}){extra}", cell(name), code(Some(id)))
}

fn shell_label(shell: &str) -> &'static str {
    match shell {
        "tauri" => "Tauri desktop app",
        "electron" => "Electron desktop app",
        "browser" => "Browser",
        _ => "Native app (GPUI)",
    }
}

fn caller_label(kind: &str) -> &'static str {
    match kind {
        "workstream" => "Engineering run",
        "canvas" => "Canvas turn",
        "pm" => "PM turn",
        _ => "Design turn",
    }
}

/// Ids, timestamps and numbers vary between two reports of one failure.
fn normalize_error(error: &str) -> String {
    static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}t[\d:.]+z?").unwrap());
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[a-z]+_[0-9a-f]{6,}\b").unwrap());
    static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
    let lower = error.to_lowercase();
    let timed = TIME.replace_all(&lower, "<time>");
    let identified = ID.replace_all(&timed, "<id>");
    let numbered = DIGITS.replace_all(&identified, "#");
    js::slice(js::trim(&SPACE.replace_all(&numbered, " ")), 0, 500)
}

/// `bugReportSymptom`: who called, which tool, and the error with what varies
/// between attempts taken out. Two reports of the same failure get the same key.
pub fn symptom(call: &Value) -> String {
    let parts = [str_at(call, "/callerKind").unwrap_or_default().to_string(), js::trim(str_at(call, "/toolId").unwrap_or_default()).to_string(), normalize_error(str_at(call, "/error").unwrap_or_default())];
    let hash = Sha256::digest(parts.join("\n").as_bytes());
    let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{SYMPTOM_PREFIX}{}", &hex[..12])
}

fn computer_cell(computer: Option<&Value>) -> String {
    let Some(computer) = computer.filter(|computer| computer.is_object()) else { return "—".into() };
    let mut parts = vec![cell(str_at(computer, "/name"))];
    match computer.get("runtime").filter(|runtime| runtime.is_object()) {
        Some(runtime) => parts.push(format!("runtime {} · {}", code(str_at(runtime, "/id")), cell(str_at(runtime, "/status")))),
        None => parts.push("no runtime on this computer".into()),
    }
    if let Some(machine) = str_at(computer, "/machineId").filter(|machine| !machine.is_empty()) {
        parts.push(format!("machine {}", code(Some(machine))));
    }
    if let Some(host) = str_at(computer, "/host").filter(|host| !host.is_empty()) {
        parts.push(format!("host {}", code(Some(host))));
    }
    parts.join(" · ")
}

fn failing_call_section(call: &Value) -> String {
    let mut rows = vec![
        ("Surface", format!("{} ({})", code(str_at(call, "/surface")), code(str_at(call, "/surfaceId")))),
        ("Caller", caller_label(str_at(call, "/callerKind").unwrap_or_default()).to_string()),
        ("Tool", code(str_at(call, "/toolId"))),
        ("Symptom", code(Some(&symptom(call)))),
    ];
    if let Some(command) = str_at(call, "/command").filter(|command| !command.is_empty()) {
        rows.push(("Command", code(Some(command))));
    }
    let error = js::trim(str_at(call, "/error").unwrap_or_default());
    ["### Failing call".to_string(), table(&rows), fenced(if error.is_empty() { "(no error text)" } else { error }, "text")].join("\n\n")
}

fn link(number: i64, url: &str) -> String {
    if url.is_empty() {
        format!("#{number}")
    } else {
        format!("[#{number}]({url})")
    }
}

/// An earlier report of the same symptom (`BugReportEarlierAttempt`).
#[derive(Debug, Clone, PartialEq)]
pub struct EarlierAttempt {
    pub number: i64,
    pub url: String,
    pub title: String,
    pub state: String,
    pub pull_requests: Vec<(i64, String, String, String)>,
}

impl EarlierAttempt {
    fn bare(number: i64) -> EarlierAttempt {
        EarlierAttempt { number, url: String::new(), title: String::new(), state: String::new(), pull_requests: Vec::new() }
    }

    pub fn json(&self) -> Value {
        let pulls: Vec<Value> = self.pull_requests.iter().map(|(number, url, title, state)| json!({ "number": number, "url": url, "title": title, "state": state })).collect();
        json!({ "number": self.number, "url": self.url, "title": self.title, "state": self.state, "pullRequests": pulls })
    }
}

fn earlier_section(earlier: &[EarlierAttempt]) -> String {
    let optional = |text: &str, wrap: fn(String) -> String| if text.is_empty() { String::new() } else { wrap(cell(Some(text))) };
    let lines: Vec<String> = earlier
        .iter()
        .map(|attempt| {
            let head = format!("- {}{}{}", link(attempt.number, &attempt.url), optional(&attempt.title, |title| format!(" {title}")), optional(&attempt.state, |state| format!(" ({state})")));
            let pulls = if attempt.pull_requests.is_empty() {
                "none linked".to_string()
            } else {
                attempt.pull_requests.iter().map(|(number, url, title, state)| format!("{}{} ({})", link(*number, url), optional(title, |title| format!(" {title}")), cell(Some(state)))).collect::<Vec<_>>().join("; ")
            };
            format!("{head}\n  - Pull requests: {pulls}")
        })
        .collect();
    [BUG_REPORT_EARLIER_HEADING.to_string(), "This symptom was reported before and still fails after these attempts.".to_string(), lines.join("\n")].join("\n\n")
}

fn number_text(value: Option<&Value>) -> String {
    js::number(js::to_number(value))
}

/// `buildBugReportBody`: the issue's Markdown, under GitHub's size limit.
pub fn build_body(description: &str, context: &Value, screenshot_url: Option<&str>, earlier: &[EarlierAttempt]) -> String {
    let mut parts: Vec<String> = vec![BUG_REPORT_MARKER.to_string()];
    let description = js::trim(description);
    parts.push("### Description".into());
    parts.push(if description.is_empty() { "_No description provided._".into() } else { description.to_string() });
    if let Some(call) = context.get("failingCall").filter(|call| call.is_object()) {
        parts.push(failing_call_section(call));
    }
    if !earlier.is_empty() {
        parts.push(earlier_section(earlier));
    }
    if let Some(url) = screenshot_url.filter(|url| !url.is_empty()) {
        parts.push("### Screenshot".into());
        parts.push(format!("![Screenshot of the reported screen]({url})"));
    }

    let at = |pointer: &str| str_at(context, pointer);
    let present = |pointer: &str| context.pointer(pointer).filter(|value| value.is_object());
    let project = match present("/selection/project") {
        Some(_) => reference(at("/selection/project/name"), at("/selection/project/id"), None),
        None => code(at("/selection/projectFilter")),
    };
    let workstream = present("/selection/workstream").map_or_else(|| "—".to_string(), |_| reference(at("/selection/workstream/title"), at("/selection/workstream/id"), at("/selection/workstream/status")));
    let task = present("/selection/projectTask").map_or_else(|| "—".to_string(), |_| reference(at("/selection/projectTask/title"), at("/selection/projectTask/id"), at("/selection/projectTask/status")));
    parts.push("### Where it happened".into());
    parts.push(table(&[
        ("View", format!("{} ({})", cell(at("/view/label")), code(at("/view/name")))),
        ("Route", code(at("/view/route"))),
        ("Project", project),
        ("Workstream", workstream),
        ("Branch", code(at("/selection/workstream/branch"))),
        ("Planning task", task),
        ("Computer", computer_cell(context.get("computer"))),
        ("Reported at", code(at("/reportedAt"))),
    ]));

    let commit = at("/app/commit").unwrap_or_default();
    let platform = at("/app/desktopPlatform").filter(|platform| !platform.is_empty()).map(|platform| format!(" ({})", cell(Some(platform)))).unwrap_or_default();
    parts.push("### App".into());
    parts.push(table(&[
        ("Commit", if commit.is_empty() { "unknown".into() } else { format!("{} on {}", code(Some(&js::slice(commit, 0, 12))), code(at("/app/branch"))) }),
        ("Started", code(at("/app/startedAt"))),
        ("Shell", format!("{}{platform}", shell_label(at("/app/shell").unwrap_or_default()))),
    ]));

    let runtimes = context.pointer("/runtime/runtimes").and_then(Value::as_array).cloned().unwrap_or_default();
    let harnesses = context.pointer("/runtime/harnesses").and_then(Value::as_array).cloned().unwrap_or_default();
    let listed_runtimes = if runtimes.is_empty() {
        String::new()
    } else {
        let each: Vec<String> = runtimes
            .iter()
            .map(|runtime| {
                let runs = js::to_number(runtime.get("activeRuns"));
                let os = str_at(runtime, "/os").filter(|os| !os.is_empty()).map(|os| format!(", {}", cell(Some(os)))).unwrap_or_default();
                format!("{} ({}, {} active run{}{os})", cell(str_at(runtime, "/name")), cell(str_at(runtime, "/status")), js::number(runs), if runs == 1.0 { "" } else { "s" })
            })
            .collect();
        format!(" — {}", each.join("; "))
    };
    let listed_harnesses = if harnesses.is_empty() {
        "none detected".to_string()
    } else {
        harnesses
            .iter()
            .map(|harness| {
                let version = str_at(harness, "/version").filter(|version| !version.is_empty()).map(|version| format!(" {}", cell(Some(version)))).unwrap_or_default();
                format!("{}{version} ({})", cell(str_at(harness, "/name")), cell(str_at(harness, "/status")))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut runtime_lines = vec![
        format!("- Connection: {}", code(at("/runtime/connection"))),
        format!("- Runtimes online: {}/{}{listed_runtimes}", number_text(context.pointer("/runtime/runtimesOnline")), runtimes.len()),
        format!("- Harnesses: {listed_harnesses}"),
    ];
    if let Some(stall) = present("/runtime/uiStall") {
        runtime_lines.push(format!("- Last UI stall: {}ms in {}", js::number(js::to_number(stall.get("ms")).round()), code(str_at(stall, "/view"))));
    }
    parts.push("### Runtime".into());
    parts.push(runtime_lines.join("\n"));

    parts.push("### Environment".into());
    parts.push(table(&[
        ("User agent", code(at("/environment/userAgent"))),
        ("Platform", cell(at("/environment/platform"))),
        ("Language", cell(at("/environment/language"))),
        ("Viewport", format!("{} @{}x", cell(at("/environment/viewport")), number_text(context.pointer("/environment/pixelRatio")))),
        ("Time zone", cell(at("/environment/timeZone"))),
    ]));

    let errors = context.get("errors").and_then(Value::as_array).cloned().unwrap_or_default();
    if errors.is_empty() {
        parts.push("### Recent client errors".into());
        parts.push("_None recorded in this session._".into());
    } else {
        static LINE_START: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?m)^").unwrap());
        let log: Vec<String> = errors
            .iter()
            .map(|error| {
                let stack = str_at(error, "/stack").filter(|stack| !stack.is_empty()).map(|stack| format!("\n{}", LINE_START.replace_all(stack, "    "))).unwrap_or_default();
                format!("[{}] {}: {}{stack}", str_at(error, "/at").unwrap_or_default(), str_at(error, "/kind").unwrap_or_default(), str_at(error, "/message").unwrap_or_default())
            })
            .collect();
        let count = errors.len();
        parts.push(format!("### Recent client errors ({count})"));
        parts.push(format!("<details><summary>Show {count} error{}</summary>\n\n{}\n\n</details>", if count == 1 { "" } else { "s" }, fenced(&log.join("\n\n"), "text")));
    }

    let footer = "---\n_Filed from the Autopilot app bug reporter._";
    let head = parts.join("\n\n");
    let mut raw = js::stringify_pretty(context);
    let room = MAX_BODY_CHARS.saturating_sub(utf16_len(&head) + utf16_len(footer) + 200);
    if utf16_len(&raw) > room {
        raw = format!("{}\n… (truncated)", js::slice(&raw, 0, room));
    }
    let raw_block = format!("<details><summary>Raw context (JSON)</summary>\n\n{}\n\n</details>", fenced(&raw, "json"));
    let body = [head, raw_block, footer.to_string()].join("\n\n");
    if utf16_len(&body) > MAX_BODY_CHARS {
        return format!("{}\n\n…\n\n{footer}", js::slice(&body, 0, MAX_BODY_CHARS - utf16_len(footer) - 20));
    }
    body
}

/* ------------------------------------------------------------------ */
/* GitHub                                                              */
/* ------------------------------------------------------------------ */

/// The screenshot's bytes and file extension, or why it cannot be used.
fn decode_screenshot(data_url: &str) -> Result<(Vec<u8>, &'static str), BugReportError> {
    static DATA_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^data:image/(png|jpeg|webp);base64,(.+)$").unwrap());
    let invalid = || BugReportError::Input("The screenshot must be a PNG, JPEG or WebP data URL".into());
    let found = DATA_URL.captures(data_url).ok_or_else(invalid)?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(found[2].as_bytes()).map_err(|_| invalid())?;
    if bytes.is_empty() {
        return Err(BugReportError::Input("The screenshot is empty".into()));
    }
    if bytes.len() > BUG_REPORT_MAX_SCREENSHOT_BYTES {
        return Err(BugReportError::Input(format!(
            "The screenshot is {:.1} MB; the limit is {} MB",
            bytes.len() as f64 / 1024.0 / 1024.0,
            BUG_REPORT_MAX_SCREENSHOT_BYTES / 1024 / 1024
        )));
    }
    let extension = match &found[1] {
        "jpeg" => "jpg",
        "png" => "png",
        _ => "webp",
    };
    Ok((bytes, extension))
}

fn is_not_found(err: &GithubError) -> bool {
    static NOT_FOUND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)not found|HTTP 404").unwrap());
    NOT_FOUND.is_match(&err.message)
}

/// A repository's issues, through one credential (`createGithubClient`).
pub struct Client<'a> {
    pub http: &'a dyn Http,
    pub credential: Credential,
    pub owner: String,
    pub repo: String,
}

impl Client<'_> {
    async fn request(&self, path: &str, method: &'static str, body: Option<Value>) -> Result<Value, GithubError> {
        api_request(self.http, &self.credential, path, method, body.as_ref()).await
    }

    fn repo_path(&self) -> String {
        format!("/repos/{}/{}", self.owner, self.repo)
    }

    /// `uploadBugReportScreenshot`: the issues API has no image upload, so the
    /// screenshot is committed to an orphan branch in the same repository and
    /// linked by commit SHA; it inherits the repository's visibility.
    pub async fn upload_screenshot(&self, web_base: &str, data_url: &str, now_iso: &str) -> Result<String, BugReportError> {
        let (bytes, extension) = decode_screenshot(data_url)?;
        let repo_path = self.repo_path();
        let day = js::slice(now_iso, 0, 10);
        let stamp = now_iso.replace([':', '.'], "-");
        let mut random = [0u8; 4];
        getrandom::getrandom(&mut random).map_err(|err| BugReportError::Github(GithubError::new(err.to_string())))?;
        let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let file_path = format!("screenshots/{day}/{stamp}-{suffix}.{extension}");
        let blob = self.request(&format!("{repo_path}/git/blobs"), "POST", Some(json!({ "content": base64::engine::general_purpose::STANDARD.encode(&bytes), "encoding": "base64" }))).await?;
        let mut attempt = 0;
        loop {
            let head = match self.request(&format!("{repo_path}/git/ref/heads/{BUG_REPORT_ASSET_BRANCH}"), "GET", None).await {
                Ok(found) => found.pointer("/object/sha").and_then(Value::as_str).map(str::to_string),
                Err(err) if is_not_found(&err) => None,
                Err(err) => return Err(err.into()),
            };
            let base_tree = match &head {
                Some(head) => self.request(&format!("{repo_path}/git/commits/{head}"), "GET", None).await?.pointer("/tree/sha").and_then(Value::as_str).map(str::to_string),
                None => None,
            };
            let mut tree_body = json!({ "tree": [{ "path": file_path, "mode": "100644", "type": "blob", "sha": blob.get("sha") }] });
            if let Some(base_tree) = base_tree.filter(|tree| !tree.is_empty()) {
                tree_body["base_tree"] = json!(base_tree);
            }
            let tree = self.request(&format!("{repo_path}/git/trees"), "POST", Some(tree_body)).await?;
            let parents: Vec<&str> = head.as_deref().into_iter().collect();
            let commit = self.request(&format!("{repo_path}/git/commits"), "POST", Some(json!({ "message": format!("Add bug report screenshot {file_path}"), "tree": tree.get("sha"), "parents": parents }))).await?;
            let commit_sha = js::to_string(commit.get("sha")).unwrap_or_else(|| "undefined".into());
            let moved = match &head {
                Some(_) => self.request(&format!("{repo_path}/git/refs/heads/{BUG_REPORT_ASSET_BRANCH}"), "PATCH", Some(json!({ "sha": commit_sha, "force": false }))).await,
                None => self.request(&format!("{repo_path}/git/refs"), "POST", Some(json!({ "ref": format!("refs/heads/{BUG_REPORT_ASSET_BRANCH}"), "sha": commit_sha }))).await,
            };
            match moved {
                Ok(_) => return Ok(format!("{web_base}/{}/{}/blob/{commit_sha}/{file_path}?raw=true", self.owner, self.repo)),
                // Another report moved the branch between our read and write; rebuild on the new head once.
                Err(err) if attempt >= 1 => return Err(err.into()),
                Err(_) => attempt += 1,
            }
        }
    }

    fn warn(warnings: &mut Vec<String>, what: &str, err: &GithubError) {
        let reason = if err.auth { "the credential cannot read issues".to_string() } else { redact_secrets(&err.message) };
        warnings.push(format!("{what}: {reason}"));
    }

    /// `findEarlierAttempts`: the reports the user named, then the ones whose
    /// body carries the same symptom key, each with the pull requests that
    /// referenced it. A lookup that fails leaves the number only, with a warning.
    pub async fn earlier_attempts(&self, named: &[i64], symptom: Option<&str>, warnings: &mut Vec<String>) -> Vec<EarlierAttempt> {
        let repo_path = self.repo_path();
        let mut numbers: Vec<i64> = named.to_vec();
        if let Some(symptom) = symptom {
            let query = format!("repo:{}/{} is:issue \"{symptom}\"", self.owner, self.repo);
            match self.request(&format!("/search/issues?q={}&per_page={BUG_REPORT_MAX_EARLIER}", encode_uri_component(&query)), "GET", None).await {
                Ok(found) => numbers.extend(found.get("items").and_then(Value::as_array).into_iter().flatten().filter(|item| item.get("pull_request").is_none_or(Value::is_null)).filter_map(|item| item.get("number").and_then(Value::as_i64))),
                Err(err) => Self::warn(warnings, "Earlier reports of this symptom could not be searched", &err),
            }
        }
        let mut unique: Vec<i64> = Vec::new();
        for number in numbers {
            if !unique.contains(&number) {
                unique.push(number);
            }
        }
        unique.truncate(BUG_REPORT_MAX_EARLIER);
        let mut attempts = Vec::new();
        for number in unique {
            let mut attempt = EarlierAttempt::bare(number);
            let read = async {
                let issue = self.request(&format!("{repo_path}/issues/{number}"), "GET", None).await?;
                attempt.url = js::to_string(issue.get("html_url")).unwrap_or_default();
                attempt.title = js::to_string(issue.get("title")).unwrap_or_default();
                attempt.state = js::to_string(issue.get("state")).unwrap_or_default();
                let timeline = self.request(&format!("{repo_path}/issues/{number}/timeline?per_page=100"), "GET", None).await?;
                for event in timeline.as_array().into_iter().flatten() {
                    let Some(source) = event.pointer("/source/issue").filter(|_| event.get("event").and_then(Value::as_str) == Some("cross-referenced")) else { continue };
                    let Some(pull_number) = source.get("number").and_then(Value::as_i64).filter(|_| source.get("pull_request").is_some_and(|pull| js::truthy(Some(pull)))) else { continue };
                    if attempt.pull_requests.iter().any(|(seen, ..)| *seen == pull_number) {
                        continue;
                    }
                    let state = if source.pointer("/pull_request/merged_at").is_some_and(|merged| js::truthy(Some(merged))) { "merged".to_string() } else { js::to_string(source.get("state")).unwrap_or_default() };
                    attempt.pull_requests.push((pull_number, js::to_string(source.get("html_url")).unwrap_or_default(), js::to_string(source.get("title")).unwrap_or_default(), state));
                }
                Ok::<(), GithubError>(())
            };
            if let Err(err) = read.await {
                Self::warn(warnings, &format!("Issue #{number} could not be read"), &err);
            }
            attempts.push(attempt);
        }
        attempts
    }

    /// `ensureBugLabel`: false when the label is missing and cannot be created.
    async fn ensure_bug_label(&self) -> bool {
        match self.request(&format!("{}/labels/{BUG_REPORT_LABEL}", self.repo_path()), "GET", None).await {
            Ok(_) => return true,
            Err(err) if !is_not_found(&err) => return false,
            Err(_) => {}
        }
        let body = json!({ "name": BUG_REPORT_LABEL, "color": "d73a4a", "description": "Something isn't working" });
        self.request(&format!("{}/labels", self.repo_path()), "POST", Some(body)).await.is_ok()
    }
}

/// How a report is filed (`BugReportDeps`, less the token, which `file` is given).
pub struct BugReportDeps<'a> {
    pub http: &'a dyn Http,
    pub repository: String,
    pub api_base_url: Option<String>,
    pub dry_run: bool,
    pub now_iso: String,
}

fn invalid_input(path: &[PathSegment], message: &str) -> BugReportError {
    let segments: Vec<String> = path
        .iter()
        .map(|segment| match segment {
            PathSegment::Key(key) => key.clone(),
            PathSegment::Index(index) => index.to_string(),
        })
        .collect();
    let at = if segments.is_empty() { String::new() } else { format!("{}: ", segments.join(".")) };
    BugReportError::Input(format!("Invalid bug report — {at}{message}"))
}

/// `fileBugReport`: validate the report, then file it (or, in a dry run, only
/// build its body). `token` is only awaited when GitHub is called.
pub async fn file(raw: &Value, deps: &BugReportDeps<'_>, token: impl std::future::Future<Output = Option<String>>) -> Result<Value, BugReportError> {
    let input = BugReportRequest::schema().parse(raw).map_err(|err| match err.issues.first() {
        Some(issue) => invalid_input(&issue.path, &issue.message),
        None => invalid_input(&[], "malformed request"),
    })?;
    let screenshot = input.get("screenshot").and_then(Value::as_str).map(str::to_string);
    if let Some(screenshot) = &screenshot {
        decode_screenshot(screenshot)?;
    }
    let title = input.get("title").cloned().unwrap_or(Value::Null);
    let description = input.get("description").and_then(Value::as_str).unwrap_or_default().to_string();
    let context = input.get("context").cloned().unwrap_or(Value::Null);
    let named: Vec<i64> = input.get("earlierIssues").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_i64).collect();
    let mut warnings: Vec<String> = Vec::new();

    if deps.dry_run {
        // No GitHub calls: the reports the user named are linked by number alone.
        let earlier: Vec<EarlierAttempt> = named.iter().map(|number| EarlierAttempt::bare(*number)).collect();
        let body = build_body(&description, &context, screenshot.as_ref().map(|_| "https://example.invalid/dry-run-screenshot.png"), &earlier);
        return Ok(json!({ "ok": true, "dryRun": true, "issue": null, "screenshotUrl": null, "warnings": warnings, "earlier": earlier.iter().map(EarlierAttempt::json).collect::<Vec<_>>(), "body": body }));
    }

    let Some(token) = token.await.filter(|token| !token.is_empty()) else {
        return Err(BugReportError::Github(GithubError::new("No GitHub credential is available to file the issue. Set GITHUB_TOKEN (or GH_TOKEN) for the API process, or run `gh auth login`.")));
    };
    let config = parse_config(&json!({ "repository": deps.repository, "token": token, "apiBaseUrl": deps.api_base_url }), &Env::default()).map_err(|err| BugReportError::Github(GithubError::new(err)))?;
    let client = Client { http: deps.http, credential: config.credential(), owner: config.owner.clone(), repo: config.repo.clone() };

    let mut screenshot_url: Option<String> = None;
    if let Some(screenshot) = &screenshot {
        match client.upload_screenshot(&super::web_base(&config.api_base_url), screenshot, &deps.now_iso).await {
            Ok(url) => screenshot_url = Some(url),
            Err(err) => {
                let reason = match err {
                    BugReportError::Github(err) if err.auth => format!("the credential cannot write to {} (it needs Contents: write)", deps.repository),
                    BugReportError::Github(err) => redact_secrets(&err.message),
                    BugReportError::Input(message) => redact_secrets(&message),
                };
                warnings.push(format!("The screenshot could not be uploaded, so the issue was filed without it: {reason}"));
            }
        }
    }

    let call_symptom = context.get("failingCall").filter(|call| call.is_object()).map(symptom);
    let earlier = client.earlier_attempts(&named, call_symptom.as_deref(), &mut warnings).await;
    let labelled = client.ensure_bug_label().await;
    let label_warning = format!("The \"{BUG_REPORT_LABEL}\" label could not be applied.");
    if !labelled {
        warnings.push(label_warning.clone());
    }
    let body = build_body(&description, &context, screenshot_url.as_deref(), &earlier);
    let create = |labels: bool| {
        let mut issue = json!({ "title": title, "body": body });
        if labels {
            issue["labels"] = json!([BUG_REPORT_LABEL]);
        }
        let path = format!("{}/issues", client.repo_path());
        let client = &client;
        async move { client.request(&path, "POST", Some(issue)).await }
    };
    let created = match create(labelled).await {
        Ok(created) => created,
        // Without push access GitHub can reject labels on create; the report matters more than the label.
        Err(err) if labelled && err.message.to_lowercase().contains("label") => {
            warnings.push(label_warning);
            create(false).await?
        }
        Err(err) => return Err(err.into()),
    };
    Ok(json!({
        "ok": true,
        "dryRun": false,
        "issue": { "number": js::number_value(js::to_number(Some(created.get("number").unwrap_or(&json!(0))))), "url": js::to_string(created.get("html_url")).unwrap_or_default() },
        "screenshotUrl": screenshot_url,
        "warnings": warnings,
        "earlier": earlier.iter().map(EarlierAttempt::json).collect::<Vec<_>>(),
        "body": body,
    }))
}

/// The route's answer for a report that was not filed: a 400 for the request, a 502 naming GitHub's reason.
pub fn failure_message(err: &BugReportError, repository: &str) -> (u16, String) {
    match err {
        BugReportError::Input(message) => (400, message.clone()),
        BugReportError::Github(err) if err.auth => (502, format!("GitHub rejected the API's credential for {repository}. Check that GITHUB_TOKEN (or `gh auth`) can create issues there.")),
        BugReportError::Github(err) => (502, redact_secrets(&err.message)),
    }
}
