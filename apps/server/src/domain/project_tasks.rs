//! The board read model: every ticket a board shows, and one ticket with
//! everything its page reads. Port of `listProjectTaskViews` and
//! `getProjectTaskView` in `apps/api/src/domain/project-tasks.ts`, which keeps
//! its copies for the commands that answer with a ticket, planning, the MCP
//! endpoint, voice and the run start. The ticket commands that only write the
//! row (`projectTask.ignore`, `worker`, `assign`, `delete`) are here too; those
//! that start runs or go through the project's workflow are still
//! `CommandService`'s.
//!
//! Each ticket's delivery is the contracts' `project_task_delivery` over the
//! trackers in effect (`plugin_runtime`) and each connection's published view
//! (`project_integrations.published`), so no tracker code runs here.

use std::collections::{HashMap, HashSet};

use autopilot_contracts::attachments::parse_image_outputs;
use autopilot_contracts::commands::{ProjectTaskAssign, ProjectTaskIgnore, ProjectTaskWorker};
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::domain::PROJECT_TASK_STATUSES;
use autopilot_contracts::follow_ups::clean_follow_ups;
use autopilot_contracts::harness_settings::effective_project_configuration;
use autopilot_contracts::js;
use autopilot_contracts::planning::PlanningSettings;
use autopilot_contracts::schema::js_to_number;
use autopilot_contracts::views::{project_harness_policy, project_task_delivery, ProjectHarnessPolicy, ProjectIntegrationView, TrackerLabels};
use autopilot_contracts::visual_evidence::parse_visual_evidence;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::node_row;
use crate::domain::design_tickets::{ensure_legacy_design_reviews_migrated, normalize_design_intent, normalize_design_mode, ticket_kind};
use crate::domain::discovery::discovery_view_from_row;
use crate::domain::project_task_start::design_skip_from_row;
use crate::domain::repeat_report::investigation_from_row;
use crate::domain::task_worker::{default_task_worker_view, planning_settings_from, task_worker_availability, task_worker_view, TaskWorkerAvailability};
use crate::domain::views::{list_workstreams_for_project_tasks, parse_json};
use crate::domain::{app_settings, project_integrations, project_notes};
use crate::stream;

type Row = Map<String, Value>;

/// `row.key == null ? null : String(row.key)`.
fn text(row: &Row, key: &str) -> Option<String> {
    js::to_string(row.get(key))
}

/// `row.key ?? null`.
fn raw(row: &Row, key: &str) -> Value {
    row.get(key).cloned().unwrap_or(Value::Null)
}

fn json_column(row: &Row, key: &str) -> Value {
    parse_json(row.get(key).cloned())
}

async fn rows(db: &PgPool, sql: &str, ids: &[String]) -> sqlx::Result<Vec<Row>> {
    Ok(sqlx::query(sql).bind(ids).fetch_all(db).await?.iter().map(node_row).collect())
}

/// A workstream's latest `run.completed` result, as a card shows it.
struct RunResult {
    summary: Option<String>,
    images: Value,
    visual_evidence: Value,
    diffstat: Value,
    follow_ups: Vec<String>,
}

fn parse_run_result(payload: Option<Value>) -> RunResult {
    let value = parse_json(payload);
    let summary = value.get("summary").and_then(Value::as_str).map(js::trim).unwrap_or_default();
    let stats = value.get("diffstat").filter(|raw| raw.is_object() || raw.is_array());
    let diffstat = stats
        .filter(|stats| ["files", "additions", "deletions"].iter().all(|key| stats.get(key).is_some_and(Value::is_number)))
        .map_or(Value::Null, |stats| json!({ "files": stats["files"], "additions": stats["additions"], "deletions": stats["deletions"] }));
    let follow_ups: Vec<&str> = match value.get("followUps") {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    RunResult {
        summary: (!summary.is_empty()).then(|| summary.to_string()),
        images: serde_json::to_value(parse_image_outputs(value.get("images").unwrap_or(&Value::Null))).unwrap_or_default(),
        visual_evidence: serde_json::to_value(parse_visual_evidence(value.get("visualEvidence").unwrap_or(&Value::Null))).unwrap_or_default(),
        diffstat,
        follow_ups: clean_follow_ups(&follow_ups),
    }
}

/// One query for the whole board, so a refresh never reads per card.
async fn load_run_results(db: &PgPool, workstream_ids: &[String]) -> sqlx::Result<HashMap<String, RunResult>> {
    if workstream_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let found = rows(
        db,
        "select distinct on (workstream_id) workstream_id, payload
           from events
          where workstream_id = any($1) and type = 'run.completed'
          order by workstream_id, seq desc",
        workstream_ids,
    )
    .await?;
    Ok(found.iter().map(|row| (text(row, "workstream_id").unwrap_or_default(), parse_run_result(row.get("payload").cloned()))).collect())
}

fn map_workstream(ws: &Value, result: Option<&RunResult>) -> Value {
    let latest = &ws["latestRun"];
    let completed_summary = if latest.get("status").and_then(Value::as_str) == Some("completed") { latest["summary"].clone() } else { Value::Null };
    json!({
        "id": ws["id"],
        "title": ws["title"],
        "status": ws["status"],
        "branch": ws["branch"],
        "updatedAt": ws["updatedAt"],
        "prUrl": ws["prUrl"],
        "prNumber": ws["prNumber"],
        "prProvider": ws["prProvider"],
        "changeRequest": ws["changeRequest"],
        "latestRun": ws["latestRun"],
        "runCount": ws["runCount"],
        "stats": ws["stats"],
        "resultSummary": result.and_then(|result| result.summary.clone()).map_or(completed_summary, Value::String),
        "resultImages": result.map_or(json!([]), |result| result.images.clone()),
        "resultVisualEvidence": result.map_or(Value::Null, |result| result.visual_evidence.clone()),
        "resultDiffstat": result.map_or(Value::Null, |result| result.diffstat.clone()),
        "resultFollowUps": result.map_or_else(Vec::new, |result| result.follow_ups.clone()),
        "ci": ws["ci"],
    })
}

fn status_rank(status: &str) -> Option<usize> {
    PROJECT_TASK_STATUSES.iter().position(|known| known.as_str() == status)
}

fn task_assignee(row: &Row) -> Value {
    let id = text(row, "assignee_id");
    let name = text(row, "assignee_name").map(|name| js::trim(&name).to_string()).unwrap_or_default();
    let email = text(row, "assignee_email");
    let present = |value: &Option<String>| value.as_ref().filter(|text| !text.is_empty()).cloned();
    if present(&id).is_none() && name.is_empty() && present(&email).is_none() {
        return Value::Null;
    }
    let shown = [Some(name), present(&id), present(&email)].into_iter().flatten().find(|text| !text.is_empty()).unwrap_or_else(|| "Unassigned".into());
    json!({ "id": id, "name": shown, "email": email })
}

/// `a !== b` for JSON values: objects and arrays are never the same value.
fn strictly_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(_) | Value::Object(_), _) | (_, Value::Array(_) | Value::Object(_)) => false,
        _ => a == b,
    }
}

