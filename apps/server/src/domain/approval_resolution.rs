//! `approval.resolve`; [`resolve_approval`] is the one entry point for the command, `chat.decide` and the board.

use anyhow::Result;
use autopilot_contracts::commands::{ApprovalReach, ApprovalResolve};
use autopilot_contracts::commit_limit::COMMIT_LIMIT_ACTION;
use autopilot_contracts::credential_files::CREDENTIAL_FILE_ACTION;
use autopilot_contracts::discovery::{fresh_discovery, DISCOVERY_ACCESS_ACTION, DISCOVERY_CHOICE_ACTION};
use autopilot_contracts::events::ApprovalDecision;
use autopilot_contracts::investigate::is_investigate_approval_action;
use autopilot_contracts::access_grants::ACCESS_APPROVAL_ACTIONS;
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::tool_approval::AUTO_APPROVE_TOOLS_KEY;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::stored_json;
use crate::domain::agent_tools::run_is_live;
use crate::domain::discovery::discovery_from_row;
use crate::domain::hosted_commands::Reach;
use crate::domain::projector::lock_workstream;
use crate::domain::tool_approvals::{append_approval_events, Conversation, AUTO_APPROVED_NOTE, PLANNING_SURFACES};
use crate::domain::workstream_lifecycle::{append, row, Row};
use crate::domain::{access_grants, commit_limit, credential_files, discovery_decisions, investigations};
use crate::stream;


pub async fn execute(reach: &Reach<'_>, input: &ApprovalResolve, actor_id: &str) -> Result<Value> {
    Ok(match resolve_approval(reach, input, actor_id).await? {
        Ok(()) => json!({ "ok": true }),
        Err(error) => crate::domain::commands::refused(error),
    })
}

fn scope_of(approval: &Row) -> Map<String, Value> {
    match approval.get("scope").map(stored_json) {
        Some(Value::Object(scope)) => scope,
        _ => Map::new(),
    }
}

fn present<'a>(approval: &'a Row, key: &str) -> Option<&'a str> {
    approval.get(key).and_then(Value::as_str).filter(|value| !value.is_empty())
}

/// The PM, breakout or canvas chat a tool approval was asked from.
fn approval_chat(approval: &Row) -> Option<Conversation> {
    let chat = scope_of(approval).get("chat")?.as_object()?.clone();
    let surface = chat.get("surface")?.as_str().filter(|surface| PLANNING_SURFACES.contains(surface))?;
    Some(Conversation::Chat { surface: surface.into(), id: chat.get("id")?.as_str()?.into(), project_id: chat.get("projectId")?.as_str()?.into() })
}

/// Same precedence as `append_approval_events`.
fn conversation_of(approval: &Row) -> Option<Conversation> {
    if let Some(workstream_id) = present(approval, "workstream_id") {
        return Some(Conversation::Workstream(workstream_id.into()));
    }
    approval_chat(approval).or_else(|| present(approval, "review_id").map(|id| Conversation::Review(id.into())))
}

/// Takes a pending approval for one answer; false when another answer took it first.
pub(crate) async fn claim_decision(db: impl sqlx::PgExecutor<'_>, approval_id: &str, decision: &str, note: Option<&str>, actor_id: &str) -> sqlx::Result<bool> {
    let claimed: Option<String> = sqlx::query_scalar(
        "update approvals set status = $2, note = $3, resolved_at = now(), resolved_by = $4 where id = $1 and status = 'pending' returning id",
    )
    .bind(approval_id)
    .bind(decision)
    .bind(note)
    .bind(actor_id)
    .fetch_optional(db)
    .await?;
    Ok(claimed.is_some())
}

/// Gives back a claim whose answer could not be carried out, so the card asks again.
pub(crate) async fn release_claim(db: impl sqlx::PgExecutor<'_>, approval_id: &str, decision: &str) -> sqlx::Result<()> {
    sqlx::query("update approvals set status = 'pending', note = null, resolved_at = null, resolved_by = null where id = $1 and status = $2")
        .bind(approval_id)
        .bind(decision)
        .execute(db)
        .await?;
    Ok(())
}

