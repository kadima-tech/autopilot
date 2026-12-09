//! `GET /api/stream`: server-sent events, as the TypeScript route sends them.
//! Every row after the client's cursor (`?cursor=` or `Last-Event-ID`,
//! whichever is later) is replayed with its seq as the id, then a `snapshot`,
//! then each live message from the [`StreamHub`]. Messages that arrived
//! during the replay follow it, without the rows it already sent. A comment
//! every 20 s keeps the connection alive.

use std::collections::HashMap;
use std::convert::Infallible;
use std::time::Duration;

use autopilot_contracts::schema::js_string_to_number;
use autopilot_contracts::stream::snapshot_message;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use sqlx::PgPool;
use tokio::sync::{broadcast, mpsc};

use crate::domain::{store, views};
use crate::profile_scope;
use crate::state::AppState;
use crate::stream::Outgoing;

const PAGE: i64 = 1000;
const PING: Duration = Duration::from_secs(20);

/// `Number(text) || 0`.
fn cursor_of(text: Option<&str>) -> f64 {
    let value = text.map_or(0.0, js_string_to_number);
    if value.is_nan() {
        0.0
    } else {
        value
    }
}

fn frame(seq: Option<i64>, data: &str) -> Bytes {
    match seq {
        Some(seq) => Bytes::from(format!("id: {seq}\ndata: {data}\n\n")),
        None => Bytes::from(format!("data: {data}\n\n")),
    }
}

async fn open(State(state): State<AppState>, Query(query): Query<HashMap<String, String>>, headers: HeaderMap) -> Response {
    let profile = profile_scope::current();
    let from_header = cursor_of(headers.get("last-event-id").and_then(|value| value.to_str().ok()));
    let cursor = cursor_of(query.get("cursor").map(String::as_str)).max(from_header);
    let (out, body) = mpsc::channel::<Bytes>(64);
    tokio::spawn(serve(state.db.clone(), state.stream.subscribe(), cursor, out.clone(), profile));
    tokio::spawn(ping(out));
    let body = futures_util::stream::unfold(body, |mut body| async move { body.recv().await.map(|chunk| (Ok::<_, Infallible>(chunk), body)) });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache, no-transform")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(body))
        .expect("static headers")
}

async fn ping(out: mpsc::Sender<Bytes>) {
    loop {
        tokio::time::sleep(PING).await;
        if out.send(Bytes::from_static(b": ping\n\n")).await.is_err() {
            return;
        }
    }
}

/// The replay, then the snapshot. A failure skips the rest of both, as the
/// TypeScript route's `catch` did; a cursor that is no whole number fails its
/// query there.
async fn replay(db: &PgPool, cursor: &mut f64, out: &mpsc::Sender<Bytes>, profile: &str) -> Result<(), ()> {
    if cursor.fract() != 0.0 || !cursor.is_finite() || cursor.abs() > i64::MAX as f64 {
        return Ok(());
    }
    loop {
        let page = store::replay_since(db, *cursor as i64, PAGE).await.map_err(|err| eprintln!("[server] stream: replay failed: {err}"))?;
        let messages: Vec<&serde_json::Value> = page.iter().map(|(_, message)| message).collect();
        let audience = profile_scope::audience(db, &messages).await.map_err(|err| eprintln!("[server] stream: replay failed: {err}"))?;
        for ((seq, message), about) in page.iter().zip(audience) {
            if profile_scope::visible_to(&about, profile) {
                out.send(frame(Some(*seq), &message.to_string())).await.map_err(|_| ())?;
            }
            *cursor = *seq as f64;
        }
        if (page.len() as i64) < PAGE {
            break;
        }
    }
    let snapshot = views::load_snapshot(db, profile).await.map_err(|err| eprintln!("[server] stream: snapshot failed: {err:#}"))?;
    out.send(frame(None, &snapshot_message(snapshot).to_string())).await.map_err(|_| ())
}

async fn serve(db: PgPool, mut messages: broadcast::Receiver<Outgoing>, mut cursor: f64, out: mpsc::Sender<Bytes>, profile: String) {
    if out.send(Bytes::from_static(b"retry: 1000\n\n")).await.is_err() {
        return;
    }
    let _ = replay(&db, &mut cursor, &out, &profile).await;
    if out.is_closed() {
        return;
    }
    let mut pending = messages.len();
    loop {
        let next = tokio::select! {
            next = messages.recv() => next,
            () = out.closed() => return,
        };
        let replaying = pending > 0;
        pending = pending.saturating_sub(1);
        // A lagging stream is closed, so its client reconnects and replays what it missed.
        let Ok(Outgoing::Message { seq, data, audience }) = next else { return };
        if let Some(seq) = seq {
            if replaying && seq as f64 <= cursor {
                continue;
            }
            cursor = cursor.max(seq as f64);
        }
        if !profile_scope::visible_to(&audience, &profile) {
            continue;
        }
        if out.send(frame(seq, &data)).await.is_err() {
            return;
        }
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/stream", get(open))
}