fn task_sync(row: &Row) -> Value {
    if !js::truthy(row.get("external_source")) {
        return Value::Null;
    }
    let snapshot = json_column(row, "sync_state");
    let local = snapshot.get("local").filter(|local| js::truthy(Some(local)));
    let same = |key: &str, column: &str| text_or_empty(local.and_then(|local| local.get(key))) == text_or_empty(row.get(column));
    let pending = local.is_some()
        && (!same("title", "title")
            || !same("objective", "objective")
            || !same("status", "status")
            || !strictly_equal(local.and_then(|local| local.get("assigneeId")).unwrap_or(&Value::Null), row.get("assignee_id").unwrap_or(&Value::Null)));
    let error = ["lastError", "lastStartError"].iter().find_map(|key| snapshot.get(*key).and_then(Value::as_str).filter(|text| !text.is_empty()));
    json!({
        "provider": text(row, "external_source"),
        "lastSyncedAt": raw(row, "last_synced_at"),
        "pending": pending,
        "error": error,
    })
}

fn text_or_empty(value: Option<&Value>) -> String {
    js::to_string(value).unwrap_or_default()
}

fn task_external_state(row: &Row) -> Value {
    if !js::truthy(row.get("external_state_id")) && !js::truthy(row.get("external_state_name")) {
        return Value::Null;
    }
    json!({
        "id": text_or_empty(row.get("external_state_id")),
        "name": text_or_empty(row.get("external_state_name")),
        "type": text_or_empty(row.get("external_state_type")),
    })
}

/// Each project's tracker connections, read once for the page.
async fn load_integrations_for_projects(db: &PgPool, project_ids: &[String]) -> anyhow::Result<(HashMap<String, Vec<ProjectIntegrationView>>, TrackerLabels)> {
    let trackers = crate::plugins::plugins_in_effect(db).await?.trackers;
    let mut by_project = HashMap::new();
    for project_id in project_ids {
        by_project.insert(project_id.clone(), project_integrations::list_project_integration_views(db, project_id, &trackers).await?);
    }
    let labels = trackers.into_iter().map(|tracker| (tracker.provider, tracker.label)).collect();
    Ok((by_project, labels))
}

/// The design facts of a page of tickets, read once for the page.
#[derive(Default)]
struct DesignMeta {
    review_by_design_task: HashMap<String, Row>,
    review_by_feature: HashMap<String, Row>,
    design_ticket_by_feature: HashMap<String, Row>,
    feature_by_id: HashMap<String, Row>,
    /// `(stage, version)` of each review's versions.
    versions_by_review: HashMap<String, Vec<String>>,
    approved_gates_by_review: HashMap<String, HashSet<String>>,
    spec_version_by_id: HashMap<String, Row>,
}

