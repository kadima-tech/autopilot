//! One plugin process and the protocol it speaks: the one
//! `apps/plugin-host/src/plugins/isolated.ts` speaks to `plugin-process.mjs`.
//!
//! The process is Node, started with an IPC channel on fd 3
//! (`NODE_CHANNEL_FD`), which is how `child_process.fork` connects a child:
//! Node then gives it `process.send` and `process.on("message")` and frames
//! each message as one line of JSON. Both sides send
//! `{ kind: "request", id, method, params }` and answer with
//! `{ kind: "response", id, result }` or `{ …, error }`; the plugin side also
//! sends `{ kind: "log", message }`. A process that does not answer in time
//! is killed, and one that exits fails every call in flight; the next call
//! starts it again.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, Notify};

/// The fd Node reads its IPC channel from.
const CHANNEL_FD: i32 = 3;

/// A call the plugin refused or could not answer, with the error's class
/// (`RepositoryCatalogError`) and `state` when the plugin side gave them.
#[derive(Debug, Clone, PartialEq)]
pub struct CallError {
    pub message: String,
    pub name: Option<String>,
    pub state: Option<String>,
}

impl CallError {
    pub fn new(message: impl Into<String>) -> CallError {
        CallError { message: message.into(), name: None, state: None }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// What the control plane answers when the plugin asks it something.
pub type Serve = Arc<dyn Fn(String, Value) -> BoxFuture<'static, Result<Value, String>> + Send + Sync>;

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, CallError>>>>>;

/// A started process: its channel, the calls waiting on it, and whether it still runs.
struct Connection {
    out: mpsc::UnboundedSender<Value>,
    waiting: Waiting,
    alive: Arc<AtomicBool>,
    ready: Arc<Notify>,
    is_ready: Arc<AtomicBool>,
    pid: Option<u32>,
}

impl Connection {
    fn fail_all(waiting: &Waiting, reason: &str) {
        let pending: Vec<_> = waiting.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
        for (_, sender) in pending {
            let _ = sender.send(Err(CallError::new(reason)));
        }
    }
}

/// How to start the process, and what to call it in logs.
pub struct Launch {
    pub name: String,
    pub command: Box<dyn Fn() -> Result<Command, String> + Send + Sync>,
    /// Inherit stdout and stderr (trusted code) rather than drop stdout and log stderr.
    pub inherit_output: bool,
    /// Wait for the process's `{ kind: "ready" }` before the first request.
    pub announces_ready: bool,
}

pub struct PluginProcess {
    launch: Launch,
    serve: Serve,
    current: tokio::sync::Mutex<Option<Arc<Connection>>>,
    next_id: AtomicU64,
}

impl PluginProcess {
    pub fn new(launch: Launch, serve: Serve) -> PluginProcess {
        PluginProcess { launch, serve, current: tokio::sync::Mutex::new(None), next_id: AtomicU64::new(1) }
    }

    pub fn name(&self) -> &str {
        &self.launch.name
    }

    pub async fn running(&self) -> bool {
        self.current.lock().await.as_ref().is_some_and(|connection| connection.alive.load(Ordering::SeqCst))
    }

    /// The running process, started when there is none. `true` when it was started by this call.
    pub async fn connection(&self) -> Result<bool, CallError> {
        let mut current = self.current.lock().await;
        if current.as_ref().is_some_and(|connection| connection.alive.load(Ordering::SeqCst)) {
            return Ok(false);
        }
        let connection = self.spawn().map_err(CallError::new)?;
        *current = Some(connection);
        Ok(true)
    }

    fn spawn(&self) -> Result<Arc<Connection>, String> {
        let (parent, child_end) = StdUnixStream::pair().map_err(|err| format!("opening a channel to the plugin: {err}"))?;
        let child_fd: OwnedFd = child_end.into();
        let raw = child_fd.as_raw_fd();
        let mut command = (self.launch.command)()?;
        command
            .env("NODE_CHANNEL_FD", CHANNEL_FD.to_string())
            .env("NODE_CHANNEL_SERIALIZATION_MODE", "json")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        if self.launch.inherit_output {
            command.stdout(Stdio::inherit()).stderr(Stdio::inherit());
        } else {
            command.stdout(Stdio::null()).stderr(Stdio::piped());
        }
        // SAFETY: only async-signal-safe calls (dup2, fcntl) between fork and exec.
        unsafe {
            command.pre_exec(move || {
                if raw == CHANNEL_FD {
                    let flags = libc::fcntl(raw, libc::F_GETFD);
                    if flags < 0 || libc::fcntl(raw, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                } else if libc::dup2(raw, CHANNEL_FD) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|err| format!("starting {}: {err}", self.launch.name))?;
        drop(child_fd);
        parent.set_nonblocking(true).map_err(|err| err.to_string())?;
        let stream = UnixStream::from_std(parent).map_err(|err| err.to_string())?;
        let (reader, mut writer) = stream.into_split();

        let waiting: Waiting = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let ready = Arc::new(Notify::new());
        let is_ready = Arc::new(AtomicBool::new(!self.launch.announces_ready));
        let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
        let name = self.launch.name.clone();

        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                let mut line = message.to_string();
                line.push('\n');
                if writer.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });

        if let Some(stderr) = child.stderr.take() {
            let name = name.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    eprintln!("[plugin {name}] {}", truncate(&line, 2000));
                }
            });
        }

        {
            let (waiting, out, serve, ready, is_ready, name) =
                (waiting.clone(), out.clone(), self.serve.clone(), ready.clone(), is_ready.clone(), name.clone());
            tokio::spawn(async move {
                let mut lines = BufReader::new(reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                    match message.get("kind").and_then(Value::as_str) {
                        Some("response") => {
                            let id = message.get("id").and_then(Value::as_u64).unwrap_or_default();
                            let sender = waiting.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                            if let Some(sender) = sender {
                                let _ = sender.send(response_of(&message));
                            }
                        }
                        Some("request") => {
                            let (out, serve) = (out.clone(), serve.clone());
                            tokio::spawn(async move {
                                let method = message.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
                                let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
                                let answer = match serve(method, params).await {
                                    Ok(result) => json!({ "kind": "response", "id": message["id"], "result": result }),
                                    Err(error) => json!({ "kind": "response", "id": message["id"], "error": error }),
                                };
                                let _ = out.send(answer);
                            });
                        }
                        Some("log") => {
                            let source = message.get("pluginId").and_then(Value::as_str).unwrap_or(&name);
                            println!("[plugin {source}] {}", message.get("message").and_then(Value::as_str).unwrap_or_default());
                        }
                        Some("ready") => {
                            is_ready.store(true, Ordering::SeqCst);
                            ready.notify_waiters();
                        }
                        _ => {}
                    }
                }
            });
        }

        let pid = child.id();
        {
            let (waiting, alive, ready) = (waiting.clone(), alive.clone(), ready.clone());
            tokio::spawn(async move {
                let status = child.wait().await;
                alive.store(false, Ordering::SeqCst);
                ready.notify_waiters();
                let how = match status {
                    Ok(status) => match (status.code(), std::os::unix::process::ExitStatusExt::signal(&status)) {
                        (_, Some(signal)) => format!("signal {}", signal_name(signal)),
                        (code, None) => format!("exit code {}", code.map_or_else(|| "null".into(), |c| c.to_string())),
                    },
                    Err(err) => err.to_string(),
                };
                Connection::fail_all(&waiting, &format!("The plugin's process stopped ({how})"));
            });
        }
        Ok(Arc::new(Connection { out, waiting, alive, ready, is_ready, pid }))
    }

