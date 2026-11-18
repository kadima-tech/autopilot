//! Codex app-server bridge for subscription runs.
//!
//! `codex exec` refreshes ChatGPT auth itself, so it must never be pointed at
//! the broker. The app-server has a host-supplied-token mode
//! (`chatgptAuthTokens`) where the host owns the token lifecycle and answers
//! `account/chatgptAuthTokens/refresh`. This module is that host: it injects
//! the broker's short-lived token, answers the callback by minting again, and
//! never stores or logs a refresh token.
//!
//! The wire is newline-delimited JSON-RPC over stdio. The app-server may ask
//! for a refresh immediately after login, before any user turn, so requests
//! are handled from the start.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autopilot_worker_kit::broker::MintResult;
use autopilot_worker_kit::json::str_of;
use autopilot_worker_kit::process::{harness_limits, timeout_message, HarnessTimeout};
use autopilot_worker_kit::Env;
use futures::future::BoxFuture;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::{sleep, Instant};
use tokio_util::sync::CancellationToken;

use crate::adapter::sandbox_config;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(15);

/// Ask the broker for a token. `true` for the refresh callback: the
/// app-server just rejected the token it holds, so the cached one would fail again.
pub type Mint = Arc<dyn Fn(bool) -> BoxFuture<'static, MintResult> + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
pub enum AppServerEvent {
    Message(String),
    Thinking(String),
    /// A tool item; `started` when it was announced, its result following under the same `call_id`.
    Tool { tool: CodexToolItem, started: bool },
    Progress(String),
    Error(String),
}

/// A tool item, in one shape for `codex exec --json` (snake case) and the app-server (camel case).
#[derive(Debug, Clone, PartialEq)]
pub struct CodexToolItem {
    pub call_id: Option<String>,
    pub name: String,
    pub args: Value,
    pub ok: bool,
    pub output: String,
    pub exit_code: Option<f64>,
    pub duration_ms: Option<f64>,
}

/// The tool item an item event carries, or `None` for any other item.
pub fn codex_tool_item(item: &Value) -> Option<CodexToolItem> {
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
    let normalized = kind.to_lowercase().replace('_', "");
    if !matches!(normalized.as_str(), "commandexecution" | "mcptoolcall" | "websearch") {
        return None;
    }
    let field = |keys: &[&str]| keys.iter().find_map(|key| item.get(*key).filter(|v| !v.is_null()));
    let exit_code = field(&["exitCode", "exit_code"]).and_then(Value::as_f64);
    let duration_ms = field(&["durationMs", "duration_ms"]).and_then(Value::as_f64);
    Some(CodexToolItem {
        call_id: item.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned),
        name: if normalized.starts_with("command") {
            "shell".into()
        } else {
            field(&["tool", "server"]).map(|v| str_of(Some(v))).unwrap_or_else(|| kind.to_owned())
        },
        args: item.get("arguments").filter(|a| !a.is_null()).cloned().unwrap_or_else(|| json!({ "command": str_of(item.get("command")) })),
        ok: item.get("status").and_then(Value::as_str) != Some("failed") && exit_code.is_none_or(|code| code == 0.0),
        output: str_of(field(&["aggregatedOutput", "aggregated_output", "output"])),
        exit_code,
        duration_ms,
    })
}

