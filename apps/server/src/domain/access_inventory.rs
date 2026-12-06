//! Settings › External access: every environment grant across projects, with
//! the identity request waiting on the user and the writes approved through
//! it. Port of `listAccessInventory` and `projectAccessInventory` (for the run
//! context snapshot) in `apps/plugin-host/src/domain/access-inventory.ts`.

use std::collections::HashMap;

use autopilot_contracts::access_grants::{AccessInventoryEntry, AccessInventoryWrite};
use autopilot_contracts::js;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso_opt, stored_object};
use crate::domain::access_grant_store::map_grant;

struct Approval {
    id: String,
    action: String,
    status: String,
    scope: Map<String, Value>,
    ticket_title: Option<String>,
    resolved_by: Option<String>,
    resolved_at: Option<String>,
}

fn scope_text(scope: &Map<String, Value>, key: &str) -> String {
    js::to_string(scope.get(key)).unwrap_or_default()
}

fn approval(row: &PgRow) -> sqlx::Result<Approval> {
    Ok(Approval {
        id: row.try_get("id")?,
        action: row.try_get("action")?,
        status: row.try_get::<Option<String>, _>("status")?.unwrap_or_default(),
        scope: stored_object(row.try_get("scope")?),
        ticket_title: row.try_get("ticket_title")?,
        resolved_by: row.try_get("resolved_by")?,
        resolved_at: iso_opt(row.try_get("resolved_at")?),
    })
}

pub async fn list_access_inventory(db: &PgPool) -> sqlx::Result<Vec<AccessInventoryEntry>> {
    inventory(db, None).await
}

/// `projectAccessInventory`: one project's grants, for what a run could reach.
pub async fn project_access_inventory(db: &PgPool, project_id: &str) -> sqlx::Result<Vec<AccessInventoryEntry>> {
    inventory(db, Some(project_id)).await
}

async fn inventory(db: &PgPool, project_id: Option<&str>) -> sqlx::Result<Vec<AccessInventoryEntry>> {
    let grants = sqlx::query(
        "select g.*, p.name as project_name from access_grants g
           left join projects p on p.id = g.project_id
          where $1::text is null or g.project_id = $1
          order by g.created_at desc, g.id asc",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let approvals = sqlx::query(
        "select a.*, w.title as ticket_title from approvals a
           left join workstreams w on w.id = a.workstream_id
          where a.action in ('access_identity', 'access_write')
          order by a.requested_at desc, a.id desc",
    )
    .fetch_all(db)
    .await?;
    let mut by_grant: HashMap<String, Vec<Approval>> = HashMap::new();
    for row in &approvals {
        let approval = approval(row)?;
        let grant_id = scope_text(&approval.scope, "grantId");
        if !grant_id.is_empty() {
            by_grant.entry(grant_id).or_default().push(approval);
        }
    }
    grants
        .iter()
        .map(|row| {
            let grant = map_grant(row)?;
            let mine = by_grant.get(&grant.id).map(Vec::as_slice).unwrap_or_default();
            let identity: Vec<&Approval> = mine.iter().filter(|approval| approval.action == "access_identity").collect();
            let pending = identity.iter().find(|approval| approval.status == "pending").copied();
            let latest = pending.or(identity.first().copied());
            let explanation = latest.map(|approval| js::trim(&scope_text(&approval.scope, "explanation")).to_string()).unwrap_or_default();
            let project_name: Option<String> = row.try_get("project_name")?;
            Ok(AccessInventoryEntry {
                project_name: project_name.unwrap_or_else(|| grant.project_id.clone()),
                read_scope: if explanation.is_empty() { grant.kind.clone() } else { explanation },
                source: latest.and_then(|approval| approval.ticket_title.clone()),
                pending_approval_id: pending.map(|approval| approval.id.clone()),
                writes: mine
                    .iter()
                    .filter(|approval| approval.action == "access_write" && approval.status == "approved")
                    .map(|approval| AccessInventoryWrite {
                        operation: scope_text(&approval.scope, "operation"),
                        target: scope_text(&approval.scope, "target"),
                        approved_by: approval.resolved_by.clone(),
                        approved_at: approval.resolved_at.clone(),
                    })
                    .collect(),
                grant,
            })
        })
        .collect()
}
