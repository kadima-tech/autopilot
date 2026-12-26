//! Platform verbs over Autopilot's MCP endpoint, with whichever token this shell holds: the run's, this computer's device token, or a user's MCP client token.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use autopilot_contracts::devices::{fact_text, DeviceView, FactSource};
use autopilot_contracts::needs::{listed, DeviceMatch};
use autopilot_contracts::harness_credentials::{open_sealed_vault_key, CredentialCiphertext, SealedBoxEnvelope};
use autopilot_contracts::questions::question_waiting;
use autopilot_contracts::run_steps::{RunStep, RunStepState};
use autopilot_contracts::project_vault::{decrypt_project_vault_file, ProjectVaultFileRef};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{set_mode, take_value, wrapper, Auth, ToolOutcome, POST_TIMEOUT};

pub const DEVICE_FILE: &str = "ap.json";
pub const USER_TOKEN_ENV: &str = "AP_TOKEN";
pub const URL_ENV: &str = "AP_URL";
const MCP_PATH: &str = "/api/mcp";

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceConfig {
    pub url: String,
    pub token: String,
}

static RUNTIME_SECRET: OnceLock<fn(&str) -> anyhow::Result<String>> = OnceLock::new();

/// The worker binary knows where a runtime keeps its identity; the kit only asks for it.
pub fn use_runtime_secret(loader: fn(&str) -> anyhow::Result<String>) {
    let _ = RUNTIME_SECRET.set(loader);
}

pub async fn write_device_toolbelt(dir: &Path, config: &DeviceConfig) -> anyhow::Result<PathBuf> {
    tokio::fs::create_dir_all(dir).await?;
    let file = dir.join(DEVICE_FILE);
    tokio::fs::write(&file, serde_json::to_vec_pretty(config)?).await?;
    set_mode(&file, 0o600).await;
    let command = dir.join("ap");
    tokio::fs::write(&command, wrapper(&std::env::current_exe()?)).await?;
    set_mode(&command, 0o755).await;
    if cfg!(windows) {
        tokio::fs::write(dir.join("ap.cmd"), super::cmd_wrapper(&std::env::current_exe()?)).await?;
    }
    Ok(command)
}

#[derive(Clone)]
pub struct Platform {
    url: String,
    auth: Auth,
}

impl Platform {
    /// The platform as a run reaches it with its own token; `url` is any address under its `/api/`.
    pub fn of_run(url: &str, token: &str) -> Platform {
        Platform { url: api_base(url).to_owned(), auth: Auth { token: token.to_owned(), timeout: POST_TIMEOUT } }
    }

    /// The address of a file the platform keeps for this command.
    pub fn at(&self, path: &str) -> String {
        format!("{}{path}", self.url.trim_end_matches('/'))
    }

    /// The same platform for a command that may take as long as this.
    pub fn patient(&self, timeout: std::time::Duration) -> Platform {
        Platform { url: self.url.clone(), auth: Auth { token: self.auth.token.clone(), timeout } }
    }
}

pub(super) fn api_base(url: &str) -> &str {
    url.split("/api/").next().unwrap_or_default()
}

pub(super) fn platform(dir: Option<&Path>, run_url: &str, run_token: &str) -> Option<Platform> {
    let auth = |token: String| Auth { token, timeout: POST_TIMEOUT };
    if !run_token.is_empty() && !run_url.is_empty() {
        return Some(Platform { url: run_url.to_owned(), auth: auth(run_token.to_owned()) });
    }
    let device: DeviceConfig = dir.and_then(|dir| std::fs::read(dir.join(DEVICE_FILE)).ok()).and_then(|raw| serde_json::from_slice(&raw).ok()).unwrap_or_default();
    let url = crate::env::var(URL_ENV).unwrap_or(device.url);
    let token = crate::env::var(USER_TOKEN_ENV).unwrap_or(device.token);
    (!url.is_empty() && !token.is_empty()).then(|| Platform { url, auth: auth(token) })
}

const OUT_OF_REACH: &str = "could not reach Autopilot";

pub(crate) async fn call(platform: &Platform, tool: &str, arguments: Value) -> Result<Value, String> {
    let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": arguments } });
    let answer = rpc(platform, &request.to_string()).await?.unwrap_or(Value::Null);
    if let Some(error) = answer.pointer("/error/message").and_then(Value::as_str) {
        return Err(error.to_owned());
    }
    let result = answer.get("result").cloned().unwrap_or(Value::Null);
    if result.get("isError") == Some(&Value::Bool(true)) {
        let error = result.pointer("/structuredContent/error").or_else(|| result.pointer("/content/0/text"));
        return Err(error.and_then(Value::as_str).unwrap_or("Autopilot refused the call").to_owned());
    }
    Ok(result.get("structuredContent").cloned().unwrap_or(Value::Null))
}

async fn rpc(platform: &Platform, body: &str) -> Result<Option<Value>, String> {
    let response = crate::http::client()
        .post(format!("{}{MCP_PATH}", platform.url.trim_end_matches('/')))
        .bearer_auth(&platform.auth.token)
        .header("content-type", "application/json")
        .body(body.to_owned())
        .timeout(platform.auth.timeout)
        .send()
        .await
        .map_err(|err| format!("{OUT_OF_REACH} at {}: {err}", platform.url))?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err("Autopilot refused this token: it is invalid, revoked, or this worker process has been replaced.".into());
    }
    let text = response.text().await.map_err(|err| format!("could not read Autopilot's answer: {err}"))?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&text).map(Some).map_err(|_| "invalid response from Autopilot".to_owned())
}

