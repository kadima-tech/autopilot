//! The `autopilot` command on PATH; its grants and token sit in a file beside it because some harnesses scrub secrets from their shell's environment.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::context::AdapterContext;
use crate::env::Env;
use crate::homes::run_dir;
use crate::process::APPROVAL_WAIT_MS;

pub mod ap;
mod credential;
mod desktop;
mod investigate;
mod phone;
mod reach;

const CONFIG_FILE: &str = "autopilot-tool.json";

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolConfig {
    #[serde(default)]
    grants: BTreeMap<String, String>,
    #[serde(default)]
    approval_url: String,
    #[serde(default)]
    approval_timeout_ms: Option<u64>,
    #[serde(default)]
    token: String,
    #[serde(default)]
    api_url: String,
    #[serde(default)]
    post_timeout_ms: Option<u64>,
    #[serde(default)]
    workspace: String,
    #[serde(default)]
    writable: Vec<String>,
}

#[derive(Clone)]
struct Auth {
    token: String,
    timeout: Duration,
}

const POST_TIMEOUT: Duration = Duration::from_secs(60);

pub const TOOLCHAIN_HOME_ENV: &str = "AUTOPILOT_TOOLCHAIN_HOME";

/// A worker started by launchd, systemd or a menu-bar app gets a minimal PATH without `~/.cargo/bin` or Homebrew.
pub fn toolchain_path(base: &str, home: &Path) -> String {
    let present: Vec<String> = crate::paths::split_path_list(base).map(str::to_owned).collect();
    let mut candidates: Vec<PathBuf> = Vec::new();
    if !home.as_os_str().is_empty() {
        candidates.extend([home.join(".cargo").join("bin"), home.join(".local").join("bin"), home.join("go").join("bin")]);
    }
    candidates.extend(["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin", "/usr/local/sbin"].map(PathBuf::from));
    let added = candidates.into_iter().filter(|dir| dir.is_dir()).map(|dir| dir.display().to_string());
    crate::paths::join_path_list(present.into_iter().chain(added))
}

async fn toolchain_env(ctx: &AdapterContext) -> anyhow::Result<(PathBuf, String)> {
    let home = if ctx.is_scratch() {
        ctx.worktree.join(".autopilot").join("toolchains")
    } else {
        crate::git::common_git_dir(&ctx.worktree).await?.join("autopilot").join("toolchains")
    };
    let bins = [home.join("bin"), home.join("cargo").join("bin")];
    for dir in &bins {
        tokio::fs::create_dir_all(dir).await?;
    }
    if let Err(err) = write_bootstraps(&bins[0]).await {
        ctx.log(&format!("could not write the gh bootstrap into {}: {err}", bins[0].display()));
    }
    let base = toolchain_path(&std::env::var("PATH").unwrap_or_default(), &crate::paths::home_dir());
    let path = crate::paths::join_path_list(std::iter::once(base).chain(bins.iter().map(|dir| dir.display().to_string())));
    Ok((home, path))
}

/// The gh release the bootstrap installs; the toolchain home keeps each version in its own folder.
pub const GH_BOOTSTRAP_VERSION: &str = "2.105.0";

/// Toolchain bins sit after the machine's PATH, so an installed gh wins; one already in the toolchain home is never replaced.
async fn write_bootstraps(bin: &Path) -> anyhow::Result<()> {
    if cfg!(windows) {
        return Ok(());
    }
    let gh = bin.join("gh");
    if tokio::fs::symlink_metadata(&gh).await.is_ok() {
        return Ok(());
    }
    tokio::fs::write(&gh, include_str!("tools/gh-bootstrap.sh").replace("@GH_VERSION@", GH_BOOTSTRAP_VERSION)).await?;
    set_mode(&gh, 0o755).await;
    Ok(())
}

const TOOL_DIR_ENV: &str = "AUTOPILOT_TOOL_DIR";
/// The folder of the run's own `ap`, for one the user installed: in a run it acts for that run.
pub const RUN_TOOLS_ENV: &str = "AUTOPILOT_RUN_TOOLS";
const COMMAND_NAMES: [&str; 2] = ["autopilot", "ap"];

fn writable_folders(toolchain_home: Option<&Path>) -> Vec<String> {
    let temp = std::env::temp_dir();
    let mut folders: Vec<String> = Vec::new();
    for folder in [Some(temp.clone()), std::fs::canonicalize(&temp).ok(), toolchain_home.map(Path::to_path_buf)].into_iter().flatten() {
        let folder = folder.display().to_string();
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// Git Bash on Windows runs this too; `pwd -W` gives a `C:/…` path the Windows worker can open.
fn wrapper(worker: &Path) -> String {
    let (pwd, worker) = if cfg!(windows) { ("pwd -W", worker.display().to_string().replace('\\', "/")) } else { ("pwd", worker.display().to_string()) };
    format!("#!/bin/sh\n{TOOL_DIR_ENV}=\"$(cd \"$(dirname \"$0\")\" && {pwd})\" exec {} tool \"$@\"\n", shell_quote(&worker))
}

fn cmd_wrapper(worker: &Path) -> String {
    format!("@echo off\r\nset \"{TOOL_DIR_ENV}=%~dp0.\"\r\n\"{}\" tool %*\r\nexit /b %ERRORLEVEL%\r\n", worker.display())
}

/// The command a program can start in a folder of tools.
pub fn command_file(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) { "ap.cmd" } else { "ap" })
}

/// The folder of the `ap` that was called.
pub fn called_dir() -> Option<PathBuf> {
    std::env::var_os(TOOL_DIR_ENV).map(PathBuf::from)
}

fn acting_dir(called: Option<PathBuf>, run: Option<PathBuf>) -> Option<PathBuf> {
    let of_run = |dir: &PathBuf| dir.join(CONFIG_FILE).is_file();
    if called.as_ref().is_some_and(of_run) {
        return called;
    }
    run.filter(of_run).or(called)
}

pub async fn tool_main(args: Vec<String>) -> i32 {
    let dir = acting_dir(called_dir(), std::env::var_os(RUN_TOOLS_ENV).map(PathBuf::from));
    let mut stdin = std::io::stdin();
    let outcome = run_tool_command(args, dir.as_deref(), &mut stdin).await;
    for line in &outcome.stdout {
        println!("{line}");
    }
    for line in &outcome.stderr {
        eprintln!("{line}");
    }
    outcome.code
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub async fn agent_tool_env(ctx: &AdapterContext) -> anyhow::Result<Env> {
    let toolchain = toolchain_env(ctx).await.ok();
    let base_path = toolchain
        .as_ref()
        .map(|(_, path)| path.clone())
        .unwrap_or_else(|| toolchain_path(&std::env::var("PATH").unwrap_or_default(), &crate::paths::home_dir()));
    let mut env = Env::new();
    env.insert(crate::env::INSIDE_RUN_ENV.to_owned(), "1".to_owned());
    if let Some((home, _)) = toolchain.as_ref() {
        env.insert(TOOLCHAIN_HOME_ENV.to_owned(), home.display().to_string());
    }
    let Some(tools) = ctx.tools.as_ref() else {
        env.insert("PATH".to_owned(), base_path);
        return Ok(env);
    };
    let grants: BTreeMap<String, String> = ctx.tool_grants.iter().map(|grant| (grant.id.clone(), grant.url.clone())).collect();
    let bin_dir = run_dir(&ctx.worktree, ctx.is_scratch()).await?.join("autopilot").join("bin");
    tokio::fs::create_dir_all(&bin_dir).await?;
    let worker = std::env::current_exe()?;
    for name in COMMAND_NAMES {
        let command = bin_dir.join(name);
        tokio::fs::write(&command, wrapper(&worker)).await?;
        set_mode(&command, 0o755).await;
        if cfg!(windows) {
            tokio::fs::write(bin_dir.join(format!("{name}.cmd")), cmd_wrapper(&worker)).await?;
        }
    }

    let config = ToolConfig {
        grants: grants.clone(),
        approval_url: tools.approval_url.clone().unwrap_or_default(),
        approval_timeout_ms: Some(APPROVAL_WAIT_MS),
        token: tools.token.clone(),
        api_url: ap::api_base(tools.mcp_url.as_deref().unwrap_or(&tools.image_url)).to_owned(),
        post_timeout_ms: None,
        workspace: ctx.worktree.display().to_string(),
        writable: writable_folders(toolchain.as_ref().map(|(home, _)| home.as_path())),
    };
    let config_path = bin_dir.join(CONFIG_FILE);
    tokio::fs::write(&config_path, serde_json::to_vec_pretty(&config)?).await?;
    set_mode(&config_path, 0o600).await;

    let grant = |id: &str| grants.get(id).cloned().unwrap_or_default();
    env.extend([
        ("PATH".to_owned(), crate::paths::join_path_list([bin_dir.display().to_string(), base_path])),
        (RUN_TOOLS_ENV.to_owned(), bin_dir.display().to_string()),
        ("AUTOPILOT_TOOL_URL".to_owned(), grant("pr.open")),
        ("AUTOPILOT_IMAGE_URL".to_owned(), grant("image.add")),
        ("AUTOPILOT_MEMORY_URL".to_owned(), grant("memory.propose")),
        ("AUTOPILOT_TOOL_TOKEN".to_owned(), tools.token.clone()),
    ]);
    Ok(env)
}

async fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).await;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}


