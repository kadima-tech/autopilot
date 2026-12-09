//! The voice chat's reads: what waits on the user, checking and naming the
//! item a message is about, the views voice can open, a voice turn's tool
//! grants and objective, and why a turn reached the agent. Port of
//! `voice-pending.ts`, `voiceRoute` and `spokenTurnFailure` (`voice-fast.ts`)
//! and `VoiceService.grants` and `objective` (`voice.ts`). The tools and the
//! fast tiers are `voice_tools.rs` and `voice_fast.rs`.

use anyhow::Result;
use autopilot_contracts::harnesses::harness_short_name;
use autopilot_contracts::js;
use autopilot_contracts::voice::{
    supervisor_chat_tools, supervisor_tool_usage, voice_likely_note, voice_objective, voice_screen_problem, voice_screens, voice_sentence, voice_system_notice, VoiceScreen,
    VoiceTarget, VoiceTargetKind,
};
use axum::http::StatusCode;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::stored_json;
use crate::domain::accounts::is_credential_rejection;
use crate::domain::chat::ChatError;
use crate::domain::workspace::load_workspace;

fn refused(status: StatusCode, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(ChatError::new(status, message))
}

/// `clip`: text on one line, cut to what is comfortable to hear.
pub fn clip(text: Option<&Value>, max: usize) -> String {
    let raw = js::to_string(text).unwrap_or_default();
    let flat = raw.split(js::is_whitespace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    if js::length(&flat) > max {
        format!("{}…", js::slice(&flat, 0, max - 1))
    } else {
        flat
    }
}

/// `spokenTicket`: its tracker identifier when it has one, then its title.
pub fn spoken_ticket(identifier: Option<&Value>, title: Option<&Value>) -> String {
    let identifier = js::trim(&js::to_string(identifier).unwrap_or_default()).to_string();
    let prefix = if identifier.is_empty() { String::new() } else { format!("{identifier}, ") };
    format!("{prefix}\"{}\"", clip(title, 100))
}

fn row_json(row: &sqlx::postgres::PgRow) -> Result<Map<String, Value>> {
    let value: Value = row.try_get(0)?;
    Ok(value.as_object().cloned().unwrap_or_default())
}

/// The rows as JSON, each with its time beside it.
fn approval_rows(filter: &str) -> String {
    format!(
        "select to_jsonb(x), x.requested_at from (select a.id,a.action,a.scope,a.requested_at,w.id as workstream_id,w.title as workstream_title,w.project_id,p.name as project_name
  from approvals a join workstreams w on w.id=a.workstream_id join projects p on p.id=w.project_id
  where {filter}) x"
    )
}

fn action_rows(filter: &str) -> String {
    format!(
        "select to_jsonb(x), x.created_at from (select a.id,a.conversation_id,a.action,a.reason,a.created_at,c.project_id,p.name as project_name,
    t.title as task_title,t.external_identifier as task_identifier
  from planning_actions a join planning_conversations c on c.id=a.conversation_id join projects p on p.id=c.project_id
  left join project_tasks t on t.id=a.action->>'taskId' and t.project_id=c.project_id
  where {filter}) x"
    )
}

fn approval_description(row: &Map<String, Value>) -> String {
    let scope = row.get("scope").map(stored_json).filter(Value::is_object).unwrap_or_else(|| json!({}));
    let project = js::to_string(row.get("project_name")).unwrap_or_default();
    let place = format!("workstream \"{}\" in {project}", clip(row.get("workstream_title"), 100));
    let action = js::to_string(row.get("action")).unwrap_or_default();
    match action.as_str() {
        "tool" => {
            let fallback = json!("a tool");
            let what = scope.get("rule").filter(|rule| !rule.is_null()).or_else(|| scope.get("tool").filter(|tool| !tool.is_null())).unwrap_or(&fallback);
            format!("The agent on {place} asks to run {}.", clip(Some(what), 80))
        }
        "execute" => format!("Starting {place} is waiting for approval."),
        _ => format!("A {action} approval is waiting on {place}."),
    }
}