pub struct AppServerOptions {
    pub binary: String,
    pub cwd: PathBuf,
    pub env: Env,
    pub model: Option<String>,
    pub sandbox: String,
    /// Directories outside the worktree the sandboxed run may write to.
    pub writable_roots: Vec<String>,
    pub prompt: String,
    pub images: Vec<String>,
    pub resume_session_id: Option<String>,
    pub cancel: CancellationToken,
    pub mint: Mint,
    /// Overrides the configured idle limit.
    pub idle: Option<Duration>,
    /// Overrides the configured total limit.
    pub max: Option<Duration>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppServerResult {
    pub last_text: String,
    pub tool_calls: usize,
    pub session_id: Option<String>,
}

/// How the app-server is started: its sandbox configuration applies to every thread.
pub fn app_server_args(sandbox: &str, writable_roots: &[String]) -> Vec<String> {
    let mut args = vec!["app-server".to_owned()];
    args.extend(sandbox_config(sandbox, writable_roots));
    args.extend(["--listen".to_owned(), "stdio://".to_owned()]);
    args
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

enum Incoming {
    Notification(String, Value),
    Request(String, Value, Value),
}

/// One JSON-RPC connection to a running app-server.
struct Connection {
    writer: mpsc::UnboundedSender<String>,
    pending: Pending,
    next_id: u64,
    incoming: mpsc::UnboundedReceiver<Incoming>,
    activity: Arc<Notify>,
    stop: CancellationToken,
}

fn fail_all(pending: &Pending, error: &str) {
    for (_, sender) in pending.lock().unwrap_or_else(|p| p.into_inner()).drain() {
        let _ = sender.send(Err(error.to_owned()));
    }
}

fn tail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.split('\n').map(str::trim).filter(|line| !line.is_empty()).collect();
    lines[lines.len().saturating_sub(4)..].join("\n")
}

impl Connection {
    fn spawn(options: &AppServerOptions) -> anyhow::Result<Self> {
        let mut child = tokio::process::Command::new(&options.binary)
            .args(app_server_args(&options.sandbox, &options.writable_roots))
            .current_dir(&options.cwd)
            .env_clear()
            .envs(&options.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| anyhow::anyhow!("spawn {} {err}", options.binary))?;
        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let pending: Pending = Arc::default();
        let activity = Arc::new(Notify::new());
        let stop = CancellationToken::new();
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let (writer, mut lines_out) = mpsc::unbounded_channel::<String>();
        let (incoming_tx, incoming) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            while let Some(line) = lines_out.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        {
            let activity = activity.clone();
            let stderr_tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    activity.notify_one();
                    let mut tail = stderr_tail.lock().unwrap_or_else(|p| p.into_inner());
                    tail.push_str(&line);
                    tail.push('\n');
                    if tail.len() > 8000 {
                        let mut cut = tail.len() - 8000;
                        while !tail.is_char_boundary(cut) {
                            cut += 1;
                        }
                        tail.drain(..cut);
                    }
                }
            });
        }
        {
            let pending = pending.clone();
            let activity = activity.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    activity.notify_one();
                    let Ok(message) = serde_json::from_str::<Value>(line.trim()) else { continue };
                    let method = message.get("method").and_then(Value::as_str).map(str::to_owned);
                    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
                    match (method, message.get("id")) {
                        (Some(method), Some(id)) => {
                            let _ = incoming_tx.send(Incoming::Request(method, params, id.clone()));
                        }
                        (Some(method), None) => {
                            let _ = incoming_tx.send(Incoming::Notification(method, params));
                        }
                        (None, Some(id)) => {
                            let Some(id) = id.as_u64().or_else(|| id.as_str().and_then(|s| s.parse().ok())) else { continue };
                            let Some(sender) = pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id) else { continue };
                            let result = match message.get("error") {
                                Some(error) if !error.is_null() => {
                                    let text = error.get("message").or(error.get("code")).map(|v| str_of(Some(v)));
                                    Err(text.unwrap_or_else(|| "app-server error".into()))
                                }
                                _ => Ok(message.get("result").cloned().unwrap_or_else(|| json!({}))),
                            };
                            let _ = sender.send(result);
                        }
                        (None, None) => {}
                    }
                }
            });
        }
        {
            let pending = pending.clone();
            let stop = stop.clone();
            tokio::spawn(async move {
                tokio::select! {
                    status = child.wait() => {
                        let code = status.ok().and_then(|s| s.code()).map(|c| c.to_string()).unwrap_or_else(|| "null".into());
                        let tail = tail(&stderr_tail.lock().unwrap_or_else(|p| p.into_inner()));
                        fail_all(&pending, &format!("codex app-server exited with {code}: {tail}"));
                    }
                    _ = stop.cancelled() => {
                        #[cfg(unix)]
                        if let Some(pid) = child.id() {
                            // SAFETY: signalling the child this task owns and has not reaped.
                            unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM); }
                        }
                        if tokio::time::timeout(Duration::from_secs(10), child.wait()).await.is_err() {
                            let _ = child.start_kill();
                        }
                    }
                }
            });
        }
        Ok(Self { writer, pending, next_id: 1, incoming, activity, stop })
    }

    fn write(&self, message: Value) {
        let _ = self.writer.send(format!("{message}\n"));
    }

    fn notify(&self, method: &str, params: Value) {
        self.write(json!({ "method": method, "params": params }));
    }

    fn respond_error(&self, id: &Value, message: &str) {
        self.write(json!({ "id": id, "error": { "code": -32603, "message": message } }));
    }

    fn start_request(&mut self, method: &str, params: Value) -> oneshot::Receiver<Result<Value, String>> {
        let id = self.next_id;
        self.next_id += 1;
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(id, sender);
        self.write(json!({ "id": id, "method": method, "params": params }));
        receiver
    }

    fn close(&self) {
        fail_all(&self.pending, "codex app-server was closed");
        self.stop.cancel();
    }
}

