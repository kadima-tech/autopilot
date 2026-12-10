//! Durable project memory: search, detail, the index state, the candidate
//! inbox, the context a run was given, sharing, corrections and index
//! rebuilds, a run's candidate proposals, and the selection a run starts
//! with and its immutable injection (`selectForTask`,
//! `getOrCreateInjection`). Port of `MemoryService` in
//! `apps/api/src/domain/memory.ts`.
//!
//! Still in the TypeScript API: assessing (the PM's write), which uses the
//! same content filter and search-vector SQL from
//! `autopilot_contracts::memory_content`.

use anyhow::{bail, Result};
use autopilot_contracts::js;
use autopilot_contracts::memory::{
    estimate_memory_tokens, memory_citation, memory_limits, memory_selection_limits, render_memory_selection, MemoryAudience,
    MemorySelection, MemoryStatusFilter, MemoryAuthor, MEMORY_MAX_QUERY_TERMS, MEMORY_QUERY_STOP_WORDS, MemoryCandidate, MemoryDetail, MemoryEmbeddingState,
    MemoryEmbeddingStatus, MemoryIndexState, MemoryIndexStatus, MemoryItem, MemoryQuery, MemorySearchResponse,
    MemorySearchState, MemoryShareView, MemorySourceRef, MemoryVersion,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use autopilot_contracts::memory::{MemoryCandidateInput, MemoryCorrection};
use autopilot_contracts::memory_content::{sanitize_memory_statement, MEMORY_SEARCH_VECTOR_SQL};

use crate::db::{iso, iso_opt};
use crate::domain::chat::planning_surface;
use crate::domain::ids::new_id;
use crate::domain::store::append_chat;
use crate::stream;

/// A project sees its own memories and those shared with it, never another
/// profile's, even through a share.
const VISIBILITY: &str = "(m.project_id = $1 or exists (
  select 1 from memory_shares s where s.memory_id = m.id and s.to_project_id = $1
)) and m.owner_profile_id = (select p.owner_profile_id from projects p where p.id = $1)";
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
    if !crate::domain::projects::exists(db, project_id).await? {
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

/// A worker's candidate learning, proposed with its run token. Not a durable
/// memory write. `MemoryCandidate` and whether the same claim was already
/// proposed by this run.
pub async fn propose_candidate(db: &PgPool, token: &str, input: &MemoryCandidateInput) -> Result<(MemoryCandidate, bool)> {
    // `r.*` shadows the lease's columns: `id` is the run's, as in the TypeScript query.
    let lease = sqlx::query(
        "select l.run_id, l.status as lease_status, r.*, w.project_id, w.project_task_id
           from leases l
           join runs r on r.id = l.run_id
           join workstreams w on w.id = r.workstream_id
          where l.tool_token = $1 and l.status = 'active' and l.expires_at > now()
          order by l.created_at desc limit 1",
    )
    .bind(token)
    .fetch_optional(db)
    .await?;
    let Some(lease) = lease.map(|row| crate::db::node_row(&row)) else { bail!("This run token is invalid or expired") };
    if !matches!(lease.get("status").and_then(Value::as_str), Some("leased" | "running")) {
        bail!("The run has already finished; it cannot propose a learning");
    }
    let field = |key: &str| js::to_string(lease.get(key)).unwrap_or_default();
    let (run_id, project_id) = (field("id"), field("project_id"));
    if crate::domain::tools::lease_has_pinned_tools(db, &run_id).await? {
        if let Some(error) = crate::domain::tools::check_tool_access(db, &run_id, &project_id, "engineering", "memory.propose").await? {
            bail!(error);
        }
    }
    let clean = sanitize_memory_statement(Some(&json!(input.statement)), None, Some(&json!(input.evidence)), Some(&json!(input.tags)))?;
    let total: i64 = sqlx::query_scalar("select count(*) from memory_candidates where run_id=$1").bind(&run_id).fetch_one(db).await?;
    if total >= 5 {
        bail!("A run can propose at most 5 candidate learnings");
    }
    let hash = crate::domain::attachments::digest(clean.statement.to_lowercase().as_bytes());
    let id = new_id("memcand");
    let author = js::to_string(lease.get("adapter")).unwrap_or_else(|| "worker".into());
    sqlx::query(
        "insert into memory_candidates(id,project_id,session_kind,session_id,task_id,run_id,author_kind,author_id,statement,evidence,tags,content_hash)
         values($1,$2,'worker_run',$3,$4,$3,'worker',$5,$6,$7,$8::jsonb,$9) on conflict (session_kind,session_id,content_hash) do nothing",
    )
    .bind(&id)
    .bind(&project_id)
    .bind(&run_id)
    .bind(lease.get("project_task_id").and_then(Value::as_str))
    .bind(&author)
    .bind(&clean.statement)
    .bind(&clean.evidence)
    .bind(json!(clean.tags))
    .bind(&hash)
    .execute(db)
    .await?;
    let row = sqlx::query("select * from memory_candidates where session_kind='worker_run' and session_id=$1 and content_hash=$2")
        .bind(&run_id)
        .bind(&hash)
        .fetch_one(db)
        .await?;
    let candidate = candidate_from_row(&row);
    let duplicate = candidate.id != id;
    Ok((candidate, duplicate))
}

/// Make a memory visible to another project. Only its owner can share it.
pub async fn share(db: &PgPool, project_id: &str, memory_id: &str, target_project_id: &str) -> Result<MemoryDetail> {
    assert_project(db, project_id).await?;
    assert_project(db, target_project_id).await?;
    if project_id == target_project_id {
        bail!("A memory is already visible to its project");
    }
    let same_profile: bool = sqlx::query_scalar(
        "select (select owner_profile_id from projects where id=$1) = (select owner_profile_id from projects where id=$2)",
    )
    .bind(project_id)
    .bind(target_project_id)
    .fetch_one(db)
    .await?;
    if !same_profile {
        bail!("Unknown project");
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

/// Note a change to a memory in the conversation whose turn created it, and
/// tell open clients that conversation changed. Nothing when the memory has no
/// source turn, or the turn is not a planning conversation's.
async fn append_memory_event(db: &PgPool, memory: &MemoryDetail, kind: &str, extra: Map<String, Value>) -> Result<()> {
    let Some(session_id) = memory.item.source.as_ref().map(|source| source.id.clone()) else { return Ok(()) };
    let conversation: Option<Option<String>> =
        sqlx::query_scalar("select conversation_id from chat_turns where id=$1").bind(&session_id).fetch_optional(db).await?;
    let Some(conversation_id) = conversation.flatten().filter(|id| !id.is_empty()) else { return Ok(()) };
    let conversation_kind: Option<String> = sqlx::query_scalar("select kind from planning_conversations where id=$1")
        .bind(&conversation_id)
        .fetch_optional(db)
        .await?;
    let mut payload = Map::new();
    payload.insert("memory".into(), serde_json::to_value(memory)?);
    payload.extend(extra);
    let mut tx = db.begin().await?;
    let surface = planning_surface(conversation_kind.as_deref());
    append_chat(&mut tx, surface, &conversation_id, Some(&session_id), kind, &payload, "local-user").await?;
    stream::publish_planning(&mut tx, &memory.item.owner_project_id, &conversation_id).await?;
    tx.commit().await?;
    Ok(())
}

/// Correct a memory the project owns: a new revision with its reason kept in
/// the version history, the content filter applied again, and an optional
/// retirement. `expected_revision` refuses a correction made against a
/// version someone else has since changed.
pub async fn correct(db: &PgPool, project_id: &str, memory_id: &str, input: &MemoryCorrection) -> Result<MemoryDetail> {
    const ACTOR: &str = "local-user";
    assert_project(db, project_id).await?;
    let row = sqlx::query("select * from memories where id=$1 and project_id=$2")
        .bind(memory_id)
        .bind(project_id)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { bail!("Memory not found in this project") };
    let current_revision = i64::from(row.get::<i32, _>("revision"));
    if current_revision != input.expected_revision {
        bail!("This memory changed since you opened it. Refresh and review the current version before correcting it.");
    }
    let previous_statement = text(&row, "statement").unwrap_or_default();
    let statement = input.statement.clone().unwrap_or_else(|| previous_statement.clone());
    let title = input.title.clone().unwrap_or_else(|| text(&row, "title").unwrap_or_default());
    let tags = match &input.tags {
        Some(tags) => json!(tags),
        None => json!(strings(row.get("tags"))),
    };
    let clean = sanitize_memory_statement(Some(&json!(statement)), Some(&json!(title)), None, Some(&tags))?;
    let importance = input.importance.unwrap_or_else(|| i64::from(row.get::<i32, _>("importance")));
    let status = if input.retire { "retired".to_string() } else { text(&row, "status").unwrap_or_default() };
    let revision = current_revision + 1;

    let mut tx = db.begin().await?;
    let updated: Option<String> = sqlx::query_scalar(&format!(
        "update memories set title=$2, statement=$3, tags=$4::jsonb, importance=$5, status=$6, revision=$7,
                retired_at=case when $6 = 'retired' then now() else retired_at end,
                retired_by=case when $6 = 'retired' then $8 else retired_by end,
                updated_at=now(), search_vector={MEMORY_SEARCH_VECTOR_SQL}
          where id=$1 and revision=$9
          returning id"
    ))
    .bind(memory_id)
    .bind(&clean.title)
    .bind(&clean.statement)
    .bind(json!(clean.tags))
    .bind(importance as i32)
    .bind(&status)
    .bind(revision as i32)
    .bind(ACTOR)
    .bind(input.expected_revision as i32)
    .fetch_optional(&mut *tx)
    .await?;
    if updated.is_none() {
        bail!("This memory changed while it was being corrected. Refresh and review the current version.");
    }
    sqlx::query(
        "insert into memory_versions(id,memory_id,project_id,revision,title,statement,tags,importance,status,correction_reason,corrected_by)
         values($1,$2,$3,$4,$5,$6,$7::jsonb,$8,$9,$10,$11)",
    )
    .bind(new_id("memver"))
    .bind(memory_id)
    .bind(project_id)
    .bind(revision as i32)
    .bind(&clean.title)
    .bind(&clean.statement)
    .bind(json!(clean.tags))
    .bind(importance as i32)
    .bind(&status)
    .bind(&input.reason)
    .bind(ACTOR)
    .execute(&mut *tx)
    .await?;
    if input.retire {
        sqlx::query("update memories set superseded_by_id = null where id=$1 and status='retired'")
            .bind(memory_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;

    let detail = get(db, project_id, memory_id).await?;
    let extra = json!({ "kind": "corrected", "previousStatement": previous_statement, "reason": input.reason });
    append_memory_event(db, &detail, "memory.corrected", extra.as_object().cloned().unwrap_or_default()).await?;
    Ok(detail)
}

/// Rewrite every search vector of a project's memories and mark the index ready.
pub async fn rebuild_now(db: &PgPool, project_id: &str) -> Result<MemoryIndexState> {
    assert_project(db, project_id).await?;
    sqlx::query(&format!("update memories set search_vector={MEMORY_SEARCH_VECTOR_SQL} where project_id=$1"))
        .bind(project_id)
        .execute(db)
        .await?;
    sqlx::query(
        "insert into memory_index_state(project_id,status,indexed_at,error) values($1,'ready',now(),null)
         on conflict (project_id) do update set status='ready', indexed_at=now(), error=null, updated_at=now()",
    )
    .bind(project_id)
    .execute(db)
    .await?;
    Ok(ensure_index_state(db, project_id).await?)
}

/// Start rebuilding a project's index in the background. The answer is the
/// state as it starts (`building`); a failure is recorded as `unavailable`
/// with its error. One rebuild per project runs at a time.
pub async fn start_rebuild(db: &PgPool, rebuilding: &Arc<Mutex<HashSet<String>>>, project_id: &str) -> Result<MemoryIndexState> {
    assert_project(db, project_id).await?;
    ensure_index_state(db, project_id).await?;
    sqlx::query("update memory_index_state set status='building', error=null, updated_at=now() where project_id=$1")
        .bind(project_id)
        .execute(db)
        .await?;
    // Read before the rebuild starts, so the answer is always `building`.
    let state = ensure_index_state(db, project_id).await?;
    let started = rebuilding.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(project_id.to_string());
    if started {
        let (db, rebuilding, project_id) = (db.clone(), rebuilding.clone(), project_id.to_string());
        crate::profile_scope::spawn(async move {
            if let Err(err) = rebuild_now(&db, &project_id).await {
                let _ = sqlx::query(
                    "update memory_index_state set status='unavailable', error=$2, updated_at=now() where project_id=$1",
                )
                .bind(&project_id)
                .bind(format!("{err:#}"))
                .execute(&db)
                .await;
            }
            rebuilding.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&project_id);
        });
    }
    Ok(state)
}

/// `selectForTask`: the bounded memory note a PM turn or worker run starts
/// with. A query with nothing distinguishing selects nothing.
pub async fn select_for_task(db: &PgPool, project_id: &str, query: &str, audience: MemoryAudience) -> Result<MemorySelection> {
    let limits = memory_selection_limits(audience).clone();
    let query = js::truncate(query, 400);
    let found: Vec<MemoryItem> = if query_terms(&query).is_empty() {
        Vec::new()
    } else {
        let search_query = MemoryQuery {
            query: Some(query.clone()),
            tag: None,
            author: None,
            status: Some(MemoryStatusFilter::Active),
            limit: Some(memory_limits().search.max_results as i64),
            offset: None,
        };
        search(db, project_id, &search_query).await?.items
    };
    let clip = |text: &str, units: usize| format!("{}…", js::slice(text, 0, units).trim_end_matches(js::is_whitespace));
    let mut items: Vec<MemoryItem> = Vec::new();
    let mut note = render_memory_selection(&[], audience, None, None);
    for item in &found {
        if items.len() >= limits.max_items {
            break;
        }
        let mut candidate = item.clone();
        if js::length(&candidate.statement) > limits.max_item_chars {
            candidate.statement = clip(&candidate.statement, limits.max_item_chars.saturating_sub(1));
        }
        let mut trial = items.clone();
        trial.push(candidate.clone());
        let next = render_memory_selection(&trial, audience, None, None);
        if js::length(&next) > limits.max_chars || estimate_memory_tokens(&next) > limits.max_tokens {
            continue;
        }
        items.push(candidate);
        note = next;
    }
    if items.is_empty() {
        if let Some(first) = found.first() {
            // A single oversized memory must not silently empty the selection.
            let mut clipped = first.clone();
            clipped.statement = clip(&first.statement, limits.max_item_chars.min(limits.max_chars.saturating_sub(160)));
            let next = render_memory_selection(std::slice::from_ref(&clipped), audience, None, None);
            if js::length(&next) <= limits.max_chars && estimate_memory_tokens(&next) <= limits.max_tokens {
                items.push(clipped);
                note = next;
            }
        }
    }
    Ok(MemorySelection {
        memory_ids: items.iter().map(|item| item.id.clone()).collect(),
        items,
        query,
        token_estimate: estimate_memory_tokens(&note) as i64,
        char_count: js::length(&note) as i64,
        limits,
        note,
    })
}

/// The subject one injection belongs to and the selection it records.
pub struct InjectionInput<'a> {
    pub project_id: &'a str,
    pub subject_kind: &'a str,
    pub subject_id: &'a str,
    pub surface: &'a str,
    pub query: &'a str,
    pub selection: &'a MemorySelection,
}

/// `injection`: the selection a PM turn or worker run started with, as stored.
pub async fn injection(db: &PgPool, subject_kind: &str, subject_id: &str) -> sqlx::Result<Option<Value>> {
    let snapshot: Option<Value> = sqlx::query_scalar("select snapshot from memory_injections where subject_kind=$1 and subject_id=$2")
        .bind(subject_kind)
        .bind(subject_id)
        .fetch_optional(db)
        .await?;
    Ok(snapshot.map(parsed).and_then(|snapshot| snapshot.get("selection").filter(|selection| js::truthy(Some(selection))).cloned()))
}

/// `getOrCreateInjection`: the one immutable injection for a subject, so a
/// re-leased run keeps the note it started with. Answers the stored selection as JSON.
pub async fn get_or_create_injection(db: &PgPool, input: &InjectionInput<'_>) -> Result<Value> {
    if let Some(existing) = injection(db, input.subject_kind, input.subject_id).await? {
        return Ok(existing);
    }
    let selection = serde_json::to_value(input.selection)?;
    sqlx::query(
        "insert into memory_injections(id,project_id,subject_kind,subject_id,surface,query,memory_ids,snapshot,token_estimate)
         values($1,$2,$3,$4,$5,$6,$7::jsonb,$8::jsonb,$9)
         on conflict (subject_kind,subject_id) do nothing",
    )
    .bind(new_id("meminj"))
    .bind(input.project_id)
    .bind(input.subject_kind)
    .bind(input.subject_id)
    .bind(input.surface)
    .bind(input.query)
    .bind(json!(input.selection.memory_ids))
    .bind(json!({ "selection": selection }))
    .bind(input.selection.token_estimate as i32)
    .execute(db)
    .await?;
    Ok(injection(db, input.subject_kind, input.subject_id).await?.unwrap_or(selection))
}
/// One PM session's assessment, as `MemoryService.assess` answers it.
pub struct Assessed {
    pub assessment_id: String,
    pub memories: Vec<MemoryItem>,
    pub duplicate: bool,
}

async fn session_memories(db: &PgPool, project_id: &str, session_id: &str) -> sqlx::Result<Vec<MemoryItem>> {
    let rows = sqlx::query(&format!("select m.*, {SHARED_COLUMNS} from memories m where m.source_session_id=$2 and m.project_id=$1 order by m.created_at asc"))
        .bind(project_id)
        .bind(session_id)
        .fetch_all(db)
        .await?;
    Ok(rows.iter().map(|row| memory_item(row, project_id)).collect())
}

/// The only durable memory write: a PM session's learnings, once per session
/// (the unique assessment row makes a retry idempotent). Port of `MemoryService.assess`.
pub async fn assess(db: &PgPool, project_id: &str, session_id: &str, session_surface: &str, assessed_by: &str, input: &autopilot_contracts::memory::MemoryAssess) -> Result<Assessed> {
    assert_project(db, project_id).await?;
    let mut sanitized = Vec::new();
    for (index, learning) in input.learnings.iter().enumerate() {
        let clean = sanitize_memory_statement(Some(&json!(learning.statement)), Some(&json!(learning.title)), None, Some(&json!(learning.tags)))
            .map_err(|err| anyhow::anyhow!("Learning {} was not stored: {}", index + 1, err.0))?;
        sanitized.push((clean, learning));
    }
    let existing: Option<String> = sqlx::query_scalar("select id from memory_assessments where project_id=$1 and session_surface=$2 and session_id=$3")
        .bind(project_id)
        .bind(session_surface)
        .bind(session_id)
        .fetch_optional(db)
        .await?;
    if let Some(existing) = existing {
        return Ok(Assessed { assessment_id: existing, memories: session_memories(db, project_id, session_id).await?, duplicate: true });
    }
    let assessment_id = new_id("memassess");
    let mut decisions = Vec::new();
    let mut accepted: Vec<String> = input.candidate_ids.clone();
    let mut tx = db.begin().await?;
    let inserted: Option<String> = sqlx::query_scalar(
        "insert into memory_assessments(id,project_id,session_surface,session_id,assessed_by,summary,decisions) values($1,$2,$3,$4,$5,$6,'[]'::jsonb) on conflict do nothing returning id",
    )
    .bind(&assessment_id)
    .bind(project_id)
    .bind(session_surface)
    .bind(session_id)
    .bind(assessed_by)
    .bind(&input.summary)
    .fetch_optional(&mut *tx)
    .await?;
    if inserted.is_some() {
        for (clean, learning) in &sanitized {
            let supersedes = learning.supersedes_id.as_deref();
            if let Some(old) = supersedes {
                let live: Option<String> = sqlx::query_scalar("select id from memories where id=$1 and project_id=$2 and status='active'")
                    .bind(old)
                    .bind(project_id)
                    .fetch_optional(&mut *tx)
                    .await?;
                if live.is_none() {
                    bail!("The memory to supersede ({old}) is not an active memory in this project.");
                }
            }
            let id = new_id("mem");
            sqlx::query(
                "insert into memories(id,project_id,title,statement,tags,importance,status,revision,supersedes_id,source_session_surface,source_session_id,source_ref,author_kind,author_id,assessed_by,assessed_at,search_vector)
                 values($1,$2,$3,$4,$5::jsonb,$6,'active',1,$7,$8,$9,$10,'pm','pm',$11,now(),to_tsvector('english',$3 || ' ' || $4 || ' ' || $5::text))",
            )
            .bind(&id)
            .bind(project_id)
            .bind(&clean.title)
            .bind(&clean.statement)
            .bind(json!(clean.tags))
            .bind(learning.importance as i32)
            .bind(supersedes)
            .bind(session_surface)
            .bind(session_id)
            .bind(&learning.source_ref)
            .bind(assessed_by)
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "insert into memory_versions(id,memory_id,project_id,revision,title,statement,tags,importance,status,correction_reason,corrected_by)
                 values($1,$2,$3,1,$4,$5,$6::jsonb,$7,'active','',$8)",
            )
            .bind(new_id("memver"))
            .bind(&id)
            .bind(project_id)
            .bind(&clean.title)
            .bind(&clean.statement)
            .bind(json!(clean.tags))
            .bind(learning.importance as i32)
            .bind(assessed_by)
            .execute(&mut *tx)
            .await?;
            if let Some(old) = supersedes {
                sqlx::query("update memories set status='superseded', superseded_by_id=$2, revision=revision+1, updated_at=now() where id=$1")
                    .bind(old)
                    .bind(&id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "insert into memory_versions(id,memory_id,project_id,revision,title,statement,tags,importance,status,correction_reason,corrected_by)
                     select $1, id, project_id, revision, title, statement, tags, importance, 'superseded', $2, $3 from memories where id=$4",
                )
                .bind(new_id("memver"))
                .bind(format!("Superseded by {id}"))
                .bind(assessed_by)
                .bind(old)
                .execute(&mut *tx)
                .await?;
            }
            if let Some(candidate) = &learning.candidate_id {
                if !accepted.contains(candidate) {
                    accepted.push(candidate.clone());
                }
            }
            decisions.push(json!({ "memoryId": id, "supersedesId": supersedes, "candidateId": learning.candidate_id, "statement": clean.statement }));
        }
        for candidate in &accepted {
            let pending: Option<String> = sqlx::query_scalar("select id from memory_candidates where id=$1 and project_id=$2 and status='pending'")
                .bind(candidate)
                .bind(project_id)
                .fetch_optional(&mut *tx)
                .await?;
            if pending.is_none() {
                continue;
            }
            let linked = sanitized.iter().find(|(_, learning)| learning.candidate_id.as_ref() == Some(candidate)).map(|(clean, _)| clean.statement.clone());
            let memory: Option<String> = match linked {
                Some(statement) => sqlx::query_scalar("select id from memories where source_session_id=$1 and statement=$2 order by created_at desc limit 1")
                    .bind(session_id)
                    .bind(statement)
                    .fetch_optional(&mut *tx)
                    .await?,
                None => None,
            };
            sqlx::query("update memory_candidates set status='accepted', memory_id=$2, assessed_by=$3, assessed_at=now() where id=$1")
                .bind(candidate)
                .bind(memory)
                .bind(assessed_by)
                .execute(&mut *tx)
                .await?;
        }
        for candidate in &input.rejected_candidate_ids {
            sqlx::query("update memory_candidates set status='rejected', assessed_by=$2, assessed_at=now() where id=$1 and project_id=$3 and status='pending'")
                .bind(candidate)
                .bind(assessed_by)
                .bind(project_id)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("update memory_assessments set decisions=$2::jsonb where id=$1").bind(&assessment_id).bind(Value::Array(decisions)).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    let stored: Option<String> = sqlx::query_scalar("select id from memory_assessments where id=$1").bind(&assessment_id).fetch_optional(db).await?;
    if stored.is_none() {
        let raced: Option<String> = sqlx::query_scalar("select id from memory_assessments where project_id=$1 and session_surface=$2 and session_id=$3")
            .bind(project_id)
            .bind(session_surface)
            .bind(session_id)
            .fetch_optional(db)
            .await?;
        return Ok(Assessed { assessment_id: raced.unwrap_or_default(), memories: Vec::new(), duplicate: true });
    }
    let memories = session_memories(db, project_id, session_id).await?;
    for memory in &memories {
        announce_created(db, memory, session_id).await?;
    }
    Ok(Assessed { assessment_id, memories, duplicate: false })
}

/// `appendMemoryEvent(…, "memory.created")` for a memory a PM turn wrote.
async fn announce_created(db: &PgPool, memory: &MemoryItem, session_id: &str) -> Result<()> {
    let conversation: Option<Option<String>> = sqlx::query_scalar("select conversation_id from chat_turns where id=$1").bind(session_id).fetch_optional(db).await?;
    let Some(conversation_id) = conversation.flatten().filter(|id| !id.is_empty()) else { return Ok(()) };
    let kind: Option<String> = sqlx::query_scalar("select kind from planning_conversations where id=$1").bind(&conversation_id).fetch_optional(db).await?;
    let mut payload = Map::new();
    payload.insert("memory".into(), serde_json::to_value(memory)?);
    let mut tx = db.begin().await?;
    append_chat(&mut tx, planning_surface(kind.as_deref()), &conversation_id, Some(session_id), "memory.created", &payload, "local-user").await?;
    stream::publish_planning(&mut tx, &memory.owner_project_id, &conversation_id).await?;
    tx.commit().await?;
    Ok(())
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
