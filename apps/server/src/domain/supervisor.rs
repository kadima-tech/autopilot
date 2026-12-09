//! The Head of Product's reads: port of `SupervisorService.overview`, its
//! delegations and its chat projection (`apps/api/src/domain/supervisor.ts`).
//! Sending, stopping and the supervisor agent start turns held in the
//! TypeScript API's memory, so they stay there with its own `overview`,
//! which the agent and voice read.

use std::collections::HashSet;

use autopilot_contracts::chat::{
    chat_entries_from_events, intent_activity_entries, ChatEntry, ChatEntryKind, ChatEventRow, ChatProjection, ChatRole, ChatWidget, WidgetKind,
    INTENT_ACTIVITY_TYPES,
};
use autopilot_contracts::agent_threads::AGENT_THREAD_EVENT;
use autopilot_contracts::initiatives::InitiativeStatus;
use autopilot_contracts::pm_reports::{PmReport, PmReportKind, PM_REPORT_EVENT};
use autopilot_contracts::supervisor::{
    project_conditions, ProjectCondition, SupervisorCoverage, SupervisorInitiative, SupervisorProject, SupervisorReport, SUPERVISOR_ID,
    SUPERVISOR_INITIATIVE_SUMMARY_MAX, SUPERVISOR_LIMITS,
};
use autopilot_contracts::voice::VOICE_CHAT_ID;
use autopilot_contracts::{js, parse_opt};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::{iso, stored_object};
use crate::domain::initiatives::{list_initiatives, InitiativeView};
use crate::domain::{agent_threads, views};

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

fn supervisor_chat_ids() -> Vec<&'static str> {
    vec![SUPERVISOR_ID, VOICE_CHAT_ID]
}

/// A project's initiative one level up: the outcome and its standing (`supervisorInitiative`).
fn supervisor_initiative(initiative: &InitiativeView) -> SupervisorInitiative {
    let summary = js::trim(&initiative.summary).to_string();
    let summary = if js::length(&summary) > SUPERVISOR_INITIATIVE_SUMMARY_MAX {
        let cut = js::slice(&summary, 0, SUPERVISOR_INITIATIVE_SUMMARY_MAX - 1);
        format!("{}…", cut.trim_end_matches(js::is_whitespace))
    } else {
        summary
    };
    SupervisorInitiative {
        id: initiative.id.clone(),
        title: initiative.title.clone(),
        summary,
        owner: initiative.owner.clone(),
        status: initiative.status.as_str().to_string(),
        status_label: initiative.status_label.to_string(),
        tone: initiative.tone.to_string(),
        headline: initiative.headline.clone(),
        updated_at: initiative.updated_at.clone(),
    }
}

/// The latest report per workstream and per open decision, newest first.
/// Reports are source events matched to `pm_reports` by their key.
async fn reports(db: &PgPool, project_id: &str) -> anyhow::Result<Vec<SupervisorReport>> {
    let rows = sqlx::query(
        "with reported as materialized (
           select e.seq,e.chat_id,e.payload,e.payload->>'dedupeKey' as dedupe_key from events e
            where e.chat_surface='planning' and e.type='pm.report'
              and e.chat_id in (select id from planning_conversations where project_id=$1))
         select distinct on (r.workstream_id, case when r.kind='needs_decision' then r.dedupe_key else '' end)
           e.seq,e.chat_id,e.payload,w.status,
           exists(select 1 from attention_items a where a.workstream_id=w.id and a.dedupe_key=e.payload->>'attentionKey') as unresolved
         from reported e join pm_reports r on r.dedupe_key=e.dedupe_key and r.conversation_id=e.chat_id
         join workstreams w on w.id=r.workstream_id
         where r.project_id=$1 and w.project_id=$1 and not w.archived
         order by r.workstream_id, case when r.kind='needs_decision' then r.dedupe_key else '' end, e.seq desc",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let mut reports = Vec::new();
    for row in rows {
        let Some(report) = parse_opt::<PmReport>(&Value::Object(stored_object(row.try_get("payload")?))) else { continue };
        reports.push(SupervisorReport {
            seq: row.try_get("seq")?,
            conversation_id: row.try_get::<Option<String>, _>("chat_id")?.unwrap_or_default(),
            report,
            unresolved: row.try_get::<Option<bool>, _>("unresolved")?.unwrap_or(false),
        });
    }
    reports.sort_by_key(|report| std::cmp::Reverse(report.seq));
    Ok(reports)
}

