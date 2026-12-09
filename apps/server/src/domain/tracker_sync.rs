//! What every native tracker's two-way sync shares (`domain/trackers.ts`
//! and the parts the Linear and GitHub syncs had in common): the ticket a
//! card mirrors written to `project_tasks`, the snapshot comparison that
//! decides between pushing and pulling, a connection's status, the per-project
//! and background passes, and a claim's answer.
//!
//! The rule for agent starts holds by construction: a sync only writes
//! `project_tasks` and never starts anything, so a status read from a tracker
//! moves a card but cannot start an agent. The board's own move is the only
//! start path.

use std::future::Future;

use anyhow::Result;
use autopilot_contracts::js;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::{node_row, stored_object};
use crate::domain::ids::new_id;

pub type Row = Map<String, Value>;

pub fn text(row: &Row, key: &str) -> String {
    js::to_string(row.get(key)).unwrap_or_default()
}

pub fn optional(row: &Row, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_string)
}

/// One row as JSON, or none.
pub async fn task_row(db: &PgPool, sql: &str, binds: &[&str]) -> Result<Option<Row>> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    Ok(query.fetch_optional(db).await?.as_ref().map(node_row))
}

/// The project's first enabled connection to `provider`: the one that owns its tickets.
pub async fn first_connection(db: &PgPool, provider: &str, project_id: &str) -> Result<Option<Row>> {
    task_row(db, "select * from project_integrations where project_id = $1 and provider = $2 and enabled = true order by created_at asc limit 1", &[project_id, provider]).await
}

/// The board values a sync agreed with the tracker (`SyncSnapshot.local`).
pub fn local_values(task: &Row) -> Value {
    json!({ "title": text(task, "title"), "objective": text(task, "objective"), "status": task.get("status").cloned().unwrap_or(Value::Null), "assigneeId": task.get("assignee_id").cloned().unwrap_or(Value::Null) })
}

const LOCAL_KEYS: [&str; 4] = ["title", "objective", "status", "assigneeId"];

fn same(a: &Value, b: &Value, keys: &[&str]) -> bool {
    a.is_object() && b.is_object() && keys.iter().all(|key| a.get(*key).unwrap_or(&Value::Null) == b.get(*key).unwrap_or(&Value::Null))
}

/// What one pass does with a card that already mirrors a ticket.
#[derive(Debug, PartialEq)]
pub enum Decision {
    Push,
    Pull,
    Unchanged,
}

/// Compare the card and the ticket with what the last pass agreed: a side
/// that changed wins; when both did, the connection's `conflict_policy`
/// decides (`local` by default: the person moving the card is the strongest
/// signal). Also whether it was a conflict.
pub fn decide(snapshot: &Map<String, Value>, local_now: &Value, remote_now: &Value, remote_keys: &[&str], conflict_policy: &str) -> (Decision, bool) {
    let local_changed = snapshot.get("local").is_some_and(|local| !same(local_now, local, &LOCAL_KEYS));
    let remote_changed = snapshot.get("remote").is_none_or(|remote| !same(remote_now, remote, remote_keys));
    let push = local_changed && (conflict_policy == "local" || !remote_changed);
    let decision = if push {
        Decision::Push
    } else if remote_changed {
        Decision::Pull
    } else {
        Decision::Unchanged
    };
    (decision, local_changed && remote_changed)
}

/// `{ provider, local, remote, lastOrigin, lastError: null }`.
pub fn next_snapshot(provider: &str, local: Value, remote: Value, origin: &str) -> Value {
    json!({ "provider": provider, "local": local, "remote": remote, "lastOrigin": origin, "lastError": null })
}

/// The fields a card keeps of the ticket it mirrors.
pub struct Ticket<'a> {
    pub provider: &'a str,
    pub id: &'a str,
    pub identifier: &'a str,
    pub number: i32,
    pub url: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub state_id: Option<&'a str>,
    pub state_name: Option<&'a str>,
    pub state_type: Option<&'a str>,
    /// `updatedAt || null`.
    pub updated_at: Option<&'a str>,
    /// (id, display name, email).
    pub assignee: Option<(&'a str, &'a str, Option<&'a str>)>,
}