async fn load_design_meta(db: &PgPool, tickets: &[Row]) -> sqlx::Result<DesignMeta> {
    let mut meta = DesignMeta::default();
    let mut all_ids: Vec<String> = Vec::new();
    for id in tickets.iter().filter_map(|row| text(row, "id")).chain(tickets.iter().filter_map(|row| text(row, "design_for_task_id"))) {
        if !id.is_empty() && !all_ids.contains(&id) {
            all_ids.push(id);
        }
    }
    if all_ids.is_empty() {
        return Ok(meta);
    }
    let reviews = rows(
        db,
        "select r.* from design_reviews r left join project_tasks t on t.id = r.project_task_id
          where r.project_task_id = any($1) or r.design_for_task_id = any($1)",
        &all_ids,
    )
    .await?;
    let review_ids: Vec<String> = reviews.iter().filter_map(|review| text(review, "id")).collect();
    let design_tickets = rows(db, "select * from project_tasks where kind = 'design' and (design_for_task_id = any($1) or id = any($1))", &all_ids).await?;
    let features = rows(db, "select id, title, kind from project_tasks where id = any($1)", &all_ids).await?;
    let versions = rows(db, "select review_id, stage from design_versions where review_id = any($1) order by version asc", &review_ids).await?;
    let gates = rows(
        db,
        "select review_id, gate, decision from design_gate_decisions where review_id = any($1) order by created_at asc",
        &review_ids,
    )
    .await?;
    for review in &reviews {
        if let Some(task) = text(review, "project_task_id") {
            meta.review_by_design_task.insert(task, review.clone());
        }
        if let Some(feature) = text(review, "design_for_task_id") {
            meta.review_by_feature.insert(feature, review.clone());
        }
    }
    for ticket in design_tickets {
        if let Some(feature) = text(&ticket, "design_for_task_id") {
            meta.design_ticket_by_feature.insert(feature, ticket);
        }
    }
    for feature in features {
        meta.feature_by_id.insert(text(&feature, "id").unwrap_or_default(), feature);
    }
    for version in &versions {
        meta.versions_by_review.entry(text(version, "review_id").unwrap_or_default()).or_default().push(text(version, "stage").unwrap_or_default());
    }
    for gate in gates.iter().filter(|gate| text(gate, "decision").as_deref() == Some("approved")) {
        meta.approved_gates_by_review.entry(text(gate, "review_id").unwrap_or_default()).or_default().insert(text(gate, "gate").unwrap_or_default());
    }
    let spec_ids: Vec<String> = reviews
        .iter()
        .filter_map(|review| text(review, "pinned_spec_version_id"))
        .chain(tickets.iter().filter_map(|row| text(row, "design_spec_version_id")))
        .collect();
    if !spec_ids.is_empty() {
        let specs = rows(db, "select id, review_id, stage, version, artifact, mode, approved_at, created_at from design_versions where id = any($1)", &spec_ids).await?;
        for spec in specs {
            meta.spec_version_by_id.insert(text(&spec, "id").unwrap_or_default(), spec);
        }
    }
    Ok(meta)
}

impl DesignMeta {
    fn has_version(&self, review_id: &str, stage: &str) -> bool {
        self.versions_by_review.get(review_id).is_some_and(|stages| stages.iter().any(|known| known == stage))
    }

    fn approved(&self, review_id: &str, gate: &str) -> bool {
        self.approved_gates_by_review.get(review_id).is_some_and(|gates| gates.contains(gate))
    }

    /// The gate the review waits on, in the design engine's order.
    fn awaiting_gate(&self, review: &Row) -> Option<&'static str> {
        if text(review, "status").as_deref() == Some("handed_off") {
            return None;
        }
        let id = text(review, "id").unwrap_or_default();
        if !self.approved(&id, "g1") {
            return self.has_version(&id, "brief").then_some("g1");
        }
        if !self.has_version(&id, "critique") || !self.has_version(&id, "directions") {
            return None;
        }
        if !self.approved(&id, "g2") {
            return Some("g2");
        }
        if !self.has_version(&id, "spec") {
            return None;
        }
        (!self.approved(&id, "g3")).then_some("g3")
    }

    fn view_from_review(&self, review: &Row, design_ticket: Option<&Row>) -> Value {
        let feature_id = text(review, "design_for_task_id").or_else(|| design_ticket.and_then(|ticket| text(ticket, "design_for_task_id")));
        let feature = feature_id.as_ref().filter(|id| !id.is_empty()).and_then(|id| self.feature_by_id.get(id));
        json!({
            "reviewId": text(review, "id"),
            "intent": normalize_design_intent(review.get("intent")),
            "mode": normalize_design_mode(review.get("mode")),
            "packId": text(review, "pack_id"),
            "stage": text(review, "stage"),
            "awaitingGate": self.awaiting_gate(review),
            "status": text(review, "status"),
            "pinnedSpecVersionId": text(review, "pinned_spec_version_id"),
            "featureTaskId": feature_id,
            "featureTaskTitle": feature.and_then(|feature| text(feature, "title")),
        })
    }

    fn ticket_link(&self, ticket: Option<&Row>) -> Value {
        let Some(ticket) = ticket else { return Value::Null };
        let review = text(ticket, "id").and_then(|id| self.review_by_design_task.get(&id));
        json!({
            "id": text(ticket, "id"),
            "title": text(ticket, "title"),
            "status": text(ticket, "status"),
            "stage": review.and_then(|review| text(review, "stage")),
            "awaitingGate": review.and_then(|review| self.awaiting_gate(review)),
            "intent": review.map(|review| normalize_design_intent(review.get("intent"))),
            "mode": review.map(|review| normalize_design_mode(review.get("mode"))),
        })
    }

    /// Only a feature with a design ticket is blocked, until its design is
    /// approved, handed off or pinned, the ticket is cancelled, or a person skips it.
    fn block_for(&self, feature: &Row, ticket: Option<&Row>, review: Option<&Row>) -> Value {
        let Some(ticket) = ticket else { return Value::Null };
        if ticket_kind(feature) == "design" || text(ticket, "status").as_deref() == Some("cancelled") {
            return Value::Null;
        }
        let approved = review.is_some_and(|review| {
            matches!(text(review, "status").as_deref().unwrap_or("in_progress"), "approved" | "handed_off") || text(review, "pinned_spec_version_id").is_some()
        });
        if approved || !design_skip_from_row(feature).is_null() {
            return Value::Null;
        }
        json!({
            "designTaskId": text(ticket, "id"),
            "designTaskTitle": text(ticket, "title"),
            "stage": review.and_then(|review| text(review, "stage")),
            "awaitingGate": review.and_then(|review| self.awaiting_gate(review)),
        })
    }

    fn spec_view(&self, row: &Row, feature_review: Option<&Row>) -> Value {
        let Some(version_id) = text(row, "design_spec_version_id").or_else(|| feature_review.and_then(|review| text(review, "pinned_spec_version_id"))) else {
            return Value::Null;
        };
        let Some(version) = self.spec_version_by_id.get(&version_id) else { return Value::Null };
        let artifact = json_column(version, "artifact");
        let review_id = text(version, "review_id")
            .or_else(|| feature_review.and_then(|review| text(review, "id")))
            .or_else(|| text(row, "design_spec_review_id"))
            .unwrap_or_default();
        let direction = artifact.get("meta").filter(|meta| js::truthy(Some(meta))).and_then(|meta| meta.get("directionId")).and_then(Value::as_str);
        json!({
            "reviewId": review_id,
            "versionId": version_id,
            "version": number(version.get("version"), 1.0),
            "title": js::to_string(artifact.get("title")).unwrap_or_else(|| "Design spec".into()),
            "mode": normalize_design_mode(version.get("mode")),
            "body": js::to_string(artifact.get("body")).unwrap_or_default(),
            "directionId": direction,
            "attachedAt": text(version, "approved_at").or_else(|| text(version, "created_at")).unwrap_or_else(js::now_iso),
        })
    }
}