pub(super) const USAGE: &str = "  ap projects
  ap tickets [--project ID] [--status STATUS]
  ap ticket <ticketId>
  ap delegate --title \"...\" [--objective \"...\" | --objective-file FILE] [--needs \"macos,xcode>=16\"] [--request-key KEY]
              [--repo ID] [--project ID]
  ap ask \"...\" [--detail \"...\"] [--option \"TITLE: what it means\"]... [--json]
                                  ask the user what only they can decide, and wait for the answer
  ap ask --wait <questionId>      keep waiting for it
  ap reports [--json]             how the work you delegated ended, or goes on
  ap steps set \"Step\"...         the steps of this run's plan, in order; the project shows them with the work
  ap steps add|start|done|fail|skip \"Step\"... [--detail \"...\"] [--computer NAME]
  ap steps [--json]               the plan as it is
  ap report --update \"...\" | --update-file FILE [--request-key KEY]
                                  tell the project's PM how the work goes on, without ending it
  ap playbook show [--project ID]
  ap test | ap app run | ap app capture   [--project ID]
  ap device list [--needs \"macos,xcode>=16\"] [--json]
  ap device attach [--needs \"android-device\" | --needs \"ios>=18,physical\"]
  ap device install <file> | launch <app> | ui | tap <x> <y> | type <text> | screenshot [--out FILE]
            | record [--for 20s] [--out FILE] | logs [--app APP] [--follow] | erase   [--on PHONE]
  ap device detach
  ap device exec <computer> [--cwd DIR] -- <command>    | ap device shell <computer>
  ap device cp <path> <computer>:<path>                 | ap device cp <computer>:<path> <path>
  ap device forward <computer>:<port> [--port N]        | ap device forward <phone>
  ap env switch --needs \"macos,xcode>=16\" [--why \"...\"]
  ap vault list [--project ID]
  ap vault read <path> [--repo ID] [--project ID] [--out FILE]
  ap status|pr open|image add … --run <runId>   (with a device or user token)
  ap mcp
  ap setup   (outside runs: puts ap on your PATH and adds ap mcp to your harnesses)";

pub(super) fn is_platform_verb(words: &[&str]) -> bool {
    matches!(words, ["projects", ..] | ["tickets", ..] | ["ticket", ..] | ["delegate", ..] | ["ask", ..] | ["reports", ..] | ["report", ..] | ["steps", ..] | ["playbook", "show", ..] | ["test", ..] | ["app", ..] | ["device", ..] | ["env", ..] | ["vault", ..])
}

struct Flags {
    positional: Vec<String>,
    values: Vec<(String, String)>,
    json: bool,
    follow: bool,
}

impl Flags {
    fn get(&self, name: &str) -> Option<&str> {
        self.values.iter().find(|(flag, _)| flag == name).map(|(_, value)| value.as_str())
    }
}

fn flags(args: &[String], known: &[&str]) -> Result<Flags, ToolOutcome> {
    let mut parsed = Flags { positional: Vec::new(), values: Vec::new(), json: false, follow: false };
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--json" {
            parsed.json = true;
        } else if arg == "--follow" && known.contains(&"--app") {
            parsed.follow = true;
        } else if arg == "--" {
            parsed.positional.extend(args[i + 1..].iter().cloned());
            break;
        } else if known.contains(&arg) {
            parsed.values.push((arg.to_owned(), take_value(args, i, arg)?));
            i += 1;
        } else if arg.starts_with("--") {
            return Err(ToolOutcome::usage(&format!("unknown option {arg}")));
        } else {
            parsed.positional.push(arg.to_owned());
        }
        i += 1;
    }
    Ok(parsed)
}

/// What an `ap device` command was given.
pub(super) struct Phone<'a> {
    pub given: &'a [String],
    pub follow: bool,
    pub json: bool,
    values: &'a [(String, String)],
}

impl<'a> Phone<'a> {
    fn of(flags: &'a Flags) -> Phone<'a> {
        Phone { given: &flags.positional, follow: flags.follow, json: flags.json, values: &flags.values }
    }

    pub fn get(&self, name: &str) -> Option<&'a str> {
        self.values.iter().find(|(flag, _)| flag == name).map(|(_, value)| value.as_str())
    }
}

fn with_project(mut arguments: Value, flags: &Flags) -> Value {
    if let Some(project) = flags.get("--project") {
        arguments["projectId"] = json!(project);
    }
    arguments
}

fn with_run(mut arguments: Value, flags: &Flags) -> Value {
    if let Some(run) = flags.get("--run") {
        arguments["runId"] = json!(run);
    }
    arguments
}

pub(super) fn pretty(value: &Value) -> ToolOutcome {
    ToolOutcome::print(vec![serde_json::to_string_pretty(value).unwrap_or_default()])
}

fn rows(value: &Value, key: &str, columns: &[&str]) -> ToolOutcome {
    let lines = value[key]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| columns.iter().map(|column| super::json_text(row, column)).collect::<Vec<_>>().join("  "))
        .collect();
    ToolOutcome::print(lines)
}

fn device_lines(answer: &Value) -> Vec<String> {
    let devices: Vec<DeviceView> = answer["devices"].as_array().into_iter().flatten().filter_map(|device| serde_json::from_value(device.clone()).ok()).collect();
    if devices.is_empty() {
        return vec!["No approved computer yet.".to_owned()];
    }
    let matches: Vec<DeviceMatch> = serde_json::from_value(answer["matches"].clone()).unwrap_or_default();
    let compared = |device: &DeviceView| matches.iter().find(|compared| compared.device_id == device.id);
    let mut lines = Vec::new();
    for device in &devices {
        lines.extend(device_text(device));
        lines.extend(compared(device).map(|compared| if compared.missing.is_empty() { "  fits".to_owned() } else { format!("  does not fit: {}", listed(&compared.missing)) }));
    }
    lines
}

