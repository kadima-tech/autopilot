//! Tool-call approvals: writes to repositories outside the project are refused first, then intercepted GitHub operations,
//! then restricted operations (`docs/agent-permissions.md`); every other shell command runs. Other tools follow policy and auto-approve.

use anyhow::Result;
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::github_access::{
    github_approval_reach, github_platform_message, github_repository_writes, github_unlinked_repository_message, unlinked_github_repository, GithubInterceptHandling,
};
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::restricted_operations::{restriction_message, restriction_note, shell_restriction, unattended_refusal, RunRole, RunScope};
use autopilot_contracts::tool_approval::{is_shell, tool_approval_allowed, tool_approval_reach, tool_approval_subject, tool_denial_message, UNASKED_TOOLS};
use autopilot_contracts::views::WorkstreamKind;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::domain::agent_tools::{active_run_for_token, Refusal, ToolAnswer};
use crate::domain::app_settings::effective_configuration;
use crate::domain::ids::new_id;
use crate::domain::store::{append_chat, append_workstream};
use crate::domain::tool_approval_policy::tool_approval_policy;
use crate::stream;

/// The note `approval.resolve` leaves on a call auto-approve released.
pub(crate) const AUTO_APPROVED_NOTE: &str = "auto-approved";
/// The chats a PM, breakout or canvas turn asks from.
pub(crate) const PLANNING_SURFACES: &[&str] = &["planning", "breakout", "canvas"];

pub(crate) enum Conversation {
    Workstream(String),
    Review(String),
    Chat { surface: String, id: String, project_id: String },
    /// A review or discovery turn: nobody is there to answer, so a call that would ask is refused.
    NodeTurn,
}

/// Approval events go where the asking run's conversation is, with that page's hint.
pub(crate) async fn append_approval_events(
    tx: &mut sqlx::PgConnection,
    conversation: &Conversation,
    run_id: Option<&str>,
    events: &[(&str, Value)],
    actor_id: &str,
) -> Result<()> {
    match conversation {
        Conversation::Workstream(id) => {
            append_workstream(tx, id, events, actor_id).await?;
        }
        Conversation::Chat { surface, id, project_id } => {
            let surface = ChatSurface::from_wire(surface).unwrap_or(ChatSurface::Planning);
            for (kind, payload) in events {
                append_chat(tx, surface, id, run_id, kind, payload.as_object().expect("an object"), actor_id).await?;
            }
            stream::publish_planning(tx, project_id, id).await?;
        }
        Conversation::NodeTurn => {}
        Conversation::Review(id) => {
            for (kind, payload) in events {
                append_chat(tx, ChatSurface::Design, id, run_id, kind, payload.as_object().expect("an object"), actor_id).await?;
            }
            stream::publish_hint(tx, StreamHintKind::Design).await?;
        }
    }
    Ok(())
}

struct Requester {
    run_id: String,
    project_id: String,
    task_id: Option<String>,
    conversation: Conversation,
    role: RunRole,
}

/// Review, discovery and investigation report what they find; they never change the repository or the forge.
fn role_of(kind: WorkstreamKind) -> RunRole {
    match kind {
        WorkstreamKind::Investigation | WorkstreamKind::Discovery | WorkstreamKind::Review => RunRole::ReadOnly,
        _ => RunRole::Change,
    }
}

/// A design, PM, breakout or canvas turn's token is on the turn.
async fn requester(db: &PgPool, token: &str, finished_error: &str) -> sqlx::Result<Result<Requester, Refusal>> {
    let refusal = match active_run_for_token(db, token, finished_error).await? {
        Ok(run) => {
            let kind: Option<String> = sqlx::query_scalar("select kind from workstreams where id = $1").bind(&run.workstream_id).fetch_optional(db).await?.flatten();
            return Ok(Ok(Requester {
                run_id: run.run_id,
                project_id: run.project_id,
                task_id: run.task_id,
                conversation: Conversation::Workstream(run.workstream_id),
                role: role_of(WorkstreamKind::from_stored(kind.as_deref())),
            }));
        }
        Err(refusal) => refusal,
    };
    let token = js::trim(token);
    if token.is_empty() {
        return Ok(Err(refusal));
    }
    if let Some((turn_id, project_id, _)) = crate::domain::node_turns::running_turn_for_token(db, token).await? {
        return Ok(Ok(Requester { run_id: turn_id, project_id, task_id: None, conversation: Conversation::NodeTurn, role: RunRole::ReadOnly }));
    }
    let surfaces: Vec<String> = PLANNING_SURFACES.iter().map(|surface| surface.to_string()).collect();
    let turn = sqlx::query(
        "select t.id, t.chat_id, t.surface, t.status, coalesce(r.project_id, c.project_id) as project_id from chat_turns t
           left join design_reviews r on t.surface = 'design' and r.id = t.chat_id
           left join planning_conversations c on t.surface <> 'design' and c.id = t.chat_id
          where (t.surface = 'design' or t.surface = any($2::text[])) and t.token = $1 and coalesce(r.project_id, c.project_id) is not null
          order by t.created_at desc limit 1",
    )
    .bind(token)
    .bind(&surfaces)
    .fetch_optional(db)
    .await?;
    let Some(turn) = turn else { return Ok(Err(refusal)) };
    if turn.try_get::<Option<String>, _>("status")?.as_deref() != Some("running") {
        return Ok(Err(Refusal::new(finished_error)));
    }
    let run_id: String = turn.try_get("id")?;
    let chat_id: String = turn.try_get("chat_id")?;
    let surface: String = turn.try_get("surface")?;
    let project_id: String = turn.try_get("project_id")?;
    let conversation = if PLANNING_SURFACES.contains(&surface.as_str()) {
        Conversation::Chat { surface, id: chat_id, project_id: project_id.clone() }
    } else {
        Conversation::Review(chat_id)
    };
    Ok(Ok(Requester { run_id, project_id, task_id: None, conversation, role: RunRole::Change }))
}