/// The conversation's state as notifications arrive.
struct Turn<'a> {
    connection: Connection,
    mint: Mint,
    on_event: &'a (dyn Fn(AppServerEvent) + Sync),
    log: &'a (dyn Fn(&str) + Sync),
    last_text: String,
    tool_calls: usize,
    session_id: Option<String>,
    login: Option<Option<String>>,
    completed: Option<Option<String>>,
    refresh_failure: Arc<Mutex<Option<String>>>,
}

impl Turn<'_> {
    fn emit(&mut self, event: AppServerEvent) {
        match &event {
            AppServerEvent::Message(text) if !text.is_empty() => self.last_text = text.clone(),
            AppServerEvent::Tool { started: false, .. } => self.tool_calls += 1,
            _ => {}
        }
        (self.on_event)(event);
    }

    fn refresh_failure(&self) -> Option<String> {
        self.refresh_failure.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn handle(&mut self, message: Incoming) {
        match message {
            Incoming::Request(method, params, id) => self.handle_request(&method, &params, id),
            Incoming::Notification(method, params) => self.handle_notification(&method, &params),
        }
    }

    fn handle_request(&mut self, method: &str, params: &Value, id: Value) {
        if method != "account/chatgptAuthTokens/refresh" {
            self.connection.respond_error(&id, &format!("unsupported app-server request {method}"));
            return;
        }
        // The callback is not optional and may arrive before the turn. Answer
        // inside Codex's budget; a broker that cannot mint fails the turn.
        let mint = self.mint.clone();
        let writer = self.connection.writer.clone();
        let failure = self.refresh_failure.clone();
        let previous = str_of(params.get("previousAccountId"));
        tokio::spawn(async move {
            let reply = match mint(true).await {
                MintResult::Ok(token) => {
                    let mut result = json!({
                        "accessToken": token.access_token,
                        "chatgptAccountId": if token.account_id.is_empty() { previous } else { token.account_id },
                    });
                    if let Some(plan) = token.plan_type {
                        result["chatgptPlanType"] = json!(plan);
                    }
                    json!({ "id": id, "result": result })
                }
                MintResult::Failed { error, .. } => {
                    *failure.lock().unwrap_or_else(|p| p.into_inner()) = Some(error.clone());
                    json!({ "id": id, "error": { "code": -32603, "message": error } })
                }
            };
            let _ = writer.send(format!("{reply}\n"));
        });
    }

    fn handle_notification(&mut self, method: &str, params: &Value) {
        match method {
            "account/login/completed" => {
                let failed = params.get("success") == Some(&Value::Bool(false));
                let error = params.get("error").filter(|e| !e.is_null()).map(|e| str_of(Some(e))).unwrap_or_else(|| "login failed".into());
                self.login = Some(failed.then_some(error));
            }
            "account/updated" => {
                (self.log)(&format!("codex app-server auth mode: {}", params.get("authMode").and_then(Value::as_str).unwrap_or("unknown")));
            }
            "error" => {
                let text = params.get("message").or(params.get("error")).filter(|v| !v.is_null()).map(|v| str_of(Some(v)));
                self.emit(AppServerEvent::Error(text.unwrap_or_else(|| "app-server error".into())));
            }
            "turn/completed" => {
                let status = params.pointer("/turn/status").or(params.get("status")).and_then(Value::as_str).unwrap_or("completed");
                let error = (status == "failed").then(|| {
                    let reason = params
                        .pointer("/turn/error/message")
                        .or(params.pointer("/turn/error"))
                        .or(params.get("error"))
                        .filter(|v| !v.is_null());
                    reason.map(|v| str_of(Some(v))).unwrap_or_else(|| "the turn failed".into())
                });
                self.completed = Some(error);
            }
            "thread/started" => {
                let id = params.pointer("/thread/id").or(params.get("threadId")).map(|v| str_of(Some(v))).unwrap_or_default();
                if !id.is_empty() && self.session_id.as_deref() != Some(&id) {
                    (self.log)(&format!("codex app-server thread {}", id.chars().take(8).collect::<String>()));
                    self.session_id = Some(id);
                }
            }
            method if method.starts_with("item/") => {
                let item = params.get("item").filter(|item| !item.is_null()).unwrap_or(params).clone();
                for event in item_events(&item, method) {
                    self.emit(event);
                }
            }
            _ => {}
        }
    }

    /// Send a request and handle traffic until it is answered.
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let mut answer = self.connection.start_request(method, params);
        let deadline = sleep(REQUEST_TIMEOUT);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                result = &mut answer => return result.unwrap_or_else(|_| Err("codex app-server was closed".into())),
                Some(message) = self.connection.incoming.recv() => self.handle(message),
                _ = &mut deadline => {
                    return Err(format!("codex app-server did not answer {method} within {}ms", REQUEST_TIMEOUT.as_millis()));
                }
            }
        }
    }
}