fn device_text(device: &DeviceView) -> Vec<String> {
    let state = if device.online { "online" } else { "offline" };
    let mut lines = vec![format!("{}  {}  {}  {state}", device.id, device.name, device.kind.as_str())];
    let from = |declared: bool| {
        let facts = device.facts.iter().filter(|fact| (fact.source == FactSource::Declared) == declared);
        facts.map(|fact| fact_text(&fact.key, &fact.value)).collect::<Vec<_>>().join("  ")
    };
    for (label, facts) in [("has", from(false)), ("declared", from(true))] {
        if !facts.is_empty() {
            lines.push(format!("  {label}: {facts}"));
        }
    }
    for phone in &device.attached {
        let facts = phone.facts.iter().filter(|fact| fact.key != "os.version").map(|fact| fact_text(&fact.key, &fact.value)).collect::<Vec<_>>().join("  ");
        let state = phone.problem().map_or_else(|| "ready".to_owned(), |problem| format!("not usable: {problem}"));
        let state = phone.holder.as_ref().map_or(state, |holder| format!("in use by \"{}\"", holder.title));
        lines.push(format!("  {}: {}  {}  {facts}  {state}", phone.kind(), phone.id, phone.title()));
    }
    let makes: Vec<String> = device.makes.iter().map(|template| template.made().title()).collect();
    if !makes.is_empty() {
        lines.push(format!("  can make: {}", listed(&makes)));
    }
    for driver in device.host.iter().flat_map(|host| &host.drivers) {
        lines.push(match &driver.problem {
            Some(problem) => format!("  cannot use {}: {problem}", driver.driver),
            None => format!("  can start desktops with {}", driver.driver),
        });
    }
    lines
}

fn no_token() -> String {
    format!("no Autopilot token here: run inside an Autopilot run, use the ap next to a connected worker, or set {USER_TOKEN_ENV} (and {URL_ENV}) to an MCP client token")
}

/// `current` is asked for every request: a client keeps this open while the worker connects again with a new token.
pub(super) async fn serve(current: &dyn Fn() -> Option<Platform>, stdin: &mut dyn std::io::Read) -> ToolOutcome {
    if current().is_none() {
        return ToolOutcome::usage(&no_token());
    }
    bridge(current, &mut std::io::BufReader::new(stdin), &mut std::io::stdout()).await
}

pub(super) async fn run(words: &[String], platform: Option<Platform>, stdin: &mut dyn std::io::Read) -> ToolOutcome {
    let Some(platform) = platform else { return ToolOutcome::usage(&no_token()) };
    let verb: Vec<&str> = words.iter().take(2).map(String::as_str).collect();
    let (rest, known): (&[String], &[&str]) = match verb.as_slice() {
        ["device", verb] if super::reach::VERBS.contains(verb) => return super::reach::run(platform, verb, &words[2..]).await,
        ["device", verb] if *verb != "list" => (&words[2..], &["--needs", "--run", "--on", "--out", "--for", "--app"]),
        ["playbook", "show"] | ["app", _] | ["device", _] | ["vault", _] => (&words[2..], &["--project", "--repo", "--out", "--needs"]),
        ["env", _] => (&words[2..], &["--needs", "--why"]),
        ["ask", ..] => (&words[1..], &["--detail", "--option", "--wait"]),
        ["steps", ..] => (&words[1..], &["--detail", "--computer", "--run"]),
        ["report", ..] => (&words[1..], &["--update", "--update-file", "--request-key", "--run"]),
        _ => (&words[1..], &["--project", "--status", "--title", "--objective", "--objective-file", "--repo", "--needs", "--request-key"]),
    };
    let flags = match flags(rest, known) {
        Ok(flags) => flags,
        Err(outcome) => return outcome,
    };
    let called = |tool: &'static str, arguments: Value| {
        let platform = &platform;
        async move { call(platform, tool, arguments).await }
    };
    let answer = match verb.as_slice() {
        ["projects", ..] => called("list_projects", json!({})).await.map(|value| if flags.json { pretty(&value) } else { rows(&value, "projects", &["id", "name"]) }),
        ["tickets", ..] => {
            let mut arguments = with_project(json!({}), &flags);
            if let Some(status) = flags.get("--status") {
                arguments["status"] = json!(status);
            }
            match project_argument(&platform, arguments).await {
                Ok(arguments) => called("list_tickets", arguments).await.map(|value| if flags.json { pretty(&value) } else { rows(&value, "tickets", &["id", "status", "title"]) }),
                Err(error) => Err(error),
            }
        }
        ["ticket", ..] => match flags.positional.first() {
            Some(id) => called("read_ticket", json!({ "taskId": id })).await.map(|value| pretty(&value)),
            None => return ToolOutcome::usage("ticket needs the ticket's id"),
        },
        ["delegate", ..] => {
            let objective = match text_flag(&flags, "--objective", "--objective-file", stdin) {
                Ok(objective) => objective.unwrap_or_default(),
                Err(outcome) => return outcome,
            };
            let Some(title) = flags.get("--title") else { return ToolOutcome::usage("delegate needs --title") };
            let mut arguments = with_project(json!({ "title": title, "objective": objective }), &flags);
            for (flag, name) in [("--repo", "repoId"), ("--needs", "needs"), ("--request-key", "requestKey")] {
                if let Some(value) = flags.get(flag) {
                    arguments[name] = json!(value);
                }
            }
            called("delegate", arguments).await.map(|value| {
                if flags.json {
                    return pretty(&value);
                }
                let verb = if value["duplicate"] == true { "Already delegated" } else { "Delegated" };
                ToolOutcome::print(vec![format!("{verb} as workstream {} (run {}).", super::json_text(&value, "workstreamId"), super::json_text(&value, "runId"))])
            })
        }
        ["ask", ..] => return ask(&platform, &flags).await,
        ["reports", ..] => called("list_reports", json!({})).await.map(|value| if flags.json { pretty(&value) } else { ToolOutcome::print(report_lines(&value)) }),
        ["steps", ..] => match steps_arguments(&flags) {
            Ok(arguments) => called("update_steps", arguments).await.map(|value| if flags.json { pretty(&value) } else { ToolOutcome::print(step_lines(&value)) }),
            Err(outcome) => return outcome,
        },
        ["report", ..] => {
            let update = match text_flag(&flags, "--update", "--update-file", stdin) {
                Ok(Some(update)) => update,
                Ok(None) => return ToolOutcome::usage("report needs --update; how the work ends is reported by itself"),
                Err(outcome) => return outcome,
            };
            let mut arguments = with_run(json!({ "text": update }), &flags);
            if let Some(key) = flags.get("--request-key") {
                arguments["requestKey"] = json!(key);
            }
            called("report_update", arguments).await.map(|value| match (flags.json, value["duplicate"] == true) {
                (true, _) => pretty(&value),
                (_, true) => ToolOutcome::print(vec!["The PM was already told this.".to_owned()]),
                _ => ToolOutcome::print(vec!["The PM has your update. The work goes on.".to_owned()]),
            })
        }
        ["playbook", "show"] => called("read_playbook", with_project(json!({}), &flags)).await.map(|value| pretty(&value["playbook"])),
        ["test", ..] => return run_playbook(&platform, "test", &flags).await,
        ["app", "run"] => return run_playbook(&platform, "run", &flags).await,
        ["app", "capture"] => return run_playbook(&platform, "capture", &flags).await,
        ["device", "list"] => called("list_devices", flags.get("--needs").map_or(json!({}), |needs| json!({ "needs": needs }))).await.map(|value| if flags.json { pretty(&value) } else { ToolOutcome::print(device_lines(&value)) }),
        ["device", verb] => return super::phone::run(&platform, verb, Phone::of(&flags)).await,
        ["env", "switch"] => {
            let Some(needs) = flags.get("--needs") else { return ToolOutcome::usage("env switch needs --needs, such as --needs \"macos,xcode>=16\"") };
            let arguments = json!({ "needs": needs, "why": flags.get("--why").unwrap_or_default() });
            called("switch_computer", arguments).await.map(|value| if flags.json { pretty(&value) } else { ToolOutcome::print(vec![super::json_text(&value, "message")]) })
        }
        ["vault", "list"] => called("list_vault_files", with_project(json!({}), &flags)).await.map(|value| if flags.json { pretty(&value) } else { rows(&value, "files", &["path", "repoName", "updatedAt"]) }),
        ["vault", "read"] => return read_vault_file(&platform, &flags).await,
        _ => return ToolOutcome::usage("unknown command"),
    };
    answer.unwrap_or_else(ToolOutcome::fail)
}

