//! The terminal routes (`domain/terminals.rs`), ported from
//! `apps/api/src/routes.ts`: list and open shells per workstream or
//! repository, stream a shell's output as server-sent events, and post its
//! input, resizes and closing. Every terminal lives in this process.
//!
//! Opening one first prepares the checkout (`ensureHomeCheckout`,
//! `ensureMainCheckout`) under the mirror's lock, fetching with the forge's
//! credential through the worker hub. Without the Rust hub that credential is
//! the TypeScript API's, so it prepares the checkout (`/api/internal/checkouts/…`).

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
use sqlx::Row as _;
use tokio::sync::mpsc;

use crate::domain::repo_manager::{home_path, HomeCheckout, Mirrors, GIT_NETWORK_TIMEOUT_MS};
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

/// The prepared checkout's directory, or why it could not be made.
async fn checkout(state: &AppState, headers: &HeaderMap, scope: &TerminalScope) -> Result<String, Box<Response>> {
    let Some(hub) = state.hub.as_deref() else {
        let path = match scope {
            TerminalScope::Workstream(id) => format!("/api/internal/checkouts/workstreams/{}", urlencode(id)),
            TerminalScope::Repository(id) => format!("/api/internal/checkouts/repositories/{}", urlencode(id)),
        };
        return forwarded_checkout(state, headers, &path).await;
    };
    let mirrors = Mirrors { db: &state.db, data_dir: &state.config.data_dir, hub: Some(hub), network_timeout_ms: GIT_NETWORK_TIMEOUT_MS };
    let refused = |message: String| Box::new(json_response(StatusCode::BAD_REQUEST, &json!({ "error": message })));
    let failed = |err: sqlx::Error| Box::new(crate::http::error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()));
    match scope {
        TerminalScope::Workstream(id) => {
            let row = sqlx::query(
                "select w.repo_id, w.branch, w.base_branch, r.mirror_path, r.remote_url, r.default_branch
                   from workstreams w left join repos r on r.id = w.repo_id where w.id = $1",
            )
            .bind(id)
            .fetch_optional(&state.db)
            .await
            .map_err(failed)?;
            let Some(row) = row else { return Err(Box::new(not_found())) };
            let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten().filter(|value| !value.is_empty());
            // A workstream that ran on another computer, or whose checkout was released, has no checkout here.
            if let (Some(repo_id), Some(stored)) = (text("repo_id"), text("mirror_path")) {
                let (branch, remote_url) = (text("branch").unwrap_or_default(), text("remote_url"));
                let base_branch = text("base_branch").or_else(|| text("default_branch")).unwrap_or_else(|| "main".into());
                let wanted = HomeCheckout {
                    workstream_id: id,
                    repo_id: &repo_id,
                    stored: std::path::Path::new(&stored),
                    remote_url: remote_url.as_deref(),
                    branch: &branch,
                    base_branch: &base_branch,
                };
                mirrors.ensure_home_checkout(&wanted).await.map_err(|err| refused(err.message()))?;
            }
            Ok(home_path(&state.config.data_dir, id).to_string_lossy().into_owned())
        }
        TerminalScope::Repository(id) => {
            let row = sqlx::query("select mirror_path, remote_url, default_branch from repos where id = $1")
                .bind(id)
                .fetch_optional(&state.db)
                .await
                .map_err(failed)?;
            let Some(row) = row else { return Err(Box::new(not_found())) };
            let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten().filter(|value| !value.is_empty());
            let (stored, remote_url) = (text("mirror_path").unwrap_or_default(), text("remote_url"));
            let default_branch = text("default_branch").unwrap_or_else(|| "main".into());
            let cwd = mirrors
                .ensure_main_checkout(id, std::path::Path::new(&stored), remote_url.as_deref(), &default_branch)
                .await
                .map_err(|err| refused(err.message()))?;
            Ok(cwd.to_string_lossy().into_owned())
        }
    }
}

/// The checkout the TypeScript API prepared, or its refusal as it answered it.
async fn forwarded_checkout(state: &AppState, headers: &HeaderMap, path: &str) -> Result<String, Box<Response>> {
    let (status, body) = proxy::ask(state, headers, Method::POST, path).await?;
    let answer: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    match answer.get("cwd").and_then(Value::as_str) {
        Some(cwd) if status == StatusCode::OK => Ok(cwd.to_string()),
        _ => Err(Box::new(json_response(status, &answer))),
    }
}

async fn open(state: AppState, headers: HeaderMap, body: Value, scope: TerminalScope) -> Response {
    let cwd = match checkout(&state, &headers, &scope).await {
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