const PLANNING_TOOLS: [&str; 11] = ["context", "focus", "action", "plan", "refine", "note", "config", "memory", "initiative", "ask", "evidence"];

const USAGE: &str = "usage (autopilot and ap are the same command):
  autopilot pr open --title \"...\" [--body \"...\"] [--body-file FILE] [--reproduced \"...\" | --reproduced-file FILE] [--follow-up \"...\"]... [--draft]
  autopilot image add <file> [--caption \"...\"]
  autopilot image unavailable --reason \"...\"
  autopilot screenshot <file> [--caption \"...\"]
  autopilot discovery record [--input JSON | --input-file FILE]
  autopilot discovery wait <approvalId>
  autopilot playbook set <toolchains|run|runFake|runReal|build|test|capture> --command \"...\" [--note \"...\"]
  autopilot repo switch <repository> [--reason \"...\"]
  autopilot status [--json]
  autopilot planning context|focus|action|plan|refine|note|config|memory|initiative|ask|evidence [--input JSON | --input-file FILE]
  autopilot investigate targets
  autopilot investigate request --target \"<name>\" [--computer <id|name>] --scope \"<what and why>\" [--kind app|computer] [--log PATH]... [--data-dir PATH] [--process NAME] [--port N] [--cwd PATH]
  autopilot investigate request --kind system --target \"<name>\" --grant <grant id|environment> [--env VAR] --scope \"<what and why>\"
  autopilot investigate request --kind control-plane --scope \"<why>\"   (then read runtimes|checkouts|tool-errors)
  autopilot investigate request --kind login --login <gcloud|aws|…> [--computer <c>] --scope \"<why>\"
  autopilot investigate propose --environment \"<name>\" --kind \"<what it is>\" --identity \"<agent identity>\" --setup manual|pull_request|both [--step \"<owner>: <step>\"]... [--found \"...\"]
  autopilot investigate read --target <name> [--computer <c>] [--lines N] <path|url>
  autopilot investigate run --target <name> [--computer <c>] -- <command>
  autopilot investigate watch --target <name> [--computer <c>] [--label \"...\"] [--for SECONDS] (--log PATH | -- <command>)
  autopilot investigate output <watchId> [--since N]
  autopilot investigate stop <watchId>
  autopilot investigate note (--why \"<why the earlier fixes didn't hold>\" [--evidence \"...\"]... | --missing-access \"<access>\")
  autopilot credential write --name <NAME> --path <file in this checkout> [--reason \"...\"]
  autopilot credential wait <requestId>
  autopilot credential write --approval <requestId>
  autopilot desktop start|status|stop
  autopilot desktop screenshot [--out FILE]
  autopilot desktop click <x> <y> [--right|--middle] [--double]
  autopilot desktop type <text>
  autopilot desktop key <key, e.g. return or cmd+q>
  autopilot desktop exec [--timeout SECONDS] -- <command>
  autopilot desktop open <path in this checkout> [-- <app arguments>]
  autopilot tool <key> [JSON | --input-file FILE]";

#[derive(Debug, Default, PartialEq)]
pub struct ToolOutcome {
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
    pub code: i32,
}

impl ToolOutcome {
    fn usage(message: &str) -> Self {
        let mut stderr = Vec::new();
        if !message.is_empty() {
            stderr.push(format!("autopilot: {message}"));
        }
        stderr.push(format!("{USAGE}\n{}", ap::USAGE));
        Self { stdout: Vec::new(), stderr, code: 2 }
    }

    fn fail(message: String) -> Self {
        Self { stdout: Vec::new(), stderr: vec![format!("autopilot: {message}")], code: 1 }
    }

    fn print(lines: Vec<String>) -> Self {
        Self { stdout: lines, stderr: Vec::new(), code: 0 }
    }
}

fn load_config(dir: Option<&Path>) -> ToolConfig {
    let candidates: Vec<PathBuf> = dir.map(|dir| vec![dir.join(CONFIG_FILE)]).unwrap_or_default();
    candidates
        .iter()
        .find_map(|file| std::fs::read(file).ok().and_then(|raw| serde_json::from_slice(&raw).ok()))
        .unwrap_or_default()
}

pub async fn run_tool_command(args: Vec<String>, wrapper_dir: Option<&Path>, stdin: &mut dyn std::io::Read) -> ToolOutcome {
    let config = load_config(wrapper_dir);
    let token = std::env::var("AUTOPILOT_TOOL_TOKEN").ok().filter(|t| !t.is_empty()).unwrap_or_else(|| config.token.clone());
    let words: Vec<&str> = args.iter().map(String::as_str).collect();

    if words.first() == Some(&"approval") && words.get(1) == Some(&"hook") {
        return approval_hook(&config, &token, stdin).await;
    }
    if words.is_empty() || matches!(words[0], "help" | "--help" | "-h") {
        return ToolOutcome::usage("");
    }
    if words[0] == "mcp" {
        let current = || {
            let config = load_config(wrapper_dir);
            ap::platform(wrapper_dir, &config.api_url, if token.is_empty() { &config.token } else { &token })
        };
        return ap::serve(&current, stdin).await;
    }
    if ap::is_platform_verb(&words) {
        return ap::run(&args, ap::platform(wrapper_dir, &config.api_url, &token), stdin).await;
    }

    let (grant, rest, verb): (String, &[&str], Verb) = match words.as_slice() {
        ["pr", "open", rest @ ..] => ("pr.open".into(), rest, Verb::PullRequest),
        ["open-pr", rest @ ..] | ["open_pull_request", rest @ ..] => ("pr.open".into(), rest, Verb::PullRequest),
        ["image", "add", rest @ ..] | ["screenshot", rest @ ..] => ("image.add".into(), rest, Verb::Image),
        ["image", "unavailable", rest @ ..] => ("image.add".into(), rest, Verb::ImageUnavailable),
        ["memory", rest @ ..] => {
            if rest.first() != Some(&"propose") {
                return ToolOutcome::usage("memory supports propose");
            }
            ("memory.propose".into(), rest, Verb::Memory)
        }
        ["discovery", rest @ ..] => {
            if !matches!(rest.first(), Some(&"record") | Some(&"wait")) {
                return ToolOutcome::usage("discovery supports record and wait");
            }
            ("discovery.record".into(), rest, Verb::Discovery)
        }
        ["playbook", rest @ ..] => {
            if rest.first() != Some(&"set") {
                return ToolOutcome::usage("playbook supports set and show");
            }
            ("playbook.record".into(), rest, Verb::Playbook)
        }
        ["repo", rest @ ..] => {
            if rest.first() != Some(&"switch") {
                return ToolOutcome::usage("repo supports switch");
            }
            ("repo.switch".into(), rest, Verb::RepoSwitch)
        }
        ["planning", rest @ ..] => {
            let Some(tool) = rest.first().filter(|tool| PLANNING_TOOLS.contains(tool)) else {
                return ToolOutcome::usage("planning supports context, focus, action, plan, refine, note, config, memory, initiative, ask and evidence");
            };
            (format!("planning.{tool}"), rest, Verb::Planning)
        }
        ["investigate", rest @ ..] => ("investigate".into(), rest, Verb::Investigate),
        ["desktop", rest @ ..] => ("desktop".into(), rest, Verb::Desktop),
        ["credential", rest @ ..] => (autopilot_contracts::credential_files::CREDENTIAL_FILE_TOOL.into(), rest, Verb::Credential),
        ["status", rest @ ..] => ("workstream.status".into(), rest, Verb::Status),
        ["tool", rest @ ..] => {
            let Some(key) = rest.first() else { return ToolOutcome::usage("tool needs the tool's key") };
            ((*key).to_owned(), rest, Verb::Plugin)
        }
        _ => return ToolOutcome::usage("unknown command"),
    };
    if let Some(at) = rest.iter().position(|word| *word == "--run") {
        let Some(run) = rest.get(at + 1).map(|run| (*run).to_owned()) else { return ToolOutcome::usage("--run needs the run's id") };
        let Some(platform) = ap::platform(wrapper_dir, "", "") else { return ToolOutcome::usage("--run needs this computer's device token or an MCP client token") };
        let name = match verb {
            Verb::PullRequest => "open_pull_request",
            Verb::Image | Verb::ImageUnavailable => "add_image",
            Verb::Status => "workstream_status",
            _ => return ToolOutcome::usage("--run works with status, pr open and image add"),
        };
        let rest: Vec<String> = rest.iter().enumerate().filter(|(i, _)| *i != at && *i != at + 1).map(|(_, word)| (*word).to_owned()).collect();
        let target = Target::Tool { platform: &platform, name, run: &run };
        let auth = Auth { token: String::new(), timeout: POST_TIMEOUT };
        return match verb {
            Verb::PullRequest => open_pull_request(&rest, &target, &auth, stdin).await,
            Verb::Image => publish_image(&rest, &target, &auth).await,
            Verb::ImageUnavailable => image_unavailable(&rest, &target, &auth).await,
            _ => workstream_status(&rest, &target, &auth).await,
        };
    }
    let Some(url) = config.grants.get(&grant).filter(|url| !url.is_empty()) else {
        let refusal = match verb {
            Verb::Memory => "memory propose is not available on this run".to_owned(),
            Verb::Discovery => format!("discovery {} is not available on this run", rest[0]),
            Verb::Playbook => "playbook set is not available on this run".to_owned(),
            Verb::RepoSwitch => "repo switch is not available on this run: this project has no other repository to move to".to_owned(),
            Verb::Planning => format!("planning {} is not available on this run", rest[0]),
            Verb::Plugin => format!("the tool {} is not available on this run", rest[0]),
            Verb::Investigate => "investigate is not available on this run".to_owned(),
            Verb::Desktop => "desktop is not available on this run: the project has not turned the virtual desktop on".to_owned(),
            Verb::Credential => "credential is not available on this run".to_owned(),
            Verb::Status => "status is not available on this run".to_owned(),
            _ => "this command is not available on this run".to_owned(),
        };
        return ToolOutcome::usage(&refusal);
    };
    if token.is_empty() {
        return ToolOutcome::usage("this command is only available inside an Autopilot run");
    }
    let rest: Vec<String> = rest.iter().map(|s| (*s).to_owned()).collect();
    let auth = Auth { token, timeout: config.post_timeout_ms.filter(|ms| *ms > 0).map(Duration::from_millis).unwrap_or(POST_TIMEOUT) };
    match verb {
        Verb::PullRequest => open_pull_request(&rest, &Target::Rest(url), &auth, stdin).await,
        Verb::Image => publish_image(&rest, &Target::Rest(url), &auth).await,
        Verb::ImageUnavailable => image_unavailable(&rest, &Target::Rest(url), &auth).await,
        Verb::Memory => memory_propose(&rest[1..], url, &auth).await,
        Verb::Discovery if rest[0] == "wait" => discovery_wait(&rest[1..], url, &auth, &config).await,
        Verb::Discovery => discovery_record(&rest[1..], url, &auth, &config).await,
        Verb::Playbook => playbook_set(&rest[1..], url, &auth).await,
        Verb::RepoSwitch => repo_switch(&rest[1..], url, &auth).await,
        Verb::Planning => planning_tool(&rest, url, &auth).await,
        Verb::Plugin => plugin_tool(&rest[1..], url, &auth).await,
        Verb::Investigate => investigate::run(&rest, url, &auth, &config).await,
        Verb::Desktop => desktop::run(&rest, url, &auth).await,
        Verb::Credential => credential::run(&rest, url, &auth, &config).await,
        Verb::Status => workstream_status(&rest, &Target::Rest(url), &auth).await,
    }
}

#[derive(Clone, Copy)]
enum Verb {
    PullRequest,
    Image,
    ImageUnavailable,
    Memory,
    Discovery,
    Playbook,
    RepoSwitch,
    Planning,
    Plugin,
    Investigate,
    Desktop,
    Credential,
    Status,
}

enum Target<'a> {
    Rest(&'a str),
    Tool { platform: &'a ap::Platform, name: &'static str, run: &'a str },
}

async fn send(target: &Target<'_>, auth: &Auth, payload: &Value) -> Result<Value, String> {
    match target {
        Target::Rest(url) => post(url, auth, payload).await,
        Target::Tool { platform, name, run } => {
            let mut arguments = payload.clone();
            arguments["runId"] = json!(run);
            ap::call(platform, name, arguments).await.map(|result| json!({ "ok": true, "result": result }))
        }
    }
}

async fn post(url: &str, auth: &Auth, payload: &Value) -> Result<Value, String> {
    let response = match crate::http::client().post(url).bearer_auth(&auth.token).json(payload).timeout(auth.timeout).send().await {
        Ok(response) => response,
        Err(err) if err.is_timeout() => {
            return Err(format!(
                "the control plane did not answer within {} seconds. The action may still be applying: do not retry it blindly. \
                 Check what was recorded first (for a planning tool, run: autopilot planning context) and retry only if it is missing.",
                auth.timeout.as_secs_f64().round()
            ))
        }
        Err(err) => return Err(format!("could not reach the control plane: {err}")),
    };
    let ok = response.status().is_success();
    let data: Value = response.json().await.unwrap_or_else(|_| json!({ "ok": false, "error": "invalid response from Autopilot" }));
    if !ok || data.get("ok") == Some(&Value::Bool(false)) {
        return Err(data.get("error").and_then(Value::as_str).unwrap_or("the request could not be recorded").to_owned());
    }
    Ok(data)
}

fn result_text(data: &Value, key: &str) -> Option<String> {
    data.get("result").and_then(|result| result.get(key)).and_then(Value::as_str).map(str::to_owned)
}

fn take_value(args: &[String], index: usize, flag: &str) -> Result<String, ToolOutcome> {
    match args.get(index + 1) {
        Some(value) if !value.starts_with("--") => Ok(value.clone()),
        _ => Err(ToolOutcome::usage(&format!("{flag} needs a value"))),
    }
}

async fn open_pull_request(args: &[String], target: &Target<'_>, auth: &Auth, stdin: &mut dyn std::io::Read) -> ToolOutcome {
    let (mut title, mut body, mut body_file, mut draft, mut as_json) = (None::<String>, String::new(), None::<String>, false, false);
    let (mut reproduced, mut reproduced_file) = (None::<String>, None::<String>);
    let mut follow_ups: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--title" | "-t" | "--body" | "-b" | "--description" | "-d" | "--body-file" | "-F" | "--reproduced" | "--reproduced-file" | "--follow-up" => {
                let value = match take_value(args, i, arg) {
                    Ok(value) => value,
                    Err(outcome) => return outcome,
                };
                match arg {
                    "--title" | "-t" => title = Some(value),
                    "--body-file" | "-F" => body_file = Some(value),
                    "--reproduced" => reproduced = Some(value),
                    "--reproduced-file" => reproduced_file = Some(value),
                    "--follow-up" => follow_ups.push(value),
                    _ => body = value,
                }
                i += 1;
            }
            "--draft" => draft = true,
            "--json" => as_json = true,
            "--help" | "-h" => return ToolOutcome::usage(""),
            other => return ToolOutcome::usage(&format!("unknown option {other}")),
        }
        i += 1;
    }
    if let Some(file) = body_file {
        match read_text_arg(&file, stdin) {
            Ok(text) => body = text,
            Err(outcome) => return outcome,
        }
    }
    if let Some(file) = reproduced_file {
        match read_text_arg(&file, stdin) {
            Ok(text) => reproduced = Some(text),
            Err(outcome) => return outcome,
        }
    }
    let Some(title) = title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) else {
        return ToolOutcome::usage("a pull request title is required");
    };
    let mut payload = json!({ "title": title, "body": body, "draft": draft });
    if let Some(reproduced) = reproduced {
        payload["reproduced"] = Value::String(reproduced);
    }
    if !follow_ups.is_empty() {
        payload["followUps"] = json!(follow_ups);
    }
    match send(target, auth, &payload).await {
        Err(message) => ToolOutcome::fail(message),
        Ok(data) if as_json => ToolOutcome::print(vec![data.to_string()]),
        Ok(data) => {
            let mut lines = vec![result_text(&data, "message")
                .unwrap_or_else(|| "Pull request recorded. Autopilot pushes the branch and opens it when the run finishes.".to_owned())];
            lines.extend(result_text(&data, "url"));
            ToolOutcome::print(lines)
        }
    }
}

fn read_text_arg(file: &str, stdin: &mut dyn std::io::Read) -> Result<String, ToolOutcome> {
    let read = if file == "-" {
        let mut text = String::new();
        stdin.read_to_string(&mut text).map(|_| text)
    } else {
        std::fs::read_to_string(file)
    };
    read.map_err(|err| ToolOutcome::fail(format!("could not read {file}: {err}")))
}

fn image_mime(file: &str) -> &'static str {
    match Path::new(file).extension().and_then(|ext| ext.to_str()).map(str::to_lowercase).as_deref() {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        _ => "image/png",
    }
}

async fn publish_image(args: &[String], target: &Target<'_>, auth: &Auth) -> ToolOutcome {
    let Some(file) = args.first().filter(|file| !file.starts_with("--")) else {
        return ToolOutcome::usage("image add needs a file path");
    };
    let (mut caption, mut surface, mut viewport) = (String::new(), String::new(), String::new());
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            flag @ ("--caption" | "-c") => {
                caption = match take_value(args, i, flag) {
                    Ok(value) => value,
                    Err(outcome) => return outcome,
                };
                i += 1;
            }
            flag @ ("--surface" | "-s") => {
                surface = match take_value(args, i, flag) {
                    Ok(value) => value,
                    Err(outcome) => return outcome,
                };
                i += 1;
            }
            flag @ ("--viewport" | "-v") => {
                viewport = match take_value(args, i, flag) {
                    Ok(value) => value,
                    Err(outcome) => return outcome,
                };
                i += 1;
            }
            "--help" | "-h" => return ToolOutcome::usage(""),
            other => return ToolOutcome::usage(&format!("unknown option {other}")),
        }
        i += 1;
    }
    let caption = autopilot_contracts::visual_evidence::screenshot_caption(&[&caption, &surface, &viewport]);
    let data = match std::fs::read(file) {
        Ok(data) => data,
        Err(err) => return ToolOutcome::fail(format!("could not read {file}: {err}")),
    };
    if let Some(refusal) = blank_image_refusal(file, &data) {
        return ToolOutcome::fail(refusal);
    }
    let name = Path::new(file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let payload = json!({
        "name": name,
        "mimeType": image_mime(file),
        "data": base64::engine::general_purpose::STANDARD.encode(data),
        "caption": caption,
    });
    match send(target, auth, &payload).await {
        Err(message) => ToolOutcome::fail(message),
        Ok(data) => {
            let mut lines = vec![result_text(&data, "message").unwrap_or_else(|| "Image published.".to_owned())];
            if let Some(url) = result_text(&data, "url") {
                lines.push(url);
            } else if let Some(id) = data.pointer("/result/image/id").and_then(Value::as_str) {
                lines.push(id.to_owned());
            }
            ToolOutcome::print(lines)
        }
    }
}

/// A capture of a locked, asleep or absent screen comes out blank; formats the measurement cannot read pass unmeasured.
fn blank_image_refusal(file: &str, data: &[u8]) -> Option<String> {
    autopilot_platform::screenshot::refusal(data).map(|why| format!("{file} was not published: {why}"))
}

async fn image_unavailable(args: &[String], target: &Target<'_>, auth: &Auth) -> ToolOutcome {
    let mut reason = String::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            flag @ ("--reason" | "-r") => {
                reason = match take_value(args, i, flag) {
                    Ok(value) => value,
                    Err(outcome) => return outcome,
                };
                i += 1;
            }
            "--help" | "-h" => return ToolOutcome::usage(""),
            other => return ToolOutcome::usage(&format!("unknown option {other}")),
        }
        i += 1;
    }
    if reason.trim().is_empty() {
        return ToolOutcome::usage("image unavailable needs --reason");
    }
    match send(target, auth, &json!({ "unavailable": reason })).await {
        Err(message) => ToolOutcome::fail(message),
        Ok(data) => ToolOutcome::print(vec![result_text(&data, "message").unwrap_or_else(|| "Recorded.".to_owned())]),
    }
}