pub(crate) const ALREADY_RESOLVED: &str = "Approval already resolved";

/// Pending approvals on the workstream that [`resolve`] would still take: a tool call whose run ended, or an execution whose run stopped waiting, can no longer be answered.
pub async fn waiting_on_a_person(db: &PgPool, workstream_id: &str) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "select count(*) from approvals a left join runs r on r.id = a.run_id
          where a.workstream_id = $1 and a.status = 'pending'
            and not (a.action = 'tool' and coalesce(r.status, '') not in ('leased', 'running'))
            and not (a.action = 'execute' and coalesce(r.status, '') not in ('pending_approval', 'queued'))",
    )
    .bind(workstream_id)
    .fetch_one(db)
    .await
}

async fn run_status(db: &PgPool, run_id: Option<&str>) -> sqlx::Result<Option<String>> {
    let Some(run_id) = run_id else { return Ok(None) };
    Ok(sqlx::query_scalar::<_, Option<String>>("select status from runs where id = $1").bind(run_id).fetch_optional(db).await?.flatten())
}

async fn hint(db: &PgPool, kind: StreamHintKind) -> Result<()> {
    let mut conn = db.acquire().await?;
    Ok(stream::publish_hint(&mut conn, kind).await?)
}

/// `Err` is the command's refusal.
pub async fn resolve_approval(reach: &Reach<'_>, input: &ApprovalResolve, actor_id: &str) -> Result<Result<(), String>> {
    let approved = input.decision == ApprovalDecision::Approved;
    let reach_value = input.reach.map(|reach| match reach {
        ApprovalReach::Computer => "computer",
        ApprovalReach::Project => "project",
    });
    let decision = Decision {
        approved,
        note: input.note.as_deref(),
        remember: input.remember == Some(true),
        auto_approve: input.auto_approve == Some(true),
        reach: reach_value,
        option: input.option,
    };
    resolve(reach, &input.approval_id, &decision, actor_id).await
}

struct Decision<'a> {
    approved: bool,
    note: Option<&'a str>,
    remember: bool,
    auto_approve: bool,
    reach: Option<&'a str>,
    option: Option<i64>,
}

impl Decision<'_> {
    fn word(&self) -> &'static str {
        if self.approved {
            "approved"
        } else {
            "denied"
        }
    }
}

