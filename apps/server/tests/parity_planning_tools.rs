//! The PM's tools, the planning action, refinement and breakout routes, the
//! `messages`/`stop` aliases and `chat.decide` answer as the TypeScript
//! planning service did ("Planning, breakout and canvas turns in Rust" in
//! `docs/server.md`). Recorded from the TypeScript API with the default
//! switches (`PARITY_RECORD=typescript PARITY_RECORD_GROUPS=planning-tools`),
//! then held to the recording with the default switches (forwarded) and with
//! `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` (answered here),
//! with the rows and chat events each step leaves.

mod support;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, records_here, rows_json, Check, Mode};
use support::{start_with, Database, Server, Side, TOKEN};

const GROUP: &str = "planning-tools";
const PM_TOKEN: &str = "pm-turn-token-0123456789";
const BREAKOUT_TOKEN: &str = "breakout-turn-token-0123456789";
const AGENT_TOKEN: &str = "agent-turn-token-0123456789";
const WORKING_TOKEN: &str = "working-session-token-0123456789";

static GENERATED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[a-z]+_[0-9a-f]{10}\b").unwrap());
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})").unwrap());
static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").unwrap());

/// Generated ids, clocks and dates differ between two runs by design.
fn mask(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), mask(value))).collect()),
        Value::Array(items) => Value::Array(items.iter().map(mask).collect()),
        Value::String(text) => {
            let text = GENERATED.replace_all(text, "<id>");
            let text = TIMESTAMP.replace_all(&text, "<time>");
            json!(DATE.replace_all(&text, "<date>"))
        }
        other => other.clone(),
    }
}