/// The worker settings and harness policy of each project on the page, and
/// the one fleet snapshot every choice is checked against.
struct WorkerContexts {
    fleet: TaskWorkerAvailability,
    by_project: HashMap<String, (PlanningSettings, ProjectHarnessPolicy)>,
}

async fn load_worker_contexts(db: &PgPool, project_ids: &[String]) -> anyhow::Result<WorkerContexts> {
    crate::plugins::refresh_harness_registry(db).await?;
    let projects = rows(db, "select id, configuration from projects where id = any($1)", project_ids).await?;
    let defaults = app_settings::load_app_settings(db).await?.harness_defaults;
    let mut by_project = HashMap::new();
    for project in &projects {
        let configuration = raw(project, "configuration");
        let effective = effective_project_configuration(defaults.as_ref(), &configuration).configuration;
        by_project.insert(text(project, "id").unwrap_or_default(), (planning_settings_from(&configuration), project_harness_policy(&Value::Object(effective))));
    }
    Ok(WorkerContexts { fleet: task_worker_availability(db).await?, by_project })
}

fn worker_for(row: &Row, contexts: &WorkerContexts) -> Value {
    let choice = match text(row, "project_id").and_then(|id| contexts.by_project.get(&id)) {
        Some((settings, policy)) => task_worker_view(row, settings, policy, &contexts.fleet),
        None => default_task_worker_view(),
    };
    serde_json::to_value(choice).unwrap_or_default()
}

/// `Number(value ?? fallback)`.
fn number(value: Option<&Value>, fallback: f64) -> Value {
    js::number_value(value.filter(|value| !value.is_null()).map_or(fallback, |value| js_to_number(Some(value))))
}

struct Page<'a> {
    workstreams: Vec<Value>,
    integrations: &'a [ProjectIntegrationView],
    labels: &'a TrackerLabels,
    design: &'a DesignMeta,
    worker: Value,
}

