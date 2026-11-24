//! Durable project memory: search, detail, the index state, the candidate
//! inbox, the context a run was given, and sharing. Port of the reading half
//! of `MemoryService` in `apps/api/src/domain/memory.ts`.
//!
//! Still in the TypeScript API: assessing (the PM's write), corrections and
//! index rebuilds, which write the search vector and broadcast on the event
//! bus, and a run's candidate proposals, which authenticate a lease.

use anyhow::{bail, Result};
use autopilot_contracts::js;
use autopilot_contracts::memory::{
    memory_citation, memory_limits, MemoryAuthor, MEMORY_MAX_QUERY_TERMS, MEMORY_QUERY_STOP_WORDS, MemoryCandidate, MemoryDetail, MemoryEmbeddingState,
    MemoryEmbeddingStatus, MemoryIndexState, MemoryIndexStatus, MemoryItem, MemoryQuery, MemorySearchResponse,
    MemorySearchState, MemoryShareView, MemorySourceRef, MemoryVersion,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso, iso_opt};
use crate::domain::ids::new_id;

const VISIBILITY: &str = "(m.project_id = $1 or exists (
  select 1 from memory_shares s where s.memory_id = m.id and s.to_project_id = $1
))";
const SHARED_COLUMNS: &str = "exists (
  select 1 from memory_shares s where s.memory_id = m.id and s.to_project_id = $1
) as is_shared";
const EMBEDDING_REASON: &str = "No embedding model is configured in this install; search uses the local keyword index.";

/// A JSON value, or one a row stored as its text.
fn parsed(value: Value) -> Value {
    match value {
        Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::Object(Default::default())),
        other => other,
    }
}

fn strings(value: Value) -> Vec<String> {
    match parsed(value) {
        Value::Array(items) => items.iter().map(|item| js::to_string(Some(item)).unwrap_or_default()).collect(),
        _ => Vec::new(),
    }
}

fn wire<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_value(json!(text)).ok()
}

fn text(row: &PgRow, column: &str) -> Option<String> {
    row.get::<Option<String>, _>(column)
}

/// The one mapping from a joined row to the API shape, as `targetProjectId` sees it.
fn memory_item(row: &PgRow, target_project_id: &str) -> MemoryItem {
    let owner: String = row.get("project_id");
    let shared = owner != target_project_id;
    let mut item = MemoryItem {
        id: row.get("id"),
        project_id: target_project_id.to_string(),
        owner_project_id: owner.clone(),
        title: text(row, "title").unwrap_or_default(),
        statement: text(row, "statement").unwrap_or_default(),
        tags: strings(row.get("tags")),
        importance: i64::from(row.get::<i32, _>("importance")),
        status: wire(&text(row, "status").unwrap_or_else(|| "active".into())).unwrap_or(autopilot_contracts::memory::MemoryStatus::Active),
        revision: i64::from(row.get::<i32, _>("revision")),
        supersedes_id: text(row, "supersedes_id"),
        superseded_by_id: text(row, "superseded_by_id"),
        source: text(row, "source_session_id")
            .map(|id| MemorySourceRef { surface: text(row, "source_session_surface").unwrap_or_default(), id }),
        author: MemoryAuthor {
            kind: wire(&text(row, "author_kind").unwrap_or_else(|| "pm".into()))
                .unwrap_or(autopilot_contracts::memory::MemoryAuthorKind::Pm),
            id: text(row, "author_id").unwrap_or_else(|| "pm".into()),
        },
        assessed_by: text(row, "assessed_by").unwrap_or_else(|| "pm".into()),
        assessed_at: iso(row.get("assessed_at")),
        created_at: iso(row.get("created_at")),
        updated_at: iso(row.get("updated_at")),
        retired_at: iso_opt(row.get("retired_at")),
        retired_by: text(row, "retired_by"),
        shared,
        shared_from_project_id: shared.then_some(owner),
        citation: String::new(),
        score: None,
        reasons: None,
    };
    item.citation = memory_citation(&item);
    item
}