fn action_description(row: &Map<String, Value>) -> String {
    let action = row.get("action").map(stored_json).filter(Value::is_object).unwrap_or_else(|| json!({}));
    let ticket = if js::truthy(row.get("task_title")) { spoken_ticket(row.get("task_identifier"), row.get("task_title")) } else { "a ticket".into() };
    let what = match action.get("kind").and_then(Value::as_str) {
        Some("create_task") => format!("create the ticket \"{}\"", clip(action.get("title"), 100)),
        Some("update_task") => format!("update {ticket}"),
        Some("delegate") => format!("start a worker on {ticket}"),
        Some("decide_discovery") => format!("resolve the open discovery on {ticket}"),
        Some("refine_note") => format!("turn a note into the ticket \"{}\"", clip(action.get("title"), 100)),
        _ => js::to_string(action.get("kind")).unwrap_or_else(|| "make a change".into()).replace('_', " "),
    };
    let reason = clip(row.get("reason"), 120);
    let project = js::to_string(row.get("project_name")).unwrap_or_default();
    format!("The project manager of {project} proposes to {what}{}", if reason.is_empty() { ".".to_string() } else { format!(": {reason}") })
}

/// `loadVoiceScreens`: the views of the layout `GET /api/workspace` serves.
pub async fn load_voice_screens(db: &PgPool) -> Result<Vec<VoiceScreen>> {
    let workspace = load_workspace(db).await?;
    Ok(voice_screens(&workspace.plugins, &workspace.resolved))
}

async fn exists(db: &PgPool, sql: &str, binds: &[&str]) -> Result<Option<Map<String, Value>>> {
    let wrapped = format!("select to_jsonb(x) from ({sql}) x");
    let mut query = sqlx::query(&wrapped);
    for bind in binds {
        query = query.bind(*bind);
    }
    query.fetch_optional(db).await?.as_ref().map(row_json).transpose()
}

/// `resolveVoiceTarget`: the target's ids exist and belong together, with
/// the parent project a client may leave out filled in. A `ChatError` (400
/// or 404) otherwise.
pub async fn resolve_voice_target(db: &PgPool, input: &Value) -> Result<Value> {
    let target: VoiceTarget = autopilot_contracts::parse(input).map_err(|err| refused(StatusCode::BAD_REQUEST, err.message()))?;
    let missing = |what: &str| refused(StatusCode::NOT_FOUND, format!("{what} not found"));
    let kind = target.kind.as_str();
    let project_id = target.project_id.as_deref();
    let check_project = |id: &str| {
        let id = id.to_string();
        async move { exists(db, "select id from projects where id=$1", &[&id]).await }
    };
    let id = |value: &Option<String>| value.clone().unwrap_or_default();
    Ok(match target.kind {
        VoiceTargetKind::NeedsYou | VoiceTargetKind::HeadOfProduct => json!({ "kind": kind }),
        VoiceTargetKind::SettingsSection => json!({ "kind": kind, "section": target.section }),
        VoiceTargetKind::View => {
            if let Some(problem) = voice_screen_problem(&load_voice_screens(db).await?, target.screen.as_deref(), target.tab.as_deref()) {
                return Err(refused(StatusCode::NOT_FOUND, problem));
            }
            if let Some(project) = project_id {
                if check_project(project).await?.is_none() {
                    return Err(missing("Project"));
                }
            }
            let mut view = json!({ "kind": kind, "screen": target.screen });
            if let Some(tab) = &target.tab {
                view["tab"] = json!(tab);
            }
            if let Some(project) = project_id {
                view["projectId"] = json!(project);
            }
            view
        }
        VoiceTargetKind::Settings | VoiceTargetKind::Project | VoiceTargetKind::Board | VoiceTargetKind::Notes => {
            let mut resolved = json!({ "kind": kind });
            if let Some(project) = project_id {
                if check_project(project).await?.is_none() {
                    return Err(missing("Project"));
                }
                resolved["projectId"] = json!(project);
            }
            resolved
        }
        VoiceTargetKind::Task | VoiceTargetKind::Design => {
            let (task, project) = (id(&target.task_id), id(&target.project_id));
            if exists(db, "select id from project_tasks where id=$1 and project_id=$2", &[&task, &project]).await?.is_none() {
                return Err(missing("Ticket"));
            }
            json!({ "kind": kind, "projectId": project, "taskId": task })
        }
        VoiceTargetKind::Workstream => {
            let workstream = id(&target.workstream_id);
            let row = exists(db, "select project_id from workstreams where id=$1", &[&workstream]).await?;
            let owner = row.as_ref().and_then(|row| js::to_string(row.get("project_id")));
            match owner {
                Some(owner) if project_id.is_none_or(|project| project == owner) => json!({ "kind": kind, "projectId": owner, "workstreamId": workstream }),
                _ => return Err(missing("Workstream")),
            }
        }
        VoiceTargetKind::Decision => {
            let (action, conversation, project) = (id(&target.action_id), id(&target.conversation_id), id(&target.project_id));
            let found = exists(
                db,
                "select a.id from planning_actions a join planning_conversations c on c.id=a.conversation_id where a.id=$1 and c.id=$2 and c.project_id=$3",
                &[&action, &conversation, &project],
            )
            .await?;
            if found.is_none() {
                return Err(missing("Decision"));
            }
            json!({ "kind": kind, "projectId": project, "conversationId": conversation, "actionId": action })
        }
        VoiceTargetKind::Approval => {
            let (approval, workstream) = (id(&target.approval_id), id(&target.workstream_id));
            let row = exists(db, "select w.project_id from approvals a join workstreams w on w.id=a.workstream_id where a.id=$1 and w.id=$2", &[&approval, &workstream]).await?;
            let owner = row.as_ref().and_then(|row| js::to_string(row.get("project_id")));
            match owner {
                Some(owner) if project_id.is_none_or(|project| project == owner) => {
                    json!({ "kind": kind, "projectId": owner, "workstreamId": workstream, "approvalId": approval })
                }
                _ => return Err(missing("Approval")),
            }
        }
    })
}