/// The ticket page's view of one ticket row; `mapTask`.
fn map_task(row: &Row, page: Page<'_>, origin_note: Value) -> Map<String, Value> {
    let id = text(row, "id").unwrap_or_default();
    let mut stats = [0.0; 6];
    const STAT_KEYS: [&str; 6] = ["filesChanged", "additions", "deletions", "commits", "testsPassed", "testsFailed"];
    for ws in &page.workstreams {
        for (total, key) in stats.iter_mut().zip(STAT_KEYS) {
            *total += ws["stats"][key].as_f64().unwrap_or_default();
        }
    }
    let count = |statuses: &[&str]| page.workstreams.iter().filter(|ws| ws["status"].as_str().is_some_and(|status| statuses.contains(&status))).count();
    let design = page.design;
    let design_review = design.review_by_design_task.get(&id);
    let feature_review = design.review_by_feature.get(&id);
    let design_ticket = design.design_ticket_by_feature.get(&id);
    let feature = text(row, "design_for_task_id").filter(|id| !id.is_empty()).and_then(|id| design.feature_by_id.get(&id));
    let kind = if ticket_kind(row) == "design" { "design" } else { "feature" };
    let status = text(row, "status").filter(|status| status_rank(status).is_some()).unwrap_or_else(|| "backlog".into());
    let metadata = json_column(row, "external_metadata");
    let external_identifier = match raw(row, "external_identifier") {
        Value::Null => metadata.get("identifier").cloned().unwrap_or(Value::Null),
        known => known,
    };
    let external_number = match row.get("external_number").filter(|value| !value.is_null()) {
        Some(value) => number(Some(value), 0.0),
        None => metadata.get("number").filter(|number| number.as_f64().is_some_and(f64::is_finite)).cloned().unwrap_or(Value::Null),
    };
    let delivery = project_task_delivery(text(row, "external_source").as_deref(), page.integrations, page.labels);
    let now = js::now_iso;
    let view = json!({
        "id": raw(row, "id"),
        "projectId": raw(row, "project_id"),
        "title": raw(row, "title"),
        "objective": row.get("objective").filter(|value| !value.is_null()).cloned().unwrap_or_else(|| json!("")),
        "status": status,
        "sortOrder": number(row.get("sort_order"), 0.0),
        "kind": kind,
        "needsDesign": row.get("needs_design") == Some(&Value::Bool(true)),
        "applicationId": text(row, "application_id"),
        "designForTaskId": text(row, "design_for_task_id"),
        "designForTaskTitle": feature.and_then(|feature| text(feature, "title")),
        "designTicket": design.ticket_link(design_ticket),
        "designBlock": design.block_for(row, design_ticket, feature_review),
        "designSkip": if kind == "design" { Value::Null } else { design_skip_from_row(row) },
        "discovery": discovery_view_from_row(row),
        "investigation": investigation_from_row(row),
        "ignored": js::truthy(row.get("external_source")) && row.get("ignored_at").is_some_and(|at| !at.is_null()),
        "design": design_review.map_or(Value::Null, |review| design.view_from_review(review, (text(row, "kind").as_deref() == Some("design")).then_some(row))),
        "designSpec": design.spec_view(row, feature_review),
        "worker": page.worker,
        "originNote": origin_note,
        "externalSource": raw(row, "external_source"),
        "externalId": raw(row, "external_id"),
        "externalIdentifier": external_identifier,
        "externalNumber": external_number,
        "externalUrl": raw(row, "external_url"),
        "externalState": task_external_state(row),
        "assignee": task_assignee(row),
        "sync": task_sync(row),
        "delivery": delivery,
        "createdAt": text(row, "created_at").unwrap_or_else(now),
        "updatedAt": text(row, "updated_at").unwrap_or_else(now),
        "workstreams": page.workstreams.clone(),
        "stats": STAT_KEYS.iter().zip(stats).map(|(key, total)| (key.to_string(), js::number_value(total))).collect::<Map<_, _>>(),
        "progress": {
            "total": page.workstreams.len(),
            "done": count(&["done"]),
            "running": count(&["queued", "in_progress", "running"]),
            "needsAction": count(&["needs_action"]),
        },
    });
    match view {
        Value::Object(map) => map,
        _ => unreachable!("a ticket view is an object"),
    }
}

/// A board card: the ticket without its objective, origin note and spec body.
fn map_task_summary(row: &Row, page: Page<'_>) -> Value {
    let mut summary = map_task(row, page, Value::Null);
    summary.remove("objective");
    summary.remove("originNote");
    let mut spec = summary.remove("designSpec").unwrap_or(Value::Null);
    if let Value::Object(spec) = &mut spec {
        spec.remove("body");
    }
    summary.insert("designSpecSummary".into(), spec);
    Value::Object(summary)
}

/// One ticket with everything its page shows, or `None` when there is none.
pub async fn get_project_task_view(db: &PgPool, id: &str) -> anyhow::Result<Option<Value>> {
    ensure_legacy_design_reviews_migrated(db).await?;
    let Some(row) = sqlx::query("select * from project_tasks where id = $1").bind(id).fetch_optional(db).await?.as_ref().map(node_row) else {
        return Ok(None);
    };
    let project_id = text(&row, "project_id").unwrap_or_default();
    let project_ids = [project_id.clone()];
    let workstreams = list_workstreams_for_project_tasks(db, &[id.to_string()]).await?;
    let (integrations, labels) = load_integrations_for_projects(db, &project_ids).await?;
    let design = load_design_meta(db, std::slice::from_ref(&row)).await?;
    let origin_note = project_notes::project_task_origin_note(db, id, &project_id).await?;
    let contexts = load_worker_contexts(db, &project_ids).await?;
    let results = load_run_results(db, &workstream_ids(&workstreams)).await?;
    let workstreams = workstreams
        .iter()
        .filter(|ws| ws["projectTaskId"].as_str() == Some(id))
        .map(|ws| map_workstream(ws, ws["id"].as_str().and_then(|id| results.get(id))))
        .collect();
    let page = Page {
        workstreams,
        integrations: integrations.get(&project_id).map(Vec::as_slice).unwrap_or_default(),
        labels: &labels,
        design: &design,
        worker: worker_for(&row, &contexts),
    };
    Ok(Some(Value::Object(map_task(&row, page, serde_json::to_value(origin_note)?))))
}

fn workstream_ids(workstreams: &[Value]) -> Vec<String> {
    workstreams.iter().filter_map(|ws| ws["id"].as_str().map(str::to_string)).collect()
}

