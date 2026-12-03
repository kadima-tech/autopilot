//! What the reviewer's Verify step (`workstream.verify`, still a TypeScript
//! command: it asks a worker to run the step and provisions the checkout)
//! leaves in Postgres for this server: what it is doing now
//! (`verify_activity`, as `VerifyActivity.view` read it) and its checkout
//! leases (`checkout_leases`, as `CheckoutLeases.authorizeGit` read them).
//! Port of those two readers of `apps/api/src/domain/checkout-provisioning.ts`,
//! which writes both rows.

use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::db::iso;
use crate::domain::git_http::{same_token, GitGrant};

/// `VerifyActivity.view`: the step in progress for a workstream, or idle.
pub async fn verify_activity_view(db: &PgPool, workstream_id: &str) -> sqlx::Result<Value> {
    let row = sqlx::query("select state, action, runtime_name, detail, since from verify_activity where workstream_id = $1")
        .bind(workstream_id)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { return Ok(json!({ "state": "idle" })) };
    let mut view = json!({ "state": row.try_get::<String, _>("state")? });
    for (key, column) in [("action", "action"), ("runtimeName", "runtime_name"), ("detail", "detail")] {
        if let Some(value) = row.try_get::<Option<String>, _>(column)? {
            view[key] = json!(value);
        }
    }
    view["since"] = json!(iso(row.try_get("since")?));
    Ok(view)
}

/// A ref no checkout lease can write: the grant refuses every push.
fn verify_push_ref(lease_id: &str) -> String {
    format!("refs/autopilot/verify/{lease_id}")
}

/// `CheckoutLeases.authorizeGit`: a read-only grant for a held, unexpired checkout lease's token.
pub async fn authorize_checkout_lease(db: &PgPool, token: &str, repo_id: &str) -> sqlx::Result<Option<GitGrant>> {
    let row = sqlx::query("select id, token, repo_id, read_refs, expires_at > now() as live from checkout_leases where token = $1")
        .bind(token)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { return Ok(None) };
    let stored: String = row.try_get("token")?;
    let live: Option<bool> = row.try_get("live")?;
    if !same_token(&stored, token) || row.try_get::<String, _>("repo_id")? != repo_id || live != Some(true) {
        return Ok(None);
    }
    let id: String = row.try_get("id")?;
    let read_refs: Vec<String> = row
        .try_get::<Value, _>("read_refs")?
        .as_array()
        .map(|refs| refs.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    Ok(Some(GitGrant {
        branch_ref: read_refs.first().cloned().unwrap_or_default(),
        read_refs,
        push_ref: verify_push_ref(&id),
        run_id: id,
        read_only: true,
    }))
}
