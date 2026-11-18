//! Live updates from `/api/stream`, the control plane's SSE feed.
//!
//! The server replays every event after `cursor`, then sends a `snapshot`
//! message, then live `event` / `workstream` / other hint messages. A
//! reconnect resumes from the last seen seq, so a dropped connection only
//! costs latency.

use crate::api::{ApiClient, ApiError, Snapshot, StoredEvent, Workstream};
use crate::capture::NoteCapture;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum StreamMessage {
    Event(Box<StoredEvent>),
    Workstream(Box<Workstream>),
    Snapshot(Box<Snapshot>),
    /// A planning conversation changed; refetch it.
    Planning {
        project_id: String,
        conversation_id: String,
    },
    /// A design review changed; refetch it.
    Design,
    /// A unified chat changed (`{kind:"chat", surface, id}`); refetch its view.
    /// `event` is the stored row that changed it, when there is one.
    Chat {
        surface: String,
        id: String,
        event: Option<Box<Value>>,
    },
    /// One global note capture changed (`{kind:"note-capture", capture}`).
    NoteCapture(Box<NoteCapture>),
    /// Note captures changed in bulk; re-read `/api/note-captures`.
    NoteCaptures,
    /// A message kind a native view does not consume yet (board, notes…).
    Other(String),
}

impl StreamMessage {
    pub fn parse(data: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(data).ok()?;
        let kind = value.get("kind")?.as_str()?.to_owned();
        let text = |key: &str| Some(value.get(key)?.as_str()?.to_owned());
        Some(match kind.as_str() {
            "event" => Self::Event(Box::new(
                serde_json::from_value(value.get("event")?.clone()).ok()?,
            )),
            "workstream" => Self::Workstream(Box::new(
                serde_json::from_value(value.get("workstream")?.clone()).ok()?,
            )),
            "snapshot" => Self::Snapshot(Box::new(
                serde_json::from_value(value.get("snapshot")?.clone()).ok()?,
            )),
            "planning" => Self::Planning {
                project_id: text("projectId")?,
                conversation_id: text("conversationId")?,
            },
            "design" => Self::Design,
            "chat" => Self::Chat {
                surface: text("surface")?,
                id: text("id")?,
                event: value
                    .get("event")
                    .filter(|event| event.is_object())
                    .cloned()
                    .map(Box::new),
            },
            "note-capture" => {
                Self::NoteCapture(Box::new(NoteCapture::from_value(value.get("capture")?)?))
            }
            "note-captures" => Self::NoteCaptures,
            _ => Self::Other(kind),
        })
    }
}

/// One dispatched SSE message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub id: Option<String>,
    pub data: String,
}

/// Incremental `text/event-stream` parser (comments, `id:`, multi-line `data:`).
#[derive(Debug, Default)]
pub struct SseParser {
    id: Option<String>,
    data: Vec<String>,
}

impl SseParser {
    pub fn push_line(&mut self, line: &str) -> Option<SseFrame> {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            if self.data.is_empty() {
                self.id = None;
                return None;
            }
            let frame = SseFrame {
                id: self.id.take(),
                data: self.data.join("\n"),
            };
            self.data.clear();
            return Some(frame);
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match field {
            "data" => self.data.push(value.to_owned()),
            "id" => self.id = Some(value.to_owned()),
            _ => {}
        }
        None
    }
}

#[derive(Debug, Clone)]
pub enum LiveUpdate {
    Connected,
    Message(StreamMessage),
    Disconnected(String),
}

/// A running subscription. Dropping it stops the reader at its next message
/// or ping (the server pings every 20 s).
pub struct LiveStream {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LiveStream {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.take();
    }
}

impl Drop for LiveStream {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Follow the stream from `cursor` on a background thread, reconnecting with
/// backoff and resuming from the last seq delivered.
pub fn subscribe(
    client: &ApiClient,
    cursor: i64,
    mut on_update: impl FnMut(LiveUpdate) + Send + 'static,
) -> LiveStream {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    // A missed ping means the connection is dead even if the socket is open.
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout_read(Duration::from_secs(60))
        .build();
    let client = client.clone();

    let handle = thread::Builder::new()
        .name("autopilot-stream".to_owned())
        .spawn(move || {
            let mut cursor = cursor;
            let mut backoff = Duration::from_millis(500);
            while !stop_flag.load(Ordering::SeqCst) {
                let path = format!("/api/stream?cursor={cursor}");
                let outcome = client
                    .request_on(&agent, "GET", &path)
                    .set("Accept", "text/event-stream")
                    .call()
                    .map_err(|error| match error {
                        ureq::Error::Status(401, _) => ApiError::Unauthorized {
                            token_sent: client.has_token(),
                        }
                        .to_string(),
                        error => error.to_string(),
                    })
                    .and_then(|response| {
                        on_update(LiveUpdate::Connected);
                        backoff = Duration::from_millis(500);
                        let reader = BufReader::new(response.into_reader());
                        let mut parser = SseParser::default();
                        for line in reader.lines() {
                            if stop_flag.load(Ordering::SeqCst) {
                                return Ok(());
                            }
                            let line = line.map_err(|error| error.to_string())?;
                            let Some(frame) = parser.push_line(&line) else {
                                continue;
                            };
                            if let Some(seq) = frame.id.as_deref().and_then(|id| id.parse().ok()) {
                                cursor = cursor.max(seq);
                            }
                            if let Some(message) = StreamMessage::parse(&frame.data) {
                                if let StreamMessage::Snapshot(snapshot) = &message {
                                    cursor = cursor.max(snapshot.cursor);
                                }
                                on_update(LiveUpdate::Message(message));
                            }
                        }
                        Err("stream closed".to_owned())
                    });
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                if let Err(error) = outcome {
                    on_update(LiveUpdate::Disconnected(error));
                }
                thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(8));
            }
        })
        .expect("spawn stream thread");