/// Every ticket the board shows, scoped to `project_ids` when any are given:
/// by status column, then priority, then creation time.
pub async fn list_project_task_views(db: &PgPool, project_ids: &[String]) -> anyhow::Result<Vec<Value>> {
    ensure_legacy_design_reviews_migrated(db).await?;
    let tickets = if project_ids.is_empty() {
        // Every ticket the acting profile owns; never another profile's.
        sqlx::query("select * from project_tasks where owner_profile_id = $1 order by created_at asc")
            .bind(crate::profile_scope::current())
            .fetch_all(db)
            .await?
            .iter()
            .map(node_row)
            .collect()
    } else {
        rows(db, "select * from project_tasks where project_id = any($1) order by created_at asc", project_ids).await?
    };
    if tickets.is_empty() {
        return Ok(Vec::new());
    }
    let mut projects: Vec<String> = Vec::new();
    for project in tickets.iter().filter_map(|row| text(row, "project_id")) {
        if !projects.contains(&project) {
            projects.push(project);
        }
    }
    let ticket_ids: Vec<String> = tickets.iter().filter_map(|row| text(row, "id")).collect();
    let workstreams = list_workstreams_for_project_tasks(db, &ticket_ids).await?;
    let (integrations, labels) = load_integrations_for_projects(db, &projects).await?;
    let design = load_design_meta(db, &tickets).await?;
    let contexts = load_worker_contexts(db, &projects).await?;
    let results = load_run_results(db, &workstream_ids(&workstreams)).await?;
    let mut by_task: HashMap<&str, Vec<Value>> = HashMap::new();
    for ws in &workstreams {
        let Some(task) = ws["projectTaskId"].as_str().filter(|task| !task.is_empty()) else { continue };
        by_task.entry(task).or_default().push(map_workstream(ws, ws["id"].as_str().and_then(|id| results.get(id))));
    }
    let mut cards: Vec<Value> = tickets
        .iter()
        .map(|row| {
            let project = text(row, "project_id").unwrap_or_default();
            let page = Page {
                workstreams: text(row, "id").and_then(|id| by_task.remove(id.as_str())).unwrap_or_default(),
                integrations: integrations.get(&project).map(Vec::as_slice).unwrap_or_default(),
                labels: &labels,
                design: &design,
                worker: worker_for(row, &contexts),
            };
            map_task_summary(row, page)
        })
        .collect();
    let rank = |card: &Value| card["status"].as_str().and_then(status_rank).unwrap_or(0);
    cards.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a["sortOrder"].as_f64().partial_cmp(&b["sortOrder"].as_f64()).unwrap_or(std::cmp::Ordering::Equal))
            .then_with(|| a["createdAt"].as_str().cmp(&b["createdAt"].as_str()))
    });
    Ok(cards)
}

/* ------------------------------------------------------------------ */
/* Ticket commands that only write the row (`CommandService`)           */
/* ------------------------------------------------------------------ */

/// `{ taskId, task }`: the ticket's board card after the write.
pub async fn task_result(db: &PgPool, task_id: &str, project_id: &str) -> anyhow::Result<Value> {
    let cards = list_project_task_views(db, &[project_id.to_string()]).await?;
    let task = cards.into_iter().find(|card| card["id"].as_str() == Some(task_id)).unwrap_or(Value::Null);
    Ok(json!({ "taskId": task_id, "task": task }))
}