/// Whether a project's newest report certifies its current health (`coverage`).
fn coverage(reports: &[SupervisorReport], work: &[&Value]) -> SupervisorCoverage {
    let newest = reports.first().map(|report| report.report.occurred_at.as_str()).filter(|at| !at.is_empty());
    let Some(parsed) = newest.and_then(js::parse_date_ms) else { return SupervisorCoverage::Missing };
    if js::now_ms() - parsed > DAY_MS {
        return SupervisorCoverage::Older;
    }
    let covered: HashSet<&str> = reports.iter().map(|report| report.report.workstream_id.as_str()).collect();
    if work.iter().any(|view| !covered.contains(view["id"].as_str().unwrap_or_default())) {
        SupervisorCoverage::Partial
    } else {
        SupervisorCoverage::Current
    }
}

async fn delegations(db: &PgPool) -> anyhow::Result<Vec<Value>> {
    let rows = sqlx::query(
        "select e.seq,e.payload,e.created_at,p.name,t.status,t.summary,t.error
           from events e join projects p on p.id=e.payload->>'projectId'
           join planning_conversations c on c.id=e.payload->>'conversationId' and c.project_id=p.id and c.kind='pm'
           left join chat_turns t on t.id=e.payload->>'turnId' and t.conversation_id=c.id
           where e.chat_surface='supervisor' and e.chat_id=any($1::text[]) and e.type='supervisor.delegated'
           order by e.seq desc limit 200",
    )
    .bind(supervisor_chat_ids())
    .fetch_all(db)
    .await?;
    rows.iter()
        .map(|row| {
            let mut delegation = Map::new();
            delegation.insert("seq".into(), json!(row.try_get::<i64, _>("seq")?));
            delegation.extend(stored_object(row.try_get("payload")?));
            let status: Option<String> = row.try_get("status")?;
            let state = match status.as_deref() {
                Some("running") => "acknowledged",
                Some("completed") => "responded",
                Some(ended @ ("failed" | "cancelled")) => ended,
                _ => "queued",
            };
            let summary: Option<String> = row.try_get("summary")?;
            let error: Option<String> = row.try_get("error")?;
            delegation.insert("projectName".into(), json!(row.try_get::<String, _>("name")?));
            delegation.insert("createdAt".into(), json!(iso(row.try_get("created_at")?)));
            delegation.insert("state".into(), json!(state));
            // A completed PM turn is a response, never a completed engineering outcome.
            delegation.insert("response".into(), json!(summary.or(error)));
            Ok(Value::Object(delegation))
        })
        .collect()
}

/// The profile the Head of Product and the voice agent work for. They are one
/// conversation each, so they belong to the default profile and see only its
/// projects; other profiles are refused their routes (`profile_scope`).
pub const SUPERVISOR_PROFILE: &str = autopilot_contracts::profiles::DEFAULT_PROFILE_ID;