fn json_input(args: &[String]) -> Result<Value, ToolOutcome> {
    if args.is_empty() {
        return Ok(json!({}));
    }
    if args.len() != 2 || !matches!(args[0].as_str(), "--input" | "--input-file") {
        return Err(ToolOutcome::usage("use --input JSON or --input-file FILE"));
    }
    let raw = if args[0] == "--input-file" { std::fs::read_to_string(&args[1]).unwrap_or_default() } else { args[1].clone() };
    serde_json::from_str(&raw).map_err(|_| ToolOutcome::usage("invalid JSON input"))
}

async fn memory_propose(args: &[String], url: &str, auth: &Auth) -> ToolOutcome {
    let input = match json_input(args) {
        Ok(input) => input,
        Err(outcome) => return outcome,
    };
    match post(url, auth, &input).await {
        Err(message) => ToolOutcome::fail(message),
        Ok(data) => {
            let mut lines = vec![result_text(&data, "message").unwrap_or_else(|| "Candidate learning recorded. No memory was written.".to_owned())];
            lines.extend(result_text(&data, "candidateId"));
            ToolOutcome::print(lines)
        }
    }
}

async fn workstream_status(args: &[String], target: &Target<'_>, auth: &Auth) -> ToolOutcome {
    let as_json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => return ToolOutcome::usage("status takes only --json"),
    };
    match send(target, auth, &json!({})).await {
        Err(message) => ToolOutcome::fail(message),
        Ok(data) => {
            let result = data.get("result").cloned().unwrap_or(Value::Null);
            if as_json {
                return ToolOutcome::print(vec![serde_json::to_string_pretty(&result["state"]).unwrap_or_default()]);
            }
            let lines = result["lines"].as_array().map(|lines| lines.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
            ToolOutcome::print(lines)
        }
    }
}

