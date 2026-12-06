//! The computer the user acts from. Port of
//! `apps/plugin-host/src/domain/user-computer.ts`: "my computer" in an investigation
//! means the machine the app named with the user's last action, not the
//! computer the agent runs on. Both processes record it, under one setting.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::state::AppState;

/// The header the app names its computer in (`apps/native/shared/src/api.rs`).
pub const MACHINE_HEADER: &str = "x-autopilot-machine";
const KEY: &str = "client.user_machine";
/// An unchanged machine is written again at most this often.
const REFRESH: Duration = Duration::from_secs(60);

static LAST: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// `recordUserMachine`: remember the machine id the app sent with a command or a message.
pub async fn record_user_machine(db: &PgPool, value: Option<&str>) -> sqlx::Result<()> {
    let machine_id = autopilot_contracts::js::truncate(autopilot_contracts::js::trim(value.unwrap_or_default()), 200);
    if machine_id.is_empty() {
        return Ok(());
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.as_ref().is_some_and(|(id, at)| *id == machine_id && at.elapsed() < REFRESH) {
            return Ok(());
        }
        *last = Some((machine_id.clone(), Instant::now()));
    }
    sqlx::query(
        "insert into app_settings (key, value, updated_at) values ($1, $2::jsonb, now())
         on conflict (key) do update set value = excluded.value, updated_at = now()",
    )
    .bind(KEY)
    .bind(json!({ "machineId": machine_id }))
    .execute(db)
    .await?;
    Ok(())
}

/// `userMachine`: the machine id the user last acted from; empty when no app has said.
pub async fn user_machine(db: &PgPool) -> sqlx::Result<String> {
    let value: Option<Value> = sqlx::query_scalar("select value from app_settings where key = $1").bind(KEY).fetch_optional(db).await?;
    let value = value.map(|value| crate::db::stored_json(&value)).unwrap_or(Value::Null);
    Ok(value.get("machineId").and_then(Value::as_str).unwrap_or_default().to_string())
}

/// `userRuntime`: the approved runtime on the computer the user last acted from, as its id and name.
pub async fn user_runtime(db: &PgPool) -> sqlx::Result<Option<(String, String)>> {
    let machine_id = user_machine(db).await?;
    if machine_id.is_empty() {
        return Ok(None);
    }
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "select id, name from runtimes where machine_id = $1 and approval_state = 'approved' and removed_at is null
          order by last_seen desc nulls last limit 1",
    )
    .bind(&machine_id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(id, name)| (id.clone(), name.unwrap_or(id))))
}

/// The user's own actions say which computer they are on; agents and workers never do.
pub async fn remember(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let agent = ["/api/agent/", "/api/worker/", "/api/git/"].iter().any(|prefix| path.starts_with(prefix));
    if request.method() == axum::http::Method::POST && path.starts_with("/api/") && !agent {
        let machine = request.headers().get(MACHINE_HEADER).and_then(|value| value.to_str().ok()).map(str::to_string);
        if let Err(err) = record_user_machine(&state.db, machine.as_deref()).await {
            eprintln!("[server] could not record the user's computer: {err}");
        }
    }
    next.run(request).await
}
