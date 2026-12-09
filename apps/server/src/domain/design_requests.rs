//! Creating a feature's design ticket through the workflow: `ensureDesignTicket`,
//! `requestDesignTicket`, `reenableDesignGate` and `clearDesignTicket` of `design-tickets.ts`.

use autopilot_contracts::design_review::{design_skill_pack, normalize_design_count, DEFAULT_DESIGN_PACK_ID, DESIGN_DEFAULT_COUNT};
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, Row};

use super::{next_order, normalize_design_intent, normalize_design_mode, ticket_kind};
use crate::db::node_row;
use crate::domain::discovery::js_text;
use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::workflow_dispatch::{deliver_workflow_event, WorkflowEvent};
use crate::stream;

/// `normalizeDesignContext`: the five fields, lists without empty entries.
pub fn normalize_design_context(value: Option<&Value>) -> Value {
    let raw = value.map(crate::db::stored_json).unwrap_or(Value::Null);
    let text = |key: &str| raw.get(key).and_then(Value::as_str).map(|text| js::trim(text).to_string()).unwrap_or_default();
    let list = |key: &str| -> Vec<String> {
        raw.get(key)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| js::trim(&js::to_string(Some(item)).unwrap_or_else(|| "null".into())).to_string())
                    .filter(|item| !item.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    json!({ "route": text("route"), "components": list("components"), "screens": list("screens"), "patterns": list("patterns"), "evidence": text("evidence") })
}

fn bullets(values: &Value, fallback: &str) -> String {
    let items: Vec<String> = values.as_array().into_iter().flatten().filter_map(Value::as_str).map(|value| format!("- {value}")).collect();
    if items.is_empty() {
        fallback.to_string()
    } else {
        items.join("\n")
    }
}

fn filled<'a>(value: &'a Value, fallback: &'a str) -> &'a str {
    value.as_str().filter(|text| !text.is_empty()).unwrap_or(fallback)
}

/// `buildDesignBrief`: the design ticket's brief before any stage has run.
fn build_design_brief(title: &str, objective: &str, intent: &str, context: &Value) -> String {
    let idea = match js::trim(objective) {
        "" => title.to_string(),
        trimmed => trimmed.to_string(),
    };
    let patterns = bullets(&context["patterns"], "- Identify and reuse the existing product patterns.");
    let heading = format!("# Design brief — {title}");
    let lines: Vec<String> = if intent == "iteration" {
        let route = context["route"].as_str().filter(|route| !route.is_empty()).map_or("- Route not supplied yet.".to_string(), |route| format!("- {route}"));
        let evidence = filled(&context["evidence"], "No evidence supplied yet. Add analytics, screenshots or review notes before G1.").to_string();
        [
            heading.as_str(), "", "## Intent", "", "Iteration of the built surface. State what changes and what stays.", "",
            "## Current route / screen", "", &route, "",
            "## Components in scope", "", &bullets(&context["components"], "- Components not supplied yet."), "",
            "## Screens and states today", "", &bullets(&context["screens"], "- Screens not supplied yet."), "",
            "## Evidence from the built UI", "", &evidence, "",
            "## What should change", "", &idea, "",
            "## Existing patterns to keep", "", &patterns, "",
            "## What must stay", "",
            "- Existing routes and deep links keep working.",
            "- Current permissions and keyboard behaviour are not regressed.",
        ]
        .iter()
        .map(|line| line.to_string())
        .collect()
    } else {
        [
            heading.as_str(), "", "## Intent", "", "New feature.", "",
            "## The idea", "", &idea, "",
            "## Existing patterns to reuse", "", &patterns, "",
            "## Success criteria", "",
            "- A first-time user can describe what the surface is for without a walkthrough.",
            "- The primary user goal has a clear path and a testable outcome.", "",
            "## States and edge cases to design", "",
            "- Empty, loading, error, long content and keyboard-only use.", "",
            "## Open questions", "",
            "- Which existing pattern should this feature reuse rather than invent?",
        ]
        .iter()
        .map(|line| line.to_string())
        .collect()
    };
    lines.join("\n")
}

async fn row_of(conn: &mut PgConnection, sql: &str, id: &str) -> sqlx::Result<Option<Map<String, Value>>> {
    Ok(sqlx::query(sql).bind(id).fetch_optional(conn).await?.as_ref().map(node_row))
}

async fn review_for_design_ticket(conn: &mut PgConnection, design_id: &str) -> sqlx::Result<Option<Map<String, Value>>> {
    row_of(conn, "select * from design_reviews where project_task_id = $1 order by updated_at desc limit 1", design_id).await
}

/// `designWorkStarted`: a review past its brief, or one with versions, gate decisions or turns.
pub async fn design_work_started(conn: &mut PgConnection, design_id: &str) -> sqlx::Result<bool> {
    let Some(review) = review_for_design_ticket(conn, design_id).await? else { return Ok(false) };
    if js_text(review.get("status")) != "in_progress" || js_text(review.get("stage")) != "brief" {
        return Ok(true);
    }
    sqlx::query_scalar(
        "select exists(select 1 from design_versions where review_id = $1)
             or exists(select 1 from design_gate_decisions where review_id = $1)
             or exists(select 1 from chat_turns where review_id = $1)",
    )
    .bind(js_text(review.get("id")))
    .fetch_one(conn)
    .await
}

/// The first value neither absent nor null (`a ?? b ?? c`).
fn first<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values.iter().flatten().copied().find(|value| !value.is_null())
}

