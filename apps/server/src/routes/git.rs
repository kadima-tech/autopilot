//! `/api/git/<repoId>.git/...`, git's smart HTTP for `git` transport workers
//! (`domain/git_http.rs`). Outside the operator-token check
//! (`auth::is_public_route`): each request is authorised by its lease token,
//! a workstream lease's or a checkout lease's; any other is refused with 401,
//! as `GitHttpBackend.handle` did. Without an `http-backend` the TypeScript
//! API registered no such route, so it is answered as a route that does not
//! exist.

use axum::extract::{Path, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::domain::checkout_provisioning::authorize_checkout_lease;
use crate::domain::git_http::{authorize_workstream, find_http_backend, hooks_dir, presented_token, repo_id_of, serve, service_for, text, GitGrant, GitRequest, GitService};
use crate::http::route_not_found;
use crate::state::AppState;

async fn authorize(state: &AppState, token: &str, repo_id: &str) -> sqlx::Result<Option<GitGrant>> {
    match authorize_workstream(&state.db, token, repo_id).await? {
        Some(grant) => Ok(Some(grant)),
        None => authorize_checkout_lease(&state.db, token, repo_id).await,
    }
}

async fn git(State(state): State<AppState>, Path((repo, rest)): Path<(String, String)>, request: Request) -> Response {
    let Some(backend) = find_http_backend().await else { return route_not_found(&request) };
    let method = request.method().as_str().to_string();
    let query = request.uri().query().unwrap_or("").to_string();
    let (Some(repo_id), Some(service)) = (repo_id_of(&repo), service_for(&method, &rest, &query)) else {
        return text(StatusCode::NOT_FOUND, "Not a git smart-HTTP path.\n");
    };
    let grant = match presented_token(request.headers()) {
        Some(token) => match authorize(&state, &token, repo_id).await {
            Ok(grant) => grant,
            Err(err) => return text(StatusCode::INTERNAL_SERVER_ERROR, &format!("{err}\n")),
        },
        None => None,
    };
    let Some(grant) = grant else {
        let challenge = [(header::WWW_AUTHENTICATE, "Basic realm=\"autopilot\""), (header::CONTENT_TYPE, "text/plain")];
        return (StatusCode::UNAUTHORIZED, challenge, "A current lease token for this repository is required.\n").into_response();
    };
    if grant.read_only && service == GitService::ReceivePack {
        return text(StatusCode::FORBIDDEN, "This lease may only fetch.\n");
    }
    let repos_dir = state.config.data_dir.join("repos");
    if !repos_dir.join(format!("{repo_id}.git")).exists() {
        return text(StatusCode::NOT_FOUND, "No such repository.\n");
    }
    let hooks = match hooks_dir(&state.config.data_dir).await {
        Ok(hooks) => hooks,
        Err(err) => return text(StatusCode::INTERNAL_SERVER_ERROR, &format!("{err}\n")),
    };
    let (parts, body) = request.into_parts();
    let request = GitRequest {
        repos_dir: &repos_dir,
        hooks_dir: &hooks,
        backend: &backend,
        repo_id,
        rest: &rest,
        query: &query,
        method: &method,
        headers: &parts.headers,
        service,
        grant: &grant,
    };
    serve(request, body).await
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/git/{repo}/{*rest}", get(git).post(git))
}
