//! The terminal routes (`domain/terminals.rs`), ported from
//! `apps/api/src/routes.ts`: list and open shells per workstream or
//! repository, stream a shell's output as server-sent events, and post its
//! input, resizes and closing. Every terminal lives in this process.
//!
//! Opening one first asks the TypeScript API to prepare the checkout
//! (`/api/internal/checkouts/…`): that writes the mirror, which the TypeScript
//! `RepoManager` serialises and fetches with the forge plugin's credentials.

use std::convert::Infallible;
use std::time::Duration;

use autopilot_contracts::js;
use autopilot_contracts::schema::js_to_number;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::domain::terminals::{CreateTerminalOptions, Subscription, TerminalMessage, TerminalScope};
use crate::http::{json_response, ok, ApiResult, JsonBody};
use crate::proxy;
use crate::state::AppState;

const MAX_INPUT_CHARS: usize = 64_000;
const PING: Duration = Duration::from_secs(20);

fn not_found() -> Response {
    json_response(StatusCode::NOT_FOUND, &json!({ "error": "not found" }))
}

fn options(body: &Value) -> CreateTerminalOptions {
    let number = |key: &str| body.get(key).and_then(Value::as_f64);
    CreateTerminalOptions {
        name: body.get("name").and_then(Value::as_str).map(str::to_string),
        cols: number("cols"),
        rows: number("rows"),
    }
}

async fn exists(state: &AppState, table: &str, id: &str) -> Result<bool, sqlx::Error> {
    let found = sqlx::query(&format!("select id from {table} where id = $1")).bind(id).fetch_optional(&state.db).await?;
    Ok(found.is_some())
}

/// The prepared checkout's directory, or the TypeScript API's refusal as it answered it.
async fn checkout(state: &AppState, headers: &HeaderMap, path: &str) -> Result<String, Box<Response>> {
    let (status, body) = proxy::ask(state, headers, Method::POST, path).await?;
    let answer: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    match answer.get("cwd").and_then(Value::as_str) {
        Some(cwd) if status == StatusCode::OK => Ok(cwd.to_string()),
        _ => Err(Box::new(json_response(status, &answer))),
    }
}

async fn open(state: AppState, headers: HeaderMap, body: Value, scope: TerminalScope) -> Response {
    let path = match &scope {
        TerminalScope::Workstream(id) => format!("/api/internal/checkouts/workstreams/{}", urlencode(id)),
        TerminalScope::Repository(id) => format!("/api/internal/checkouts/repositories/{}", urlencode(id)),
    };
    let cwd = match checkout(&state, &headers, &path).await {
        Ok(cwd) => cwd,
        Err(response) => return *response,
    };
    match state.terminals.open(scope, &cwd, options(&body)).await {
        Ok(terminal) => ok(&json!({ "terminal": terminal })),
        Err(message) => json_response(StatusCode::BAD_REQUEST, &json!({ "error": message })),
    }
}

fn urlencode(segment: &str) -> String {
    url::form_urlencoded::byte_serialize(segment.as_bytes()).collect::<String>().replace('+', "%20")
}

async fn list_workstream(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    if !exists(&state, "workstreams", &id).await? {
        return Ok(not_found());
    }
    Ok(ok(&json!({ "terminals": state.terminals.list(&id) })))
}

async fn open_workstream(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    open(state, headers, body, TerminalScope::Workstream(id)).await
}

async fn list_repository(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    if !exists(&state, "repos", &id).await? {
        return Ok(not_found());
    }
    Ok(ok(&json!({ "terminals": state.terminals.list_for_repository(&id) })))
}

async fn open_repository(State(state): State<AppState>, Path(id): Path<String>, headers: HeaderMap, JsonBody(body): JsonBody) -> Response {
    open(state, headers, body, TerminalScope::Repository(id)).await
}

fn frame(value: &impl serde::Serialize) -> Bytes {
    Bytes::from(format!("data: {}\n\n", serde_json::to_string(value).unwrap_or_default()))
}

/// A replay of the recent output, then each message until the shell exits;
/// a terminal that already exited replays its exit and closes at once.
async fn output(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let Some(Subscription { terminal, data, messages }) = state.terminals.subscribe(&id) else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "error": "not found" }).to_string()))
            .expect("static headers");
    };
    let snapshot = frame(&json!({ "type": "snapshot", "terminal": terminal, "data": data }));
    let exited = (terminal.status == autopilot_contracts::views::TerminalStatus::Exited)
        .then(|| frame(&TerminalMessage::Exit { code: terminal.exit_code }));
    let (out, body) = mpsc::channel::<Bytes>(64);
    tokio::spawn(follow(snapshot, exited, messages, out));
    let body = futures_util::stream::unfold(body, |mut body| async move { body.recv().await.map(|chunk| (Ok::<_, Infallible>(chunk), body)) });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache, no-transform")
        .header("x-accel-buffering", "no")
        .body(Body::from_stream(body))
        .expect("static headers")
}

async fn follow(snapshot: Bytes, exited: Option<Bytes>, mut messages: mpsc::UnboundedReceiver<TerminalMessage>, out: mpsc::Sender<Bytes>) {
    if out.send(snapshot).await.is_err() {
        return;
    }
    if let Some(exit) = exited {
        let _ = out.send(exit).await;
        return;
    }
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING, PING);
    loop {
        let message = tokio::select! {
            message = messages.recv() => message,
            _ = ping.tick() => {
                if out.send(Bytes::from_static(b": ping\n\n")).await.is_err() { return }
                continue;
            }
            () = out.closed() => return,
        };
        let Some(message) = message else { return };
        let exit = matches!(message, TerminalMessage::Exit { .. });
        if out.send(frame(&message)).await.is_err() || exit {
            return;
        }
    }
}

async fn input(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> Response {
    let data = body.get("data").and_then(Value::as_str).unwrap_or_default();
    if data.is_empty() {
        return json_response(StatusCode::BAD_REQUEST, &json!({ "error": "data is required" }));
    }
    if js::length(data) > MAX_INPUT_CHARS {
        return json_response(StatusCode::BAD_REQUEST, &json!({ "error": "input is too large" }));
    }
    if !state.terminals.write(&id, data) {
        return not_found();
    }
    ok(&json!({ "ok": true }))
}

async fn resize(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> Response {
    if !state.terminals.resize(&id, js_to_number(body.get("cols")), js_to_number(body.get("rows"))) {
        return not_found();
    }
    ok(&json!({ "ok": true }))
}

async fn close(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if !state.terminals.close(&id) {
        return not_found();
    }
    ok(&json!({ "ok": true }))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/workstreams/{id}/terminals", get(list_workstream).post(open_workstream))
        .route("/api/repositories/{id}/terminals", get(list_repository).post(open_repository))
        .route("/api/terminals/{id}/output", get(output))
        .route("/api/terminals/{id}/input", post(input))
        .route("/api/terminals/{id}/resize", post(resize))
        .route("/api/terminals/{id}", axum::routing::delete(close))
}