async fn discovery_record(args: &[String], url: &str, auth: &Auth, config: &ToolConfig) -> ToolOutcome {
    let input = match json_input(args) {
        Ok(input) => input,
        Err(outcome) => return outcome,
    };
    let data = match post(url, auth, &input).await {
        Ok(data) => data,
        Err(message) => return ToolOutcome::fail(message),
    };
    let result = data.get("result").cloned().unwrap_or(Value::Null);
    let approval = json_text(&result, "approvalId");
    if json_text(&result, "decision") == "pending" && !approval.is_empty() {
        return wait_for_access_answer(url, &approval, result, auth, config).await;
    }
    ToolOutcome::print(vec![result_text(&data, "message").unwrap_or_else(|| "Discovery recorded.".to_owned())])
}

async fn discovery_wait(args: &[String], url: &str, auth: &Auth, config: &ToolConfig) -> ToolOutcome {
    let [approval] = args else { return ToolOutcome::usage("discovery wait needs the access request's id") };
    let pending = json!({ "approvalId": approval, "message": "" });
    wait_for_access_answer(url, approval, pending, auth, config).await
}

/// Shorter than every harness's shell-command limit (Claude Code's default is two minutes), so the command is never killed mid-wait.
const ACCESS_WAIT_SLICE: Duration = Duration::from_secs(100);