async fn resolve(reach: &Reach<'_>, approval_id: &str, decision: &Decision<'_>, actor_id: &str) -> Result<Result<(), String>> {
    let db = reach.db;
    let Some(approval) = row(db, "approvals", approval_id).await? else { return Ok(Err("Unknown approval".into())) };
    if approval.get("status").and_then(Value::as_str) != Some("pending") {
        return Ok(Err(ALREADY_RESOLVED.into()));
    }
    let action = approval.get("action").and_then(Value::as_str).unwrap_or_default().to_string();

    if action == DISCOVERY_ACCESS_ACTION {
        if decision.auto_approve || decision.remember {
            return Ok(Err("An access request is answered by the user each time".into()));
        }
        return answer_discovery_access(reach, &approval, decision, actor_id).await;
    }
    if action == DISCOVERY_CHOICE_ACTION {
        if decision.auto_approve || decision.remember {
            return Ok(Err("A choice of approach is the user's each time".into()));
        }
        let pending = sqlx::query("select * from approvals where id = $1").bind(approval_id).fetch_one(db).await?;
        let note = decision.note.map(js::trim).filter(|note| !note.is_empty());
        return discovery_decisions::answer_choice(reach, &pending, decision.approved, note, decision.option, actor_id).await;
    }

    if action == COMMIT_LIMIT_ACTION {
        if decision.auto_approve || decision.remember {
            return Ok(Err("Committing past the file limit is approved one run at a time".into()));
        }
        return commit_limit::resolve(reach, &approval, decision.approved, decision.note, actor_id).await;
    }

    if action == crate::domain::run_completion::HANDOFF_ACTION {
        if decision.auto_approve || decision.remember {
            return Ok(Err("Starting the next step is approved one start at a time".into()));
        }
        return crate::domain::run_completion::resolve_handoff(reach, &approval, decision.approved, decision.note, actor_id).await;
    }

    if is_investigate_approval_action(&action) {
        if decision.auto_approve {
            return Ok(Err("Investigation approvals always ask; auto-approve does not apply".into()));
        }
        if !claim_decision(db, approval_id, decision.word(), decision.note, actor_id).await? {
            return Ok(Err(ALREADY_RESOLVED.into()));
        }
        let rule = match investigations::resolve_approval(db, &approval, decision.approved, actor_id, decision.reach, decision.remember).await? {
            Ok(rule) => rule,
            Err(error) => {
                release_claim(db, approval_id, decision.word()).await?;
                return Ok(Err(error));
            }
        };
        let mut payload = json!({ "approvalId": approval_id, "decision": decision.word() });
        if let Some(note) = decision.note.filter(|note| !note.is_empty()) {
            payload["note"] = json!(note);
        }
        if let Some(rule) = rule {
            payload["rule"] = json!(rule);
        }
        append(db, present(&approval, "workstream_id").unwrap_or("null"), &[("approval.resolved", payload)], actor_id).await?;
        return Ok(Ok(()));
    }

    if decision.auto_approve {
        if !decision.approved || action != "tool" {
            return Ok(Err("Only an approved tool call can switch on auto-approve".into()));
        }
        let Some(project_id) = approval_project_id(db, &approval).await? else { return Ok(Err("Unknown workstream".into())) };
        let plain = Decision { remember: false, auto_approve: false, reach: None, option: None, ..*decision };
        if let Err(error) = Box::pin(resolve(reach, approval_id, &plain, actor_id)).await? {
            return Ok(Err(error));
        }
        set_project_auto_approve(db, &project_id).await?;
        release_pending_tool_approvals(reach, &project_id, actor_id).await?;
        return Ok(Ok(()));
    }

    let run_id = present(&approval, "run_id");
    if action == "tool" {
        let live = if present(&approval, "review_id").is_some() || approval_chat(&approval).is_some() {
            let status: Option<Option<String>> = sqlx::query_scalar("select status from chat_turns where id = $1").bind(run_id).fetch_optional(db).await?;
            status.flatten().as_deref() == Some("running")
        } else {
            run_is_live(run_status(db, run_id).await?.as_deref())
        };
        if !live {
            return Ok(Err("The run that asked has already finished".into()));
        }
    }
    let scope = scope_of(&approval);
    let rule = scope.get("rule").and_then(Value::as_str).filter(|_| decision.remember && decision.approved && action == "tool").map(str::to_string);
    if decision.remember && decision.approved && rule.is_none() {
        return Ok(Err("This approval cannot be remembered".into()));
    }

    let access_action = ACCESS_APPROVAL_ACTIONS.contains(&action.as_str());
    if access_action {
        if let Err(error) = access_grants::precheck_access_approval(db, &approval, decision.approved).await? {
            return Ok(Err(error));
        }
    }

    let rule_project = match &rule {
        Some(_) => approval_project_id(db, &approval).await?,
        None => None,
    };
    let conversation = conversation_of(&approval);
    // Only an execution approval owns a run; any other records its decision alone.
    let gates_run = action == "execute";
    let mut tx = db.begin().await?;
    if let Some(Conversation::Workstream(workstream_id)) = &conversation {
        lock_workstream(&mut tx, workstream_id).await?;
    }
    let run = match (gates_run, run_id) {
        (true, Some(run_id)) => {
            let run: Option<Value> = sqlx::query_scalar("select to_jsonb(t) from runs t where id = $1").bind(run_id).fetch_optional(&mut *tx).await?;
            run.and_then(|run| run.as_object().cloned())
        }
        _ => None,
    };
    if gates_run {
        let Some(run) = &run else { return Ok(Err("The run for this approval no longer exists".into())) };
        if !matches!(run.get("status").and_then(Value::as_str), Some("pending_approval" | "queued")) {
            return Ok(Err("The run is no longer waiting for approval".into()));
        }
    }
    if !claim_decision(&mut *tx, approval_id, decision.word(), decision.note, actor_id).await? {
        return Ok(Err(ALREADY_RESOLVED.into()));
    }
    if let (Some(rule), Some(project_id)) = (&rule, &rule_project) {
        sqlx::query("insert into tool_approval_rules (project_id, rule, created_by) values ($1, $2, $3) on conflict (project_id, rule) do nothing")
            .bind(project_id)
            .bind(rule)
            .bind(actor_id)
            .execute(&mut *tx)
            .await?;
    }
    let mut resolved = json!({ "approvalId": approval_id, "decision": decision.word() });
    if let Some(note) = decision.note {
        resolved["note"] = json!(note);
    }
    if let Some(rule) = &rule {
        resolved["rule"] = json!(rule);
    }
    let mut events = vec![("approval.resolved", resolved)];
    let mut queued = false;
    if let Some(run) = &run {
        if decision.approved {
            let attempt = run.get("attempt").filter(|attempt| !attempt.is_null()).cloned().unwrap_or(json!(1));
            events.push((
                "run.queued",
                json!({
                    "runId": approval.get("run_id"),
                    "taskId": approval.get("task_id"),
                    "attempt": attempt,
                    "adapter": js::to_string(run.get("adapter")).unwrap_or_else(|| "null".into()),
                    "model": run.get("model").filter(|model| !model.is_null()).and_then(|model| js::to_string(Some(model))).unwrap_or_default(),
                }),
            ));
            queued = true;
        } else {
            sqlx::query("update runs set finished_at = now() where id = $1").bind(run_id).execute(&mut *tx).await?;
            events.push(("run.cancelled", json!({ "runId": approval.get("run_id"), "reason": "approval denied" })));
        }
    }
    if let Some(conversation) = &conversation {
        append_approval_events(&mut tx, conversation, run_id, &events, actor_id).await?;
    }
    tx.commit().await?;
    if queued {
        if let Some(hub) = reach.hub {
            hub.wake();
        }
    }
    if access_action {
        if let Some(Err(error)) = access_grants::resolve_access_approval(db, &approval, decision.approved, actor_id).await? {
            return Ok(Err(error));
        }
    }
    if action == CREDENTIAL_FILE_ACTION {
        credential_files::resolve(db, &approval, decision.approved, actor_id).await?;
    }
    Ok(Ok(()))
}

