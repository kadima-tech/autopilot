//! The channel to the server: the protocol `plugin_host/process.rs` speaks,
//! one JSON message a line on fd `NODE_CHANNEL_FD`. The server sends
//! `{ kind: "request", id, method, params }` and is answered with
//! `{ kind: "response", id, result }` or `{ …, error }`; the runner asks the
//! server (storage, turns) the same way, and sends `{ kind: "log", message }`.

use std::collections::HashMap;
use std::os::fd::FromRawFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::OwnedReadHalf;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

/// The longest log line the server is sent.
const LOG_MAX: usize = 2000;

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// The runner's side of the channel: what it sends, and the questions it is waiting on.
#[derive(Clone)]
pub struct Link {
    out: mpsc::UnboundedSender<Value>,
    waiting: Waiting,
    next: Arc<AtomicU64>,
}

impl Link {
    /// The channel the server opened on `fd`, and the lines it sends.
    pub fn open(fd: i32) -> Result<(Link, Lines<BufReader<OwnedReadHalf>>)> {
        // SAFETY: the server passes this fd to the runner for this channel and nothing else owns it.
        let stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(fd) };
        stream.set_nonblocking(true).context("the plugin channel")?;
        let (reader, mut writer) = UnixStream::from_std(stream).context("the plugin channel")?.into_split();
        let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            while let Some(message) = outgoing.recv().await {
                let mut line = message.to_string();
                line.push('\n');
                if writer.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        Ok((Link::new(out), BufReader::new(reader).lines()))
    }

    pub fn new(out: mpsc::UnboundedSender<Value>) -> Link {
        Link { out, waiting: Arc::default(), next: Arc::new(AtomicU64::new(1)) }
    }

    pub fn send(&self, message: Value) {
        let _ = self.out.send(message);
    }

    pub fn log(&self, message: &str) {
        let end = message.char_indices().nth(LOG_MAX).map_or(message.len(), |(at, _)| at);
        self.send(json!({ "kind": "log", "message": &message[..end] }));
    }

    /// Ask the server something on the plugin's behalf.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (sender, answer) = oneshot::channel();
        self.waiting.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id, sender);
        self.send(json!({ "kind": "request", "id": id, "method": method, "params": params }));
        answer.await.unwrap_or_else(|_| Err("The control plane closed the channel".into()))
    }

    /// The server's answer to one of the runner's questions.
    pub fn answered(&self, message: &Value) {
        let id = message.get("id").and_then(Value::as_u64).unwrap_or_default();
        let sender = self.waiting.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
        if let Some(sender) = sender {
            let answer = match message.get("error").filter(|error| !error.is_null()) {
                Some(error) => Err(error.as_str().map_or_else(|| error.to_string(), str::to_string)),
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = sender.send(answer);
        }
    }

    /// Answer one of the server's requests.
    pub fn respond(&self, id: &Value, answer: Result<Value, String>) {
        self.send(match answer {
            Ok(result) => json!({ "kind": "response", "id": id, "result": result }),
            Err(error) => json!({ "kind": "response", "id": id, "error": error }),
        });
    }
}