    LiveStream {
        stop,
        handle: Some(handle),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(input: &str) -> Vec<SseFrame> {
        let mut parser = SseParser::default();
        input
            .split('\n')
            .filter_map(|line| parser.push_line(line))
            .collect()
    }

    #[test]
    fn parses_ids_comments_and_multiline_data() {
        let parsed =
            frames("retry: 1000\n\n: ping\n\nid: 5\ndata: {\"a\":\ndata: 1}\n\ndata: x\n\n");
        assert_eq!(
            parsed,
            vec![
                SseFrame {
                    id: Some("5".into()),
                    data: "{\"a\":\n1}".into()
                },
                SseFrame {
                    id: None,
                    data: "x".into()
                },
            ]
        );
    }

    #[test]
    fn handles_crlf_line_endings() {
        let parsed = frames("id: 1\r\ndata: y\r\n\r\n");
        assert_eq!(
            parsed,
            vec![SseFrame {
                id: Some("1".into()),
                data: "y".into()
            }]
        );
    }

    #[test]
    fn decodes_stream_message_kinds() {
        let event = StreamMessage::parse(
            r#"{"kind":"event","seq":3,"event":{"seq":3,"workstreamId":"ws","type":"run.started","payload":{},"createdAt":""}}"#,
        );
        assert!(matches!(event, Some(StreamMessage::Event(e)) if e.seq == 3));
        let workstream =
            StreamMessage::parse(r#"{"kind":"workstream","workstream":{"id":"ws","title":"T"}}"#);
        assert!(matches!(workstream, Some(StreamMessage::Workstream(w)) if w.title == "T"));
        let snapshot =
            StreamMessage::parse(r#"{"kind":"snapshot","snapshot":{"cursor":9,"workstreams":[]}}"#);
        assert!(matches!(snapshot, Some(StreamMessage::Snapshot(s)) if s.cursor == 9));
        assert!(matches!(
            StreamMessage::parse(r#"{"kind":"planning","projectId":"p1","conversationId":"c1"}"#),
            Some(StreamMessage::Planning { project_id, conversation_id })
                if project_id == "p1" && conversation_id == "c1"
        ));
        assert!(matches!(
            StreamMessage::parse(r#"{"kind":"design"}"#),
            Some(StreamMessage::Design)
        ));
        assert!(matches!(
            StreamMessage::parse(r#"{"kind":"chat","surface":"planning","id":"c1"}"#),
            Some(StreamMessage::Chat { surface, id, event: None })
                if surface == "planning" && id == "c1"
        ));
        assert!(matches!(
            StreamMessage::parse(
                r#"{"kind":"chat","seq":4,"surface":"supervisor","id":"voice","event":{"type":"ui.focus","payload":{}}}"#
            ),
            Some(StreamMessage::Chat { id, event: Some(event), .. })
                if id == "voice" && event["type"] == "ui.focus"
        ));
        assert!(matches!(
            StreamMessage::parse(r#"{"kind":"board"}"#),
            Some(StreamMessage::Other(k)) if k == "board"
        ));
        assert!(matches!(
            StreamMessage::parse(r#"{"kind":"note-capture","capture":{"id":"c1","status":"filed"}}"#),
            Some(StreamMessage::NoteCapture(c)) if c.id == "c1"
        ));
        assert!(matches!(
            StreamMessage::parse(r#"{"kind":"note-captures"}"#),
            Some(StreamMessage::NoteCaptures)
        ));
        assert!(StreamMessage::parse(r#"{"kind":"note-capture"}"#).is_none());
        // A hint missing its target is malformed, not a different kind.
        assert!(StreamMessage::parse(r#"{"kind":"planning"}"#).is_none());
        assert!(StreamMessage::parse("not json").is_none());
    }
}