/// While its run waits, the answer reaches the agent and discovery reopens on that run; once it ended, an answer that gives the access continues as the user's message.
async fn answer_discovery_access(reach: &Reach<'_>, approval: &Row, decision: &Decision<'_>, actor_id: &str) -> Result<Result<(), String>> {
    let db = reach.db;
    let approval_id = present(approval, "id").unwrap_or_default();
    let workstream_id = present(approval, "workstream_id").unwrap_or("null").to_string();
    let answer = decision.note.map(js::trim).filter(|note| !note.is_empty());
    if !claim_decision(db, approval_id, decision.word(), answer, actor_id).await? {
        return Ok(Err(ALREADY_RESOLVED.into()));
    }
    let mut resolved = json!({ "approvalId": approval_id, "decision": decision.word() });
    if let Some(answer) = answer {
        resolved["note"] = json!(answer);
    }
    let mut events = vec![("approval.resolved", resolved)];
    let live = run_is_live(run_status(db, present(approval, "run_id")).await?.as_deref());
    let project_task_id = scope_of(approval).get("projectTaskId").and_then(Value::as_str).map(str::to_string);
    if let (true, true, Some(task_id)) = (live, decision.approved, &project_task_id) {
        if let Some(status) = reopen_discovery(reach, task_id, &workstream_id).await? {
            events.push((
                "discovery.recorded",
                json!({ "projectTaskId": task_id, "status": status, "message": "Discovery · You answered the access request. The agent continues." }),
            ));
        }
    }
    append(db, &workstream_id, &events, actor_id).await?;
    hint(db, StreamHintKind::Board).await?;
    if !live && decision.approved {
        let text = answer.unwrap_or("I've given the access you asked for. Continue.");
        return discovery_decisions::message_workstream(reach, &workstream_id, text, actor_id).await;
    }
    Ok(Ok(()))
}