fn wire(value: &impl serde::Serialize) -> String {
    serde_json::to_value(value).ok().and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default()
}

struct Review<'a> {
    id: &'a str,
    project_id: &'a str,
    design_id: &'a str,
    feature_id: &'a str,
    intent: &'a str,
    context: &'a Value,
    title: &'a str,
    brief: &'a str,
    mode: &'a str,
    pack_id: &'a Option<String>,
    count: i64,
}

async fn insert_review(conn: &mut PgConnection, review: Review<'_>) -> sqlx::Result<()> {
    sqlx::query(
        "insert into design_reviews
           (id, project_id, project_task_id, design_for_task_id, intent, context, title, brief, mode, pack_id, design_count, status, stage)
         values ($1,$2,$3,$4,$5,$6::jsonb,$7,$8,$9,$10,$11,'in_progress','brief')",
    )
    .bind(review.id)
    .bind(review.project_id)
    .bind(review.design_id)
    .bind(review.feature_id)
    .bind(review.intent)
    .bind(review.context)
    .bind(review.title)
    .bind(review.brief)
    .bind(review.mode)
    .bind(review.pack_id)
    .bind(review.count as i32)
    .execute(conn)
    .await?;
    Ok(())
}

/// `ensureDesignTicket`, the built-in Design and Canvas containers' handler
/// for `design.requested`: exactly one design ticket and one review for a
/// feature, written on `conn` (the caller's transaction when it has one).
/// `default_count` is the design node's `directions` option. It answers as
/// the TypeScript handler did: `{ ok, error }` or `{ ok, designTaskId, reviewId, created }`.
pub async fn ensure_design_ticket(conn: &mut PgConnection, input: &Value, default_count: Option<f64>) -> anyhow::Result<Value> {
    let feature_id = js_text(input.get("featureTaskId"));
    let Some(feature) = row_of(conn, "select * from project_tasks where id = $1", &feature_id).await? else {
        return Ok(json!({ "ok": false, "error": "Unknown feature ticket" }));
    };
    if ticket_kind(&feature) == "design" {
        return Ok(json!({ "ok": false, "error": "Needs design belongs on a feature ticket, not on a design ticket." }));
    }
    let existing =
        row_of(conn, "select * from project_tasks where kind = 'design' and design_for_task_id = $1 order by created_at asc limit 1", &feature_id).await?;
    let existing_review = match &existing {
        Some(ticket) => review_for_design_ticket(conn, &js_text(ticket.get("id"))).await?,
        None => None,
    };
    let ticket_value = |key: &str| existing.as_ref().and_then(|row| row.get(key));
    let review_value = |key: &str| existing_review.as_ref().and_then(|row| row.get(key));
    let intent = normalize_design_intent(first(&[input.get("intent"), ticket_value("design_intent"), review_value("intent")]));
    let mode = normalize_design_mode(first(&[input.get("mode"), ticket_value("design_mode"), review_value("mode")]));
    let pack_id: Option<String> = match input.get("packId") {
        None if existing.is_some() => first(&[ticket_value("design_pack_id"), review_value("pack_id")]).map(|id| js_text(Some(id))),
        None => Some(DEFAULT_DESIGN_PACK_ID.to_string()),
        Some(value) => js::truthy(Some(value)).then(|| js_text(Some(value))),
    };
    let context = match input.get("context").filter(|context| js::truthy(Some(context))) {
        Some(context) => normalize_design_context(Some(context)),
        None => normalize_design_context(review_value("context")),
    };
    let fallback = default_count.map_or(DESIGN_DEFAULT_COUNT, |count| count as i64);
    let count = normalize_design_count(first(&[input.get("count"), review_value("design_count")]).unwrap_or(&Value::Null), fallback);
    let feature_title = js_text(feature.get("title"));
    let brief = match input.get("brief").and_then(Value::as_str).map(js::trim).filter(|brief| !brief.is_empty()) {
        Some(brief) => brief.to_string(),
        None if input.get("context").is_some_and(|context| !context.is_null()) || existing_review.is_none() => {
            build_design_brief(&feature_title, &js_text(feature.get("objective")), intent, &context)
        }
        None => js_text(review_value("brief")),
    };
    if let Some(pack_id) = &pack_id {
        let Some(pack) = design_skill_pack(Some(pack_id)) else {
            return Ok(json!({ "ok": false, "error": format!("The design skill pack \"{pack_id}\" is not registered.") }));
        };
        let modes: Vec<String> = pack.modes.iter().map(wire).collect();
        if !modes.iter().any(|known| known == mode) {
            return Ok(json!({ "ok": false, "error": format!("\"{}\" cannot produce {mode}. It supports {}.", pack.name, modes.join(", ")) }));
        }
    }
    let project_id = js_text(feature.get("project_id"));
    let explicit_title = input.get("title").filter(|title| !title.is_null()).map(|title| js_text(Some(title)));

    if let Some(ticket) = &existing {
        let design_id = js_text(ticket.get("id"));
        let started = design_work_started(conn, &design_id).await?;
        sqlx::query("update project_tasks set needs_design = true, updated_at = now() where id = $1").bind(&feature_id).execute(&mut *conn).await?;
        if !started {
            let stored_title = ticket.get("title").filter(|title| !title.is_null()).map(|title| js_text(Some(title)));
            let title = js::truncate(&explicit_title.or(stored_title).unwrap_or_else(|| format!("Design: {feature_title}")), 300);
            let mut tx = sqlx::Connection::begin(&mut *conn).await?;
            sqlx::query("update project_tasks set title = $2, objective = $3, design_intent = $4, design_mode = $5, design_pack_id = $6, updated_at = now() where id = $1")
                .bind(&design_id)
                .bind(&title)
                .bind(&brief)
                .bind(intent)
                .bind(mode)
                .bind(&pack_id)
                .execute(&mut *tx)
                .await?;
            match &existing_review {
                Some(review) => {
                    sqlx::query(
                        "update design_reviews
                            set design_for_task_id = $2, intent = $3, context = $4::jsonb, mode = $5, pack_id = $6,
                                brief = $7, design_count = $8, updated_at = now()
                          where id = $1",
                    )
                    .bind(js_text(review.get("id")))
                    .bind(&feature_id)
                    .bind(intent)
                    .bind(&context)
                    .bind(mode)
                    .bind(&pack_id)
                    .bind(&brief)
                    .bind(count as i32)
                    .execute(&mut *tx)
                    .await?;
                }
                None => {
                    let id = new_id("dreview");
                    let review = Review { id: &id, project_id: &project_id, design_id: &design_id, feature_id: &feature_id, intent, context: &context, title: &title, brief: &brief, mode, pack_id: &pack_id, count };
                    insert_review(&mut tx, review).await?;
                }
            }
            tx.commit().await?;
        }
        let mut answer = json!({ "ok": true, "designTaskId": design_id, "created": false });
        if let Some(review) = review_for_design_ticket(conn, &design_id).await? {
            answer["reviewId"] = json!(js_text(review.get("id")));
        }
        return Ok(answer);
    }

    let design_id = new_id("ptask");
    let review_id = new_id("dreview");
    let title = js::truncate(&explicit_title.unwrap_or_else(|| format!("Design: {feature_title}")), 300);
    let sort_order = next_order(&mut *conn, "backlog").await?;
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    sqlx::query(
        "insert into project_tasks
           (id, project_id, title, objective, status, sort_order, kind, needs_design, design_for_task_id, design_intent, design_mode, design_pack_id)
         values ($1,$2,$3,$4,'backlog',$5,'design',false,$6,$7,$8,$9)",
    )
    .bind(&design_id)
    .bind(&project_id)
    .bind(&title)
    .bind(&brief)
    .bind(sort_order)
    .bind(&feature_id)
    .bind(intent)
    .bind(mode)
    .bind(&pack_id)
    .execute(&mut *tx)
    .await?;
    let review = Review { id: &review_id, project_id: &project_id, design_id: &design_id, feature_id: &feature_id, intent, context: &context, title: &title, brief: &brief, mode, pack_id: &pack_id, count };
    insert_review(&mut tx, review).await?;
    sqlx::query("update project_tasks set needs_design = true, updated_at = now() where id = $1").bind(&feature_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(json!({ "ok": true, "designTaskId": design_id, "reviewId": review_id, "created": true }))
}

/// `requestDesignTicket`: the answer of the handler that made the design
/// ticket, else a refusal when no node receives `design.requested`.
pub async fn request_design_ticket(reach: &Reach<'_>, conn: Option<&mut PgConnection>, project_id: &str, input: Value) -> anyhow::Result<Result<(), String>> {
    let event = WorkflowEvent { project_id: project_id.to_string(), kind: "design.requested".into(), source_node_id: None, payload: input };
    let delivered = deliver_workflow_event(reach, conn, &event).await?;
    if let Some(handled) = delivered.results.iter().find(|result| result.get("ok").is_some()) {
        return Ok(if handled["ok"] == Value::Bool(true) {
            Ok(())
        } else {
            Err(js::to_string(handled.get("error")).unwrap_or_else(|| "The design ticket could not be created.".into()))
        });
    }
    if delivered.deliveries.is_empty() {
        return Ok(Err("This project's workflow has no link for design.requested, so no node receives it.".into()));
    }
    Ok(Ok(()))
}

/// `reenableDesignGate`: the skip is dropped and exactly one design ticket is
/// linked; a refused design request puts the skip back.
pub async fn reenable_design_gate(reach: &Reach<'_>, task_id: &str) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let Some(task) = sqlx::query("select * from project_tasks where id = $1").bind(task_id).fetch_optional(db).await? else {
        return Ok(Err("Unknown planning task".into()));
    };
    let skipped_at: Option<chrono::DateTime<chrono::Utc>> = task.try_get("design_skipped_at")?;
    let Some(skipped_at) = skipped_at else { return Ok(Err("The design pass is not skipped.".into())) };
    sqlx::query("update project_tasks set design_skipped_at = null, design_skipped_by = null, design_skip_reason = null, updated_at = now() where id = $1")
        .bind(task_id)
        .execute(db)
        .await?;
    let project_id: String = task.try_get("project_id")?;
    let title: String = task.try_get::<Option<String>, _>("title")?.unwrap_or_default();
    let input = json!({ "featureTaskId": task_id, "title": format!("Design: {}", js::trim(&title)) });
    if let Err(error) = request_design_ticket(reach, None, &project_id, input).await? {
        sqlx::query("update project_tasks set design_skipped_at = $2, design_skipped_by = $3, design_skip_reason = $4 where id = $1")
            .bind(task_id)
            .bind(skipped_at)
            .bind(task.try_get::<Option<String>, _>("design_skipped_by")?)
            .bind(task.try_get::<Option<String>, _>("design_skip_reason")?)
            .execute(db)
            .await?;
        return Ok(Err(error));
    }
    let mut conn = db.acquire().await?;
    stream::publish_hint(&mut conn, StreamHintKind::Board).await?;
    stream::publish_hint(&mut conn, StreamHintKind::Projects).await?;
    Ok(Ok(json!({ "taskId": task_id })))
}

