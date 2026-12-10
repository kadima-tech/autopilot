//! A running workstream is held to its type's permissions on every agent tool call, and its brief to them at lease time.

use autopilot_contracts::views::WorkstreamKind;
use autopilot_contracts::workstream_permissions::{
    decide, parse_workstream_permissions, refusal, route_requirement, tool_access, PermissionAccess, PermissionArea, WorkstreamPermissions,
};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::domain::profile_settings::{self, WORKSTREAM_PERMISSIONS};
use crate::http::{error, json_response};
use crate::profile_scope::{buffered_json, run_token};
use crate::state::AppState;

const TOOL_CALL_PREFIX: &str = "/api/agent/tools/call/";

pub async fn stored(db: &PgPool, owner: &str) -> sqlx::Result<Option<WorkstreamPermissions>> {
    let row = profile_settings::row(db, owner, WORKSTREAM_PERMISSIONS).await?;
    let value: Option<Value> = row.map(|row| sqlx::Row::get(&row, "value"));
    Ok(value.and_then(|value| parse_workstream_permissions(&value).ok()))
}

/// The refusal for an action the owner's settings deny the workstream type, or `None` when it is allowed.
pub async fn blocked(db: &PgPool, owner: &str, kind: WorkstreamKind, area: PermissionArea, access: PermissionAccess) -> sqlx::Result<Option<String>> {
    let settings = stored(db, owner).await?;
    Ok((!decide(settings.as_ref(), kind, area, access).allowed).then(|| refusal(kind, area, access)))
}

pub async fn blocked_for_project(db: &PgPool, project_id: &str, kind: WorkstreamKind, area: PermissionArea, access: PermissionAccess) -> sqlx::Result<Option<String>> {
    let owner: Option<String> = sqlx::query_scalar("select owner_profile_id from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    match owner {
        Some(owner) => blocked(db, &owner, kind, area, access).await,
        None => Ok(None),
    }
}

struct Caller {
    kind: WorkstreamKind,
    owner: String,
    node_turn: Option<String>,
}

/// A run's lease token, or a node turn's: a review turn works in its step workstream and asks with its own token.
async fn caller_of_token(db: &PgPool, token: &str) -> sqlx::Result<Option<Caller>> {
    let lease: Option<(Option<String>, String)> = sqlx::query_as(
        "select w.kind, r.owner_profile_id from leases l
           join runs r on r.id = l.run_id
           join workstreams w on w.id = r.workstream_id
          where l.tool_token = $1 and l.status = 'active' and l.expires_at > now()
          order by l.created_at desc limit 1",
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    if let Some((kind, owner)) = lease {
        return Ok(Some(Caller { kind: WorkstreamKind::from_stored(kind.as_deref()), owner, node_turn: None }));
    }
    let turn: Option<(String, Option<String>, String)> = sqlx::query_as(
        "select t.id, w.kind, p.owner_profile_id from node_turns t
           join projects p on p.id = t.project_id
           left join workstreams w on w.id = t.step_workstream_id
          where t.tool_token = $1 and t.status = 'running'
          order by t.created_at desc limit 1",
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    Ok(turn.map(|(id, kind, owner)| Caller { kind: WorkstreamKind::from_stored(kind.as_deref()), owner, node_turn: Some(id) }))
}

async fn requirement(db: &PgPool, path: &str, body: &Value) -> sqlx::Result<Option<(PermissionArea, PermissionAccess)>> {
    let Some(key) = path.strip_prefix(TOOL_CALL_PREFIX) else { return Ok(route_requirement(path, body)) };
    let permission: Option<String> = sqlx::query_scalar("select permission from tool_definitions where key = $1").bind(key).fetch_optional(db).await?;
    Ok(Some((PermissionArea::Tools, permission.as_deref().map_or(PermissionAccess::Write, tool_access))))
}

/// Refuses a run's tool call that its workstream type's permissions deny; a token that names no live run is left to the handler.
pub async fn guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    if !path.starts_with("/api/agent/tools") || request.method() == axum::http::Method::GET {
        return next.run(request).await;
    }
    let (request, body) = match buffered_json(request).await {
        Ok(buffered) => buffered,
        Err(refused) => return *refused,
    };
    let body = body.unwrap_or(Value::Null);
    let token = run_token(&request, Some(&body)).map(|token| token.trim().to_owned()).filter(|token| !token.is_empty());
    let outcome = async {
        let Some((area, access)) = requirement(&state.db, &path, &body).await? else { return Ok(None) };
        let Some(token) = &token else { return Ok(None) };
        let Some(caller) = caller_of_token(&state.db, token).await? else { return Ok(None) };
        let refusal = blocked(&state.db, &caller.owner, caller.kind, area, access).await?;
        if let (Some(message), Some(turn)) = (&refusal, &caller.node_turn) {
            crate::domain::node_turns::record_access_denied(&state.db, turn, message).await?;
        }
        Ok::<_, sqlx::Error>(refusal)
    }
    .await;
    match outcome {
        Ok(Some(message)) if path == crate::domain::tools::TOOL_APPROVAL_PATH => {
            json_response(StatusCode::OK, &json!({ "ok": true, "result": { "decision": "deny", "message": message } }))
        }
        Ok(Some(message)) => error(StatusCode::FORBIDDEN, &message),
        Ok(None) => next.run(request).await,
        Err(err) => error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}