/// `Title: what it means`, as `--option` takes it.
fn option_argument(text: &str) -> Value {
    match text.split_once(": ") {
        Some((title, detail)) if !title.trim().is_empty() => json!({ "title": title, "detail": detail }),
        _ => json!({ "title": text }),
    }
}

async fn ask(platform: &Platform, flags: &Flags) -> ToolOutcome {
    let deadline = tokio::time::Instant::now() + super::ACCESS_WAIT_SLICE;
    let asked = match (flags.get("--wait"), flags.positional.as_slice()) {
        (Some(id), []) => json!({ "questionId": id, "status": "pending", "message": question_waiting(id) }),
        (None, [question]) => {
            let options: Vec<Value> = flags.values.iter().filter(|(flag, _)| flag == "--option").map(|(_, option)| option_argument(option)).collect();
            let mut arguments = json!({ "question": question });
            if let Some(detail) = flags.get("--detail") {
                arguments["detail"] = json!(detail);
            }
            if !options.is_empty() {
                arguments["options"] = json!(options);
            }
            match call(platform, "ask_user", arguments).await {
                Ok(asked) => asked,
                Err(error) => return ToolOutcome::fail(error),
            }
        }
        _ => return ToolOutcome::usage("ask needs one question in quotes, or --wait with a question's id"),
    };
    let waits = asked["status"] == "pending";
    if waits {
        eprintln!("autopilot: Asked as {}. Waiting for the user's answer in Autopilot…", super::json_text(&asked, "questionId"));
    }
    match if waits { await_answer(platform, asked, deadline).await } else { Ok(asked) } {
        Ok(answer) if flags.json => pretty(&answer),
        Ok(answer) => ToolOutcome::print(vec![super::json_text(&answer, "message")]),
        Err(error) => ToolOutcome::fail(error),
    }
}

/// Asks for the answer until there is one or the time is up. A server that is away for a moment is asked again.
async fn await_answer(platform: &Platform, asked: Value, deadline: tokio::time::Instant) -> Result<Value, String> {
    let mut latest = asked;
    loop {
        match call(platform, "read_answer", json!({ "questionId": latest["questionId"] })).await {
            Ok(answer) if answer["status"] != "pending" => return Ok(answer),
            Ok(answer) => latest = answer,
            Err(error) if error.starts_with(OUT_OF_REACH) => {}
            Err(error) => return Err(error),
        }
        if tokio::time::Instant::now() + super::DECISION_POLL > deadline {
            return Ok(latest);
        }
        tokio::time::sleep(super::DECISION_POLL).await;
    }
}

/// A text given on the command line or in a file.
fn text_flag(flags: &Flags, inline: &str, file: &str, stdin: &mut dyn std::io::Read) -> Result<Option<String>, ToolOutcome> {
    match flags.get(file) {
        Some(file) => super::read_text_arg(file, stdin).map(Some),
        None => Ok(flags.get(inline).map(str::to_owned)),
    }
}

