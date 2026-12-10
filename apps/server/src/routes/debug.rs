//! `GET /api/debug/leases`, `…/runs/:id` and `…/projection/:id`: the stored
//! evidence of leases, a run's recovery and a workstream's projection, as the
//! rows are, less their secrets: a lease's tool and broker tokens, a stored
//! ciphertext and anything shaped like a credential read `[redacted]`
//! ([`redact_value`]).

use autopilot_contracts::redaction::redact_value;
use axum::extract::{Path, State};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

use crate::db::node_row;
use crate::domain::views::load_workstream_view;
use crate::http::{ok, ApiError, ApiResult};
use crate::state::AppState;

async fn rows(db: &sqlx::PgPool, sql: &str, id: &str) -> sqlx::Result<Vec<Value>> {
    Ok(sqlx::query(sql).bind(id).fetch_all(db).await?.iter().map(|row| redact_value(&Value::Object(node_row(row)), &[])).collect())
}

async fn leases(State(state): State<AppState>) -> ApiResult {
    let rows = sqlx::query("select * from leases order by created_at desc limit 50").fetch_all(&state.db).await?;
    let rows: Vec<Value> = rows.iter().map(|row| redact_value(&Value::Object(node_row(row)), &[])).collect();
    Ok(ok(&crate::profile_scope::own_list(&state.db, &rows).await?))
}

async fn run(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let db = &state.db;
    let Some(run) = rows(db, "select * from runs where id = $1", &id).await?.pop() else {
        return Err(ApiError::not_found("Unknown run"));
    };
    let checkpoint = rows(db, "select * from run_checkpoints where run_id = $1", &id).await?.pop();
    let mut events = rows(
        db,
        r#"select seq, type, payload, actor_id as "actorId", created_at as "createdAt" from events where run_id = $1 order by seq asc"#,
        &id,
    )
    .await?;
    for event in &mut events {
        event["seq"] = json!(event["seq"].as_str().and_then(|seq| seq.parse::<i64>().ok()));
    }
    let worktrees = rows(
        db,
        r#"select id, path, branch, base_ref, status, created_at as "createdAt" from worktrees where run_id = $1 order by created_at asc"#,
        &id,
    )
    .await?;
    let workstream = sqlx::query(
        "select w.id, w.pr_url, w.pr_number, w.pr_provider,
                (select count(*)::int from runs x where x.workstream_id = w.id) as run_count,
                (select count(*)::int from runs x where x.task_id = $2) as task_run_count
           from workstreams w where w.id = $1",
    )
    .bind(run["workstream_id"].as_str())
    .bind(run["task_id"].as_str())
    .fetch_optional(db)
    .await?
    .map(|row| Value::Object(node_row(&row)));
    Ok(ok(&json!({ "run": run, "worktrees": worktrees, "workstream": workstream, "checkpoint": checkpoint, "events": events })))
}

async fn projection(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let workstream = load_workstream_view(&state.db, &id).await?;
    // The TypeScript route counted one `forWorkstream` page of at most 2000 events.
    let count: i64 = sqlx::query_scalar("select count(*) from (select 1 from events where workstream_id = $1 and seq > 0 limit 2000) page")
        .bind(&id)
        .fetch_one(&state.db)
        .await?;
    Ok(ok(&json!({ "workstream": workstream, "eventCount": count })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/debug/leases", get(leases))
        .route("/api/debug/runs/{id}", get(run))
        .route("/api/debug/projection/{id}", get(projection))
}