/// `describeVoiceTarget`: one sentence naming a resolved target.
pub async fn describe_voice_target(db: &PgPool, target: &Value) -> Result<String> {
    let field = |key: &str| target.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let project_name = || async {
        let id = field("projectId");
        if id.is_empty() {
            return Ok::<_, anyhow::Error>(String::new());
        }
        let name: Option<String> = sqlx::query_scalar("select name from projects where id=$1").bind(&id).fetch_optional(db).await?;
        Ok(name.unwrap_or_else(|| "a project".into()))
    };
    let one = |sql: String, id: String| async move {
        let row = sqlx::query(&sql).bind(id).fetch_optional(db).await?;
        row.as_ref().map(row_json).transpose()
    };
    let kind = field("kind");
    Ok(match kind.as_str() {
        "approval" => one(approval_rows("a.id=$1"), field("approvalId")).await?.map_or_else(|| "An approval.".into(), |row| approval_description(&row)),
        "decision" => one(action_rows("a.id=$1"), field("actionId")).await?.map_or_else(|| "A proposed decision.".into(), |row| action_description(&row)),
        "task" | "design" => {
            let task = exists(db, "select title,external_identifier,status from project_tasks where id=$1", &[&field("taskId")]).await?.unwrap_or_default();
            let status = js::to_string(task.get("status")).unwrap_or_else(|| "unknown".into()).replace('_', " ");
            let ticket = spoken_ticket(task.get("external_identifier"), task.get("title"));
            let said = voice_sentence("task", &[("ticket", &ticket), ("project", &project_name().await?), ("status", &status)]);
            if kind == "design" { said.replacen("The ticket", "The design for ticket", 1) } else { said }
        }
        "workstream" => {
            let workstream = exists(db, "select title,status from workstreams where id=$1", &[&field("workstreamId")]).await?.unwrap_or_default();
            let status = js::to_string(workstream.get("status")).unwrap_or_else(|| "unknown".into()).replace('_', " ");
            format!("Workstream \"{}\" in {}, status {status}.", clip(workstream.get("title"), 100), project_name().await?)
        }
        "project" | "board" | "notes" => voice_sentence(&kind, &[("project", &project_name().await?)]),
        "head-of-product" => voice_sentence(&kind, &[]),
        "settings-section" => voice_sentence(&kind, &[("section", &clip(target.get("section"), 40))]),
        "view" => match target.get("tab").filter(|tab| !tab.is_null()) {
            Some(tab) => format!("The {} tab of the {} view.", clip(Some(tab), 40), clip(target.get("screen"), 40)),
            None => format!("The {} view.", clip(target.get("screen"), 40)),
        },
        "settings" if !field("projectId").is_empty() => format!("The settings of {}.", project_name().await?),
        "settings" => voice_sentence("settings", &[]),
        _ => "The list of everything waiting on the user.".into(),
    })
}

