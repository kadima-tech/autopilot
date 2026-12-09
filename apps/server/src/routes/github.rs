//! The GitHub plugin's routes, served while it is enabled: the connection's
//! OAuth device flow and repository picker, the app's bug reporter, and the
//! native app's dev builds.

use std::collections::HashMap;

use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::http::{error, ok, plugin_turned_off, JsonBody};
use crate::plugins::github::account::{parse_oauth_settings, Env};
use crate::plugins::github::api::LiveHttp;
use crate::plugins::github::bug_report::{self, BugReportDeps, BugReportOptions};
use crate::plugins::github::forge::install_token;
use crate::plugins::github::oauth::OAuth;
use crate::plugins::github::{app_releases, GITHUB_PLUGIN_ID};
use crate::plugins::native::plugin_enabled;
use crate::state::AppState;

async fn enabled(state: &AppState) -> bool {
    plugin_enabled(&state.db, GITHUB_PLUGIN_ID).await.unwrap_or(false)
}

fn bad_request(message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, message)
}

/// Whether this server can start GitHub's device flow, and the install's
/// already-authorized account (login and scopes, never the token).
async fn oauth_status(State(state): State<AppState>) -> Response {
    if !enabled(&state).await {
        return plugin_turned_off();
    }
    let env = Env::process();
    let oauth = OAuth { db: &state.db, http: &LiveHttp, env: &env, now_ms: js::now_ms() };
    let account = oauth.account().await.unwrap_or(Value::Null);
    match parse_oauth_settings(&env, None) {
        Ok(settings) => ok(&json!({ "available": true, "scope": settings.scope, "account": account })),
        Err(_) => ok(&json!({ "available": false, "scope": null, "account": account })),
    }
}

/// The repositories the connected account can link, searched before they are sent.
async fn repositories(State(state): State<AppState>, Path(project_id): Path<String>, Query(query): Query<HashMap<String, String>>) -> Response {
    if !enabled(&state).await {
        return plugin_turned_off();
    }
    let env = Env::process();
    let oauth = OAuth { db: &state.db, http: &LiveHttp, env: &env, now_ms: js::now_ms() };
    let pick = |key: &str| query.get(key).map(String::as_str).filter(|value| !value.is_empty());
    match oauth.list_repositories(&project_id, pick("integrationId"), pick("query")).await {
        Ok(list) => ok(&list.json()),
        Err(err) => bad_request(&err.message),
    }
}

/// Start the device flow for one project connection; the browser receives only the user code.
async fn oauth_start(State(state): State<AppState>, Path(project_id): Path<String>, JsonBody(body): JsonBody) -> Response {
    if !enabled(&state).await {
        return plugin_turned_off();
    }
    let env = Env::process();
    let oauth = OAuth { db: &state.db, http: &LiveHttp, env: &env, now_ms: js::now_ms() };
    let integration_id = body.get("integrationId").filter(|id| js::truthy(Some(id))).and_then(|id| js::to_string(Some(id)));
    let config = body.get("config").and_then(Value::as_object);
    match oauth.start(&project_id, integration_id.as_deref(), config).await {
        Ok(started) => ok(&started),
        Err(message) => bad_request(&message),
    }
}

/// Ask GitHub whether the user has approved the code yet; the open panel drives the polling.
async fn oauth_poll(State(state): State<AppState>, Path((project_id, flow_id)): Path<(String, String)>) -> Response {
    if !enabled(&state).await {
        return plugin_turned_off();
    }
    let env = Env::process();
    let oauth = OAuth { db: &state.db, http: &LiveHttp, env: &env, now_ms: js::now_ms() };
    let polled = match oauth.poll(&project_id, &flow_id).await {
        Ok(polled) => polled,
        Err(message) => return bad_request(&message),
    };
    if polled["state"] == "complete" {
        // The project tab and the board both read the connection.
        if let Ok(mut conn) = state.db.acquire().await {
            let _ = crate::stream::publish_hint(&mut conn, StreamHintKind::Projects).await;
            let _ = crate::stream::publish_hint(&mut conn, StreamHintKind::Board).await;
        }
    }
    ok(&polled)
}

async fn bug_reports(State(state): State<AppState>, JsonBody(body): JsonBody) -> Response {
    if !enabled(&state).await {
        return plugin_turned_off();
    }
    let options = BugReportOptions::from_process();
    let deps = BugReportDeps { http: &LiveHttp, repository: options.repository.clone(), api_base_url: None, dry_run: options.dry_run, store: options.store.clone(), now_iso: js::now_iso() };
    match bug_report::file(&body, &deps, install_token(&state.db)).await {
        Ok(filed) => ok(&filed),
        Err(err) => {
            let (status, message) = bug_report::failure_message(&err, &options.repository);
            error(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), &message)
        }
    }
}

async fn dev_build(State(state): State<AppState>) -> Response {
    if !enabled(&state).await {
        return plugin_turned_off();
    }
    let repository = app_releases::repository();
    let answer = match app_releases::config(install_token(&state.db).await, &repository) {
        Ok(config) => app_releases::latest_dev_build(&LiveHttp, &config).await,
        Err(err) => Err(err),
    };
    match answer {
        Ok(answer) => ok(&answer),
        Err(err) => error(StatusCode::BAD_GATEWAY, &app_releases::failure(&err, &repository)),
    }
}

/// One asset's bytes, streamed through with the credential.
async fn asset(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if !enabled(&state).await {
        return plugin_turned_off();
    }
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return bad_request("An asset id is a number");
    }
    let repository = app_releases::repository();
    let config = match app_releases::config(install_token(&state.db).await, &repository) {
        Ok(config) => config,
        Err(err) => return error(StatusCode::BAD_GATEWAY, &app_releases::failure(&err, &repository)),
    };
    let request = app_releases::asset_request(&config, &id);
    let mut builder = crate::http::client().get(&request.url).header("user-agent", "autopilot");
    for (name, value) in &request.headers {
        builder = builder.header(*name, value);
    }
    let response = match builder.send().await {
        Ok(response) => response,
        Err(err) => return error(StatusCode::BAD_GATEWAY, &app_releases::failure(&crate::plugins::github::api::GithubError::new(format!("fetch failed: {err}")), &repository)),
    };
    let status = response.status().as_u16();
    if !response.status().is_success() {
        let body = response.text().await.unwrap_or_default();
        return error(StatusCode::BAD_GATEWAY, &app_releases::download_failure(status, &body));
    }
    let length = response.headers().get(header::CONTENT_LENGTH).cloned();
    let chunks = futures_util::stream::unfold(response, |mut response| async move {
        match response.chunk().await {
            Ok(Some(chunk)) => Some((Ok::<_, std::io::Error>(chunk), response)),
            Ok(None) => None,
            Err(err) => Some((Err(std::io::Error::other(err)), response)),
        }
    });
    let mut reply = (StatusCode::OK, [(header::CONTENT_TYPE, "application/octet-stream")], Body::from_stream(chunks)).into_response();
    if let Some(length) = length {
        reply.headers_mut().insert(header::CONTENT_LENGTH, length);
    }
    reply
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/integrations/github/oauth/status", get(oauth_status))
        .route("/api/projects/{project_id}/integrations/github/repositories", get(repositories))
        .route("/api/projects/{project_id}/integrations/github/oauth/start", post(oauth_start))
        .route("/api/projects/{project_id}/integrations/github/oauth/{flow_id}/poll", post(oauth_poll))
        .route("/api/bug-reports", post(bug_reports))
        .route("/api/app-releases/dev", get(dev_build))
        .route("/api/app-releases/assets/{id}", get(asset))
}