fn version_from_row(row: &PgRow) -> MemoryVersion {
    MemoryVersion {
        id: row.get("id"),
        memory_id: row.get("memory_id"),
        project_id: row.get("project_id"),
        revision: i64::from(row.get::<i32, _>("revision")),
        title: text(row, "title").unwrap_or_default(),
        statement: text(row, "statement").unwrap_or_default(),
        tags: strings(row.get("tags")),
        importance: i64::from(row.get::<i32, _>("importance")),
        status: wire(&text(row, "status").unwrap_or_else(|| "active".into())).unwrap_or(autopilot_contracts::memory::MemoryStatus::Active),
        correction_reason: text(row, "correction_reason").unwrap_or_default(),
        corrected_by: text(row, "corrected_by").unwrap_or_else(|| "local-user".into()),
        created_at: iso(row.get("created_at")),
    }
}

fn candidate_from_row(row: &PgRow) -> MemoryCandidate {
    MemoryCandidate {
        id: row.get("id"),
        project_id: row.get("project_id"),
        session_kind: row.get("session_kind"),
        session_id: row.get("session_id"),
        task_id: text(row, "task_id"),
        run_id: text(row, "run_id"),
        author: MemoryAuthor {
            kind: wire(&text(row, "author_kind").unwrap_or_else(|| "worker".into()))
                .unwrap_or(autopilot_contracts::memory::MemoryAuthorKind::Worker),
            id: row.get("author_id"),
        },
        statement: text(row, "statement").unwrap_or_default(),
        evidence: text(row, "evidence").unwrap_or_default(),
        tags: strings(row.get("tags")),
        status: wire(&text(row, "status").unwrap_or_else(|| "pending".into()))
            .unwrap_or(autopilot_contracts::memory::MemoryCandidateStatus::Pending),
        memory_id: text(row, "memory_id"),
        assessed_by: text(row, "assessed_by"),
        assessed_at: iso_opt(row.get("assessed_at")),
        created_at: iso(row.get("created_at")),
    }
}

/// The distinguishing words of a query: lower case, longer than two
/// characters, no stop words, at most `MEMORY_MAX_QUERY_TERMS`, in order.
fn query_terms(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for term in query.to_lowercase().split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit()) {
        if term.len() > 2 && !MEMORY_QUERY_STOP_WORDS.contains(&term) && !terms.iter().any(|seen| seen == term) {
            terms.push(term.to_string());
        }
    }
    terms.truncate(MEMORY_MAX_QUERY_TERMS);
    terms
}

/// The full-text query. Any distinguishing word may match (OR): a whole user
/// message or a ticket objective is the query for recall, and ANDing every
/// word of it would only recall a claim that repeats the message. Ranking
/// puts the memories that match the most words first.
fn full_text_query(text: &str) -> String {
    let terms = query_terms(text);
    if terms.is_empty() { text.to_string() } else { terms.join(" or ") }
}

/// Whether the project can see any memory at all, in any status.
async fn has_any_memory(db: &PgPool, project_id: &str) -> sqlx::Result<bool> {
    let found: Option<i32> = sqlx::query_scalar(&format!("select 1 from memories m where {VISIBILITY} limit 1"))
        .bind(project_id)
        .fetch_optional(db)
        .await?;
    Ok(found.is_some())
}

fn age_days(iso: &str) -> f64 {
    match DateTime::parse_from_rfc3339(iso) {
        Ok(at) => (0.0f64).max((Utc::now().timestamp_millis() - at.timestamp_millis()) as f64 / 86_400_000.0),
        Err(_) => 365.0,
    }
}

async fn assert_project(db: &PgPool, project_id: &str) -> Result<()> {
    let found: Option<String> =
        sqlx::query_scalar("select id from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    if found.is_none() {
        bail!("Project not found");
    }
    Ok(())
}