async fn run(db: &PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn seed(db: &PgPool) {
    run(
        db,
        &[
            "insert into projects (id, name, slug, description) values ('proj_pm', 'Release', 'release', 'Ship the release'), ('proj_other', 'Billing', 'billing', 'Invoices')",
            "insert into planning_conversations (id, project_id, title, kind) values
               ('pconv_pm', 'proj_pm', 'Project manager', 'pm'),
               ('pconv_breakout', 'proj_pm', 'Docs', 'breakout'),
               ('pconv_agent', 'proj_pm', 'Head of Product ↔ Release PM', 'agent')",
            "insert into planning_breakouts (id, project_id, parent_conversation_id, conversation_id, title, problem) values
               ('pbreakout_docs', 'proj_pm', 'pconv_pm', 'pconv_breakout', 'Docs', 'Write the docs')",
            "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, external_identifier) values
               ('ptask_log', 'proj_pm', 'Write the changelog', 'All of the changes since the last release', 'backlog', 0, 'feature', 'REL-1'),
               ('ptask_ship', 'proj_pm', 'Ship the build', 'Upload the build', 'planned', 1, 'feature', null)",
            "insert into project_notes (id, project_id, title, body, status) values
               ('pnote_raw', 'proj_pm', 'Release notes page', 'A public page listing every release with its changelog', 'raw'),
               ('pnote_other', 'proj_pm', 'Dark mode', 'Users keep asking for a dark theme', 'raw')",
            "insert into workstreams (id, project_id, title, branch) values ('ws_build', 'proj_pm', 'Build pipeline', 'build')",
            "insert into approvals (id, workstream_id, action, scope) values ('apv_pm', 'ws_build', 'web.fetch', '{\"chat\": {\"surface\": \"planning\", \"id\": \"pconv_pm\"}}'::jsonb)",
        ],
    )
    .await;
}

/// Running turns for the tools' tokens, written once the control plane runs (a boot fails running turns).
async fn turns(db: &PgPool) {
    run(
        db,
        &[
            "insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter, model, token, expires_at, started_at) values
               ('pturn_pm', 'planning', 'pconv_pm', 'pconv_pm', 'seed-pm', 'running', 'claude', 'sonnet', 'pm-turn-token-0123456789', now() + interval '1 day', now()),
               ('pturn_breakout', 'breakout', 'pconv_breakout', 'pconv_breakout', 'seed-breakout', 'running', 'claude', '', 'breakout-turn-token-0123456789', now() + interval '1 day', now()),
               ('pturn_agent', 'planning', 'pconv_agent', 'pconv_agent', 'seed-agent', 'running', 'claude', '', 'agent-turn-token-0123456789', now() + interval '1 day', now())",
        ],
    )
    .await;
}

async fn post(server: &Server, side: Side, path: &str, body: &Value, bearer: Option<&str>) -> (u16, Value) {
    let mut request = server.http.post(format!("{}{path}", server.base)).json(body);
    request = match bearer {
        Some(token) => request.bearer_auth(token),
        None => request.bearer_auth(TOKEN),
    };
    if side == Side::TypeScript {
        request = request.header("x-autopilot-legacy", "1");
    }
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

struct Steps<'a> {
    check: Check<'a>,
    db: &'a PgPool,
}

impl Steps<'_> {
    async fn call(&mut self, step: &str, path: &str, body: Value, bearer: Option<&str>) -> Value {
        let (status, answer) = post(self.check.server, self.check.side(), path, &body, bearer).await;
        self.check.observe(step, Some(mask(&body)), (status, mask(&answer)));
        answer
    }

    async fn tool(&mut self, step: &str, token: &str, tool: &str, input: Value) -> Value {
        self.call(step, "/api/planning/tools", json!({ "tool": tool, "input": input }), Some(token)).await
    }

    async fn rows(&mut self, step: &str) {
        let rows = json!({
            "actions": rows_json(self.db, "select a.conversation_id, a.action, a.reason, a.status, a.result, a.actor_kind, a.actor_name, a.project_task_id from planning_actions a order by a.created_at, a.reason").await,
            "events": rows_json(self.db, "select chat_surface, type, payload from events where chat_surface in ('planning','breakout') order by seq").await,
            "tasks": rows_json(self.db, "select title, objective, status, needs_design from project_tasks order by created_at, title").await,
            "notes": rows_json(self.db, "select title, body, status, captured_via, created_by, route_basis, dismissed_reason from project_notes order by created_at, title").await,
            "breakouts": rows_json(self.db, "select title, problem, status, summary from planning_breakouts order by created_at").await,
            "sessions": rows_json(self.db, "select s.status, i.state, i.reason from note_refinement_sessions s join note_refinement_items i on i.session_id = s.id order by s.created_at, i.note_id").await,
            "plans": rows_json(self.db, "select body, revision from planning_plans").await,
            "config": rows_json(self.db, "select name, purpose, destination, secret, required, requested_scope, status from configuration_requests order by created_at").await,
            "threads": rows_json(self.db, "select t.asker_name, t.answerer_kind, t.answerer_name, e.question, e.status from agent_threads t join agent_exchanges e on e.thread_id = t.id order by e.created_at").await,
            "memories": rows_json(self.db, "select title, statement, assessed_by, source_session_surface from memories order by created_at").await,
        });
        self.check.observe(step, None, (200, mask(&rows)));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn planning_tools_answer_as_recorded_with_the_typescript_planning_service() {
    planning_answers_as_recorded("typescript").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn planning_tools_answer_as_recorded_with_the_rust_hub_and_plugin_host() {
    planning_answers_as_recorded("rust").await;
}

async fn planning_answers_as_recorded(side: &str) {
    if !records_here(GROUP, side) {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let envs = [("AUTOPILOT_PLUGIN_HOST", side), ("AUTOPILOT_WORKER_HUB", side), ("GITHUB_TOKEN", ""), ("GH_TOKEN", ""), ("LINEAR_API_KEY", "")];
    let server = start_with(&database.data_dir(), &database.url, &envs).await;
    let db = database.pool().await;
    seed(&db).await;
    turns(&db).await;
    let mut steps = Steps { check: Check::new(&server, GROUP), db: &db };
    assert!(steps.check.mode != Mode::Record(Side::Rust) || side == "rust");
    script(&mut steps).await;
    let failures = steps.check.finish();
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings ({side}):\n{}", failures.len(), failures.join("\n"));
}

async fn script(s: &mut Steps<'_>) {
    s.call("an unknown tool", "/api/planning/tools", json!({ "tool": "deploy" }), Some(PM_TOKEN)).await;
    s.call("no token", "/api/planning/tools", json!({ "tool": "context" }), Some("")).await;
    s.tool("a stale token", "not-a-turn", "context", json!({})).await;

    s.tool("context", PM_TOKEN, "context", json!(null)).await;
    s.tool("context by tracker identifier", PM_TOKEN, "context", json!({ "taskId": "rel-1" })).await;
    s.tool("context search", PM_TOKEN, "context", json!({ "query": "changelog" })).await;
    s.tool("context of a workstream", PM_TOKEN, "context", json!({ "workstreamId": "ws_build" })).await;
    s.tool("context of another project's workstream", PM_TOKEN, "context", json!({ "workstreamId": "ws_missing" })).await;
    s.tool("context with an unknown filter", PM_TOKEN, "context", json!({ "status": "open" })).await;
    s.tool("context of a ticket elsewhere", PM_TOKEN, "context", json!({ "taskId": "ptask_missing" })).await;
    s.tool("the full turn context", PM_TOKEN, "context", json!({ "turn": "full" })).await;

    s.tool("plan written", PM_TOKEN, "plan", json!({ "body": "Ship 1.0 with a changelog", "expectedRevision": 0, "summary": "First plan" })).await;
    s.tool("plan conflict", PM_TOKEN, "plan", json!({ "body": "Ship 2.0", "expectedRevision": 5, "summary": "Stale" })).await;
    s.tool("plan from a breakout", BREAKOUT_TOKEN, "plan", json!({ "body": "x", "expectedRevision": 1, "summary": "x" })).await;

    s.tool("focus a ticket", PM_TOKEN, "focus", json!({ "panel": "task", "taskId": "REL-1", "reason": "This is the next ticket" })).await;
    s.tool("focus another project's workstream", PM_TOKEN, "focus", json!({ "panel": "workers", "workstreamId": "ws_missing", "reason": "Look" })).await;

    s.tool(
        "notes filed",
        PM_TOKEN,
        "note",
        json!({ "requestKey": "notes-1", "notes": [{ "title": "Upload size", "body": "Large uploads time out" }, { "body": "#nowhere goes nowhere" }, { "body": "Invoice totals #billing" }] }),
    )
    .await;
    s.tool("notes filed again", PM_TOKEN, "note", json!({ "requestKey": "notes-1", "notes": [{ "title": "Upload size", "body": "Large uploads time out" }] })).await;
    s.tool("a note read", PM_TOKEN, "note", json!({ "operation": "read", "noteId": "pnote_raw" })).await;
    s.tool("an unknown note read", PM_TOKEN, "note", json!({ "operation": "read", "noteId": "pnote_gone" })).await;

    s.tool("a value requested", PM_TOKEN, "config", json!({ "requestKey": "cfg-1", "name": "SENTRY_DSN", "purpose": "Error reports" })).await;
    s.tool("the same value requested again", PM_TOKEN, "config", json!({ "requestKey": "cfg-1", "name": "SENTRY_DSN" })).await;
    s.tool("a value requested from a breakout", BREAKOUT_TOKEN, "config", json!({ "requestKey": "cfg-2", "name": "X" })).await;

    s.tool("memory searched", PM_TOKEN, "memory", json!({ "operation": "search", "query": "release" })).await;
    s.tool(
        "memory assessed",
        PM_TOKEN,
        "memory",
        json!({ "operation": "assess", "summary": "Release planning", "learnings": [{ "title": "Changelog", "statement": "The changelog is written from merged pull requests.", "tags": ["release"] }] }),
    )
    .await;
    s.tool("memory assessed again", PM_TOKEN, "memory", json!({ "operation": "assess", "learnings": [{ "statement": "Releases ship on Tuesdays after the build passes." }] })).await;
    s.tool("memory assessed from a breakout", BREAKOUT_TOKEN, "memory", json!({ "operation": "assess", "learnings": [{ "statement": "Breakouts cannot write memory at all." }] })).await;
    s.rows("rows after the reads and captures").await;

    let created = s.tool("a ticket proposed", PM_TOKEN, "action", json!({ "requestKey": "act-1", "reason": "We need release notes", "action": { "kind": "create_task", "title": "Release notes page", "objective": "Publish the notes" } })).await;
    s.tool("the same proposal again", PM_TOKEN, "action", json!({ "requestKey": "act-1", "reason": "We need release notes", "action": { "kind": "create_task", "title": "Release notes page" } })).await;
    let update = s.tool("an update proposed", PM_TOKEN, "action", json!({ "requestKey": "act-2", "reason": "Narrow it", "action": { "kind": "update_task", "taskId": "REL-1", "title": "Write the 1.0 changelog" } })).await;
    s.tool("a worker start proposed", PM_TOKEN, "action", json!({ "requestKey": "act-3", "reason": "Start the changelog", "action": { "kind": "delegate", "taskId": "ptask_log", "objective": "Write it", "constraints": ["Keep it short"] } })).await;
    s.tool("a newer worker start proposed", PM_TOKEN, "action", json!({ "requestKey": "act-4", "reason": "Start it again", "action": { "kind": "delegate", "taskId": "ptask_log", "objective": "Write it well" } })).await;
    s.tool("a workstream stop with nothing running", PM_TOKEN, "action", json!({ "requestKey": "act-5", "reason": "Stop", "action": { "kind": "stop_workstream", "workstreamId": "ws_build" } })).await;
    s.tool("a workstream archive proposed", PM_TOKEN, "action", json!({ "requestKey": "act-6", "reason": "Done with it", "action": { "kind": "archive_workstream", "workstreamId": "ws_build" } })).await;
    s.tool("an unknown application", PM_TOKEN, "action", json!({ "requestKey": "act-7", "reason": "x", "action": { "kind": "create_task", "title": "x", "applicationId": "web" } })).await;
    s.tool("an invalid action", PM_TOKEN, "action", json!({ "requestKey": "act-8", "reason": "x", "action": { "kind": "create_task" } })).await;
    s.tool("a breakout updating the board", BREAKOUT_TOKEN, "action", json!({ "requestKey": "b-1", "reason": "x", "action": { "kind": "update_task", "taskId": "ptask_log", "title": "x" } })).await;
    s.tool("a breakout proposing a ticket", BREAKOUT_TOKEN, "action", json!({ "requestKey": "b-2", "reason": "Docs need a page", "action": { "kind": "create_task", "title": "Docs page" } })).await;
    s.tool("an agent thread planning", AGENT_TOKEN, "plan", json!({ "body": "x", "expectedRevision": 1, "summary": "x" })).await;
    s.tool("an agent thread proposing what needs approval", AGENT_TOKEN, "action", json!({ "requestKey": "ag-1", "reason": "x", "action": { "kind": "create_task", "title": "x" } })).await;
    s.tool("an agent thread asking another PM", AGENT_TOKEN, "ask", json!({ "requestKey": "ask-0", "projectId": "proj_other", "question": "Are invoices ready?" })).await;
    s.tool("a breakout asking", BREAKOUT_TOKEN, "ask", json!({ "requestKey": "ask-b", "workstreamId": "ws_build", "question": "x" })).await;
    s.tool("asking two agents", PM_TOKEN, "ask", json!({ "requestKey": "ask-1", "workstreamId": "ws_build", "projectId": "proj_other", "question": "x" })).await;
    s.tool("asking its own project", PM_TOKEN, "ask", json!({ "requestKey": "ask-2", "projectId": "proj_pm", "question": "x" })).await;
    s.tool("asking an unknown workstream", PM_TOKEN, "ask", json!({ "requestKey": "ask-3", "workstreamId": "ws_missing", "question": "x" })).await;
    s.rows("rows after the proposals").await;

    let created = created["result"]["actionId"].as_str().unwrap_or_default().to_string();
    let update = update["result"]["actionId"].as_str().unwrap_or_default().to_string();
    s.call("a ticket proposal applied", &format!("/api/planning/conversations/pconv_pm/actions/{created}"), json!({ "decision": "apply" }), None).await;
    s.call("an applied proposal applied again", &format!("/api/planning/conversations/pconv_pm/actions/{created}"), json!({ "decision": "apply" }), None).await;
    s.call("a decision that is neither", &format!("/api/planning/conversations/pconv_pm/actions/{update}"), json!({ "decision": "maybe" }), None).await;
    s.call("an action of another conversation", "/api/planning/conversations/pconv_breakout/actions/paction_missing", json!({ "decision": "apply" }), None).await;
    s.call("an unknown conversation's action", "/api/planning/conversations/pconv_missing/actions/x", json!({ "decision": "apply" }), None).await;
    s.call("the update dismissed by chat.decide", "/api/commands", command("chat.decide", json!({ "ref": { "surface": "planning", "id": "pconv_pm" }, "widget": "planning.action", "targetId": update, "decision": "dismiss" })), None).await;
    s.call("a dismissed proposal applied", "/api/commands", command("chat.decide", json!({ "ref": { "surface": "planning", "id": "pconv_pm" }, "widget": "planning.action", "targetId": update, "decision": "apply" })), None).await;
    s.call("a PM decision that is neither", "/api/commands", command("chat.decide", json!({ "ref": { "surface": "planning", "id": "pconv_pm" }, "widget": "planning.action", "targetId": update, "decision": "later" })), None).await;
    s.call("a design widget on a PM chat", "/api/commands", command("chat.decide", json!({ "ref": { "surface": "planning", "id": "pconv_pm" }, "widget": "design.gate", "targetId": "x", "decision": "approved" })), None).await;
    s.call("an approval of another chat", "/api/commands", command("chat.decide", json!({ "ref": { "surface": "breakout", "id": "pconv_breakout" }, "widget": "approval", "targetId": "apv_pm", "decision": "approved" })), None).await;
    s.call("an approval that is neither", "/api/commands", command("chat.decide", json!({ "ref": { "surface": "planning", "id": "pconv_pm" }, "widget": "approval", "targetId": "apv_pm", "decision": "maybe" })), None).await;
    s.call("an approval denied", "/api/commands", command("chat.decide", json!({ "ref": { "surface": "planning", "id": "pconv_pm" }, "widget": "approval", "targetId": "apv_pm", "decision": "denied", "note": "Not now" })), None).await;
    s.call("a supervisor decision", "/api/commands", command("chat.decide", json!({ "ref": { "surface": "supervisor", "id": "supervisor" }, "widget": "approval", "targetId": "x", "decision": "approved" })), None).await;
    s.call("a decision in an unknown chat", "/api/commands", command("chat.decide", json!({ "ref": { "surface": "planning", "id": "pconv_missing" }, "widget": "approval", "targetId": "x", "decision": "approved" })), None).await;
    s.rows("rows after the decisions").await;

    let opened = s.call("a breakout opened", "/api/planning/conversations/pconv_pm/breakouts", json!({ "title": "Pricing", "problem": "What should the plans cost?" }), None).await;
    s.call("a breakout from a breakout", "/api/planning/conversations/pconv_breakout/breakouts", json!({ "title": "x", "problem": "y" }), None).await;
    s.call("a breakout without a problem", "/api/planning/conversations/pconv_pm/breakouts", json!({ "title": "x" }), None).await;
    let breakout = opened["breakout"]["id"].as_str().unwrap_or_default().to_string();
    s.call("a breakout returned with a foreign note", &format!("/api/planning/breakouts/{breakout}/return"), json!({ "summary": "Plans", "noteIds": ["pnote_gone"] }), None).await;
    s.call("a breakout returned", &format!("/api/planning/breakouts/{breakout}/return"), json!({ "summary": "Two plans: free and pro", "noteIds": ["pnote_other"] }), None).await;
    s.call("a breakout returned twice", &format!("/api/planning/breakouts/{breakout}/return"), json!({ "summary": "Again" }), None).await;
    s.call("an unknown breakout returned", "/api/planning/breakouts/pbreakout_missing/return", json!({ "summary": "x" }), None).await;

    let started = s.tool("a refinement started", PM_TOKEN, "refine", json!({ "operation": "start", "noteIds": ["pnote_raw"] })).await;
    s.tool("a refinement started from a breakout", BREAKOUT_TOKEN, "refine", json!({ "operation": "start" })).await;
    s.call("the same refinement started from the route", "/api/planning/conversations/pconv_pm/refinements", json!({ "noteIds": ["pnote_raw"] }), None).await;
    s.call("a refinement of a note held elsewhere", "/api/planning/conversations/pconv_pm/refinements", json!({ "noteIds": ["pnote_raw", "pnote_other"] }), None).await;
    s.call("a refinement from a breakout", "/api/planning/conversations/pconv_breakout/refinements", json!({}), None).await;
    let session = started["result"]["session"]["id"].as_str().unwrap_or_default().to_string();
    let working = started["result"]["breakout"]["conversationId"].as_str().unwrap_or_default().to_string();
    s.call("the session opened", &format!("/api/planning/conversations/pconv_pm/refinements/{session}/open"), json!({}), None).await;
    s.call("an unknown session opened", "/api/planning/conversations/pconv_pm/refinements/nref_missing/open", json!({}), None).await;
    sqlx::query(
        "insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter, model, token, expires_at, started_at)
         values ('pturn_working', 'breakout', $1, $1, 'seed-working', 'running', 'claude', '', $2, now() + interval '1 day', now())",
    )
    .bind(&working)
    .bind(WORKING_TOKEN)
    .execute(s.db)
    .await
    .unwrap();
    s.tool("the session's context", WORKING_TOKEN, "refine", json!({ "operation": "context", "sessionId": session })).await;
    s.tool("a session of another conversation", PM_TOKEN, "refine", json!({ "operation": "context", "sessionId": session })).await;
    let draft = json!({ "noteId": "pnote_raw", "title": "Release notes page", "outcome": "Readers see every release", "boundaries": "Public releases only", "acceptanceCriteria": "Each release has a page", "designDecision": "not_required", "designReason": "A plain list" });
    let proposed = s.tool("a draft proposed", WORKING_TOKEN, "refine", json!({ "operation": "propose", "sessionId": session, "proposals": [draft] })).await;
    s.tool("an update of a raw note proposed", WORKING_TOKEN, "refine", json!({ "operation": "propose", "sessionId": session, "proposals": [{ "noteId": "pnote_raw", "intent": "update", "targetTaskId": "ptask_log", "title": "x", "outcome": "x", "boundaries": "x", "acceptanceCriteria": "x", "designDecision": "not_required", "designReason": "x" }] })).await;
    let first = proposed["result"]["actionIds"][0].as_str().unwrap_or_default().to_string();
    s.tool("a draft revised", WORKING_TOKEN, "refine", json!({ "operation": "revise", "sessionId": session, "actionId": first, "reason": "Clearer", "changes": { "title": "Release notes" } })).await;
    s.tool("a revision that changes nothing", WORKING_TOKEN, "refine", json!({ "operation": "revise", "sessionId": session, "actionId": first, "reason": "Same", "changes": { "title": "Release notes" } })).await;
    s.tool("a revision with no change", WORKING_TOKEN, "refine", json!({ "operation": "revise", "sessionId": session, "actionId": first, "reason": "Nothing", "changes": {} })).await;
    let split = s.tool("a draft split", WORKING_TOKEN, "refine", json!({ "operation": "split", "sessionId": session, "actionId": first, "reason": "Two outcomes", "drafts": [
        { "title": "Release list", "outcome": "A list of releases", "boundaries": "List only", "acceptanceCriteria": "Lists all", "designDecision": "not_required", "designReason": "Plain" },
        { "title": "Release page", "outcome": "One page per release", "boundaries": "Page only", "acceptanceCriteria": "Has a page", "designDecision": "required", "designReason": "New layout" },
    ] })).await;
    let parts: Vec<String> = split["result"]["actionIds"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    s.tool("a split draft dropped", WORKING_TOKEN, "refine", json!({ "operation": "drop", "sessionId": session, "actionId": parts.get(1).cloned().unwrap_or_default(), "reason": "Later" })).await;
    s.tool("a superseded draft dropped", WORKING_TOKEN, "refine", json!({ "operation": "drop", "sessionId": session, "actionId": first, "reason": "Gone" })).await;
    s.tool("an unknown refine operation", WORKING_TOKEN, "refine", json!({ "operation": "explode", "sessionId": session })).await;
    s.call("a selection that is no longer pending", &format!("/api/planning/conversations/{working}/refinements/{session}/decisions"), json!({ "decision": "apply", "actionIds": [first] }), None).await;
    s.call("a session of another conversation decided", &format!("/api/planning/conversations/pconv_pm/refinements/{session}/decisions"), json!({ "decision": "apply" }), None).await;
    s.tool("the session approved", WORKING_TOKEN, "refine", json!({ "operation": "decide", "sessionId": session, "decision": "approve" })).await;
    s.rows("rows after the refinement").await;

    s.call("a message to an unknown conversation", "/api/planning/conversations/pconv_missing/messages", json!({ "text": "Hi", "requestId": "msg-0" }), None).await;
    s.call("a message without a request id", "/api/planning/conversations/pconv_pm/messages", json!({ "text": "Hi" }), None).await;
    s.call("an empty message", "/api/planning/conversations/pconv_pm/messages", json!({ "text": "  ", "requestId": "msg-1" }), None).await;
    s.call("a message to an external conversation's PM", "/api/planning/conversations/pconv_agent/messages", json!({ "text": "Hi", "requestId": "msg-2" }), None).await;
    s.call("a breakout turn stopped", "/api/planning/conversations/pconv_breakout/stop", json!({}), None).await;
    s.call("a stop of an unknown conversation", "/api/planning/conversations/pconv_missing/stop", json!({}), None).await;
    s.rows("rows at the end").await;
}