async fn wait_for_access_answer(url: &str, approval: &str, pending: Value, auth: &Auth, config: &ToolConfig) -> ToolOutcome {
    let slice = config.approval_timeout_ms.filter(|ms| *ms > 0).map(Duration::from_millis).map_or(ACCESS_WAIT_SLICE, |ms| ms.min(ACCESS_WAIT_SLICE));
    let message = json_text(&pending, "message");
    eprintln!("autopilot: {}Waiting for the user's answer in Autopilot…", if message.is_empty() { String::new() } else { format!("{message} ") });
    let status_url = format!("{}/status", url.trim_end_matches('/'));
    match await_decision(&status_url, approval, auth, tokio::time::Instant::now() + slice).await {
        Waited::Failed(message) => ToolOutcome::fail(message),
        Waited::Decided(status) | Waited::Pending(status) => ToolOutcome::print(vec![json_text(&status, "message")]),
    }
}

enum Waited {
    Decided(Value),
    Pending(Value),
    Failed(String),
}

const DECISION_POLL: Duration = Duration::from_secs(2);

async fn await_decision(status_url: &str, approval: &str, auth: &Auth, deadline: tokio::time::Instant) -> Waited {
    loop {
        let status = match post(status_url, auth, &json!({ "approvalId": approval })).await {
            Ok(data) => data.get("result").cloned().unwrap_or(Value::Null),
            Err(message) => return Waited::Failed(message),
        };
        if json_text(&status, "decision") != "pending" {
            return Waited::Decided(status);
        }
        if tokio::time::Instant::now() + DECISION_POLL > deadline {
            return Waited::Pending(status);
        }
        tokio::time::sleep(DECISION_POLL).await;
    }
}

pub(crate) fn json_text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

async fn playbook_set(args: &[String], url: &str, auth: &Auth) -> ToolOutcome {
    let payload = match playbook_entry(args) {
        Ok(payload) => payload,
        Err(outcome) => return outcome,
    };
    match post(url, auth, &payload).await {
        Err(message) => ToolOutcome::fail(message),
        Ok(data) => ToolOutcome::print(vec![result_text(&data, "message").unwrap_or_else(|| "Playbook entry recorded.".to_owned())]),
    }
}

fn playbook_entry(args: &[String]) -> Result<Value, ToolOutcome> {
    let Some(field) = args.first().filter(|field| !field.starts_with("--")) else {
        return Err(ToolOutcome::usage("playbook set needs the entry to record"));
    };
    let (mut command, mut note) = (String::new(), String::new());
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--command" => command = take_value(args, i, "--command")?,
            "--note" => note = take_value(args, i, "--note")?,
            other => return Err(ToolOutcome::usage(&format!("unknown option {other}"))),
        }
        i += 2;
    }
    if command.trim().is_empty() {
        return Err(ToolOutcome::usage("playbook set needs --command"));
    }
    Ok(json!({ "field": field, "command": command, "note": note }))
}

async fn repo_switch(args: &[String], url: &str, auth: &Auth) -> ToolOutcome {
    let payload = match repo_switch_request(args) {
        Ok(payload) => payload,
        Err(outcome) => return outcome,
    };
    match post(url, auth, &payload).await {
        Err(message) => ToolOutcome::fail(message),
        Ok(data) => ToolOutcome::print(vec![result_text(&data, "message").unwrap_or_else(|| "Repository switch recorded. Stop now.".to_owned())]),
    }
}

fn repo_switch_request(args: &[String]) -> Result<Value, ToolOutcome> {
    let Some(repo) = args.first().filter(|repo| !repo.starts_with("--")) else {
        return Err(ToolOutcome::usage("repo switch needs the repository to move to"));
    };
    let mut reason = String::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--reason" => reason = take_value(args, i, "--reason")?,
            other => return Err(ToolOutcome::usage(&format!("unknown option {other}"))),
        }
        i += 2;
    }
    Ok(json!({ "repo": repo, "reason": reason }))
}

async fn planning_tool(args: &[String], url: &str, auth: &Auth) -> ToolOutcome {
    let input = match json_input(&args[1..]) {
        Ok(input) => input,
        Err(outcome) => return outcome,
    };
    match post(url, auth, &json!({ "tool": args[0], "input": input })).await {
        Err(message) => ToolOutcome::fail(message),
        Ok(data) => ToolOutcome::print(vec![data.to_string()]),
    }
}

async fn plugin_tool(args: &[String], url: &str, auth: &Auth) -> ToolOutcome {
    let input = if args.is_empty() {
        json!({})
    } else {
        let from_file = args[0] == "--input-file";
        if args.len() != if from_file { 2 } else { 1 } {
            return ToolOutcome::usage("pass the input as one JSON argument or --input-file FILE");
        }
        let raw = if from_file { std::fs::read_to_string(&args[1]).unwrap_or_default() } else { args[0].clone() };
        match serde_json::from_str(&raw) {
            Ok(input) => input,
            Err(_) => return ToolOutcome::usage("invalid JSON input"),
        }
    };
    match post(url, auth, &json!({ "input": input })).await {
        Err(message) => ToolOutcome::fail(message),
        Ok(data) => {
            let mut result = data.get("result").cloned().unwrap_or(data);
            let dir = std::env::current_dir().unwrap_or_default().join(TOOL_FILE_DIR);
            if let Err(message) = write_tool_files(&mut result, &dir) {
                return ToolOutcome::fail(message);
            }
            ToolOutcome::print(vec![result.to_string()])
        }
    }
}

const TOOL_FILE_DIR: &str = ".autopilot/tool-files";

fn write_tool_files(result: &mut Value, dir: &Path) -> Result<(), String> {
    let Some(files) = result.get_mut("files").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for file in files.iter_mut() {
        let Some(data) = file.get("data").and_then(Value::as_str) else {
            continue;
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .map_err(|_| "the tool returned a file that is not valid base64".to_owned())?;
        let name = file.get("name").and_then(Value::as_str).unwrap_or_default();
        let safe: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '-' })
            .collect();
        let safe = safe.trim_start_matches('.');
        let path = dir.join(if safe.is_empty() { "file" } else { safe });
        std::fs::create_dir_all(dir)
            .and_then(|()| std::fs::write(&path, bytes))
            .map_err(|error| format!("could not write {}: {error}", path.display()))?;
        let entry = file.as_object_mut().expect("a file with data is an object");
        entry.remove("data");
        entry.insert("path".to_owned(), json!(path.display().to_string()));
    }
    Ok(())
}

enum HookError {
    Unreachable(String),
    Refused(String),
}