    /// Ask the process something; it is started first when it is not running.
    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, CallError> {
        self.connection().await?;
        let connection = self.current.lock().await.clone().ok_or_else(|| CallError::new("The plugin is not running"))?;
        if !connection.is_ready.load(Ordering::SeqCst) {
            let notified = connection.ready.notified();
            if !connection.is_ready.load(Ordering::SeqCst) && connection.alive.load(Ordering::SeqCst) {
                let _ = tokio::time::timeout(timeout, notified).await;
            }
            if !connection.is_ready.load(Ordering::SeqCst) {
                self.stop().await;
                return Err(CallError::new(format!("{} did not start", self.launch.name)));
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        connection.waiting.lock().unwrap_or_else(|p| p.into_inner()).insert(id, sender);
        if !connection.alive.load(Ordering::SeqCst)
            || connection.out.send(json!({ "kind": "request", "id": id, "method": method, "params": params })).is_err()
        {
            connection.waiting.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
            return Err(CallError::new("The plugin is not running"));
        }
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(CallError::new("The plugin was stopped")),
            Err(_) => {
                connection.waiting.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                self.stop().await;
                Err(CallError::new(format!(
                    "The plugin did not answer within {}s and was stopped",
                    (timeout.as_millis() as f64 / 1000.0).round()
                )))
            }
        }
    }

    /// Kill the process; the calls in flight fail.
    pub async fn stop(&self) {
        let Some(connection) = self.current.lock().await.take() else { return };
        if let Some(pid) = connection.pid.filter(|_| connection.alive.load(Ordering::SeqCst)) {
            // SAFETY: plain signal delivery to the child we started.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        connection.alive.store(false, Ordering::SeqCst);
        Connection::fail_all(&connection.waiting, "The plugin was stopped");
    }
}

fn response_of(message: &Value) -> Result<Value, CallError> {
    match message.get("error").filter(|error| !error.is_null()) {
        Some(error) => Err(CallError {
            message: error.as_str().map_or_else(|| error.to_string(), str::to_string),
            name: message.get("errorName").and_then(Value::as_str).map(str::to_string),
            state: message.get("errorState").and_then(Value::as_str).map(str::to_string),
        }),
        None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
    }
}

fn truncate(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

fn signal_name(signal: i32) -> String {
    match signal {
        libc::SIGKILL => "SIGKILL".into(),
        libc::SIGTERM => "SIGTERM".into(),
        libc::SIGSEGV => "SIGSEGV".into(),
        libc::SIGABRT => "SIGABRT".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    /// A plugin process in a few lines of Node: `echo` asks the control plane
    /// `double` first, `fail` refuses with a typed error, `crash` exits and
    /// `hang` is never answered.
    const SCRIPT: &str = r#"
let next = 1; const waiting = new Map();
const ask = (method, params) => new Promise((resolve, reject) => { const id = next++; waiting.set(id, { resolve, reject }); process.send({ kind: "request", id, method, params }); });
process.on("message", async (m) => {
  if (m.kind === "response") { const w = waiting.get(m.id); waiting.delete(m.id); return m.error ? w.reject(new Error(m.error)) : w.resolve(m.result); }
  if (m.method === "echo") { const doubled = await ask("double", { n: m.params.n }); process.send({ kind: "log", message: "echoed" }); return process.send({ kind: "response", id: m.id, result: { doubled, env: Object.keys(process.env).filter((k) => !k.startsWith("NODE_CHANNEL")) } }); }
  if (m.method === "fail") return process.send({ kind: "response", id: m.id, error: "no such thing", errorName: "RepositoryCatalogError", errorState: "no_connection" });
  if (m.method === "crash") process.exit(3);
});
process.send({ kind: "ready" });
"#;

    fn node_available() -> bool {
        std::process::Command::new("node").arg("--version").output().is_ok_and(|output| output.status.success())
    }

    fn plugin() -> PluginProcess {
        let serve: Serve = Arc::new(|method, params| {
            async move {
                match method.as_str() {
                    "double" => Ok(json!(params["n"].as_i64().unwrap_or_default() * 2)),
                    other => Err(format!("Plugins cannot call \"{other}\"")),
                }
            }
            .boxed()
        });
        let command = || {
            let mut command = Command::new("node");
            command.arg("-e").arg(SCRIPT).env_clear().env("PATH", std::env::var("PATH").unwrap_or_default());
            Ok(command)
        };
        PluginProcess::new(Launch { name: "test".into(), command: Box::new(command), inherit_output: false, announces_ready: true }, serve)
    }

    #[tokio::test]
    async fn a_plugin_process_is_called_calls_back_and_is_restarted_after_a_crash() {
        if !node_available() {
            eprintln!("skipped: no node on PATH");
            return;
        }
        let process = plugin();
        let answer = process.request("echo", json!({ "n": 21 }), Duration::from_secs(20)).await.unwrap();
        assert_eq!(answer["doubled"], 42);
        assert!(answer["env"].as_array().unwrap().contains(&json!("PATH")), "the command's environment reaches it: {answer}");

        let refused = process.request("fail", json!({}), Duration::from_secs(5)).await.unwrap_err();
        assert_eq!(
            refused,
            CallError { message: "no such thing".into(), name: Some("RepositoryCatalogError".into()), state: Some("no_connection".into()) }
        );

        let crashed = process.request("crash", json!({}), Duration::from_secs(5)).await.unwrap_err();
        assert_eq!(crashed.message, "The plugin's process stopped (exit code 3)");
        assert!(!process.running().await);
        let again = process.request("echo", json!({ "n": 1 }), Duration::from_secs(20)).await.unwrap();
        assert_eq!(again["doubled"], 2, "the next call starts it again");

        let hung = process.request("hang", json!({}), Duration::from_millis(300)).await.unwrap_err();
        assert_eq!(hung.message, "The plugin did not answer within 0s and was stopped");
        assert!(!process.running().await);
    }
}