impl Ticket<'_> {
    /// `{ provider, issueId, syncedAt }`, merged into the card's metadata on every write.
    pub fn metadata(&self) -> Value {
        json!({ "provider": self.provider, "issueId": self.id, "syncedAt": js::now_iso() })
    }

    /// The board values a pull leaves on the card.
    pub fn local(&self, status: &str) -> Value {
        json!({ "title": self.title, "objective": self.body, "status": status, "assigneeId": self.assignee.map(|(id, ..)| id) })
    }

    /// A new card for a ticket it imports, at the end of its column.
    pub async fn insert(&self, db: &PgPool, project_id: &str, status: &str, metadata: Value, snapshot: Value) -> Result<()> {
        sqlx::query(
            "insert into project_tasks
               (id, project_id, title, objective, status, sort_order,
                external_source, external_id, external_identifier, external_number, external_url,
                external_metadata, external_state_id, external_state_name, external_state_type,
                external_updated_at, assignee_id, assignee_name, assignee_email,
                sync_state, last_synced_at)
             values ($1, $2, $3, $4, $5,
                (select coalesce(max(sort_order), -1) + 1 from project_tasks where status = $5),
                $19, $6, $7, $8, $9, $10, $11, $12, $13, $14::timestamptz, $15, $16, $17, $18, now())",
        )
        .bind(new_id("ptask"))
        .bind(project_id)
        .bind(self.title)
        .bind(self.body)
        .bind(status)
        .bind(self.id)
        .bind(self.identifier)
        .bind(self.number)
        .bind(self.url)
        .bind(metadata)
        .bind(self.state_id)
        .bind(self.state_name)
        .bind(self.state_type)
        .bind(self.updated_at)
        .bind(self.assignee.map(|(id, ..)| id))
        .bind(self.assignee.map(|(_, name, _)| name))
        .bind(self.assignee.and_then(|(.., email)| email))
        .bind(snapshot)
        .bind(self.provider)
        .execute(db)
        .await?;
        Ok(())
    }

    /// The ticket's values onto the card, only over the row the sync compared:
    /// a card moved meanwhile keeps its move (`unchangedLocalGuard`).
    pub async fn pull(&self, db: &PgPool, task: &Row, status: &str, snapshot: Value) -> Result<()> {
        sqlx::query(
            "update project_tasks
                set title = $2, objective = $3, status = $4,
                    external_identifier = $5, external_number = $6, external_url = $7,
                    external_state_id = $8, external_state_name = $9, external_state_type = $10,
                    external_updated_at = $11::timestamptz,
                    assignee_id = $12, assignee_name = $13, assignee_email = $14,
                    external_metadata = coalesce(external_metadata, '{}'::jsonb) || $15,
                    sync_state = $16, last_synced_at = now(), updated_at = now()
              where id = $1
                and title is not distinct from $17 and objective is not distinct from $18
                and status = $19 and assignee_id is not distinct from $20",
        )
        .bind(text(task, "id"))
        .bind(self.title)
        .bind(self.body)
        .bind(status)
        .bind(self.identifier)
        .bind(self.number)
        .bind(self.url)
        .bind(self.state_id)
        .bind(self.state_name)
        .bind(self.state_type)
        .bind(self.updated_at)
        .bind(self.assignee.map(|(id, ..)| id))
        .bind(self.assignee.map(|(_, name, _)| name))
        .bind(self.assignee.and_then(|(.., email)| email))
        .bind(self.metadata())
        .bind(snapshot)
        .bind(optional(task, "title"))
        .bind(optional(task, "objective"))
        .bind(text(task, "status"))
        .bind(optional(task, "assignee_id"))
        .execute(db)
        .await?;
        Ok(())
    }

    /// What the tracker answered for a card the sync wrote to it; `linked`
    /// gives a card with no ticket yet this one.
    pub async fn record(&self, db: &PgPool, task_id: &str, snapshot: Value, linked: bool) -> Result<()> {
        let link = if linked { "external_source = $12, external_id = $11," } else { "" };
        let sql = format!(
            "update project_tasks
                set {link} external_identifier = $2, external_number = $3, external_url = $4,
                    external_state_id = $5, external_state_name = $6, external_state_type = $7,
                    external_updated_at = $8::timestamptz,
                    external_metadata = coalesce(external_metadata, '{{}}'::jsonb) || $9,
                    sync_state = $10, last_synced_at = now(), updated_at = now()
              where id = $1"
        );
        let mut query = sqlx::query(&sql)
            .bind(task_id)
            .bind(self.identifier)
            .bind(self.number)
            .bind(self.url)
            .bind(self.state_id)
            .bind(self.state_name)
            .bind(self.state_type)
            .bind(self.updated_at)
            .bind(self.metadata())
            .bind(snapshot);
        if linked {
            query = query.bind(self.id).bind(self.provider);
        }
        query.execute(db).await?;
        Ok(())
    }

    /// The agreed values did not change; the ticket's number, URL and state still follow the tracker.
    pub async fn refresh(&self, db: &PgPool, task_id: &str) -> Result<()> {
        sqlx::query(
            "update project_tasks
                set external_identifier = $2, external_number = $3, external_url = $4,
                    external_state_id = $5, external_state_name = $6, external_state_type = $7,
                    external_updated_at = $8::timestamptz, last_synced_at = now()
              where id = $1",
        )
        .bind(task_id)
        .bind(self.identifier)
        .bind(self.number)
        .bind(self.url)
        .bind(self.state_id)
        .bind(self.state_name)
        .bind(self.state_type)
        .bind(self.updated_at)
        .execute(db)
        .await?;
        Ok(())
    }
}