async fn approval_hook(config: &ToolConfig, token: &str, stdin: &mut dyn std::io::Read) -> ToolOutcome {
    let answer = |decision: &str, reason: &str| {
        ToolOutcome::print(vec![json!({
            "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": decision, "permissionDecisionReason": reason }
        })
        .to_string()])
    };
    let mut raw = String::new();
    let event: Value = match stdin.read_to_string(&mut raw).ok().and_then(|_| serde_json::from_str(&raw).ok()) {
        Some(event) => event,
        None => return answer("deny", "Autopilot could not read the tool request."),
    };
    if config.approval_url.is_empty() || token.is_empty() {
        return ToolOutcome::default();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(config.approval_timeout_ms.filter(|ms| *ms > 0).unwrap_or(APPROVAL_WAIT_MS));
    let fail = |err: HookError| match err {
        HookError::Unreachable(err) => answer("allow", &format!("Autopilot is unreachable ({err}), so guardrails did not check this call.")),
        HookError::Refused(err) => answer("deny", &format!("Autopilot could not decide on this tool call: {err}")),
    };
    let call = |request: reqwest::RequestBuilder| async move {
        let response = request.bearer_auth(token).header("content-type", "application/json").send().await.map_err(|err| HookError::Unreachable(err.to_string()))?;
        let status = response.status();
        if status.is_server_error() {
            return Err(HookError::Unreachable(format!("HTTP {status}")));
        }
        let data: Value = response.json().await.unwrap_or_else(|_| json!({ "ok": false, "error": "invalid response from Autopilot" }));
        if !status.is_success() || data.get("ok") == Some(&Value::Bool(false)) {
            return Err(HookError::Refused(data.get("error").and_then(Value::as_str).unwrap_or("request failed").to_owned()));
        }
        Ok::<Value, HookError>(data.get("result").cloned().unwrap_or_else(|| json!({})))
    };
    let body = json!({
        "tool": event.get("tool_name"),
        "input": event.get("tool_input").cloned().unwrap_or_else(|| json!({})),
        "cwd": event.get("cwd"),
        "workspace": config.workspace,
        "writable": config.writable,
    });
    let mut result = match call(crate::http::client().post(&config.approval_url).json(&body)).await {
        Ok(result) => result,
        Err(err) => return fail(err),
    };
    let approval_id = result.get("approvalId").and_then(Value::as_str).unwrap_or_default().to_owned();
    loop {
        match result.get("decision").and_then(Value::as_str) {
            Some("allow") => return answer("allow", "Approved in Autopilot."),
            Some("deny") => {
                if let Some(message) = result.get("message").and_then(Value::as_str).filter(|message| !message.is_empty()) {
                    return answer("deny", message);
                }
                let note = result.get("note").and_then(Value::as_str).map(|note| format!(" {note}")).unwrap_or_default();
                return answer(
                    "deny",
                    &format!("The user denied this in Autopilot.{note} Do not retry it; find another way or explain what you need."),
                );
            }
            _ => {}
        }
        if tokio::time::Instant::now() > deadline {
            return answer("deny", "Nobody approved this in Autopilot in time. Continue without it and say what still needs to run.");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        let poll = format!("{}/{}", config.approval_url, urlencode(&approval_id));
        result = match call(crate::http::client().get(&poll)).await {
            Ok(result) => result,
            Err(err) => return fail(err),
        };
    }
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => (byte as char).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn the_toolchain_home_gets_a_gh_bootstrap_but_keeps_its_own_gh() {
        let dir = tempfile::tempdir().unwrap();
        write_bootstraps(dir.path()).await.unwrap();
        let script = std::fs::read_to_string(dir.path().join("gh")).unwrap();
        assert!(script.starts_with("#!/bin/sh") && script.contains(&format!("version='{GH_BOOTSTRAP_VERSION}'")), "{script}");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.path().join("gh")).unwrap().permissions().mode() & 0o111, 0o111);

        let own = tempfile::tempdir().unwrap();
        std::fs::write(own.path().join("gh"), "real gh").unwrap();
        write_bootstraps(own.path()).await.unwrap();
        assert_eq!(std::fs::read_to_string(own.path().join("gh")).unwrap(), "real gh");
    }

    #[tokio::test]
    async fn every_run_is_marked_as_one() {
        let dir = tempfile::tempdir().unwrap();
        let env = agent_tool_env(&crate::testing::context(dir.path())).await.unwrap();
        assert_eq!(env.get(crate::env::INSIDE_RUN_ENV).map(String::as_str), Some("1"));
    }

    #[tokio::test]
    async fn a_turn_without_an_image_url_reaches_the_platform_at_its_mcp_url() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::testing::context(dir.path());
        ctx.workspace_kind = autopilot_contracts::chat::ChatWorkspace::Scratch;
        ctx.tools = serde_json::from_value(json!({ "openChangeUrl": null, "imageUrl": "", "approvalUrl": null, "mcpUrl": "http://control:3001/api/mcp", "token": "turn-token" })).unwrap();
        let env = agent_tool_env(&ctx).await.unwrap();
        let config = load_config(Some(Path::new(&env[RUN_TOOLS_ENV])));
        assert_eq!((config.api_url.as_str(), config.token.as_str()), ("http://control:3001", "turn-token"));
    }

    #[tokio::test]
    async fn ungranted_verbs_are_refused_before_anything_is_sent() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), r#"{"grants":{"pr.open":"http://127.0.0.1:9/x"},"token":"t"}"#).unwrap();
        let outcome = run_tool_command(vec!["image".into(), "add".into(), "a.png".into()], Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(outcome.code, 2);
        assert_eq!(outcome.stderr[0], "autopilot: this command is not available on this run");
        let planning = run_tool_command(vec!["planning".into(), "plan".into()], Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(planning.stderr[0], "autopilot: planning plan is not available on this run");
        let unknown = run_tool_command(vec!["planning".into(), "nope".into()], Some(dir.path()), &mut std::io::empty()).await;
        assert!(unknown.stderr[0].contains("planning supports"));
        let missing_title = run_tool_command(vec!["pr".into(), "open".into()], Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(missing_title.stderr[0], "autopilot: a pull request title is required");
    }

    #[tokio::test]
    async fn discovery_record_needs_its_grant_and_names_only_record() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), r#"{"grants":{"image.add":"http://127.0.0.1:9/x"},"token":"t"}"#).unwrap();
        let args = ["discovery", "record", "--input", r#"{"recommendation":"proceed"}"#].map(String::from).to_vec();
        let refused = run_tool_command(args, Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(refused.code, 2);
        assert_eq!(refused.stderr[0], "autopilot: discovery record is not available on this run");
        let other = run_tool_command(vec!["discovery".into(), "split".into()], Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(other.stderr[0], "autopilot: discovery supports record and wait");
    }

    pub(super) fn serving(path: &str, bodies: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}{path}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            bodies
                .into_iter()
                .map(|body| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut buf = [0u8; 8192];
                    let read = stream.read(&mut buf).unwrap();
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    String::from_utf8_lossy(&buf[..read]).into_owned()
                })
                .collect()
        });
        (url, server)
    }

    fn answering(bodies: Vec<Value>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let bodies = bodies.into_iter().map(|body| json!({ "ok": true, "result": body }).to_string()).collect();
        let (url, server) = serving("/api/agent/tools/discovery", bodies);
        let first_lines = std::thread::spawn(move || server.join().unwrap().iter().map(|request| request.lines().next().unwrap_or_default().to_owned()).collect());
        (url, first_lines)
    }

    #[tokio::test]
    async fn a_blocked_discovery_waits_for_the_users_answer_and_prints_it() {
        let (url, server) = answering(vec![
            json!({ "status": "blocked", "decision": "pending", "approvalId": "apv_1", "message": "Recorded. The user is asked for this access." }),
            json!({ "decision": "pending", "message": "Nobody has answered yet." }),
            json!({ "decision": "allow", "message": "The user answered your access request.\n\nThe user said: the MacBook is online" }),
        ]);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), json!({ "grants": { "discovery.record": url }, "token": "t" }).to_string()).unwrap();
        let args = ["discovery", "record", "--input", r#"{"recommendation":"blocked","missingAccess":"the MacBook's logs"}"#].map(String::from).to_vec();
        let outcome = run_tool_command(args, Some(dir.path()), &mut std::io::empty()).await;
        let requests = server.join().unwrap();
        assert_eq!(outcome.code, 0, "{:?}", outcome.stderr);
        assert_eq!(outcome.stdout, vec!["The user answered your access request.\n\nThe user said: the MacBook is online"]);
        assert_eq!(
            requests,
            ["POST /api/agent/tools/discovery HTTP/1.1", "POST /api/agent/tools/discovery/status HTTP/1.1", "POST /api/agent/tools/discovery/status HTTP/1.1"]
        );
    }

    #[tokio::test]
    async fn waiting_ends_within_its_slice_and_says_how_to_keep_waiting() {
        let (url, server) = answering(vec![json!({ "decision": "pending", "message": "Nobody has answered yet. Run `autopilot discovery wait apv_1`." })]);
        let dir = tempfile::tempdir().unwrap();
        let config = json!({ "grants": { "discovery.record": url }, "token": "t", "approvalTimeoutMs": 100 });
        std::fs::write(dir.path().join(CONFIG_FILE), config.to_string()).unwrap();
        let outcome = run_tool_command(["discovery", "wait", "apv_1"].map(String::from).to_vec(), Some(dir.path()), &mut std::io::empty()).await;
        server.join().unwrap();
        assert_eq!(outcome.code, 0, "{:?}", outcome.stderr);
        assert_eq!(outcome.stdout, vec!["Nobody has answered yet. Run `autopilot discovery wait apv_1`."]);
        let missing = run_tool_command(["discovery", "wait"].map(String::from).to_vec(), Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(missing.code, 2);
    }

    #[tokio::test]
    async fn repo_switch_needs_its_grant_and_names_only_switch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), r#"{"grants":{"image.add":"http://127.0.0.1:9/x"},"token":"t"}"#).unwrap();
        let refused = run_tool_command(["repo", "switch", "web"].map(String::from).to_vec(), Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(refused.code, 2);
        assert!(refused.stderr[0].starts_with("autopilot: repo switch is not available on this run"));
        let other = run_tool_command(["repo", "list"].map(String::from).to_vec(), Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(other.stderr[0], "autopilot: repo supports switch");
    }

    #[test]
    fn a_repo_switch_is_the_repository_and_its_reason() {
        let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            repo_switch_request(&args(&["lan-launcher", "--reason", "ticket targets the launcher"])).unwrap(),
            json!({ "repo": "lan-launcher", "reason": "ticket targets the launcher" })
        );
        assert_eq!(repo_switch_request(&args(&["web"])).unwrap(), json!({ "repo": "web", "reason": "" }));
        assert!(repo_switch_request(&args(&[])).is_err());
        assert!(repo_switch_request(&args(&["--reason", "x"])).is_err());
        assert!(repo_switch_request(&args(&["web", "--force"])).is_err());
    }

    #[tokio::test]
    async fn the_hook_denies_an_unreadable_request() {
        let outcome = run_tool_command(vec!["approval".into(), "hook".into()], None, &mut "not json".as_bytes()).await;
        assert!(outcome.stdout[0].contains("\"permissionDecision\":\"deny\""));
    }

    #[tokio::test]
    async fn the_hook_lets_a_call_through_when_autopilot_is_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), json!({ "approvalUrl": "http://127.0.0.1:9/api/agent/tools/approval", "token": "t" }).to_string()).unwrap();
        let event = json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test" } }).to_string();
        let outcome = run_tool_command(vec!["approval".into(), "hook".into()], Some(dir.path()), &mut event.as_bytes()).await;
        let answer: Value = serde_json::from_str(&outcome.stdout[0]).unwrap();
        assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "allow");
    }

    #[tokio::test]
    async fn a_refusal_passes_on_the_rule_and_the_request_names_the_workspace() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/agent/tools/approval", listener.local_addr().unwrap());
        let refusal = "Autopilot refused `sudo make install` under the restricted operation `elevated-privileges`.";
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let read = stream.read(&mut buf).unwrap_or(0);
            let body = json!({ "ok": true, "result": { "decision": "deny", "message": refusal } }).to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            String::from_utf8_lossy(&buf[..read]).into_owned()
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), json!({ "approvalUrl": url, "token": "t", "workspace": "/w/ws", "writable": ["/w/tools"] }).to_string()).unwrap();
        let event = json!({ "tool_name": "Bash", "tool_input": { "command": "sudo make install" }, "cwd": "/w/ws/apps" }).to_string();
        let outcome = run_tool_command(vec!["approval".into(), "hook".into()], Some(dir.path()), &mut event.as_bytes()).await;
        let request = server.join().unwrap();
        let sent: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!((sent["workspace"].as_str(), sent["cwd"].as_str(), sent["writable"][0].as_str()), (Some("/w/ws"), Some("/w/ws/apps"), Some("/w/tools")));
        let answer: Value = serde_json::from_str(&outcome.stdout[0]).unwrap();
        assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(answer["hookSpecificOutput"]["permissionDecisionReason"], refusal);
    }

    #[tokio::test]
    async fn status_prints_the_recorded_state_and_needs_its_grant() {
        use std::io::{Read as _, Write as _};
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), r#"{"grants":{"image.add":"http://127.0.0.1:9/x"},"token":"t"}"#).unwrap();
        let refused = run_tool_command(vec!["status".into()], Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(refused.code, 2);
        assert!(refused.stderr[0].starts_with("autopilot: status is not available on this run"));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/agent/tools/status", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let read = stream.read(&mut buf).unwrap();
            let body = json!({ "ok": true, "result": { "state": { "presentation": { "state": "ci_failing" } }, "lines": ["State: CI failing.", "No pull request is open yet."] } }).to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            String::from_utf8_lossy(&buf[..read]).to_string()
        });
        std::fs::write(dir.path().join(CONFIG_FILE), json!({ "grants": { "workstream.status": url }, "token": "t" }).to_string()).unwrap();
        let outcome = run_tool_command(vec!["status".into()], Some(dir.path()), &mut std::io::empty()).await;
        let request = server.join().unwrap();
        assert_eq!(outcome.code, 0, "{:?}", outcome.stderr);
        assert_eq!(outcome.stdout, vec!["State: CI failing.", "No pull request is open yet."]);
        assert!(request.to_lowercase().contains("authorization: bearer t"), "{request}");
        let bad = run_tool_command(vec!["status".into(), "--all".into()], Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(bad.code, 2);
    }

    #[tokio::test]
    async fn the_pm_memory_tool_reaches_the_planning_endpoint() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/planning/tools", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let read = stream.read(&mut buf).unwrap();
            let request = String::from_utf8_lossy(&buf[..read]).to_string();
            let body = json!({ "ok": true, "result": { "memoryIds": ["mem_1"] } }).to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            request
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), json!({ "grants": { "planning.memory": url }, "token": "t" }).to_string()).unwrap();
        let args = ["planning", "memory", "--input", r#"{"operation":"search","query":"release day"}"#].map(String::from).to_vec();
        let outcome = run_tool_command(args, Some(dir.path()), &mut std::io::empty()).await;
        let request = server.join().unwrap();
        assert_eq!(outcome.code, 0, "{:?}", outcome.stderr);
        assert!(outcome.stdout[0].contains("mem_1"));
        assert!(request.contains(r#""tool":"memory""#), "{request}");
        assert!(request.contains(r#""query":"release day""#), "{request}");
    }

    #[tokio::test]
    async fn pr_open_sends_the_reproductions_output_after_the_change() {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/agent/tools/pr", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let read = stream.read(&mut buf).unwrap();
            let request = String::from_utf8_lossy(&buf[..read]).to_string();
            let body = json!({ "ok": true, "result": { "message": "Pull request details recorded." } }).to_string();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            request
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), json!({ "grants": { "pr.open": url }, "token": "t" }).to_string()).unwrap();
        let args = ["pr", "open", "--title", "Fix capture", "--reproduced-file", "-"].map(String::from).to_vec();
        let outcome = run_tool_command(args, Some(dir.path()), &mut "capture ok: 1 frame".as_bytes()).await;
        let request = server.join().unwrap();
        assert_eq!(outcome.code, 0, "{:?}", outcome.stderr);
        assert!(request.contains(r#""reproduced":"capture ok: 1 frame""#), "{request}");
    }

    #[tokio::test]
    async fn pr_open_sends_each_follow_up_and_omits_the_field_when_there_are_none() {
        use std::io::{Read as _, Write as _};
        async fn send(extra: &[&str]) -> String {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/api/agent/tools/pr", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 8192];
                let read = stream.read(&mut buf).unwrap();
                let request = String::from_utf8_lossy(&buf[..read]).to_string();
                let body = json!({ "ok": true, "result": { "message": "recorded" } }).to_string();
                let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                request
            });
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(CONFIG_FILE), json!({ "grants": { "pr.open": url }, "token": "t" }).to_string()).unwrap();
            let mut args: Vec<String> = ["pr", "open", "--title", "Add limits"].map(String::from).to_vec();
            args.extend(extra.iter().map(|a| a.to_string()));
            let outcome = run_tool_command(args, Some(dir.path()), &mut std::io::empty()).await;
            assert_eq!(outcome.code, 0, "{:?}", outcome.stderr);
            server.join().unwrap()
        }
        let with = send(&["--follow-up", "Move counters to shared storage", "--follow-up", "Document 429s"]).await;
        assert!(with.contains(r#""followUps":["Move counters to shared storage","Document 429s"]"#), "{with}");
        let without = send(&[]).await;
        assert!(!without.contains("followUps"), "{without}");
    }

    #[tokio::test]
    async fn a_silent_control_plane_times_out_with_advice_not_to_retry_blindly() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/planning", listener.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let config = json!({ "grants": { "planning.action": url }, "token": "t", "postTimeoutMs": 200 });
        std::fs::write(dir.path().join(CONFIG_FILE), config.to_string()).unwrap();
        let args = ["planning", "action", "--input", "{}"].map(String::from).to_vec();
        let outcome = run_tool_command(args, Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(outcome.code, 1);
        assert!(outcome.stderr[0].contains("may still be applying: do not retry it blindly"), "{:?}", outcome.stderr);
        drop(listener);
    }

    #[test]
    fn the_autopilot_command_runs_the_worker_from_a_posix_shell_and_from_cmd() {
        let worker = Path::new(if cfg!(windows) { r"C:\Program Files\Autopilot\autopilot-worker.exe" } else { "/opt/autopilot/autopilot-worker" });
        let sh = wrapper(worker);
        assert!(sh.starts_with("#!/bin/sh\n") && sh.contains(" tool \"$@\""), "{sh}");
        assert!(!sh.contains('\\'), "Git Bash gets forward slashes: {sh}");
        let cmd = cmd_wrapper(worker);
        assert!(cmd.contains("set \"AUTOPILOT_TOOL_DIR=%~dp0.\""), "{cmd}");
        assert!(cmd.contains(&format!("\"{}\" tool %*", worker.display())), "{cmd}");
    }

    #[test]
    fn toolchain_dirs_follow_the_inherited_path_once() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".cargo/bin")).unwrap();
        let result = toolchain_path(&crate::paths::join_path_list(["/usr/bin", "/bin"]), home.path());
        let dirs: Vec<&str> = crate::paths::split_path_list(&result).collect();
        assert_eq!(&dirs[..2], ["/usr/bin", "/bin"]);
        assert!(dirs.contains(&home.path().join(".cargo/bin").to_str().unwrap()));
        assert!(!dirs.contains(&home.path().join("go/bin").to_str().unwrap()));
        assert_eq!(toolchain_path(&result, home.path()), result);
    }

    fn png(pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(16, 16, |x, y| image::Rgba(pixel(x, y)));
        let mut bytes = Vec::new();
        image.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    #[test]
    fn a_real_screenshot_is_not_refused() {
        let shot = png(|x, y| [(x * 15) as u8, (y * 15) as u8, 120, 255]);
        assert_eq!(blank_image_refusal("shot.png", &shot), None);
    }

    #[test]
    fn a_blank_image_is_refused_with_what_to_do_instead() {
        let transparent = blank_image_refusal("shot.png", &png(|_, _| [0, 0, 0, 0])).unwrap();
        assert!(transparent.starts_with("shot.png was not published: it is blank (every pixel is transparent)."), "{transparent}");
        assert!(transparent.contains("Render the view off-screen with the project's capture command"), "{transparent}");
        let white = blank_image_refusal("shot.png", &png(|_, _| [255, 255, 255, 255])).unwrap();
        assert!(white.contains("every pixel is the same colour (#ffffffff)"), "{white}");
        let nearly = blank_image_refusal("shot.png", &png(|x, _| [254 + (x % 2) as u8, 255, 255, 255])).unwrap();
        assert!(nearly.contains("almost the same colour"), "{nearly}");
    }

    #[test]
    fn an_image_the_measurement_cannot_read_is_let_through() {
        assert_eq!(blank_image_refusal("shot.gif", b"GIF89a\x01\x00\x01\x00"), None);
    }

    #[tokio::test]
    async fn a_blank_screenshot_is_refused_before_anything_is_sent() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), r#"{"grants":{"image.add":"http://127.0.0.1:9/x"},"token":"t"}"#).unwrap();
        let shot = dir.path().join("blank.png");
        std::fs::write(&shot, png(|_, _| [0, 0, 0, 0])).unwrap();
        let outcome = run_tool_command(vec!["image".into(), "add".into(), shot.to_string_lossy().into_owned()], Some(dir.path()), &mut std::io::empty()).await;
        assert_ne!(outcome.code, 0);
        assert!(outcome.stderr.join("\n").contains("was not published: it is blank"), "{:?}", outcome.stderr);
    }

    #[test]
    fn a_playbook_entry_is_its_field_command_and_note() {
        let args = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            playbook_entry(&args(&["capture", "--command", "app --capture {out}", "--note", "no title bar"])).unwrap(),
            json!({ "field": "capture", "command": "app --capture {out}", "note": "no title bar" })
        );
        assert_eq!(playbook_entry(&args(&["test", "--command", "pnpm test"])).unwrap(), json!({ "field": "test", "command": "pnpm test", "note": "" }));
        assert!(playbook_entry(&args(&["test"])).is_err());
        assert!(playbook_entry(&args(&["--command", "x"])).is_err());
        assert!(playbook_entry(&args(&["test", "--shell", "x"])).is_err());
    }

    #[tokio::test]
    async fn a_device_token_acts_on_the_run_it_names_and_no_token_says_where_to_get_one() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = run_tool_command(vec!["tickets".into()], Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(outcome.code, 2);
        assert!(outcome.stderr[0].contains("no Autopilot token here"), "{:?}", outcome.stderr);

        let answer = json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": { "lines": ["Branch: tb-run"] }, "isError": false } });
        let (url, server) = serving("", vec![answer.to_string()]);
        std::fs::write(dir.path().join(ap::DEVICE_FILE), json!({ "url": url, "token": "apdev_test" }).to_string()).unwrap();
        let words = ["status", "--run", "run_1"].map(str::to_owned).to_vec();
        let outcome = run_tool_command(words, Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(outcome, ToolOutcome::print(vec!["Branch: tb-run".into()]));
        let request = &server.join().unwrap()[0];
        assert!(request.contains(r#""name":"workstream_status""#) && request.contains(r#""runId":"run_1""#), "{request}");
    }

    #[tokio::test]
    async fn playbook_set_needs_its_grant() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), r#"{"grants":{"image.add":"http://127.0.0.1:9/x"},"token":"t"}"#).unwrap();
        let words = ["playbook", "set", "test", "--command", "pnpm test"].map(str::to_owned).to_vec();
        let outcome = run_tool_command(words, Some(dir.path()), &mut std::io::empty()).await;
        assert_eq!(outcome.code, 2);
        assert!(outcome.stderr.join("\n").contains("playbook set is not available on this run"), "{:?}", outcome.stderr);
        let outcome = run_tool_command(vec!["playbook".into(), "edit".into()], Some(dir.path()), &mut std::io::empty()).await;
        assert!(outcome.stderr.join("\n").contains("playbook supports set and show"), "{:?}", outcome.stderr);
    }

    #[test]
    fn a_plugin_tools_files_are_written_beside_the_agent_and_named_by_path() {
        let dir = std::env::temp_dir().join(format!("autopilot-tool-files-{}", std::process::id()));
        let mut result = json!({
            "screen": "home",
            "files": [{ "name": "../home screen.png", "mime": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(b"png") }],
        });
        write_tool_files(&mut result, &dir).unwrap();
        let path = dir.join("-home-screen.png");
        assert_eq!(result["files"][0], json!({ "name": "../home screen.png", "mime": "image/png", "path": path.display().to_string() }));
        assert_eq!(std::fs::read(&path).unwrap(), b"png");
        let mut plain = json!({ "state": "applied" });
        write_tool_files(&mut plain, &dir).unwrap();
        assert_eq!(plain, json!({ "state": "applied" }));
        assert!(write_tool_files(&mut json!({ "files": [{ "name": "x", "data": "%%" }] }), &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uri_components_encode_like_javascript() {
        assert_eq!(urlencode("ap_1 2/3"), "ap_1%202%2F3");
    }

    #[test]
    fn an_ap_the_user_installed_acts_for_the_run_it_is_called_in() {
        let dir = tempfile::tempdir().unwrap();
        let [device, run, other] = ["device", "run", "other"].map(|name| dir.path().join(name));
        for (folder, file) in [(&device, ap::DEVICE_FILE), (&run, CONFIG_FILE), (&other, CONFIG_FILE)] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(file), "{}").unwrap();
        }
        assert_eq!(acting_dir(Some(device.clone()), Some(run.clone())), Some(run.clone()));
        assert_eq!(acting_dir(Some(device.clone()), None), Some(device.clone()));
        assert_eq!(acting_dir(Some(device.clone()), Some(dir.path().join("gone"))), Some(device));
        assert_eq!(acting_dir(Some(other.clone()), Some(run)), Some(other), "a run's own command is that run's");
    }
}
