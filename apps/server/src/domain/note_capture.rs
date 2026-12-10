//! The global capture tray: capturing a note (`note.capture`), routing it in
//! the background to a project's notes, resolving (`note.capture.resolve`),
//! retrying (`note.capture.retry`) and acknowledging (`note.capture.ack`)
//! one, and the reads. Port of `NoteCaptureService` in
//! `apps/plugin-host/src/domain/note-capture.ts`. A capture's state is its row, so
//! the routing a stopped control plane left pending resumes at boot.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use autopilot_contracts::domain::{NoteCaptureStatus, NoteCaptureView, NoteRouteCandidate, NoteRoutingBasis, NoteRoutingInfo, MAX_PROJECT_NOTE_BODY, MAX_PROJECT_NOTE_TITLE};
use autopilot_contracts::js;
use autopilot_contracts::note_text::{project_note_excerpt, project_note_title};
use autopilot_contracts::schema::{js_to_number, json_number};
use autopilot_contracts::stream::note_capture_pointer;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::{iso, iso_opt};
use crate::domain::ids::new_id;
use crate::domain::note_routing::{load_route_projects, route_note};
use crate::domain::project_notes::{self, known};
use crate::stream;

/// The tray never reads an unbounded log.
pub const MAX_NOTE_CAPTURES: i64 = 30;

const CAPTURE_SELECT: &str = "select c.id, c.title, c.body, c.status, c.project_id, p.name as project_name, c.project_note_id,
       c.route_basis, c.route_confidence::text as route_confidence, c.route_shorthand, c.candidates, c.reason, c.error,
       c.created_at, c.updated_at, c.filed_at, c.acknowledged_at
  from note_captures c
  left join projects p on p.id = c.project_id";

/// How a destination was chosen, from the stored columns a capture and a note share.
pub fn routing_info(basis: Option<&str>, confidence: Option<&str>, shorthand: Option<String>) -> Option<NoteRoutingInfo> {
    known::<NoteRoutingBasis>(basis).map(|basis| NoteRoutingInfo {
        basis,
        confidence: confidence.and_then(|text| text.parse().ok()).unwrap_or(0.0),
        shorthand,
    })
}

/// The stored candidates, leniently: rows without a project are dropped.
fn candidates(value: Option<Value>) -> Vec<NoteRouteCandidate> {
    let parsed = match value {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::Null),
        Some(other) => other,
        None => Value::Null,
    };
    let Value::Array(items) = parsed else { return Vec::new() };
    items
        .iter()
        .filter_map(Value::as_object)
        .map(|item| {
            let field = |camel: &str, snake: &str| item.get(camel).filter(|v| !v.is_null()).or_else(|| item.get(snake)).filter(|v| !v.is_null());
            NoteRouteCandidate {
                project_id: js::to_string(field("projectId", "project_id")).unwrap_or_default(),
                project_name: js::to_string(field("projectName", "project_name")).unwrap_or_default(),
                score: field("score", "score").map_or(0.0, |score| js_to_number(Some(score))),
                reason: js::to_string(field("reason", "reason")).unwrap_or_default(),
            }
        })
        .filter(|candidate| !candidate.project_id.is_empty())
        .collect()
}

fn view(row: &PgRow) -> sqlx::Result<NoteCaptureView> {
    let body: String = row.try_get("body")?;
    let status: String = row.try_get("status")?;
    let basis: Option<String> = row.try_get("route_basis")?;
    let confidence: Option<String> = row.try_get("route_confidence")?;
    Ok(NoteCaptureView {
        id: row.try_get("id")?,
        title: row.try_get("title")?,
        excerpt: project_note_excerpt(&body, None),
        body,
        status: known(Some(&status)).unwrap_or(NoteCaptureStatus::Pending),
        project_id: row.try_get("project_id")?,
        project_name: row.try_get("project_name")?,
        project_note_id: row.try_get("project_note_id")?,
        routing: routing_info(basis.as_deref(), confidence.as_deref(), row.try_get("route_shorthand")?),
        candidates: candidates(row.try_get("candidates")?),
        reason: row.try_get("reason")?,
        error: row.try_get("error")?,
        created_at: iso(row.try_get("created_at")?),
        updated_at: iso(row.try_get("updated_at")?),
        filed_at: iso_opt(row.try_get("filed_at")?),
        acknowledged_at: iso_opt(row.try_get("acknowledged_at")?),
    })
}

/// The most recent captures, newest first.
/// `owner`'s captures, newest first.
pub async fn list(db: &PgPool, owner: &str) -> sqlx::Result<Vec<NoteCaptureView>> {
    sqlx::query(&format!("{CAPTURE_SELECT} where c.owner_profile_id = $2 order by c.created_at desc, c.id asc limit $1"))
        .bind(MAX_NOTE_CAPTURES)
        .bind(owner)
        .fetch_all(db)
        .await?
        .iter()
        .map(view)
        .collect()
}

pub async fn get(db: &PgPool, id: &str) -> sqlx::Result<Option<NoteCaptureView>> {
    sqlx::query(&format!("{CAPTURE_SELECT} where c.id = $1")).bind(id).fetch_optional(db).await?.as_ref().map(view).transpose()
}