/// The operator's portfolio (`SupervisorService.overview`): the
/// [`SUPERVISOR_PROFILE`]'s projects.
pub async fn overview(db: &PgPool) -> anyhow::Result<Value> {
    let projects = sqlx::query("select id,name,stage from projects where owner_profile_id=$1 order by sort_order,name,id")
        .bind(SUPERVISOR_PROFILE)
        .fetch_all(db)
        .await?;
    let views = views::list_workstream_views(db, false, SUPERVISOR_PROFILE).await?;
    let mut result: Vec<SupervisorProject> = Vec::new();
    for project in &projects {
        let id: String = project.try_get("id")?;
        let conversation_id: Option<String> =
            sqlx::query_scalar("select id from planning_conversations where project_id=$1 and kind='pm' order by updated_at desc,id limit 1")
                .bind(&id)
                .fetch_optional(db)
                .await?;
        let reports = reports(db, &id).await?;
        let work: Vec<&Value> = views.iter().filter(|view| view["projectId"].as_str() == Some(id.as_str())).collect();
        let attention: i32 = sqlx::query_scalar(
            "select count(*)::int from attention_items a join workstreams w on w.id=a.workstream_id where w.project_id=$1 and not w.archived",
        )
        .bind(&id)
        .fetch_one(db)
        .await?;
        let coverage = coverage(&reports, &work);
        let unresolved_kind = |kinds: &[PmReportKind]| reports.iter().any(|report| report.unresolved && kinds.contains(&report.report.kind));
        let blocked = unresolved_kind(&[PmReportKind::Blocked, PmReportKind::NeedsDecision]);
        let failed = work.iter().any(|view| view["presentation"]["stopped"] == json!(true) || view["presentation"]["state"] == "run_failed")
            || unresolved_kind(&[PmReportKind::Failed]);
        let conditions = project_conditions(&reports, blocked, failed, attention > 0, Some(coverage == SupervisorCoverage::Current));
        let initiatives = {
            let mut conn = db.acquire().await?;
            list_initiatives(&mut conn, &id).await?
        };
        let mut open: Vec<&InitiativeView> = initiatives.iter().filter(|initiative| initiative.status != InitiativeStatus::SignedOff).collect();
        let at = |initiative: &InitiativeView| js::parse_date_ms(&initiative.updated_at).unwrap_or(f64::NAN);
        open.sort_by(|a, b| at(b).partial_cmp(&at(a)).unwrap_or(std::cmp::Ordering::Equal));
        let source_at = reports.first().map(|report| report.report.occurred_at.clone());
        result.push(SupervisorProject {
            name: project.try_get("name")?,
            stage: project.try_get::<Option<String>, _>("stage")?.unwrap_or_default(),
            conversation_id,
            conditions,
            // Work executing or about to, not everything still in play.
            active_work: work.iter().filter(|view| matches!(view["presentation"]["state"].as_str(), Some("working" | "queued"))).count() as i64,
            reports,
            source_at,
            coverage,
            initiatives_signed_off: (initiatives.len() - open.len()) as i64,
            initiatives: open.into_iter().map(supervisor_initiative).collect(),
            id,
        });
    }
    let attention_count = result
        .iter()
        .filter(|project| {
            project.conditions.iter().any(|condition| matches!(condition, ProjectCondition::Blocked | ProjectCondition::AtRisk | ProjectCondition::NeedsDecision))
        })
        .count();
    Ok(json!({
        "readAt": js::now_iso(),
        "limits": SUPERVISOR_LIMITS,
        "projects": result,
        "attentionCount": attention_count,
        "delegations": delegations(db).await?,
    }))
}

/* The chat */

/// Messages as text, the agent's work folded into intent-only activity like a PM chat (`SUPERVISOR_PROJECTION`).
struct SupervisorProjection;

impl ChatProjection for SupervisorProjection {
    type State = ();

    fn activity_types(&self) -> &[&str] {
        INTENT_ACTIVITY_TYPES
    }

    fn prepare(&self, _rows: &[ChatEventRow]) {}

