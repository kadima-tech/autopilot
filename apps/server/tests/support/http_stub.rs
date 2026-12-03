//! A local HTTP server that stands in for a forge's API: it answers each
//! request with what `answer` returns for its method and target, and keeps
//! every request it received, in order.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// `(status, body)` for `(method, target, body)`; a body starting with `{` or `[` is sent as JSON.
pub type Answer = fn(&str, &str, &str) -> (u16, String);

pub struct Stub {
    pub port: u16,
    received: Arc<Mutex<Vec<Value>>>,
}

impl Stub {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Every request so far as `{ method, target, body }`, the body parsed when it is JSON.
    pub fn received(&self) -> Vec<Value> {
        self.received.lock().unwrap().clone()
    }
}

fn header_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n").map(|at| at + 4)
}

pub async fn serve(answer: Answer) -> Stub {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(Mutex::new(Vec::new()));
    let log = received.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 4096];
                while header_end(&buffer).is_none() {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                    }
                }
                let end = header_end(&buffer).unwrap_or(buffer.len());
                let head = String::from_utf8_lossy(&buffer[..end]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|value| value.trim().parse::<usize>().unwrap_or(0)))
                    .unwrap_or(0);
                while buffer.len() < end + length {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                    }
                }
                let body = String::from_utf8_lossy(&buffer[end..]).to_string();
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or("GET").to_string();
                let target = words.next().unwrap_or("/").to_string();
                let parsed = serde_json::from_str::<Value>(&body).unwrap_or(if body.is_empty() { Value::Null } else { Value::String(body.clone()) });
                log.lock().unwrap().push(json!({ "method": method, "target": target, "body": parsed }));
                let (status, reply) = answer(&method, &target, &body);
                let kind = if reply.starts_with('{') || reply.starts_with('[') { "application/json" } else { "text/plain" };
                let response = format!(
                    "HTTP/1.1 {status} Stub\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    Stub { port, received }
}