/// A ticket write that changes the row alone.
pub enum TicketWrite<'a> {
    /// Display state only: status, sync snapshot and `updated_at` stay.
    Ignore(&'a ProjectTaskIgnore),
    /// Only a choice: it never starts, approves, retries or merges anything.
    Worker(&'a ProjectTaskWorker),
    Assign(&'a ProjectTaskAssign),
}

/// `value?.trim() || null`.
fn trimmed_or_null(value: Option<&str>) -> Option<String> {
    value.map(js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

/// Write one ticket and tell open boards; `{ taskId, task }` with its card.
pub async fn write_ticket(db: &PgPool, write: TicketWrite<'_>) -> anyhow::Result<Result<Value, String>> {
    let task_id = match &write {
        TicketWrite::Ignore(input) => &input.task_id,
        TicketWrite::Worker(input) => &input.task_id,
        TicketWrite::Assign(input) => &input.task_id,
    };
    let mut tx = db.begin().await?;
    let found = sqlx::query("select * from project_tasks where id = $1 for update").bind(task_id).fetch_optional(&mut *tx).await?;
    let Some(task) = found.as_ref().map(node_row) else { return Ok(Err(UNKNOWN_TASK.into())) };
    match write {
        TicketWrite::Ignore(input) => {
            if input.ignored && !js::truthy(task.get("external_source")) {
                return Ok(Err("Only tickets imported from an external tracker can be ignored.".into()));
            }
            sqlx::query("update project_tasks set ignored_at = case when $2::boolean then now() else null end where id = $1")
                .bind(task_id)
                .bind(input.ignored)
                .execute(&mut *tx)
                .await?;
        }
        TicketWrite::Worker(input) => {
            if ticket_kind(&task) == "design" {
                return Ok(Err("Design tickets run the design loop; a worker harness does not apply to them.".into()));
            }
            let adapter = trimmed_or_null(input.adapter.as_deref());
            let chosen = |value: Option<&str>| adapter.as_ref().and_then(|_| trimmed_or_null(value));
            sqlx::query("update project_tasks set worker_adapter = $2, worker_model = $3, worker_profile_id = $4, updated_at = now() where id = $1")
                .bind(task_id)
                .bind(&adapter)
                .bind(chosen(input.model.as_deref()))
                .bind(chosen(input.profile_id.as_deref()))
                .execute(&mut *tx)
                .await?;
        }
        TicketWrite::Assign(input) => {
            let field = |given: &Option<Option<String>>, column: &str| match given {
                None => text(&task, column),
                Some(value) => trimmed_or_null(value.as_deref()),
            };
            sqlx::query("update project_tasks set assignee_id = $2, assignee_name = $3, assignee_email = $4, updated_at = now() where id = $1")
                .bind(task_id)
                .bind(field(&input.assignee_id, "assignee_id"))
                .bind(field(&input.assignee_name, "assignee_name"))
                .bind(field(&input.assignee_email, "assignee_email"))
                .execute(&mut *tx)
                .await?;
        }
    }
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    tx.commit().await?;
    Ok(Ok(task_result(db, task_id, &text(&task, "project_id").unwrap_or_default()).await?))
}

const UNKNOWN_TASK: &str = "Unknown planning task";

/// Delete a ticket. Its workstreams stay, unlinked; a note it was the last
/// ticket of returns to shaping. `{ taskId, detachedWorkstreams }`, with
/// `revertedNoteId` and `noteProjectId` when a note returned.
pub async fn delete_ticket(db: &PgPool, task_id: &str) -> anyhow::Result<Result<Value, String>> {
    let mut tx = db.begin().await?;
    let exists: Option<String> = sqlx::query_scalar("select id from project_tasks where id = $1 for update").bind(task_id).fetch_optional(&mut *tx).await?;
    if exists.is_none() {
        return Ok(Err(UNKNOWN_TASK.into()));
    }
    let detached: i32 = sqlx::query_scalar("select count(*)::int from workstreams where project_task_id = $1").bind(task_id).fetch_one(&mut *tx).await?;
    let mut notes: Vec<String> = Vec::new();
    for sql in ["select note_id from project_note_tickets where task_id = $1", "select id from project_notes where promoted_task_id = $1"] {
        for note in sqlx::query_scalar::<_, String>(sql).bind(task_id).fetch_all(&mut *tx).await? {
            if !notes.contains(&note) {
                notes.push(note);
            }
        }
    }
    sqlx::query("update workstreams set project_task_id = null where project_task_id = $1").bind(task_id).execute(&mut *tx).await?;
    sqlx::query("delete from project_note_tickets where task_id = $1").bind(task_id).execute(&mut *tx).await?;
    let mut reverted: Option<(String, String)> = None;
    for note in &notes {
        let remaining: Option<String> = sqlx::query_scalar("select task_id from project_note_tickets where note_id = $1 order by created_at asc limit 1")
            .bind(note)
            .fetch_optional(&mut *tx)
            .await?;
        if let Some(remaining) = remaining {
            sqlx::query(
                "update project_notes
                    set status = 'archived', promoted_task_id = $2,
                        promoted_at = coalesce(promoted_at, now()),
                        archived_at = coalesce(archived_at, now()), archived_from = null,
                        revision = revision + 1, updated_at = now()
                  where id = $1 and status in ('archived','promoted')",
            )
            .bind(note)
            .bind(remaining)
            .execute(&mut *tx)
            .await?;
            continue;
        }
        let changed: Option<(String, String)> = sqlx::query_as(
            "update project_notes
                set status = 'shaping', promoted_task_id = null, promoted_at = null,
                    archived_at = null, archived_from = null,
                    revision = revision + 1, updated_at = now()
              where id = $1 and status in ('archived','promoted') and archived_from is null
              returning id, project_id",
        )
        .bind(note)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(changed) = changed {
            sqlx::query("update note_refinement_items set state = 'proposed', reason = '', updated_at = now() where note_id = $1 and state = 'promoted'")
                .bind(note)
                .execute(&mut *tx)
                .await?;
            reverted = Some(changed);
        }
    }
    sqlx::query("delete from project_tasks where id = $1").bind(task_id).execute(&mut *tx).await?;
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    let mut result = json!({ "taskId": task_id, "detachedWorkstreams": detached });
    if let Some((note, project)) = reverted {
        project_notes::announce(&mut tx, &project).await?;
        result["revertedNoteId"] = json!(note);
        result["noteProjectId"] = json!(project);
    }
    tx.commit().await?;
    Ok(Ok(result))
}

/// A column's order after a move (`mergeColumnOrder`): the order the client
/// sent for the cards it knew about, with the column as it is now merged in.
/// A submitted card that left the column is dropped; one that entered it
/// since keeps its place right after the card it followed.
pub fn merge_column_order(current: &[String], submitted: &[String], moving: &str) -> Vec<String> {
    let in_column = |id: &str| id == moving || current.iter().any(|known| known == id);
    let mut merged: Vec<String> = Vec::new();
    for id in submitted {
        if in_column(id) && !merged.contains(id) {
            merged.push(id.clone());
        }
    }
    if !merged.iter().any(|id| id == moving) {
        merged.push(moving.to_string());
    }
    let mut anchor: isize = -1;
    for id in current {
        if id == moving {
            continue;
        }
        if let Some(at) = merged.iter().position(|known| known == id) {
            anchor = at as isize;
            continue;
        }
        anchor += 1;
        merged.insert(anchor as usize, id.clone());
    }
    merged
}
/// A project's ticket by internal id or tracker identifier (COR-12); the internal id wins (`findProjectTaskRow`).
pub async fn find_project_task_row(db: &PgPool, project_id: &str, id_or_identifier: &str) -> sqlx::Result<Option<Map<String, Value>>> {
    let row = sqlx::query("select * from project_tasks where project_id=$2 and (id=$1 or upper(external_identifier)=upper($1)) order by (id=$1) desc limit 1")
        .bind(js::trim(id_or_identifier))
        .bind(project_id)
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().map(node_row))
}

const TICKET_SEARCH_LIMIT: i64 = 20;
const TICKET_SEARCH_MAX_TERMS: usize = 8;
const TICKET_SEARCH_EXCERPT: usize = 160;
const TICKET_SEARCH_FIELDS: [&str; 5] = [
    "t.id",
    "coalesce(t.external_identifier, t.external_metadata->>'identifier', '')",
    "t.title",
    "t.objective",
    "coalesce(t.external_metadata->'labels', '[]'::jsonb)::text",
];

fn like_pattern(term: &str) -> String {
    let mut escaped = String::from("%");
    for c in term.chars() {
        if matches!(c, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped.push('%');
    escaped
}

/// The body around the first matching word (`bodyExcerpt`), in UTF-16 units.
fn body_excerpt(body: &str, terms: &[String]) -> Option<String> {
    let lower = body.to_lowercase();
    let at = terms.iter().filter_map(|term| lower.find(term.as_str()).map(|byte| js::length(&lower[..byte]))).min()?;
    let start = at.saturating_sub(TICKET_SEARCH_EXCERPT / 4);
    let text = js::slice(body, start, start + TICKET_SEARCH_EXCERPT);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let more = start + TICKET_SEARCH_EXCERPT < js::length(body);
    Some(format!("{}{text}{}", if start > 0 { "…" } else { "" }, if more { "…" } else { "" }))
}

/// Search a project's tickets, open and settled, by id, tracker identifier,
/// title, body and labels; every word must appear in one of them (`searchProjectTasks`).
pub async fn search_project_tasks(db: &PgPool, project_id: &str, query: &str) -> anyhow::Result<Value> {
    let whole = js::trim(query).to_string();
    let mut terms: Vec<String> = Vec::new();
    for term in whole.to_lowercase().split_whitespace() {
        if !terms.iter().any(|known| known == term) {
            terms.push(term.to_string());
        }
    }
    terms.truncate(TICKET_SEARCH_MAX_TERMS);
    if terms.is_empty() {
        return Ok(json!({ "query": whole, "total": 0, "tickets": [] }));
    }
    let conditions: Vec<String> = (0..terms.len())
        .map(|index| format!("({})", TICKET_SEARCH_FIELDS.iter().map(|field| format!("{field} ilike ${}", index + 5)).collect::<Vec<_>>().join(" or ")))
        .collect();
    let sql = format!(
        "select t.*, count(*) over() as search_total from project_tasks t
          where t.project_id = $1 and {}
          order by (upper(t.id) = upper($2) or upper({}) = upper($2)) desc,
                   (t.status not in ('done', 'cancelled')) desc,
                   (t.title ilike $3) desc,
                   t.updated_at desc, t.id
          limit $4",
        conditions.join(" and "),
        TICKET_SEARCH_FIELDS[1]
    );
    let mut statement = sqlx::query(&sql).bind(project_id).bind(&whole).bind(like_pattern(&whole)).bind(TICKET_SEARCH_LIMIT);
    for term in &terms {
        statement = statement.bind(like_pattern(term));
    }
    let rows = statement.fetch_all(db).await?;
    let mut total = 0.0;
    let mut tickets = Vec::new();
    for row in &rows {
        let row = node_row(row);
        total = js::to_number(row.get("search_total"));
        let metadata = parse_json(row.get("external_metadata").cloned());
        let labels: Vec<Value> = metadata.get("labels").and_then(Value::as_array).map(|labels| labels.iter().filter(|label| label.is_string()).cloned().collect()).unwrap_or_default();
        let text = |value: Option<&Value>| js::to_string(value).unwrap_or_default();
        let identifier = match row.get("external_identifier").filter(|value| !value.is_null()) {
            Some(value) => text(Some(value)),
            None => text(metadata.get("identifier")),
        };
        let values = [
            ("id", text(row.get("id"))),
            ("externalIdentifier", identifier.clone()),
            ("title", text(row.get("title"))),
            ("body", text(row.get("objective"))),
            ("labels", labels.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        ];
        let matched: Vec<&str> = values.iter().filter(|(_, value)| terms.iter().any(|term| value.to_lowercase().contains(term.as_str()))).map(|(field, _)| *field).collect();
        let mut ticket = Map::new();
        ticket.insert("id".into(), json!(values[0].1));
        ticket.insert("title".into(), json!(values[2].1));
        ticket.insert("status".into(), json!(text(row.get("status"))));
        ticket.insert("kind".into(), json!(js::to_string(row.get("kind")).unwrap_or_else(|| "feature".into())));
        ticket.insert("externalIdentifier".into(), if identifier.is_empty() { Value::Null } else { json!(identifier) });
        ticket.insert("externalUrl".into(), row.get("external_url").cloned().unwrap_or(Value::Null));
        ticket.insert("labels".into(), Value::Array(labels));
        ticket.insert("matched".into(), json!(matched));
        if matched.contains(&"body") {
            if let Some(excerpt) = body_excerpt(&values[3].1, &terms) {
                ticket.insert("excerpt".into(), json!(excerpt));
            }
        }
        tickets.push(Value::Object(ticket));
    }
    Ok(json!({ "query": whole, "total": total, "tickets": tickets }))
}

#[cfg(test)]
mod tests {
    use super::merge_column_order;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn a_stale_column_merges_instead_of_refusing() {
        assert_eq!(merge_column_order(&ids(&["a", "b"]), &ids(&["b", "m", "a"]), "m"), ids(&["b", "m", "a"]));
        assert_eq!(merge_column_order(&ids(&["a", "n", "b"]), &ids(&["a", "b", "m", "gone"]), "m"), ids(&["a", "n", "b", "m"]));
        assert_eq!(merge_column_order(&ids(&["n", "a"]), &ids(&["m", "a", "m"]), "m"), ids(&["n", "m", "a"]));
    }
}