/// Extract human-readable text from the item shapes both Codex surfaces use.
pub fn codex_item_text(item: &Value) -> String {
    let value = ["text", "content", "message"].iter().find_map(|key| item.get(*key).filter(|v| !v.is_null()));
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.as_str().map(str::to_owned).or_else(|| part.get("text").and_then(Value::as_str).map(str::to_owned)))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The events one item notification produces.
pub fn item_events(item: &Value, event_type: &str) -> Vec<AppServerEvent> {
    let mut events = Vec::new();
    if !item.is_object() {
        return events;
    }
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
    let completed = event_type.ends_with("/completed");
    match kind {
        "agentMessage" | "agent_message" => {
            let text = codex_item_text(item);
            if completed && !text.trim().is_empty() {
                events.push(AppServerEvent::Message(text));
            }
            return events;
        }
        "reasoning" => {
            let mut text = codex_item_text(item);
            if text.is_empty() {
                if let Some(summary) = item.get("summary").and_then(Value::as_array) {
                    text = summary.iter().map(|part| str_of(Some(part))).collect::<Vec<_>>().join("\n");
                }
            }
            if !text.trim().is_empty() {
                events.push(AppServerEvent::Thinking(text));
            }
            return events;
        }
        _ => {}
    }
    if let Some(tool) = codex_tool_item(item).filter(|_| completed || event_type.ends_with("/started")) {
        events.push(AppServerEvent::Tool { tool, started: !completed });
    }
    if completed && matches!(kind, "fileChange" | "file_change") {
        for change in item.get("changes").and_then(Value::as_array).into_iter().flatten() {
            let change_kind = change.get("kind").and_then(Value::as_str).unwrap_or("edit");
            events.push(AppServerEvent::Progress(format!("{change_kind} {}", str_of(change.get("path")))));
        }
    }
    if completed && (kind == "error" || item.get("status").and_then(Value::as_str) == Some("failed")) {
        let text = item.get("message").or(item.get("text")).filter(|v| !v.is_null()).map(|v| str_of(Some(v)));
        events.push(AppServerEvent::Error(text.unwrap_or_else(|| "app-server item failed".into())));
    }
    events
}

fn thread_id_from(result: &Value) -> String {
    result.pointer("/thread/id").or(result.get("threadId")).or(result.get("id")).filter(|v| !v.is_null()).map(|v| str_of(Some(v))).unwrap_or_default()
}

/// Run one subscription turn through `codex app-server`. The caller still
/// owns the commit; this only drives the conversation.
pub async fn run_codex_app_server(
    options: AppServerOptions,
    on_event: &(dyn Fn(AppServerEvent) + Sync),
    log: &(dyn Fn(&str) + Sync),
) -> anyhow::Result<AppServerResult> {
    let connection = Connection::spawn(&options)?;
    let mut turn = Turn {
        connection,
        mint: options.mint.clone(),
        on_event,
        log,
        last_text: String::new(),
        tool_calls: 0,
        session_id: None,
        login: None,
        completed: None,
        refresh_failure: Arc::default(),
    };
    let outcome = drive(&mut turn, &options).await;
    turn.connection.close();
    outcome.map_err(anyhow::Error::msg)?;
    Ok(AppServerResult { last_text: turn.last_text, tool_calls: turn.tool_calls, session_id: turn.session_id })
}

