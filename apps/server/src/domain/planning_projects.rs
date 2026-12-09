//! A project's planning as a whole: what Planning opens on (its PM threads,
//! settings, plan, breakouts and initiatives), a new PM thread, the canvas
//! agent's conversation and saving the planning settings. Port of
//! `PlanningService.list`, `create`, `openCanvas`, `ticketCanvasConversation`,
//! `singleConversation`, `settings` and `saveSettings`
//! (`apps/api/src/domain/planning.ts`), behind
//! `GET`/`POST /api/projects/:id/planning`, `POST …/planning/canvas` and
//! `PUT …/planning/settings`.

use anyhow::Result;
use autopilot_contracts::planning::PlanningSettings;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::iso;
use crate::domain::ids::new_id;
use crate::domain::initiatives::list_initiatives;
use crate::domain::planning::{breakouts, conversation_kind, plan};
use crate::domain::planning_actions::{changed, settings, thrown};
use crate::domain::tool_input::{self, Fields};

const PROJECT_NOT_FOUND: &str = "Project not found";

async fn require_project(db: &PgPool, project_id: &str) -> Result<()> {
    let found: Option<String> = sqlx::query_scalar("select id from projects where id=$1").bind(project_id).fetch_optional(db).await?;
    found.map(|_| ()).ok_or_else(|| thrown(PROJECT_NOT_FOUND))
}

/// `GET /api/projects/:id/planning`: the PM threads and breakouts (never the
/// canvas or agent conversations, PM threads first so Planning lands on the
/// overview), the settings, the plan, every breakout and the initiatives.
pub async fn overview(db: &PgPool, project_id: &str) -> Result<Value> {
    require_project(db, project_id).await?;
    let conversations: Vec<Value> = sqlx::query(
        "select id, project_id, title, kind, updated_at from planning_conversations
          where project_id=$1 and kind not in ('canvas','agent')
          order by (kind='pm') desc, updated_at desc, id",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?
    .iter()
    .map(|row| -> Result<Value> {
        Ok(json!({
            "id": row.try_get::<String, _>("id")?,
            "projectId": row.try_get::<String, _>("project_id")?,
            "title": row.try_get::<String, _>("title")?,
            "updatedAt": iso(row.try_get("updated_at")?),
            "kind": conversation_kind(row.try_get::<Option<String>, _>("kind")?.as_deref()),
        }))
    })
    .collect::<Result<_>>()?;
    let settings = settings(db, project_id).await?;
    let plan = plan(db, project_id).await?;
    let breakouts = breakouts(db, "project_id", project_id).await?;
    let initiatives = list_initiatives(&mut *db.acquire().await?, project_id).await?;
    Ok(json!({
        "conversations": conversations,
        "settings": settings,
        "plan": plan,
        "breakouts": breakouts,
        "initiatives": initiatives,
    }))
}

/// `POST /api/projects/:id/planning`: a new PM thread (`create`).
pub async fn create(db: &PgPool, project_id: &str, body: &Value) -> Result<Value> {
    let mut fields = Fields::new(Some(body));
    let title = fields.text_or("title", true, 1, 160, "Project manager");
    fields.finish()?;
    settings(db, project_id).await?;
    let row = sqlx::query("insert into planning_conversations(id,project_id,title) values($1,$2,$3) returning id, title, updated_at")
        .bind(new_id("pconv"))
        .bind(project_id)
        .bind(&title)
        .fetch_one(db)
        .await?;
    let id: String = row.try_get("id")?;
    changed(db, project_id, &id).await?;
    Ok(json!({ "id": id, "projectId": project_id, "title": row.try_get::<String, _>("title")?, "updatedAt": iso(row.try_get("updated_at")?) }))
}

/// `POST /api/projects/:id/planning/canvas`: the canvas agent's conversation,
/// one per project, or one per design ticket with `designTaskId` (`fresh`
/// replaces a ticket's with a new one, so no harness session resumes and its
/// run tokens stop working). Opened the first time and returned after.
pub async fn open_canvas(db: &PgPool, project_id: &str, body: &Value) -> Result<Value> {
    let mut fields = Fields::new(Some(body));
    let title = fields.text_or("title", true, 1, 160, "Design canvas");
    let design_task_id = fields.text("designTaskId", true, 1, 64, true);
    let fresh = fields.flag("fresh", false);
    fields.finish()?;
    require_project(db, project_id).await?;
    if fresh && design_task_id.is_none() {
        return Err(thrown("Only a design ticket's agent conversation can be started fresh."));
    }
    let row = match &design_task_id {
        Some(task_id) => ticket_canvas_conversation(db, project_id, task_id, &title, fresh).await?,
        None => canvas_conversation(db, project_id, &title).await?,
    };
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "projectId": row.try_get::<String, _>("project_id")?,
        "title": row.try_get::<String, _>("title")?,
        "updatedAt": iso(row.try_get("updated_at")?),
        "kind": conversation_kind(row.try_get::<Option<String>, _>("kind")?.as_deref()),
        "designTaskId": row.try_get::<Option<String>, _>("design_task_id")?,
    }))
}