async fn ensure_index_state(db: &PgPool, project_id: &str) -> sqlx::Result<MemoryIndexState> {
    sqlx::query("insert into memory_index_state(project_id,status) values($1,'ready') on conflict (project_id) do nothing")
        .bind(project_id)
        .execute(db)
        .await?;
    let row = sqlx::query("select * from memory_index_state where project_id=$1").bind(project_id).fetch_optional(db).await?;
    let pending: i32 =
        sqlx::query_scalar("select count(*)::int from memories where project_id=$1 and search_vector is null")
            .bind(project_id)
            .fetch_one(db)
            .await?;
    let stored = row.as_ref().and_then(|row| text(row, "status")).unwrap_or_else(|| "ready".into());
    let mut status = wire(&stored).unwrap_or(MemoryIndexStatus::Ready);
    if pending > 0 && status != MemoryIndexStatus::Unavailable {
        status = MemoryIndexStatus::Building;
    }
    Ok(MemoryIndexState {
        status,
        indexed_at: row.as_ref().and_then(|row| iso_opt(row.get("indexed_at"))),
        pending: i64::from(pending),
        error: row.as_ref().and_then(|row| text(row, "error")),
        embedding: MemoryEmbeddingState { status: MemoryEmbeddingStatus::Unavailable, reason: EMBEDDING_REASON.into() },
    })
}

pub async fn index_state(db: &PgPool, project_id: &str) -> Result<MemoryIndexState> {
    assert_project(db, project_id).await?;
    Ok(ensure_index_state(db, project_id).await?)
}

pub async fn search(db: &PgPool, project_id: &str, query: &MemoryQuery) -> Result<MemorySearchResponse> {
    assert_project(db, project_id).await?;
    let limits = &memory_limits().search;
    let text_query = js::truncate(js::trim(query.query.as_deref().unwrap_or("")), 400);
    let status = query.status.as_ref().map_or_else(|| "active".to_string(), |status| status.as_str().to_string());
    let tag = js::trim(query.tag.as_deref().unwrap_or("")).to_lowercase();
    let author = js::trim(query.author.as_deref().unwrap_or("")).to_string();
    let limit = query.limit.unwrap_or(limits.default_results as i64).clamp(1, limits.max_results as i64);
    let offset = query.offset.unwrap_or(0).max(0);
    let like = format!("%{}%", text_query.replace(['%', '_', '\\'], " "));

    let mut conditions = vec![
        VISIBILITY.to_string(),
        "($3 = 'all' or m.status = $3)".to_string(),
        "($4 = '' or m.tags ? $4)".to_string(),
        "($5 = '' or m.author_id = $5)".to_string(),
    ];
    let mut binds: Vec<String> = vec![project_id.into(), full_text_query(&text_query), status, tag.clone(), author];
    if !text_query.is_empty() {
        binds.push(like);
        let like_param = format!("${}", binds.len());
        conditions.push(format!(
            "((m.search_vector @@ websearch_to_tsquery('english', $2))
              or m.title ilike {like_param} or m.statement ilike {like_param} or m.tags::text ilike {like_param})"
        ));
    }
    let filter = conditions.join(" and ");
    let order = if text_query.is_empty() {
        "m.importance desc, m.updated_at desc"
    } else {
        "lexical_rank desc, m.importance desc, m.updated_at desc"
    };
    // The rank is read as Postgres writes it in text: Node parses that text,
    // and reading the float4 itself would widen 0.1 to 0.10000000149….
    let sql = format!(
        "with q as (select websearch_to_tsquery('english', $2) as tsq)
         select m.*, {SHARED_COLUMNS},
                case when $2 = '' then 0 else ts_rank_cd(m.search_vector, q.tsq) end as lexical_rank,
                (case when $2 = '' then 0 else ts_rank_cd(m.search_vector, q.tsq) end)::text as lexical_rank_text
           from memories m cross join q
          where {filter}
          order by {order}
          limit ${} offset ${}",
        binds.len() + 1,
        binds.len() + 2
    );
    let mut rows_query = sqlx::query(&sql);
    for bind in &binds {
        rows_query = rows_query.bind(bind);
    }
    let rows = rows_query.bind(limit).bind(offset).fetch_all(db).await?;
    let count_sql = format!(
        "with q as (select websearch_to_tsquery('english', $2) as tsq)
         select count(*)::int from memories m cross join q where {filter}"
    );
    let mut count_query = sqlx::query_scalar::<_, i32>(&count_sql);
    for bind in &binds {
        count_query = count_query.bind(bind);
    }
    let total = i64::from(count_query.fetch_one(db).await?);

    let terms = query_terms(&text_query);
    let items = rows
        .iter()
        .map(|row| {
            let mut item = memory_item(row, project_id);
            let rank = text(row, "lexical_rank_text").and_then(|rank| rank.parse::<f64>().ok()).unwrap_or(0.0);
            let lexical = rank / (rank + 0.5);
            let importance = ((item.importance as f64 - 1.0) / 4.0).clamp(0.0, 1.0);
            let age = age_days(&item.updated_at);
            let recency = 1.0 / (1.0 + age / 45.0);
            let title_match = !text_query.is_empty() && item.title.to_lowercase().contains(&text_query.to_lowercase());
            let tag_match = !tag.is_empty() && item.tags.contains(&tag);
            let score = (0.62 * lexical
                + 0.16 * importance
                + 0.12 * recency
                + 0.07 * f64::from(u8::from(tag_match))
                + 0.03 * f64::from(u8::from(title_match)))
            .clamp(0.0, 1.2);
            let mut reasons = Vec::new();
            if rank > 0.0 {
                let named = if terms.is_empty() { text_query.clone() } else { terms.join(", ") };
                reasons.push(format!("Text: {named}"));
            }
            if title_match {
                reasons.push("Title match".to_string());
            }
            if tag_match {
                reasons.push(format!("Tag: {tag}"));
            }
            if item.importance >= 4 {
                reasons.push("High importance".to_string());
            }
            if age < 14.0 {
                reasons.push("Recent".to_string());
            }
            if let (true, Some(from)) = (item.shared, &item.shared_from_project_id) {
                reasons.push(format!("Shared from {from}"));
            }
            if let Some(supersedes) = &item.supersedes_id {
                reasons.push(format!("Supersedes {supersedes}"));
            }
            if reasons.is_empty() {
                reasons.push("Project memory".to_string());
            }
            item.score = Some((score * 1000.0).round() / 1000.0);
            item.reasons = Some(reasons);
            item
        })
        .collect();
    let state = if total > 0 {
        MemorySearchState::Ok
    } else if has_any_memory(db, project_id).await? {
        MemorySearchState::NoMatch
    } else {
        MemorySearchState::Empty
    };
    Ok(MemorySearchResponse {
        query: text_query,
        items,
        total,
        limit,
        offset,
        state,
        index: ensure_index_state(db, project_id).await?,
    })
}

