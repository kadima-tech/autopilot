//! A workstream's linked change request, read live from its forge through the
//! plugin host. Port of `ChangeRequestSync.read`
//! (`apps/plugin-host/src/domain/change-sync.ts`): a changed reading is appended as
//! `change.observed` (which projects onto the workstream and reaches every
//! client) and every attempt is recorded in `repository_readings`.
//!
//! The poller is `integration::start_change_sync` when this server owns the
//! run lifecycle, and the TypeScript `ChangeRequestSync` otherwise. Closing a superseded change request
//! is `workstream_lifecycle.rs`'s, over [`linked_change_request`].

use anyhow::Result;
use autopilot_contracts::change_request::change_request_number;
use autopilot_contracts::js;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::node_row;
use crate::domain::providers::parse_repo_slug;
use crate::domain::repository_freshness::record_repository_reading;
use crate::domain::store::append_workstream;
use crate::domain::views::parse_stored_change;
use crate::plugin_host::{PluginHost, Provider};

/// Why a read has no change request, with the status the route answers.
#[derive(Debug, Clone)]
pub struct ChangeError {
    pub code: u16,
    pub error: String,
}

fn fail<T>(code: u16, error: impl Into<String>) -> Result<T, ChangeError> {
    Err(ChangeError { code, error: error.into() })
}

/// `{ slug, remoteUrl }`, as a forge reads a repository.
fn repo_ref(repo: &Map<String, Value>) -> Value {
    let remote_url = repo.get("remote_url").and_then(Value::as_str);
    let slug = parse_repo_slug(remote_url).map(Value::String).unwrap_or_else(|| repo.get("name").cloned().unwrap_or(Value::Null));
    json!({ "slug": slug, "remoteUrl": remote_url })
}

/// Two readings' field, `===` as JavaScript compares JSON: a missing field is `undefined`, not `null`.
fn same_field(left: &Map<String, Value>, right: &Map<String, Value>, key: &str) -> bool {
    match (left.get(key), right.get(key)) {
        (Some(Value::Number(a)), Some(Value::Number(b))) => a.as_f64() == b.as_f64(),
        (a, b) => a == b,
    }
}

/// `sameChangeRequest`: whether two readings describe the same state.
pub fn same_change_request(left: Option<&Map<String, Value>>, right: Option<&Map<String, Value>>) -> bool {
    let (Some(left), Some(right)) = (left, right) else { return left.is_none() && right.is_none() };
    let draft = |map: &Map<String, Value>| js::truthy(map.get("draft"));
    ["provider", "number", "url", "state", "merged", "mergeable", "mergeableState", "headBranch", "headSha", "baseSha", "mergeCommitSha"]
        .iter()
        .all(|key| same_field(left, right, key))
        && draft(left) == draft(right)
}

pub struct Linked {
    pub provider: String,
    pub repo: Value,
    pub number: i64,
}

/// `linkedChangeRequest`: the forge, repository and number, once the forge can answer for it.
pub async fn linked_change_request(db: &PgPool, host: &PluginHost, ws: &Map<String, Value>) -> Result<Result<Linked, ChangeError>> {
    if !js::truthy(ws.get("pr_url")) && ws.get("pr_number").is_none_or(Value::is_null) {
        return Ok(fail(404, "no change request linked"));
    }
    let repo = match ws.get("repo_id").filter(|id| js::truthy(Some(id))).and_then(Value::as_str) {
        Some(id) => sqlx::query("select * from repos where id = $1").bind(id).fetch_optional(db).await?.map(|row| node_row(&row)),
        None => None,
    };
    let Some(repo) = repo else { return Ok(fail(404, "unknown repository")) };
    let Some(number) = change_request_number(ws.get("pr_number").and_then(Value::as_f64), ws.get("pr_url").and_then(Value::as_str)) else {
        return Ok(fail(400, "The change request number is missing; re-open the change request."));
    };
    let explicit = match ws.get("pr_provider").filter(|value| !value.is_null()) {
        Some(value) => value.as_str(),
        None => repo.get("provider").and_then(Value::as_str),
    };
    let provider = host.provider_for_remote(repo.get("remote_url").and_then(Value::as_str), explicit);
    let status = match &provider {
        Provider::Local => json!({ "available": true, "capabilities": { "changeRequests": false } }),
        Provider::Forge(forge) => match host.forge_call(&forge.id, "detect", json!([])).await {
            Ok(status) => status,
            Err(error) => return Ok(fail(502, error.message)),
        },
    };
    let label = provider.label();
    if !js::truthy(status.get("available")) {
        let detail = js::to_string(status.get("detail")).unwrap_or_else(|| "undefined".into());
        return Ok(fail(400, format!("{label} is unavailable: {detail}")));
    }
    if !js::truthy(status.pointer("/capabilities/changeRequests")) {
        return Ok(fail(400, format!("{label} does not support change requests")));
    }
    Ok(Ok(Linked { provider: provider.id().to_string(), repo: repo_ref(&repo), number }))
}

/// `ChangeRequestSync.read`: read one linked change request and cache it for every view.
pub async fn read_change(db: &PgPool, host: &PluginHost, workstream_id: &str) -> Result<Result<Value, ChangeError>> {
    let Some(ws) = sqlx::query("select * from workstreams where id = $1").bind(workstream_id).fetch_optional(db).await?.map(|row| node_row(&row))
    else {
        return Ok(fail(404, "not found"));
    };
    let result = read_linked(db, host, &ws).await?;
    // Nothing linked is not a failed read: there is nothing to be fresh about.
    match &result {
        Ok(_) => record_repository_reading(db, workstream_id, "change_request", None).await?,
        Err(failure) if failure.code != 404 => record_repository_reading(db, workstream_id, "change_request", Some(&failure.error)).await?,
        Err(_) => {}
    }
    Ok(result)
}

async fn read_linked(db: &PgPool, host: &PluginHost, ws: &Map<String, Value>) -> Result<Result<Value, ChangeError>> {
    let linked = match linked_change_request(db, host, ws).await? {
        Ok(linked) => linked,
        Err(failure) => return Ok(Err(failure)),
    };
    let change = match host.forge_call(&linked.provider, "getChangeRequest", json!([linked.repo, linked.number])).await {
        Ok(change) => change,
        Err(error) => return Ok(fail(502, error.message)),
    };
    let stored = parse_stored_change(ws.get("pr_status").cloned());
    if !same_change_request(stored.as_ref(), change.as_object()) {
        let workstream_id = js::to_string(ws.get("id")).unwrap_or_default();
        let mut tx = db.begin().await?;
        append_workstream(&mut tx, &workstream_id, &[("change.observed", json!({ "status": change }))], "system").await?;
        tx.commit().await?;
    }
    Ok(Ok(change))
}