const CONVERSATION_COLUMNS: &str = "id, project_id, title, kind, design_task_id, updated_at";

/// A design ticket's own canvas conversation (`ticketCanvasConversation`).
async fn ticket_canvas_conversation(db: &PgPool, project_id: &str, task_id: &str, title: &str, fresh: bool) -> Result<PgRow> {
    let ticket: Option<String> =
        sqlx::query_scalar("select id from project_tasks where id=$1 and project_id=$2 and kind='design'").bind(task_id).bind(project_id).fetch_optional(db).await?;
    if ticket.is_none() {
        return Err(thrown("Design ticket not found"));
    }
    let find = format!("select {CONVERSATION_COLUMNS} from planning_conversations where kind='canvas' and design_task_id=$1");
    if fresh {
        sqlx::query("delete from planning_conversations where kind='canvas' and design_task_id=$1").bind(task_id).execute(db).await?;
    }
    if let Some(existing) = sqlx::query(&find).bind(task_id).fetch_optional(db).await? {
        return Ok(existing);
    }
    sqlx::query("insert into planning_conversations(id,project_id,title,kind,design_task_id) values($1,$2,$3,'canvas',$4) on conflict do nothing")
        .bind(new_id("pconv"))
        .bind(project_id)
        .bind(title)
        .bind(task_id)
        .execute(db)
        .await?;
    sqlx::query(&find).bind(task_id).fetch_optional(db).await?.ok_or_else(|| thrown("Could not open the design ticket's agent conversation."))
}

/// The project's one canvas conversation (`singleConversation` with `canvas`).
async fn canvas_conversation(db: &PgPool, project_id: &str, title: &str) -> Result<PgRow> {
    let find = format!("select {CONVERSATION_COLUMNS} from planning_conversations where project_id=$1 and kind='canvas' and design_task_id is null");
    if let Some(existing) = sqlx::query(&find).bind(project_id).fetch_optional(db).await? {
        return Ok(existing);
    }
    sqlx::query("insert into planning_conversations(id,project_id,title,kind) values($1,$2,$3,'canvas') on conflict do nothing")
        .bind(new_id("pconv"))
        .bind(project_id)
        .bind(title)
        .execute(db)
        .await?;
    sqlx::query(&find).bind(project_id).fetch_optional(db).await?.ok_or_else(|| thrown("Could not open the canvas agent's conversation."))
}

/// `PUT /api/projects/:id/planning/settings` (`saveSettings`): the settings
/// as the contracts parse them, stored under `configuration.planning`, then
/// the `projects` hint.
pub async fn save_settings(db: &PgPool, project_id: &str, body: Option<&Value>) -> Result<PlanningSettings> {
    let mut settings: PlanningSettings = tool_input::parse(body)?;
    require_project(db, project_id).await?;
    // A worker or PM harness the project does not allow is not kept, as the default harness is not:
    // every investigation and PM turn would otherwise keep asking for it.
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id=$1").bind(project_id).fetch_one(db).await?;
    let policy = autopilot_contracts::views::project_harness_policy(&crate::db::stored_json(&configuration.unwrap_or(Value::Null)));
    let allowed = |adapter: &Option<String>| adapter.as_deref().is_none_or(|adapter| adapter.is_empty() || autopilot_contracts::views::project_allows_harness(&policy, adapter));
    if !allowed(&settings.worker_adapter) {
        settings.worker_adapter = None;
        settings.worker_model = None;
    }
    if !allowed(&settings.adapter) {
        settings.adapter = None;
        settings.model = None;
    }
    let mut tx = db.begin().await?;
    sqlx::query("update projects set configuration=jsonb_set(configuration,'{planning}',$2::jsonb),updated_at=now() where id=$1")
        .bind(project_id)
        .bind(serde_json::to_value(&settings)?)
        .execute(&mut *tx)
        .await?;
    crate::stream::publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    Ok(settings)
}