    fn entries(&self, row: &ChatEventRow, _state: &()) -> Vec<ChatEntry> {
        if INTENT_ACTIVITY_TYPES.contains(&row.kind.as_str()) {
            return intent_activity_entries(row);
        }
        let text = |key: &str| js::to_string(row.payload.get(key)).unwrap_or_else(|| "undefined".into());
        let mut entry = ChatEntry {
            key: format!("supervisor:{}", row.seq),
            seq: Some(row.seq),
            turn_id: row.turn_id.clone(),
            created_at: row.created_at.clone(),
            role: ChatRole::System,
            kind: ChatEntryKind::Text,
            event_type: None,
            text: None,
            attachments: None,
            activity: None,
            widget: None,
            delivery: None,
            author: None,
        };
        if row.kind == AGENT_THREAD_EVENT {
            // One line per question the Head of Product asked a PM; the thread fills in when the page is read.
            entry.kind = ChatEntryKind::Widget;
            entry.event_type = Some(row.kind.clone());
            entry.widget = Some(ChatWidget { kind: WidgetKind::AgentThread, data: json!({ "threadId": text("threadId"), "exchangeId": text("exchangeId") }) });
        } else {
            entry.role = if row.kind != "user.message" {
                ChatRole::Agent
            } else if row.payload.get("origin").and_then(Value::as_str) == Some("system") {
                ChatRole::System
            } else {
                ChatRole::User
            };
            entry.text = Some(text("text"));
        }
        vec![entry]
    }
}

/// A supervisor chat page (`SupervisorService.project`). The newest page of
/// the Head of Product's chat ends with the unresolved escalations, as live
/// views of the PM reports they come from.
pub async fn chat_entries(db: &PgPool, id: &str, before: Option<i64>, limit: i64, turn_running: bool) -> anyhow::Result<(Value, bool)> {
    let mut types = vec!["user.message", "agent.message", AGENT_THREAD_EVENT];
    types.extend(INTENT_ACTIVITY_TYPES);
    let rows = sqlx::query(
        "select e.seq,e.turn_id,e.type,e.payload,e.created_at from events e
         where e.chat_surface='supervisor' and e.chat_id=$1 and ($2::bigint is null or e.seq<$2)
           and e.type = any($4::text[]) and coalesce(e.payload->>'final','true')<>'false'
           and (e.type<>'agent.message' or coalesce(e.payload->>'text','')<>'')
           and not exists (select 1 from jsonb_array_elements_text(e.payload->'projectIds') as scoped(project_id)
             where not exists(select 1 from projects p where p.id=scoped.project_id))
         order by e.seq desc limit $3",
    )
    .bind(id)
    .bind(before)
    .bind(limit + 1)
    .bind(&types)
    .fetch_all(db)
    .await?;
    let has_older = rows.len() as i64 > limit;
    let rows: Vec<ChatEventRow> = rows
        .iter()
        .take(limit as usize)
        .map(|row| {
            Ok(ChatEventRow {
                seq: row.try_get("seq")?,
                kind: row.try_get("type")?,
                payload: stored_object(row.try_get("payload")?),
                created_at: iso(row.try_get("created_at")?),
                turn_id: row.try_get("turn_id")?,
            })
        })
        .collect::<sqlx::Result<_>>()?;
    let entries = chat_entries_from_events(&SupervisorProjection, &rows, before.is_none() && turn_running);
    let mut entries = serde_json::to_value(agent_threads::with_threads(db, entries).await?)?;
    if before.is_none() && id != VOICE_CHAT_ID {
        let overview = overview(db).await?;
        let list = entries.as_array_mut().expect("entries are a list");
        for project in overview["projects"].as_array().into_iter().flatten() {
            for source in project["reports"].as_array().into_iter().flatten().filter(|report| report["unresolved"] == json!(true)) {
                let mut data = source["report"].as_object().cloned().unwrap_or_default();
                data.insert("supervisorProjectId".into(), project["id"].clone());
                data.insert("supervisorProjectName".into(), project["name"].clone());
                data.insert("supervisorSourceSeq".into(), source["seq"].clone());
                list.push(json!({
                    "key": format!("supervisor-source:{}:{}", project["id"].as_str().unwrap_or_default(), source["seq"]),
                    "seq": null,
                    "turnId": null,
                    "createdAt": source["report"]["occurredAt"],
                    "role": "system",
                    "kind": "widget",
                    "eventType": PM_REPORT_EVENT,
                    "widget": { "type": "pm.report", "data": data },
                }));
            }
        }
    }
    Ok((entries, has_older))
}