/// A card's sync error, kept on its snapshot.
pub async fn record_sync_error(db: &PgPool, task_id: &str, message: &str) -> Result<()> {
    sqlx::query("update project_tasks set sync_state = coalesce(sync_state, '{}'::jsonb) || jsonb_build_object('lastError', $2::text), updated_at = now() where id = $1")
        .bind(task_id)
        .bind(message)
        .execute(db)
        .await?;
    Ok(())
}

/// `markIntegrationStatus`: a connection's status merged over what it had,
/// then its view published again.
pub async fn set_status(db: &PgPool, provider: &str, integration_id: &str, status: Value, synced: bool) -> Result<()> {
    let synced = if synced { ", last_synced_at = now()" } else { "" };
    sqlx::query(&format!("update project_integrations set status = coalesce(status, '{{}}'::jsonb) || $2::jsonb{synced}, updated_at = now() where id = $1"))
        .bind(integration_id)
        .bind(status)
        .execute(db)
        .await?;
    crate::domain::project_integrations::publish_native_views(db, &json!({ "id": integration_id }), &[provider.to_string()]).await
}

/// The summary of one connection's pass.
#[derive(Default)]
pub struct Summary {
    pub imported: u32,
    pub updated_from_remote: u32,
    pub pushed_to_remote: u32,
    pub created_in_remote: u32,
    pub claimed: u32,
    /// Tickets that are never cards (GitHub's pull requests, excluded labels); `None` for a tracker without any.
    pub skipped: Option<u32>,
    pub unchanged: u32,
    pub conflicts: u32,
    pub errors: Vec<String>,
}

impl Summary {
    pub fn json(&self, provider: &str, integration_id: &str, project_id: &str) -> Value {
        let mut summary = json!({
            "integrationId": integration_id,
            "projectId": project_id,
            "provider": provider,
            "imported": self.imported,
            "updatedFromRemote": self.updated_from_remote,
            "pushedToRemote": self.pushed_to_remote,
            "createdInRemote": self.created_in_remote,
            "claimed": self.claimed,
        });
        if let Some(skipped) = self.skipped {
            summary["skipped"] = json!(skipped);
        }
        summary["unchanged"] = json!(self.unchanged);
        summary["conflicts"] = json!(self.conflicts);
        summary["errors"] = json!(self.errors);
        summary["started"] = json!(0);
        summary
    }

    /// The counts the connection's status keeps.
    pub fn stats(&self) -> Value {
        let mut stats = json!({
            "imported": self.imported,
            "updatedFromRemote": self.updated_from_remote,
            "pushedToRemote": self.pushed_to_remote,
            "createdInRemote": self.created_in_remote,
        });
        if let Some(skipped) = self.skipped {
            stats["skipped"] = json!(skipped);
        }
        stats["unchanged"] = json!(self.unchanged);
        stats["conflicts"] = json!(self.conflicts);
        stats["errors"] = json!(self.errors.len());
        stats
    }
}

/// Why a connection's pass failed: the message its status shows, and whether
/// only a reconnect can fix it.
pub struct Failure {
    pub message: String,
    pub needs_reauth: bool,
}

async fn integration_failed(db: &PgPool, provider: &str, integration_id: &str, failure: &Failure) -> Result<()> {
    let mut status = json!({ "state": "error", "message": failure.message });
    if failure.needs_reauth {
        status["auth"] = json!("needs_reauth");
        status["authMessage"] = json!(failure.message);
    }
    set_status(db, provider, integration_id, status, false).await
}