/// `note.capture.ack`: the tray stops calling attention to a capture.
pub async fn acknowledge(db: &PgPool, id: &str) -> sqlx::Result<Option<NoteCaptureView>> {
    sqlx::query("update note_captures set acknowledged_at = now(), updated_at = now() where id = $1").bind(id).execute(db).await?;
    get(db, id).await
}

/// Where a capture goes, and why (`NoteRouteDecision` with its status and basis).
struct Decision {
    basis: &'static str,
    confidence: f64,
    shorthand: Option<String>,
    reason: String,
    candidates: Value,
}

fn candidates_json(candidates: &[NoteRouteCandidate]) -> Value {
    Value::Array(
        candidates
            .iter()
            .map(|candidate| json!({ "projectId": candidate.project_id, "projectName": candidate.project_name, "score": json_number(candidate.score), "reason": candidate.reason }))
            .collect(),
    )
}

/// Announce a capture's view to open clients, in the transaction that changed it.
async fn announce(tx: &mut PgConnection, id: &str) -> sqlx::Result<()> {
    stream::publish(tx, &note_capture_pointer(id)).await
}

/// `{ ok: true, capture }`, what the capture commands answer with.
fn captured(capture: NoteCaptureView) -> anyhow::Result<Value> {
    Ok(json!({ "ok": true, "capture": serde_json::to_value(capture)? }))
}

/// `note.capture`: accept a note now and route it in the background.
pub async fn capture(db: &PgPool, title: &str, body: &str, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let title = js::trim(title);
    if title.is_empty() && js::trim(body).is_empty() {
        return Ok(Err("Write a note first.".into()));
    }
    if js::length(title) > MAX_PROJECT_NOTE_TITLE {
        return Ok(Err(format!("A note title can be at most {MAX_PROJECT_NOTE_TITLE} characters.")));
    }
    if js::length(body) > MAX_PROJECT_NOTE_BODY {
        return Ok(Err(format!("A note body can be at most {MAX_PROJECT_NOTE_BODY} characters.")));
    }
    let id = new_id("ncap");
    let mut tx = db.begin().await?;
    sqlx::query("insert into note_captures (id, title, body, status, created_by, owner_profile_id) values ($1,$2,$3,'pending',$4,$5)")
        .bind(&id)
        .bind(title)
        .bind(body)
        .bind(actor_id)
        .bind(crate::profile_scope::current())
        .execute(&mut *tx)
        .await?;
    announce(&mut tx, &id).await?;
    tx.commit().await?;
    let Some(capture) = get(db, &id).await? else { return Ok(Err("The note was accepted but could not be read back.".into())) };
    schedule(db, &id);
    Ok(Ok(captured(capture)?))
}

/// The captures being routed in this process; a second request for one is dropped.
static ROUTING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

fn schedule(db: &PgPool, id: &str) {
    let (db, id) = (db.clone(), id.to_string());
    crate::profile_scope::spawn(async move { process(&db, &id).await });
}

/// Route every capture a stopped control plane left pending.
pub async fn recover(db: &PgPool) -> sqlx::Result<usize> {
    let pending: Vec<String> = sqlx::query_scalar("select id from note_captures where status = 'pending' order by created_at asc").fetch_all(db).await?;
    for id in &pending {
        schedule(db, id);
    }
    Ok(pending.len())
}

/// Route one pending capture. Safe to run twice, here or in another process: filing wins.
async fn process(db: &PgPool, id: &str) {
    if !ROUTING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id.to_string()) {
        return;
    }
    if let Err(err) = route(db, id).await {
        let failed = async {
            let message = format!("The note could not be routed: {err:#}");
            let mut tx = db.begin().await?;
            sqlx::query("update note_captures set status = 'failed', error = $2, reason = $2, updated_at = now() where id = $1 and status = 'pending'")
                .bind(id)
                .bind(&message)
                .execute(&mut *tx)
                .await?;
            announce(&mut tx, id).await?;
            tx.commit().await
        };
        if let Err(err) = failed.await {
            eprintln!("[server] could not record that note capture {id} failed to route: {err}");
        }
    }
    ROUTING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(id);
}

async fn route(db: &PgPool, id: &str) -> anyhow::Result<()> {
    let status: Option<(String, String, String)> =
        sqlx::query_as("select status, body, owner_profile_id from note_captures where id = $1").bind(id).fetch_optional(db).await?;
    let Some((_, body, owner)) = status.filter(|(status, _, _)| status == "pending") else { return Ok(()) };
    let projects = load_route_projects(db, &owner).await?;
    let routed = route_note(&body, &projects);
    let basis = if projects.is_empty() || routed.shorthand.is_none() { "content" } else { "shorthand" };
    let decision = Decision { basis, confidence: routed.confidence, shorthand: routed.shorthand, reason: routed.reason, candidates: candidates_json(&routed.candidates) };
    if let Some(project_id) = routed.filed {
        file(db, id, &project_id, &decision, None).await?;
        return Ok(());
    }
    let status = if projects.is_empty() { "failed" } else { "needs_project" };
    let mut tx = db.begin().await?;
    sqlx::query(
        "update note_captures
            set status = $2, route_basis = $3, route_confidence = $4, route_shorthand = $5, reason = $6, candidates = $7::jsonb, error = $8, updated_at = now()
          where id = $1 and status = 'pending'",
    )
    .bind(id)
    .bind(status)
    .bind(decision.basis)
    .bind(decision.confidence)
    .bind(&decision.shorthand)
    .bind(&decision.reason)
    .bind(&decision.candidates)
    .bind((status == "failed").then_some(&decision.reason))
    .execute(&mut *tx)
    .await?;
    announce(&mut tx, id).await?;
    tx.commit().await?;
    Ok(())
}

