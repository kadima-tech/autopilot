//! What a reference id in chat text names: the workstream, run, planning
//! action or note behind a `ws_…`, `run_…`, `paction_…` or `pnote_…` id, so
//! the native app shows a name instead of the id. The TypeScript module of the
//! same name (`apps/api/src/domain/references.ts`) answers the same way, for
//! when the TypeScript API runs alone (the Docker image does). Tasks are not
//! here: the app reads the whole board and names them from that.

use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;

/// The most ids one request may name.
pub const MAX_IDS: usize = 100;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub id: String,
    /// `workstream`, `run`, `action` or `note`.
    pub kind: &'static str,
    pub project_id: String,
    /// The workstream's or note's title; for a run, its workstream's.
    pub title: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    /// A run's place in its workstream, from 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<i64>,
    /// A planning action's input, which names what it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<Value>,
}

/// The distinct, non-empty ids of a comma-separated list, in order.
pub fn parse_ids(list: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in list.split(',').map(str::trim).filter(|id| !id.is_empty()) {
        if !ids.iter().any(|seen| seen == id) {
            ids.push(id.to_owned());
        }
    }
    ids
}

fn with_prefix(ids: &[String], prefix: &str) -> Vec<String> {
    ids.iter().filter(|id| id.starts_with(prefix)).cloned().collect()
}

/// The references among `ids` that exist, in the order asked. Ids that name
/// nothing, or a kind this does not name, are left out.
pub async fn resolve(db: &PgPool, ids: &[String]) -> sqlx::Result<Vec<Reference>> {
    let mut found: Vec<Reference> = Vec::new();

    let workstreams = with_prefix(ids, "ws_");
    if !workstreams.is_empty() {
        let rows: Vec<(String, String, String, String)> =
            sqlx::query_as("select id, project_id, title, status from workstreams where id = any($1)")
                .bind(&workstreams)
                .fetch_all(db)
                .await?;
        found.extend(rows.into_iter().map(|(id, project_id, title, status)| Reference {
            id,
            kind: "workstream",
            project_id,
            title,
            status,
            workstream_id: None,
            conversation_id: None,
            number: None,
            action: None,
        }));
    }

    let runs = with_prefix(ids, "run_");
    if !runs.is_empty() {
        let rows: Vec<(String, String, String, String, String, i64)> = sqlx::query_as(
            "select r.id, w.project_id, w.title, r.status, r.workstream_id,
                    (select count(*) from runs o
                      where o.workstream_id = r.workstream_id
                        and (o.created_at, o.id) <= (r.created_at, r.id)) as number
               from runs r join workstreams w on w.id = r.workstream_id
              where r.id = any($1)",
        )
        .bind(&runs)
        .fetch_all(db)
        .await?;
        found.extend(rows.into_iter().map(|(id, project_id, title, status, workstream_id, number)| Reference {
            id,
            kind: "run",
            project_id,
            title,
            status,
            workstream_id: Some(workstream_id),
            conversation_id: None,
            number: Some(number),
            action: None,
        }));
    }

    let actions = with_prefix(ids, "paction_");
    if !actions.is_empty() {
        let rows: Vec<(String, String, String, String, Value)> = sqlx::query_as(
            "select a.id, c.project_id, a.status, a.conversation_id, a.action
               from planning_actions a join planning_conversations c on c.id = a.conversation_id
              where a.id = any($1)",
        )
        .bind(&actions)
        .fetch_all(db)
        .await?;
        found.extend(rows.into_iter().map(|(id, project_id, status, conversation_id, action)| Reference {
            id,
            kind: "action",
            project_id,
            title: String::new(),
            status,
            workstream_id: None,
            conversation_id: Some(conversation_id),
            number: None,
            action: Some(action),
        }));
    }

    let notes = with_prefix(ids, "pnote_");
    if !notes.is_empty() {
        let rows: Vec<(String, String, String, String)> =
            sqlx::query_as("select id, project_id, title, status from project_notes where id = any($1)")
                .bind(&notes)
                .fetch_all(db)
                .await?;
        found.extend(rows.into_iter().map(|(id, project_id, title, status)| Reference {
            id,
            kind: "note",
            project_id,
            title,
            status,
            workstream_id: None,
            conversation_id: None,
            number: None,
            action: None,
        }));
    }

    found.sort_by_key(|reference| ids.iter().position(|id| *id == reference.id));
    Ok(found)
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_are_trimmed_deduplicated_and_kept_in_order() {
        assert_eq!(super::parse_ids(" ws_a,run_b,,ws_a , pnote_c"), ["ws_a", "run_b", "pnote_c"]);
        assert!(super::parse_ids("").is_empty());
    }
}