/// `voiceRoute`: why a tier 2 turn reached the agent, from what the fast tiers recorded on it.
pub fn voice_route(data: &Value) -> Value {
    match data.get("escalated").and_then(Value::as_str) {
        Some(reason @ ("system_notice" | "no_key")) => json!({ "reason": reason }),
        Some("jev_failed") => {
            let code = js::to_string(data.pointer("/jev/code")).unwrap_or_else(|| "unknown".into());
            json!({ "reason": format!("jev_failed:{code}") })
        }
        Some("escalate") => json!({ "reason": "jev_escalated" }),
        Some("low_confidence") => {
            let mut route = json!({ "reason": "low_confidence", "confidence": data.pointer("/jev/confidence").cloned().unwrap_or(Value::Null) });
            if let Some(threshold) = data.pointer("/jev/threshold").filter(|threshold| threshold.is_number()) {
                route["threshold"] = threshold.clone();
            }
            route
        }
        _ => json!({ "reason": "no_fast_match" }),
    }
}

/// `spokenTurnFailure`: what a failed agent turn says when the user can act on the cause.
pub fn spoken_turn_failure(adapter: &str, error: Option<&str>) -> Option<String> {
    is_credential_rejection(error)
        .then(|| format!("I could not reach the agent: the {} sign-in was refused. Rotate it in Settings.", harness_short_name(adapter)))
}

/// `VoiceService.grants`: the tools one chat on the supervisor surface holds, served by the voice tool route.
pub fn grants(public_url: &str, chat_id: &str) -> Vec<Value> {
    let Some((prefix, tools)) = supervisor_chat_tools(chat_id) else { return Vec::new() };
    tools
        .iter()
        .map(|tool| json!({ "id": format!("{prefix}.{tool}"), "url": format!("{public_url}/api/voice/tools/{tool}"), "usage": supervisor_tool_usage(tool) }))
        .collect()
}

/// One message of the conversation a voice turn reads.
pub struct Said {
    pub kind: String,
    pub text: Option<String>,
    pub origin: Option<String>,
}

/// `VoiceService.objective`: the instruction, then the message, what it is
/// about, what the app shows, the views, the likely items, the conversation
/// and the portfolio.
pub async fn objective(db: &PgPool, data: &Value, transcript: &[Said], overview: &Value) -> Result<String> {
    let voice = data.get("voice").cloned().unwrap_or_else(|| json!({}));
    let latest = transcript.last();
    let origin = voice.get("origin").and_then(Value::as_str).unwrap_or("user");
    let mut context = Map::new();
    context.insert("now".into(), json!(js::now_iso()));
    context.insert("message".into(), json!({ "text": latest.and_then(|said| said.text.clone()).unwrap_or_default(), "origin": origin }));
    if origin == "system" {
        context.insert("notice".into(), json!(voice_system_notice()));
    }
    if let Some(about) = voice.get("about").filter(|about| js::truthy(Some(about))) {
        context.insert("about".into(), json!({ "target": about, "description": describe_voice_target(db, about).await? }));
    }
    if let Some(view) = voice.get("view").filter(|view| js::truthy(Some(view))) {
        context.insert("screen".into(), view.clone());
    }
    let views: Vec<Value> = load_voice_screens(db)
        .await?
        .into_iter()
        .map(|screen| json!({ "id": screen.id, "title": screen.title, "tabs": screen.tabs.into_iter().map(|tab| tab.id).collect::<Vec<_>>() }))
        .collect();
    context.insert("views".into(), Value::Array(views));
    if let Some(likely) = data.get("hint").and_then(Value::as_array).filter(|likely| !likely.is_empty()) {
        context.insert("likely".into(), json!({ "note": voice_likely_note(), "candidates": likely }));
    }
    let said: Vec<Value> = transcript
        .iter()
        .filter(|said| said.kind != "agent.message" || said.text.as_deref().is_some_and(|text| !text.is_empty()))
        .map(|said| {
            let role = if said.kind == "agent.message" {
                "you"
            } else if said.origin.as_deref() == Some("system") {
                "system notice"
            } else {
                "user"
            };
            json!({ "role": role, "text": said.text })
        })
        .collect();
    context.insert("transcript".into(), Value::Array(said));
    context.insert("portfolio".into(), overview.clone());
    Ok(format!("{}\n\n{}", voice_objective(), js::stringify(&Value::Object(context))))
}