pub async fn get(db: &PgPool, project_id: &str, memory_id: &str) -> Result<MemoryDetail> {
    assert_project(db, project_id).await?;
    let row = sqlx::query(&format!("select m.*, {SHARED_COLUMNS} from memories m where m.id = $2 and {VISIBILITY}"))
        .bind(project_id)
        .bind(memory_id)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { bail!("Memory not found") };
    let versions = sqlx::query("select * from memory_versions where memory_id=$1 order by revision desc")
        .bind(memory_id)
        .fetch_all(db)
        .await?;
    let shares = sqlx::query("select * from memory_shares where memory_id=$1 order by created_at asc")
        .bind(memory_id)
        .fetch_all(db)
        .await?;
    Ok(MemoryDetail {
        item: memory_item(&row, project_id),
        versions: versions.iter().map(version_from_row).collect(),
        shares: shares
            .iter()
            .map(|share| MemoryShareView {
                id: share.get("id"),
                memory_id: share.get("memory_id"),
                from_project_id: share.get("from_project_id"),
                to_project_id: share.get("to_project_id"),
                shared_by: share.get("shared_by"),
                created_at: iso(share.get("created_at")),
            })
            .collect(),
    })
}

/// A run's memory context as it was injected. `selection` is the stored
/// snapshot's, passed through as written (absent when the snapshot has none).
fn worker_context(row: &PgRow) -> Value {
    let mut context = json!({
        "runId": row.get::<String, _>("run_id"),
        "workstreamId": row.get::<String, _>("workstream_id"),
        "projectId": row.get::<String, _>("project_id"),
        "taskId": text(row, "task_id"),
        "createdAt": iso(row.get("created_at")),
    });
    if let Some(selection) = parsed(row.get("snapshot")).get("selection").cloned() {
        context["selection"] = selection;
    }
    context
}