fn decision(decision: &str) -> Value {
    json!({ "decision": decision })
}

/// Where the run's hook says it works: its checkout, current folder and the other folders it may write to.
fn run_scope(context: &Map<String, Value>, role: RunRole) -> RunScope {
    let text = |key: &str| context.get(key).and_then(Value::as_str).map(js::trim).filter(|value| !value.is_empty()).map(str::to_owned);
    let writable = context.get("writable").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    RunScope { workspace: text("workspace"), cwd: text("cwd"), writable, role, on_target: false }
}

/// Allow, deny or ask the user; `context` is the hook's request (`workspace`, `cwd`, `writable`).
pub async fn request_tool_approval(db: &PgPool, token: &str, tool: Option<&Value>, input: Option<&Value>, context: &Map<String, Value>) -> Result<ToolAnswer> {
    let requester = match requester(db, token, "The run has already finished; it cannot run tools").await? {
        Ok(requester) => requester,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let tool = tool.and_then(Value::as_str).map(|tool| js::slice(js::trim(tool), 0, 120)).unwrap_or_default();
    if tool.is_empty() {
        return Ok(Err(Refusal::new("A tool name is required")));
    }
    let tool_input = match input {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    let subject = tool_approval_subject(&tool, &tool_input);

    let command = tool_input.get("command").and_then(Value::as_str).unwrap_or_default();
    let writes = github_repository_writes(&subject.segments, command, subject.unsafe_);
    if !writes.is_empty() {
        let remotes: Vec<Option<String>> = sqlx::query_scalar("select remote_url from repos where project_id = $1").bind(&requester.project_id).fetch_all(db).await?;
        let remotes: Vec<Option<&str>> = remotes.iter().map(Option::as_deref).collect();
        if let Some(unlinked) = unlinked_github_repository(&writes, &remotes) {
            return Ok(Ok(json!({ "decision": "deny", "message": github_unlinked_repository_message(&unlinked) })));
        }
    }

    if let Some(intercept) = &subject.intercept {
        match intercept.handling {
            GithubInterceptHandling::Platform => return Ok(Ok(json!({ "decision": "deny", "message": github_platform_message(intercept) }))),
            GithubInterceptHandling::Approval if matches!(requester.conversation, Conversation::NodeTurn) => {
                let message = unattended_refusal(&format!("`{}`", intercept.operation), &intercept.why);
                return refuse_node_turn(db, &requester, &format!("{} (always asks: {})", subject.summary, intercept.operation), &message).await;
            }
            GithubInterceptHandling::Approval => {
                let scope = json!({ "tool": tool, "rule": null, "input": tool_input, "alwaysAsk": true, "operation": intercept.operation });
                let detail = format!("{}\n\n{}", subject.detail, github_approval_reach(intercept));
                return ask(db, &requester, scope, &subject.summary, &detail).await.map(Ok);
            }
            GithubInterceptHandling::Allow => {}
        }
    }

    if is_shell(&tool) {
        if let Some(restriction) = shell_restriction(command, &run_scope(context, requester.role)) {
            let message = restriction_message(&restriction);
            if matches!(requester.conversation, Conversation::NodeTurn) {
                return refuse_node_turn(db, &requester, &restriction_note(&restriction), &message).await;
            }
            return Ok(Ok(json!({ "decision": "deny", "message": message, "rule": restriction.rule.id })));
        }
        return Ok(Ok(decision("allow")));
    }
    if UNASKED_TOOLS.contains(&tool.as_str()) {
        return Ok(Ok(decision("allow")));
    }

    let stored: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&requester.project_id).fetch_optional(db).await?.flatten();
    let configuration = Value::Object(effective_configuration(db, &stored.unwrap_or(Value::Null)).await?);
    let policy = tool_approval_policy(db, &requester.project_id, &configuration).await?;
    if tool_approval_allowed(&subject, &policy.rules) {
        return Ok(Ok(decision("allow")));
    }
    if let Conversation::NodeTurn = &requester.conversation {
        // Auto-approve is a person's choice for runs a person watches.
        let message = unattended_refusal(&format!("the tool `{tool}`"), "this project has not allowed it for its runs");
        return refuse_node_turn(db, &requester, &subject.summary, &message).await;
    }
    if policy.auto_approve {
        return Ok(Ok(decision("allow")));
    }

    if let Some(rule) = &subject.rule {
        // A call auto-approve released was never the user's decision, so it stops holding once auto-approve is off.
        let earlier = sqlx::query(
            "select id, status, note from approvals
              where run_id = $1 and action = 'tool' and scope->>'rule' = $2
                and not (status = 'approved' and note is not distinct from $3)
              order by (status = 'pending') desc, requested_at desc limit 1",
        )
        .bind(&requester.run_id)
        .bind(rule)
        .bind(AUTO_APPROVED_NOTE)
        .fetch_optional(db)
        .await?;
        if let Some(earlier) = earlier {
            let note: Option<String> = earlier.try_get("note")?;
            match earlier.try_get::<Option<String>, _>("status")?.as_deref() {
                Some("pending") => return Ok(Ok(json!({ "decision": "pending", "approvalId": earlier.try_get::<String, _>("id")? }))),
                Some("approved") => return Ok(Ok(decision("allow"))),
                Some("denied") => {
                    return Ok(Ok(json!({ "decision": "deny", "message": tool_denial_message(Some(rule), note.as_deref(), true) })));
                }
                _ => {}
            }
        }
    }

    let scope = json!({ "tool": tool, "rule": subject.rule, "input": tool_input });
    let detail = format!("{}\n\n{}", subject.detail, tool_approval_reach(subject.rule.as_deref()));
    ask(db, &requester, scope, &subject.summary, &detail).await.map(Ok)
}

/// Refuse a node turn's call, and keep what was refused and why for the verdict that reads it.
async fn refuse_node_turn(db: &PgPool, requester: &Requester, note: &str, message: &str) -> Result<ToolAnswer> {
    crate::domain::node_turns::record_access_denied(db, &requester.run_id, &js::slice(note, 0, 300)).await?;
    Ok(Ok(json!({ "decision": "deny", "message": message })))
}

/// Record a pending `tool` approval and tell the conversation; the harness hook polls its status.
async fn ask(db: &PgPool, requester: &Requester, scope: Value, title: &str, detail: &str) -> Result<Value> {
    let approval_id = new_id("apv");
    let (workstream_id, review_id) = match &requester.conversation {
        Conversation::Workstream(id) => (Some(id.as_str()), None),
        Conversation::Review(id) => (None, Some(id.as_str())),
        Conversation::Chat { .. } | Conversation::NodeTurn => (None, None),
    };
    let mut stored_scope = scope.clone();
    if let Conversation::Chat { surface, id, project_id } = &requester.conversation {
        stored_scope["chat"] = json!({ "surface": surface, "id": id, "projectId": project_id });
    }
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into approvals (id, workstream_id, review_id, task_id, run_id, action, scope, status)
         values ($1,$2,$3,$4,$5,'tool',$6::jsonb,'pending')",
    )
    .bind(&approval_id)
    .bind(workstream_id)
    .bind(review_id)
    .bind(&requester.task_id)
    .bind(&requester.run_id)
    .bind(&stored_scope)
    .execute(&mut *tx)
    .await?;
    let payload = json!({
        "approvalId": approval_id,
        "runId": requester.run_id,
        "action": "tool",
        "title": title,
        "detail": detail,
        "severity": "normal",
        "scope": scope,
    });
    append_approval_events(&mut tx, &requester.conversation, Some(&requester.run_id), &[("approval.requested", payload)], "worker").await?;
    tx.commit().await?;
    Ok(json!({ "decision": "pending", "approvalId": approval_id }))
}

pub async fn tool_approval_status(db: &PgPool, token: &str, approval_id: &str) -> Result<ToolAnswer> {
    let requester = match requester(db, token, "The run has already finished").await? {
        Ok(requester) => requester,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let approval = sqlx::query("select status, note, scope->>'rule' as rule from approvals where id = $1 and run_id = $2 and action = 'tool'")
        .bind(approval_id)
        .bind(&requester.run_id)
        .fetch_optional(db)
        .await?;
    let Some(approval) = approval else { return Ok(Err(Refusal::new("Unknown approval"))) };
    let note: Option<String> = approval.try_get("note")?;
    let rule: Option<String> = approval.try_get("rule")?;
    let decided = match approval.try_get::<Option<String>, _>("status")?.as_deref() {
        Some("approved") => "allow",
        Some("denied") => "deny",
        _ => "pending",
    };
    let mut answer = decision(decided);
    if let Some(note) = &note {
        answer["note"] = json!(note);
    }
    if decided == "deny" {
        answer["message"] = json!(tool_denial_message(rule.as_deref(), note.as_deref(), false));
    }
    Ok(Ok(answer))
}