/// `sync<Provider>Project`: every enabled connection of a project (or the one
/// named); one broken connection never stops another.
pub async fn sync_project<'a, F, Fut>(db: &'a PgPool, provider: &str, project_id: &'a str, integration_id: Option<&str>, sync: F, failure: fn(&anyhow::Error) -> Failure) -> Result<Value>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Value>> + 'a,
{
    let ids: Vec<String> = match integration_id {
        Some(id) => sqlx::query_scalar("select id from project_integrations where id = $1 and project_id = $2 and provider = $3").bind(id).bind(project_id).bind(provider).fetch_all(db).await?,
        None => {
            sqlx::query_scalar("select id from project_integrations where project_id = $1 and provider = $2 and enabled = true order by created_at asc")
                .bind(project_id)
                .bind(provider)
                .fetch_all(db)
                .await?
        }
    };
    let (mut integrations, mut errors) = (Vec::new(), Vec::new());
    for id in ids {
        match sync(id.clone()).await {
            Ok(summary) => integrations.push(summary),
            Err(err) => {
                let failed = failure(&err);
                integration_failed(db, provider, &id, &failed).await?;
                errors.push(failed.message);
            }
        }
    }
    Ok(json!({ "projectId": project_id, "integrations": integrations, "errors": errors }))
}

/// `syncAll<Provider>Integrations`: every enabled connection, for the background tick.
pub async fn sync_all<F, Fut>(db: &PgPool, provider: &str, sync: F, failure: fn(&anyhow::Error) -> Failure) -> Result<Value>
where
    F: Fn(String, String) -> Fut,
    Fut: Future<Output = Result<Value>>,
{
    let rows: Vec<(String, String)> = sqlx::query_as("select id, project_id from project_integrations where provider = $1 and enabled = true order by created_at asc").bind(provider).fetch_all(db).await?;
    let mut projects: Vec<String> = Vec::new();
    let (mut integrations, mut errors) = (0, Vec::new());
    for (id, project_id) in rows {
        match sync(id.clone(), project_id.clone()).await {
            Ok(_) => {
                if !projects.contains(&project_id) {
                    projects.push(project_id);
                }
                integrations += 1;
            }
            Err(err) => {
                let failed = failure(&err);
                integration_failed(db, provider, &id, &failed).await?;
                errors.push(failed.message);
            }
        }
    }
    Ok(json!({ "projects": projects.len(), "integrations": integrations, "errors": errors }))
}

/// A claim's answer (`ClaimResult`).
pub fn claim_result(ok: bool, claimed: bool, required: bool, assignee: Option<Value>, integration_id: Option<&str>, error: Option<String>) -> Value {
    json!({ "ok": ok, "claimed": claimed, "required": required, "assignee": assignee, "integrationId": integration_id, "error": error })
}

/// After a claim: the card's assignee, with the snapshot agreeing only the
/// assignee with the tracker. The rest of the snapshot stays as last synced,
/// so the move that led to the claim still reads as a local change and is
/// pushed on the next sync instead of pulled back.
pub async fn record_claim(db: &PgPool, provider: &str, task: &Row, assignee: (&str, &str, Option<&str>), remote_assignee: &str, remote_fallback: Value) -> Result<()> {
    let mut snapshot = stored_object(task.get("sync_state").cloned());
    let mut local = match snapshot.get("local") {
        Some(Value::Object(local)) => local.clone(),
        _ => local_values(task).as_object().cloned().unwrap_or_default(),
    };
    local.insert("assigneeId".into(), json!(assignee.0));
    let mut remote = match snapshot.get("remote") {
        Some(Value::Object(remote)) => remote.clone(),
        _ => remote_fallback.as_object().cloned().unwrap_or_default(),
    };
    remote.insert("assigneeId".into(), json!(remote_assignee));
    snapshot.insert("provider".into(), json!(provider));
    snapshot.insert("local".into(), Value::Object(local));
    snapshot.insert("remote".into(), Value::Object(remote));
    snapshot.insert("lastOrigin".into(), json!("local"));
    snapshot.insert("lastError".into(), Value::Null);
    sqlx::query(
        "update project_tasks
            set assignee_id = $2, assignee_name = $3, assignee_email = $4,
                external_metadata = coalesce(external_metadata, '{}'::jsonb) || $5,
                sync_state = $6, last_synced_at = now(), updated_at = now()
          where id = $1",
    )
    .bind(text(task, "id"))
    .bind(assignee.0)
    .bind(assignee.1)
    .bind(assignee.2)
    .bind(json!({ "provider": provider, "claimedAt": js::now_iso() }))
    .bind(Value::Object(snapshot))
    .execute(db)
    .await?;
    Ok(())
}