/// `clearDesignTicket`: a feature no longer needs design, so its design ticket
/// and review go, unless design work has started on them.
pub async fn clear_design_ticket(conn: &mut PgConnection, feature_id: &str) -> anyhow::Result<Result<(), String>> {
    const CLEAR: &str = "update project_tasks set needs_design = false, design_skipped_at = null, design_skipped_by = null, design_skip_reason = null, updated_at = now() where id = $1";
    if row_of(conn, "select * from project_tasks where id = $1", feature_id).await?.is_none() {
        return Ok(Err("Unknown feature ticket".into()));
    }
    let Some(design) =
        row_of(conn, "select * from project_tasks where kind = 'design' and design_for_task_id = $1 order by created_at asc limit 1", feature_id).await?
    else {
        sqlx::query(CLEAR).bind(feature_id).execute(&mut *conn).await?;
        return Ok(Ok(()));
    };
    let design_id = js_text(design.get("id"));
    if design_work_started(conn, &design_id).await? {
        return Ok(Err("Design work has already started for this feature. Cancel the design ticket instead of clearing Needs design.".into()));
    }
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    sqlx::query("delete from design_reviews where project_task_id = $1 or design_for_task_id = $2").bind(&design_id).bind(feature_id).execute(&mut *tx).await?;
    sqlx::query("delete from project_tasks where id = $1").bind(&design_id).execute(&mut *tx).await?;
    sqlx::query(CLEAR).bind(feature_id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Ok(()))
}