/// One thing waiting on the user (`VoicePendingItem`), with where it lives and a sentence that names it.
#[derive(Clone)]
pub struct PendingItem {
    pub kind: &'static str,
    pub target: Value,
    pub description: String,
    pub project_id: String,
    pub project_name: String,
    pub created_at: String,
}

impl PendingItem {
    pub fn json(&self) -> Value {
        json!({
            "kind": self.kind, "target": self.target, "description": self.description,
            "projectId": self.project_id, "projectName": self.project_name, "createdAt": self.created_at,
        })
    }
}

type Stamped = (Value, chrono::DateTime<chrono::Utc>);

async fn stamped(db: &PgPool, sql: &str, project_id: Option<&str>) -> Result<Vec<(Map<String, Value>, String)>> {
    let mut query = sqlx::query_as::<_, Stamped>(sql);
    if let Some(project) = project_id {
        query = query.bind(project);
    }
    Ok(query.fetch_all(db).await?.into_iter().map(|(row, at)| (row.as_object().cloned().unwrap_or_default(), crate::db::iso(at))).collect())
}

/// `listVoicePending`: everything waiting on the user, newest first:
/// approvals, PM proposals, requested configuration and unresolved
/// workstream attention. A configuration request is named and never carries a value.
pub async fn list_voice_pending(db: &PgPool, project_id: Option<&str>) -> Result<Vec<PendingItem>> {
    let only = |column: &str| if project_id.is_some() { format!(" and {column}=$1") } else { String::new() };
    let text = |row: &Map<String, Value>, key: &str| js::to_string(row.get(key)).unwrap_or_default();
    let mut items = Vec::new();
    for (row, at) in stamped(db, &approval_rows(&format!("a.status='pending' and not w.archived{}", only("w.project_id"))), project_id).await? {
        items.push(PendingItem {
            kind: "approval",
            description: approval_description(&row),
            target: json!({ "kind": "approval", "projectId": text(&row, "project_id"), "workstreamId": text(&row, "workstream_id"), "approvalId": text(&row, "id") }),
            project_id: text(&row, "project_id"),
            project_name: text(&row, "project_name"),
            created_at: at,
        });
    }
    for (row, at) in stamped(db, &action_rows(&format!("a.status='pending'{}", only("c.project_id"))), project_id).await? {
        let refine = row.get("action").map(stored_json).and_then(|action| action.get("kind").cloned()) == Some(json!("refine_note"));
        items.push(PendingItem {
            kind: if refine { "refinement" } else { "decision" },
            description: action_description(&row),
            target: json!({ "kind": "decision", "projectId": text(&row, "project_id"), "conversationId": text(&row, "conversation_id"), "actionId": text(&row, "id") }),
            project_id: text(&row, "project_id"),
            project_name: text(&row, "project_name"),
            created_at: at,
        });
    }
    let configuration = format!(
        "select to_jsonb(x), x.created_at from (select r.name,r.purpose,r.required,r.created_at,r.project_id,p.name as project_name
           from configuration_requests r join projects p on p.id=r.project_id where r.status='pending'{}) x",
        only("r.project_id")
    );
    for (row, at) in stamped(db, &configuration, project_id).await? {
        let purpose = if js::truthy(row.get("purpose")) { format!(" for {}", clip(row.get("purpose"), 100)) } else { String::new() };
        items.push(PendingItem {
            kind: "configuration",
            description: format!(
                "{} needs the {}setting {}{purpose}. It has to be entered in the app, not spoken.",
                text(&row, "project_name"),
                if js::truthy(row.get("required")) { "required " } else { "" },
                text(&row, "name")
            ),
            target: json!({ "kind": "settings", "projectId": text(&row, "project_id") }),
            project_id: text(&row, "project_id"),
            project_name: text(&row, "project_name"),
            created_at: at,
        });
    }
    // An approval's attention item is the approval above; the rest are blocked, failed or undecided work.
    let attention = format!(
        "select to_jsonb(x), x.created_at from (select a.kind,a.title,a.detail,a.created_at,w.id as workstream_id,w.title as workstream_title,w.project_id,p.name as project_name,
            (select e.payload from pm_reports r join events e on e.chat_surface='planning' and e.chat_id=r.conversation_id
                and e.type='pm.report' and e.payload->>'dedupeKey'=r.dedupe_key
              where r.workstream_id=w.id and e.payload->>'attentionKey'=a.dedupe_key order by e.seq desc limit 1) as report
           from attention_items a join workstreams w on w.id=a.workstream_id join projects p on p.id=w.project_id
          where a.approval_id is null and not w.archived{}) x",
        only("w.project_id")
    );
    for (row, at) in stamped(db, &attention, project_id).await? {
        let report = row.get("report").map(stored_json).unwrap_or(Value::Null);
        let detail = if js::truthy(row.get("detail")) { row.get("detail") } else { row.get("title") };
        let description = if js::truthy(report.get("kind")) {
            let said = report.get("text").filter(|said| !said.is_null()).or(detail);
            format!(
                "Workstream \"{}\" in {} is {}: {}",
                clip(row.get("workstream_title"), 100),
                text(&row, "project_name"),
                js::to_string(report.get("kind")).unwrap_or_default().replace('_', " "),
                clip(said, 160)
            )
        } else {
            voice_sentence(
                "attention",
                &[
                    ("workstream", &clip(row.get("workstream_title"), 100)),
                    ("project", &text(&row, "project_name")),
                    ("kind", &text(&row, "kind")),
                    ("detail", &clip(detail, 160)),
                ],
            )
        };
        items.push(PendingItem {
            kind: "attention",
            description,
            target: json!({ "kind": "workstream", "projectId": text(&row, "project_id"), "workstreamId": text(&row, "workstream_id") }),
            project_id: text(&row, "project_id"),
            project_name: text(&row, "project_name"),
            created_at: at,
        });
    }
    items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::voice::VOICE_CHAT_ID;

    #[test]
    fn a_route_says_why_the_agent_answered() {
        assert_eq!(voice_route(&json!({ "escalated": "no_key" })), json!({ "reason": "no_key" }));
        assert_eq!(voice_route(&json!({ "escalated": "jev_failed", "jev": {} })), json!({ "reason": "jev_failed:unknown" }));
        assert_eq!(
            voice_route(&json!({ "escalated": "low_confidence", "jev": { "confidence": 0.4, "threshold": 0.7 } })),
            json!({ "reason": "low_confidence", "confidence": 0.4, "threshold": 0.7 })
        );
        assert_eq!(voice_route(&json!({})), json!({ "reason": "no_fast_match" }));
    }

    #[test]
    fn spoken_text_is_one_line_and_short() {
        assert_eq!(clip(Some(&json!("  a\n\tb  ")), 160), "a b");
        assert_eq!(clip(Some(&json!("abcdef")), 4), "abc…");
        assert_eq!(spoken_ticket(Some(&json!(" COR-1 ")), Some(&json!("Fix it"))), "COR-1, \"Fix it\"");
    }

    #[test]
    fn each_chat_on_the_surface_has_its_tools() {
        let voice = grants("http://api", VOICE_CHAT_ID);
        assert_eq!(voice[0]["id"], "voice.status");
        assert_eq!(voice[0]["url"], "http://api/api/voice/tools/status");
        let head: Vec<Value> = grants("http://api", "head-of-product").into_iter().map(|grant| grant["id"].clone()).collect();
        assert_eq!(head, vec![json!("supervisor.status"), json!("supervisor.pending"), json!("supervisor.instruct_pm"), json!("supervisor.ask_pm")]);
    }
}