fn steps_arguments(flags: &Flags) -> Result<Value, ToolOutcome> {
    let Some((verb, names)) = flags.positional.split_first() else { return Ok(with_run(json!({}), flags)) };
    let state = match verb.as_str() {
        "set" | "add" => None,
        "start" => Some(RunStepState::Running),
        "done" => Some(RunStepState::Done),
        "fail" => Some(RunStepState::Failed),
        "skip" => Some(RunStepState::Skipped),
        _ => return Err(ToolOutcome::usage("steps takes set, add, start, done, fail or skip")),
    };
    if names.is_empty() {
        return Err(ToolOutcome::usage(&format!("steps {verb} needs the name of a step")));
    }
    let steps: Vec<Value> = names
        .iter()
        .map(|name| {
            let mut step = json!({ "name": name });
            for (field, value) in [("state", state.map(RunStepState::as_str)), ("detail", flags.get("--detail")), ("computer", flags.get("--computer"))] {
                if let Some(value) = value {
                    step[field] = json!(value);
                }
            }
            step
        })
        .collect();
    Ok(with_run(json!({ "steps": steps, "replace": verb == "set" }), flags))
}

fn step_lines(value: &Value) -> Vec<String> {
    let steps: Vec<RunStep> = serde_json::from_value(value["steps"].clone()).unwrap_or_default();
    if steps.is_empty() {
        return vec!["No steps yet.".to_owned()];
    }
    let mut lines = Vec::new();
    for step in &steps {
        let on = step.computer.as_ref().map(|computer| format!("  on {computer}")).unwrap_or_default();
        lines.push(format!("{}  {}{on}", step.state.as_str(), step.name));
        lines.extend(step.detail.iter().flat_map(|detail| detail.lines()).map(|line| format!("  {line}")));
    }
    lines
}

/// One line per delegated piece of work, and under it how it ended last, or its last update while it goes on.
fn report_lines(value: &Value) -> Vec<String> {
    let text = super::json_text;
    let delegations = value["delegations"].as_array().map(Vec::as_slice).unwrap_or_default();
    if delegations.is_empty() {
        return vec!["Nothing has been delegated.".to_owned()];
    }
    let mut lines = Vec::new();
    for delegation in delegations {
        let last = &delegation["reports"][0];
        let state = if delegation["open"] == true { "open".to_owned() } else { text(last, "outcome") };
        let links = ["workstreamId", "branch", "changeUrl"].map(|key| text(delegation, key));
        let links = links.iter().filter(|link| !link.is_empty()).cloned().collect::<Vec<_>>().join("  ");
        lines.push(format!("{state}  {}  {links}", text(delegation, "title")));
        let said = if delegation["open"] == true { text(&delegation["updates"][0], "text") } else { text(last, "summary") };
        lines.extend(said.lines().filter(|line| !line.trim().is_empty()).map(|line| format!("  {line}")));
    }
    lines
}

async fn project_argument(platform: &Platform, mut arguments: Value) -> Result<Value, String> {
    if arguments.get("projectId").is_some() {
        return Ok(arguments);
    }
    let projects = call(platform, "list_projects", json!({})).await?;
    match projects["projects"].as_array().map(Vec::as_slice) {
        Some([only]) => {
            arguments["projectId"] = only["id"].clone();
            Ok(arguments)
        }
        _ => Err("this token reaches more than one project: name one with --project".into()),
    }
}

async fn run_playbook(platform: &Platform, entry: &str, flags: &Flags) -> ToolOutcome {
    let playbook = match call(platform, "read_playbook", with_project(json!({}), flags)).await {
        Ok(value) => value,
        Err(error) => return ToolOutcome::fail(error),
    };
    let Some(command) = playbook.pointer(&format!("/playbook/{entry}")).and_then(Value::as_str).filter(|command| !command.trim().is_empty()) else {
        return ToolOutcome::fail(format!("the project's playbook has no {entry} command yet; record the one you verified with: ap playbook set {entry} --command \"...\""));
    };
    let mut shell = if cfg!(windows) { tokio::process::Command::new("cmd") } else { tokio::process::Command::new("sh") };
    shell.arg(if cfg!(windows) { "/C" } else { "-c" }).arg(command);
    match shell.status().await {
        Ok(status) => ToolOutcome { code: status.code().unwrap_or(1), ..ToolOutcome::default() },
        Err(err) => ToolOutcome::fail(format!("could not start the playbook's {entry} command: {err}")),
    }
}

async fn read_vault_file(platform: &Platform, flags: &Flags) -> ToolOutcome {
    let Some(path) = flags.positional.first() else { return ToolOutcome::usage("vault read needs the file's path") };
    let mut arguments = with_project(json!({ "path": path }), flags);
    if let Some(repo) = flags.get("--repo") {
        arguments["repoId"] = json!(repo);
    }
    let file = match call(platform, "read_vault_file", arguments).await {
        Ok(file) => file,
        Err(error) => return ToolOutcome::fail(error),
    };
    let bytes = match decrypt(&file) {
        Ok(bytes) => bytes,
        Err(error) => return ToolOutcome::fail(error),
    };
    match flags.get("--out") {
        Some(out) => match std::fs::write(out, &bytes) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o600));
                }
                ToolOutcome::print(vec![format!("Wrote {path} to {out}.")])
            }
            Err(err) => ToolOutcome::fail(format!("could not write {out}: {err}")),
        },
        None => {
            let mut stdout = std::io::stdout();
            let _ = stdout.write_all(&bytes).and_then(|()| stdout.flush());
            ToolOutcome::default()
        }
    }
}