const INJECTIONS: &str = "select i.*, r.workstream_id, r.id as run_id, r.task_id
         from memory_injections i
         join runs r on r.id = i.subject_id and i.subject_kind = 'worker_run'";

pub async fn worker_context_for_workstream(db: &PgPool, workstream_id: &str) -> sqlx::Result<Option<Value>> {
    let row = sqlx::query(&format!("{INJECTIONS} where r.workstream_id = $1 order by i.created_at desc limit 1"))
        .bind(workstream_id)
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().map(worker_context))
}

pub async fn list_worker_contexts(db: &PgPool, project_id: &str, limit: i64) -> Result<Vec<Value>> {
    assert_project(db, project_id).await?;
    let rows = sqlx::query(&format!("{INJECTIONS} where i.project_id = $1 order by i.created_at desc limit $2"))
        .bind(project_id)
        .bind(limit.clamp(1, 20))
        .fetch_all(db)
        .await?;
    Ok(rows.iter().map(worker_context).collect())
}

pub async fn list_candidates(db: &PgPool, project_id: &str, status: &str, limit: i64) -> Result<Vec<MemoryCandidate>> {
    assert_project(db, project_id).await?;
    let rows = sqlx::query(
        "select * from memory_candidates where project_id=$1 and ($2 = 'all' or status=$2) order by created_at desc limit $3",
    )
    .bind(project_id)
    .bind(status)
    .bind(limit.clamp(1, 50))
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(candidate_from_row).collect())
}

/// Make a memory visible to another project. Only its owner can share it.
pub async fn share(db: &PgPool, project_id: &str, memory_id: &str, target_project_id: &str) -> Result<MemoryDetail> {
    assert_project(db, project_id).await?;
    assert_project(db, target_project_id).await?;
    if project_id == target_project_id {
        bail!("A memory is already visible to its project");
    }
    let owned: Option<String> = sqlx::query_scalar("select id from memories where id=$1 and project_id=$2")
        .bind(memory_id)
        .bind(project_id)
        .fetch_optional(db)
        .await?;
    if owned.is_none() {
        bail!("Only the project that owns a memory can share it");
    }
    sqlx::query(
        "insert into memory_shares(id,memory_id,from_project_id,to_project_id,shared_by)
         values($1,$2,$3,$4,$5) on conflict (memory_id,to_project_id) do nothing",
    )
    .bind(new_id("memshare"))
    .bind(memory_id)
    .bind(project_id)
    .bind(target_project_id)
    .bind("local-user")
    .execute(db)
    .await?;
    get(db, project_id, memory_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_terms_drop_short_and_stop_words() {
        assert_eq!(query_terms("How the Billing-API retries, retries and fails"), vec!["billing", "api", "retries", "fails"]);
        assert_eq!(query_terms("please, thanks, okay"), Vec::<String>::new(), "chat filler is not a search term");
        let many: Vec<String> = (0..30).map(|n| format!("word{n}")).collect();
        assert_eq!(query_terms(&many.join(" ")).len(), MEMORY_MAX_QUERY_TERMS);
    }

    #[test]
    fn full_text_queries_or_the_distinguishing_words() {
        assert_eq!(full_text_query("Please check how billing retries work"), "check or billing or retries or work");
        assert_eq!(full_text_query("the and"), "the and", "with no distinguishing word the text is searched as written");
    }

    #[test]
    fn an_unreadable_date_is_a_year_old() {
        assert_eq!(age_days("not a date"), 365.0);
        assert!(age_days(&iso(Utc::now())) < 0.001);
    }
}