/// Keeps what it asked for; answers the new status.
async fn reopen_discovery(reach: &Reach<'_>, task_id: &str, workstream_id: &str) -> Result<Option<String>> {
    let task = sqlx::query("select * from project_tasks where id = $1").bind(task_id).fetch_optional(reach.db).await?;
    let Some(current) = task.as_ref().map(crate::db::node_row).and_then(|row| discovery_from_row(&row)).filter(|current| current.status == "blocked") else {
        return Ok(None);
    };
    let mut reopened = fresh_discovery("discovering", Some(workstream_id), current.bug, &js::now_iso());
    reopened.asked = current.asked;
    discovery_decisions::save(reach, task_id, &reopened).await?;
    Ok(Some(reopened.status))
}

/// Through its chat, workstream or design review.
async fn approval_project_id(db: &PgPool, approval: &Row) -> sqlx::Result<Option<String>> {
    if let Some(Conversation::Chat { project_id, .. }) = approval_chat(approval) {
        return Ok(Some(project_id));
    }
    let project: Option<Option<String>> = match present(approval, "review_id") {
        Some(review_id) => sqlx::query_scalar("select project_id from design_reviews where id = $1").bind(review_id).fetch_optional(db).await?,
        None => sqlx::query_scalar("select project_id from workstreams where id = $1").bind(approval.get("workstream_id").and_then(Value::as_str)).fetch_optional(db).await?,
    };
    Ok(project.flatten().filter(|id| !id.is_empty()))
}

/// The rest of the project's configuration is kept.
async fn set_project_auto_approve(db: &PgPool, project_id: &str) -> Result<()> {
    let configuration: Option<Option<Value>> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    let Some(configuration) = configuration else { return Ok(()) };
    let mut next = match configuration.as_ref().map(stored_json) {
        Some(Value::Object(configuration)) => configuration,
        _ => Map::new(),
    };
    next.insert(AUTO_APPROVE_TOOLS_KEY.into(), Value::Bool(true));
    sqlx::query("update projects set configuration = $2::jsonb, updated_at = now() where id = $1").bind(project_id).bind(Value::Object(next)).execute(db).await?;
    hint(db, StreamHintKind::Projects).await
}

/// Spares the always-ask ones; one whose run already ended is refused by [`resolve`] and left pending.
pub(crate) async fn release_pending_tool_approvals(reach: &Reach<'_>, project_id: &str, actor_id: &str) -> Result<()> {
    let pending: Vec<String> = sqlx::query_scalar(
        "select a.id from approvals a
           left join workstreams w on w.id = a.workstream_id
           left join design_reviews r on r.id = a.review_id
          where coalesce(w.project_id, r.project_id, a.scope->'chat'->>'projectId') = $1 and a.action = 'tool' and a.status = 'pending'
            and coalesce(a.scope->>'alwaysAsk', 'false') <> 'true'
          order by a.requested_at",
    )
    .bind(project_id)
    .fetch_all(reach.db)
    .await?;
    let release = Decision { approved: true, note: Some(AUTO_APPROVED_NOTE), remember: false, auto_approve: false, reach: None, option: None };
    for approval_id in pending {
        let _ = Box::pin(resolve(reach, &approval_id, &release, actor_id)).await?;
    }
    Ok(())
}