fn decrypt(file: &Value) -> Result<Vec<u8>, String> {
    let text = |key: &str| super::json_text(file, key);
    if let Some(content) = file.get("content").and_then(Value::as_str) {
        return base64::engine::general_purpose::STANDARD.decode(content).map_err(|_| "Autopilot sent unreadable vault contents".to_owned());
    }
    let loader = RUNTIME_SECRET.get().ok_or("this command cannot read the runtime's key")?;
    let secret = loader(&text("runtimeId")).map_err(|err| format!("could not read this computer's runtime key: {err}"))?;
    let envelope: SealedBoxEnvelope = serde_json::from_value(file["vaultKey"].clone()).map_err(|_| "Autopilot sent no vault key for this computer")?;
    let ciphertext: CredentialCiphertext = serde_json::from_value(file["ciphertext"].clone()).map_err(|_| "Autopilot sent an unreadable vault file")?;
    let vault_key = open_sealed_vault_key(&envelope, &secret).map_err(|_| "this computer could not unwrap the vault key; approve it again and rewrap the vault")?;
    let (project_id, repo_id, path) = (text("projectId"), text("repoId"), text("path"));
    let reference = ProjectVaultFileRef { project_id: &project_id, repo_id: &repo_id, path: &path };
    let bytes = decrypt_project_vault_file(&vault_key, &ciphertext, reference).map_err(|_| format!("{path} could not be decrypted on this computer"))?;
    let digest: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    if digest != text("sha256") {
        return Err(format!("{path} does not match what the vault recorded"));
    }
    Ok(bytes)
}