/// Write the capture into the project's notes and record the decision on both rows.
async fn file(db: &PgPool, id: &str, project_id: &str, decision: &Decision, actor_id: Option<&str>) -> anyhow::Result<Option<NoteCaptureView>> {
    let mut tx = db.begin().await?;
    let capture: Option<Value> = sqlx::query_scalar("select to_jsonb(c) from note_captures c where id = $1 for update").bind(id).fetch_optional(&mut *tx).await?;
    let Some(capture) = capture else { anyhow::bail!("Unknown note capture") };
    let already = capture.get("status").and_then(Value::as_str) == Some("filed") && capture.get("project_note_id").is_some_and(|note| js::truthy(Some(note)));
    if !already {
        // Only a project of the capture's own profile.
        let exists: Option<String> = sqlx::query_scalar(
            "select p.id from projects p join note_captures c on c.owner_profile_id = p.owner_profile_id where p.id = $1 and c.id = $2",
        )
        .bind(project_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if exists.is_none() {
            anyhow::bail!("Unknown project");
        }
        let note_id = new_id("pnote");
        let created_by = actor_id.map(str::to_string).unwrap_or_else(|| js::to_string(capture.get("created_by")).unwrap_or_else(|| "local-user".into()));
        sqlx::query(
            "insert into project_notes
               (id, project_id, title, body, status, capture_id, captured_via, route_basis, route_confidence, route_shorthand, created_by, created_at)
             select $1,$2,$3,c.body,'raw',c.id,'global-capture',$4,$5,$6,$7,date_trunc('milliseconds', c.created_at) from note_captures c where c.id = $8",
        )
        .bind(&note_id)
        .bind(project_id)
        .bind(project_note_title(capture.get("title"), capture.get("body")))
        .bind(decision.basis)
        .bind(decision.confidence)
        .bind(&decision.shorthand)
        .bind(&created_by)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "update note_captures
                set status = 'filed', project_id = $2, project_note_id = $3, route_basis = $4, route_confidence = $5, route_shorthand = $6,
                    reason = $7, candidates = $8::jsonb, error = null, filed_at = now(), updated_at = now()
              where id = $1",
        )
        .bind(id)
        .bind(project_id)
        .bind(&note_id)
        .bind(decision.basis)
        .bind(decision.confidence)
        .bind(&decision.shorthand)
        .bind(&decision.reason)
        .bind(&decision.candidates)
        .execute(&mut *tx)
        .await?;
    }
    announce(&mut tx, id).await?;
    project_notes::announce(&mut tx, project_id).await?;
    tx.commit().await?;
    Ok(get(db, id).await?)
}

/// `note.capture.resolve`: the user chose where an unresolved capture goes.
pub async fn resolve(db: &PgPool, id: &str, project_id: &str, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let Some(existing) = get(db, id).await? else { return Ok(Err("Unknown note capture".into())) };
    let project: Option<String> = sqlx::query_scalar("select id from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    if project.is_none() {
        return Ok(Err("Unknown project".into()));
    }
    let decision = Decision {
        basis: "manual",
        confidence: 1.0,
        shorthand: existing.routing.and_then(|routing| routing.shorthand),
        reason: "Filed manually.".into(),
        candidates: candidates_json(&existing.candidates),
    };
    Ok(match file(db, id, project_id, &decision, Some(actor_id)).await {
        Ok(Some(capture)) => Ok(captured(capture)?),
        Ok(None) => Err("The note was filed but could not be read back.".into()),
        Err(err) => Err(format!("{err:#}")),
    })
}

/// `note.capture.retry`: route a failed or unresolved capture again; its content was kept.
pub async fn retry(db: &PgPool, id: &str) -> anyhow::Result<Result<Value, String>> {
    let mut tx = db.begin().await?;
    let updated = sqlx::query("update note_captures set status = 'pending', error = null, reason = null, updated_at = now() where id = $1 and status in ('failed','needs_project')")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if updated.rows_affected() == 0 {
        return Ok(Err("Only a failed or unresolved note can be retried.".into()));
    }
    announce(&mut tx, id).await?;
    tx.commit().await?;
    let Some(capture) = get(db, id).await? else { return Ok(Err("Unknown note capture".into())) };
    schedule(db, id);
    Ok(Ok(captured(capture)?))
}