async fn drive(turn: &mut Turn<'_>, options: &AppServerOptions) -> Result<(), String> {
    turn.request("initialize", json!({ "clientInfo": { "name": "autopilot", "title": "Autopilot", "version": "0.1.0" }, "capabilities": { "experimentalApi": true } }))
        .await?;
    turn.connection.notify("initialized", json!({}));

    let initial = match (options.mint)(false).await {
        MintResult::Ok(token) => token,
        MintResult::Failed { error, .. } => return Err(error),
    };
    let mut login = json!({ "type": "chatgptAuthTokens", "accessToken": initial.access_token, "chatgptAccountId": initial.account_id });
    if let Some(plan) = initial.plan_type.as_ref() {
        login["chatgptPlanType"] = json!(plan);
    }
    turn.request("account/login/start", login).await?;
    // The refresh request can race the login result. Wait for completion,
    // but let a broker refusal win.
    let deadline = sleep(LOGIN_TIMEOUT);
    tokio::pin!(deadline);
    while turn.login.is_none() {
        tokio::select! {
            Some(message) = turn.connection.incoming.recv() => turn.handle(message),
            _ = &mut deadline => break,
            _ = options.cancel.cancelled() => return Err("cancelled by user".into()),
        }
    }
    if let Some(failure) = turn.refresh_failure() {
        return Err(failure);
    }
    if let Some(Some(error)) = turn.login.clone() {
        return Err(error);
    }

    let mut thread_id = String::new();
    if let Some(resume) = options.resume_session_id.as_ref() {
        // A thread from another machine or an older app-server cannot be
        // resumed; a fresh thread is safe, unlike guessing its state.
        if let Ok(resumed) = turn.request("thread/resume", json!({ "threadId": resume })).await {
            let id = thread_id_from(&resumed);
            thread_id = if id.is_empty() { resume.clone() } else { id };
        }
    }
    if thread_id.is_empty() {
        let started = turn
            .request("thread/start", json!({ "model": options.model, "cwd": options.cwd.display().to_string(), "approvalPolicy": "never", "sandbox": options.sandbox }))
            .await?;
        thread_id = thread_id_from(&started);
    }
    if thread_id.is_empty() {
        return Err("codex app-server returned no thread id".into());
    }
    turn.session_id = Some(thread_id.clone());

    let mut input = vec![json!({ "type": "text", "text": options.prompt })];
    // A file on disk is a `localImage`; an `image` must be a data URL.
    input.extend(options.images.iter().map(|image| json!({ "type": "localImage", "path": image })));
    turn.request("turn/start", json!({ "threadId": thread_id, "input": input })).await?;

    // The turn may run for hours; it stops only when the app-server falls
    // silent or exceeds the total, like every other harness.
    let limits = harness_limits(options.idle, options.max);
    let idle = sleep(limits.idle);
    let total = sleep(limits.max);
    tokio::pin!(idle, total);
    let activity = turn.connection.activity.clone();
    while turn.completed.is_none() {
        tokio::select! {
            Some(message) = turn.connection.incoming.recv() => turn.handle(message),
            _ = activity.notified() => idle.as_mut().reset(Instant::now() + limits.idle),
            _ = &mut idle => return Err(timeout_message("codex app-server", HarnessTimeout::Idle, limits)),
            _ = &mut total => return Err(timeout_message("codex app-server", HarnessTimeout::Max, limits)),
            _ = options.cancel.cancelled() => return Err("cancelled by user".into()),
        }
    }
    if let Some(Some(error)) = turn.completed.clone() {
        return Err(error);
    }
    if let Some(failure) = turn.refresh_failure() {
        return Err(failure);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_text_reads_every_shape() {
        assert_eq!(codex_item_text(&json!({ "text": "a" })), "a");
        assert_eq!(codex_item_text(&json!({ "content": ["a", { "text": "b" }] })), "a\nb");
        assert_eq!(codex_item_text(&json!({})), "");
    }

    #[test]
    fn completed_items_become_events() {
        let events = item_events(&json!({ "type": "commandExecution", "command": "ls", "exitCode": 1, "aggregatedOutput": "x" }), "item/completed");
        let AppServerEvent::Tool { tool, started: false } = &events[0] else { panic!("{events:?}") };
        assert_eq!((tool.name.as_str(), tool.ok, tool.output.as_str()), ("shell", false, "x"));
        assert!(matches!(item_events(&json!({ "type": "commandExecution", "id": "c" }), "item/started")[0], AppServerEvent::Tool { started: true, .. }));
        assert!(item_events(&json!({ "type": "agentMessage", "text": "hi" }), "item/started").is_empty());
        assert_eq!(item_events(&json!({ "type": "agentMessage", "text": "hi" }), "item/completed"), [AppServerEvent::Message("hi".into())]);
    }
}

#[cfg(test)]
mod tool_item_tests {
    use super::*;

    #[test]
    fn an_app_server_command_reads_like_an_exec_one() {
        let tool = codex_tool_item(&json!({ "id": "call_1", "type": "commandExecution", "command": "ls", "aggregatedOutput": "a\n", "exitCode": 0, "durationMs": 41, "status": "completed" })).unwrap();
        assert_eq!(
            tool,
            CodexToolItem { call_id: Some("call_1".into()), name: "shell".into(), args: json!({ "command": "ls" }), ok: true, output: "a\n".into(), exit_code: Some(0.0), duration_ms: Some(41.0) }
        );
        assert!(!codex_tool_item(&json!({ "type": "commandExecution", "command": "x", "exitCode": 3 })).unwrap().ok, "any non-zero exit is a failure");
        assert!(codex_tool_item(&json!({ "type": "agentMessage", "text": "hi" })).is_none());
    }
}