async fn bridge(current: &dyn Fn() -> Option<Platform>, input: &mut dyn BufRead, output: &mut dyn Write) -> ToolOutcome {
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) => return ToolOutcome::default(),
            Ok(_) if line.trim().is_empty() => continue,
            Ok(_) => {}
            Err(err) => return ToolOutcome::fail(format!("could not read the MCP client: {err}")),
        }
        let answered = match current() {
            Some(platform) => rpc(&platform, line.trim()).await,
            None => Err(no_token()),
        };
        let answer = match answered {
            Ok(Some(answer)) => answer,
            Ok(None) => continue,
            Err(error) => {
                let id = serde_json::from_str::<Value>(line.trim()).ok().and_then(|request| request.get("id").cloned()).unwrap_or(Value::Null);
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": error } })
            }
        };
        if writeln!(output, "{answer}").and_then(|()| output.flush()).is_err() {
            return ToolOutcome::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::serving;
    use super::*;

    fn platform_at(url: &str) -> Platform {
        Platform { url: url.to_owned(), auth: Auth { token: "apdev_test".into(), timeout: POST_TIMEOUT } }
    }

    #[test]
    fn a_run_token_wins_and_a_device_file_serves_the_shell_outside_a_run() {
        let dir = tempfile::tempdir().unwrap();
        assert!(platform(Some(dir.path()), "", "").is_none());
        std::fs::write(dir.path().join(DEVICE_FILE), r#"{"url":"http://autopilot.test","token":"apdev_x"}"#).unwrap();
        let device = platform(Some(dir.path()), "", "").unwrap();
        assert_eq!((device.url.as_str(), device.auth.token.as_str()), ("http://autopilot.test", "apdev_x"));
        let run = platform(Some(dir.path()), "http://run.test", "run-token").unwrap();
        assert_eq!((run.url.as_str(), run.auth.token.as_str()), ("http://run.test", "run-token"));
    }

    #[test]
    fn contents_the_server_decrypted_are_used_as_they_came() {
        let file = json!({ "path": ".env", "content": base64::engine::general_purpose::STANDARD.encode(b"API_KEY=x\n") });
        assert_eq!(decrypt(&file).unwrap(), b"API_KEY=x\n");
    }

    #[test]
    fn the_api_base_is_the_url_before_its_api_path() {
        assert_eq!(api_base("http://127.0.0.1:3000/api/agent/tools/image"), "http://127.0.0.1:3000");
    }

    #[tokio::test]
    async fn a_tool_call_returns_its_structured_content_and_a_refusal_its_error() {
        let (url, server) = serving("", vec![
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": { "projects": [{ "id": "proj_a", "name": "A" }] }, "isError": false } }).to_string(),
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": { "ok": false, "error": "no access" }, "isError": true } }).to_string(),
        ]);
        let platform = platform_at(&url);
        assert_eq!(call(&platform, "list_projects", json!({})).await.unwrap()["projects"][0]["id"], "proj_a");
        assert_eq!(call(&platform, "list_tickets", json!({})).await.unwrap_err(), "no access");
        let requests = server.join().unwrap();
        assert!(requests[0].contains("POST /api/mcp"), "{}", requests[0]);
        assert!(requests[0].to_lowercase().contains("authorization: bearer apdev_test"), "{}", requests[0]);
        assert!(requests[1].contains(r#""name":"list_tickets""#), "{}", requests[1]);
    }

    #[tokio::test]
    async fn delegated_work_says_what_it_needs() {
        let answer = json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": { "workstreamId": "ws_1", "runId": "run_1" }, "isError": false } }).to_string();
        let (url, server) = serving("", vec![answer]);
        let words = ["delegate", "--title", "Sign it", "--project", "proj_a", "--needs", "macos,xcode>=16"].map(str::to_owned);
        let outcome = run(&words, Some(platform_at(&url)), &mut std::io::empty()).await;
        assert_eq!(outcome.stdout, ["Delegated as workstream ws_1 (run run_1)."]);
        let requests = server.join().unwrap();
        assert!(requests[0].contains(r#""needs":"macos,xcode>=16""#), "{}", requests[0]);
    }

    #[tokio::test]
    async fn a_question_offers_its_options_and_prints_the_answer() {
        let answer = |content: Value| json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": content, "isError": false } }).to_string();
        let asked = json!({ "questionId": "apv_1", "status": "pending", "message": "Nobody has answered yet." });
        let answered = json!({ "questionId": "apv_1", "status": "answered", "option": 2, "message": "The user chose option 2: Physical device" });
        let (url, server) = serving("", vec![answer(asked), answer(answered.clone()), answer(answered)]);
        let words = ["ask", "Test on what?", "--detail", "The camera matters.", "--option", "Emulator: no camera", "--option", "Physical device"].map(str::to_owned);
        assert!(is_platform_verb(&["ask"]));
        let outcome = run(&words, Some(platform_at(&url)), &mut std::io::empty()).await;
        assert_eq!(outcome.stdout, ["The user chose option 2: Physical device"]);
        let waited = run(&["ask", "--wait", "apv_1"].map(str::to_owned), Some(platform_at(&url)), &mut std::io::empty()).await;
        assert_eq!(waited.stdout, outcome.stdout);
        let requests = server.join().unwrap();
        let sent: Value = serde_json::from_str(requests[0].split("\r\n\r\n").last().unwrap().trim_end_matches('\0')).unwrap();
        let arguments = json!({ "question": "Test on what?", "detail": "The camera matters.", "options": [{ "title": "Emulator", "detail": "no camera" }, { "title": "Physical device" }] });
        assert_eq!(sent["params"], json!({ "name": "ask_user", "arguments": arguments }));
        assert!(requests[2].contains(r#""name":"read_answer""#) && requests[2].contains("apv_1"), "{}", requests[2]);
        assert_ne!(run(&words[..1], Some(platform_at(&url)), &mut std::io::empty()).await.code, 0);
    }

    #[tokio::test]
    async fn waiting_for_an_answer_outlasts_a_server_that_is_away() {
        let away = Platform::of_run("http://127.0.0.1:1", "apdev_test");
        let asked = json!({ "questionId": "apv_1", "status": "pending", "message": "Nobody has answered yet." });
        assert_eq!(await_answer(&away, asked.clone(), tokio::time::Instant::now()).await, Ok(asked));
    }

    #[tokio::test]
    async fn reports_say_how_delegated_work_ended_and_what_is_still_open() {
        let content = json!({ "delegations": [
            { "title": "Write the docs", "open": true, "workstreamId": "ws_2", "branch": "docs", "changeUrl": null, "reports": [{ "outcome": "stalled", "summary": "No computer", "superseded": true }], "updates": [{ "text": "Half of it reads well." }] },
            { "title": "Fix the cart", "open": false, "workstreamId": "ws_1", "branch": "cart", "changeUrl": "https://example.test/pull/1", "reports": [{ "outcome": "done", "summary": "It adds up.\n\nSee the test." }] },
        ] });
        let answer = |content: Value| json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": content, "isError": false } }).to_string();
        let (url, server) = serving("", vec![answer(content), answer(json!({ "delegations": [] }))]);
        assert!(is_platform_verb(&["reports"]));
        let outcome = run(&["reports".to_owned()], Some(platform_at(&url)), &mut std::io::empty()).await;
        assert_eq!(outcome.stdout, ["open  Write the docs  ws_2  docs", "  Half of it reads well.", "done  Fix the cart  ws_1  cart  https://example.test/pull/1", "  It adds up.", "  See the test."]);
        let outcome = run(&["reports".to_owned()], Some(platform_at(&url)), &mut std::io::empty()).await;
        assert_eq!(outcome.stdout, ["Nothing has been delegated."]);
        assert!(server.join().unwrap()[0].contains(r#""name":"list_reports""#));
    }

    #[tokio::test]
    async fn steps_are_declared_moved_and_shown_by_name() {
        let answer = json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": { "runId": "run_1", "steps": [
            { "name": "Restart replica", "state": "running", "computer": "db-2", "detail": "Rolling" }, { "name": "Verify after restart", "state": "pending" },
        ] }, "isError": false } }).to_string();
        let (url, server) = serving("", vec![answer.clone(), answer.clone(), answer]);
        assert!(is_platform_verb(&["steps"]));
        let say = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
        run(&say(&["steps", "set", "Restart replica", "Verify after restart"]), Some(platform_at(&url)), &mut std::io::empty()).await;
        run(&say(&["steps", "start", "Restart replica", "--detail", "Rolling", "--computer", "db-2"]), Some(platform_at(&url)), &mut std::io::empty()).await;
        let shown = run(&say(&["steps"]), Some(platform_at(&url)), &mut std::io::empty()).await;
        assert_eq!(shown.stdout, ["running  Restart replica  on db-2", "  Rolling", "pending  Verify after restart"]);
        let sent: Vec<Value> = server.join().unwrap().iter().map(|request| serde_json::from_str::<Value>(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()["params"]["arguments"].clone()).collect();
        assert_eq!(sent[0], json!({ "steps": [{ "name": "Restart replica" }, { "name": "Verify after restart" }], "replace": true }));
        assert_eq!(sent[1], json!({ "steps": [{ "name": "Restart replica", "state": "running", "detail": "Rolling", "computer": "db-2" }], "replace": false }));
        assert_eq!(sent[2], json!({}));
        for refused in [&["steps", "start"][..], &["steps", "finish", "A"]] {
            assert_ne!(run(&say(refused), Some(platform_at("http://127.0.0.1:9")), &mut std::io::empty()).await.code, 0, "{refused:?}");
        }
    }

    #[tokio::test]
    async fn an_update_goes_to_the_pm_and_an_ending_needs_no_report() {
        let answer = |duplicate: bool| json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": { "updateId": "upd_1", "duplicate": duplicate }, "isError": false } }).to_string();
        let (url, server) = serving("", vec![answer(false), answer(true)]);
        let words = ["report", "--update", "Replica is back", "--request-key", "k1"].map(str::to_owned);
        assert_eq!(run(&words, Some(platform_at(&url)), &mut std::io::empty()).await.stdout, ["The PM has your update. The work goes on."]);
        assert_eq!(run(&words, Some(platform_at(&url)), &mut std::io::empty()).await.stdout, ["The PM was already told this."]);
        let request = &server.join().unwrap()[0];
        assert!(request.contains(r#""name":"report_update""#) && request.contains(r#""requestKey":"k1""#) && request.contains("Replica is back"), "{request}");
        let bare = run(&["report".to_owned()], Some(platform_at("http://127.0.0.1:9")), &mut std::io::empty()).await;
        assert!(bare.code != 0 && bare.stderr.iter().any(|line| line.contains("reported by itself")), "{:?}", bare.stderr);
    }

    #[tokio::test]
    async fn a_switch_says_what_is_needed_and_prints_what_to_do_next() {
        let answer = json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": { "status": "ready", "message": "Mac Studio is ready. End your turn now." }, "isError": false } }).to_string();
        let (url, server) = serving("", vec![answer]);
        let words = ["env", "switch", "--needs", "macos,xcode>=16", "--why", "sign the build"].map(str::to_owned);
        assert!(is_platform_verb(&["env", "switch"]));
        let outcome = run(&words, Some(platform_at(&url)), &mut std::io::empty()).await;
        assert_eq!(outcome.stdout, ["Mac Studio is ready. End your turn now."]);
        let requests = server.join().unwrap();
        assert!(requests[0].contains(r#""name":"switch_computer""#) && requests[0].contains(r#""needs":"macos,xcode>=16""#) && requests[0].contains("sign the build"), "{}", requests[0]);
        assert_ne!(run(&words[..2], Some(platform_at(&url)), &mut std::io::empty()).await.code, 0);
    }

    #[tokio::test]
    async fn devices_are_listed_with_what_was_measured_apart_from_what_was_declared() {
        let fact = |key: &str, value: &str, source: &str| json!({ "key": key, "value": value, "source": source, "checkedAt": "2026-12-23T00:00:00.000Z" });
        let device = json!({
            "id": "rt_studio", "name": "Mac Studio", "kind": "physical", "online": true, "lastSeen": null, "approvalState": "approved",
            "host": { "id": "host_rt_studio", "name": "Mac Studio", "drivers": [
                { "driver": "docker", "ready": true, "problem": null }, { "driver": "tart", "ready": false, "problem": "Tart is not installed" }] },
            "facts": [fact("access.gcloud", "proj-x", "declared"), fact("docker.ready", "true", "probed"), fact("os", "macos", "probed")],
        });
        let answer = |content: Value| json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": content, "isError": false } }).to_string();
        let matches = |missing: Value| json!({ "devices": [device], "matches": [{ "deviceId": "rt_studio", "missing": missing }] });
        let (url, server) = serving("", vec![answer(json!({ "devices": [device] })), answer(matches(json!([]))), answer(matches(json!(["it has no Xcode", "it runs macOS"])))]);
        let words = ["device", "list", "--needs", "xcode>=16"].map(str::to_owned);
        let outcome = run(&words[..2], Some(platform_at(&url)), &mut std::io::empty()).await;
        assert_eq!(
            outcome.stdout,
            [
                "rt_studio  Mac Studio  physical  online",
                "  has: docker.ready  os=macos",
                "  declared: access.gcloud=proj-x",
                "  can start desktops with docker",
                "  cannot use tart: Tart is not installed",
            ]
        );
        for last in ["  fits", "  does not fit: it has no Xcode and it runs macOS"] {
            let compared = run(&words, Some(platform_at(&url)), &mut std::io::empty()).await;
            assert_eq!(compared.stdout.last().unwrap(), last);
        }
        let requests = server.join().unwrap();
        assert!(requests[0].contains(r#""name":"list_devices""#));
        assert!(requests[1].contains(r#""needs":"xcode>=16""#), "{}", requests[1]);
        assert!(device_lines(&json!({ "devices": [] }))[0].contains("No approved computer"));
    }

    #[tokio::test]
    async fn the_mcp_bridge_relays_each_request_line_and_its_answer() {
        let (url, server) = serving("", vec![r#"{"jsonrpc":"2.0","id":7,"result":{"tools":[]}}"#.to_owned()]);
        let mut input = std::io::Cursor::new(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/list\"}\n\n".to_vec());
        let mut output = Vec::new();
        assert_eq!(bridge(&|| Some(platform_at(&url)), &mut input, &mut output).await.code, 0);
        assert_eq!(String::from_utf8(output).unwrap().trim(), r#"{"jsonrpc":"2.0","id":7,"result":{"tools":[]}}"#);
        assert!(server.join().unwrap()[0].contains(r#""method":"tools/list""#));
    }

    #[tokio::test]
    async fn the_mcp_bridge_uses_the_token_of_the_moment() {
        let answer = r#"{"jsonrpc":"2.0","id":1,"result":{}}"#;
        let (url, server) = serving("", vec![answer.to_owned(), answer.to_owned()]);
        let line = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n";
        let asked = std::cell::Cell::new(0);
        let current = || {
            asked.set(asked.get() + 1);
            Some(Platform::of_run(&url, &format!("apdev_{}", asked.get())))
        };
        bridge(&current, &mut std::io::Cursor::new(line.repeat(2)), &mut Vec::new()).await;
        let requests = server.join().unwrap();
        assert!(requests[0].contains("apdev_1") && requests[1].contains("apdev_2"), "{requests:?}");
    }
}
