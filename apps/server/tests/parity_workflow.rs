//! The board commands that ask the project's workflow for a design ticket
//! answer the same whichever side hosts the plugins (`AUTOPILOT_PLUGIN_HOST`,
//! "The plugin host" in `docs/server.md`): `projectTask.create` (with and
//! without Needs design, a refused design configuration, a workflow that
//! routes `design.requested` to Canvas with its own breadth), turning a
//! skipped design gate back on, and creating and updating a ticket from a
//! refinement proposal, with the tickets, design tickets and reviews each
//! leaves, held to the answers the TypeScript commands gave. A second group
//! holds the board's starts (drops, edits and discovery decisions) with the
//! plugin host and the worker hub on either side.

mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, id_of, mode, rows_json, Check, Mode};
use support::{start_with, Database, Server, Side};

const GROUP: &str = "workflow_board";

fn records_here(host: &str) -> bool {
    match mode(GROUP) {
        Mode::Verify => true,
        Mode::Record(Side::TypeScript) => host == "typescript",
        Mode::Record(Side::Rust) => host == "rust",
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn workflow_board_commands_answer_as_recorded_with_the_typescript_plugin_runtime() {
    workflow_answers_as_recorded("typescript").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn workflow_board_commands_answer_as_recorded_with_the_rust_plugin_host() {
    workflow_answers_as_recorded("rust").await;
}

async fn workflow_answers_as_recorded(host: &str) {
    if !records_here(host) {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, &[("AUTOPILOT_PLUGIN_HOST", host), ("GITHUB_TOKEN", ""), ("GH_TOKEN", "")]).await;
    let db = database.pool().await;
    seed(&db).await;
    let failures = board(&server, &db).await;
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings ({host}):\n{}", failures.len(), failures.join("\n"));
}

async fn run(db: &PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// A Canvas node and a Design node asking for two directions both receive `design.requested` from the Project Lead.
const CANVAS_WORKFLOW: &str = r#"{"workflow": {"entry": "lead", "nodes": [
  {"id": "lead", "title": "Project Lead", "plugin": "autopilot.planning", "agent": "autopilot.planning/pm", "order": 0, "lead": true},
  {"id": "sketch", "title": "Canvas", "plugin": "autopilot.canvas", "agent": "autopilot.canvas/agent", "order": 1},
  {"id": "narrow", "title": "Design", "plugin": "autopilot.design", "agent": "autopilot.design/agent", "order": 2, "config": {"directions": 2}}],
  "links": [{"from": "lead", "to": "sketch", "trigger": "design.requested"}, {"from": "lead", "to": "narrow", "trigger": "design.requested"}]}}"#;

async fn seed(db: &PgPool) {
    run(db, &[
        r#"insert into projects (id, name, slug, configuration) values
           ('proj_board', 'Board', 'board', '{"applications": [{"id": "web-app", "name": "Web", "repoId": "repo_board"}]}'::jsonb),
           ('proj_canvas', 'Canvas', 'canvas', '{}'::jsonb)"#,
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_board', 'proj_board', 'web', '/mirrors/web.git', 'https://github.com/acme/web.git', 'main', 0)",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, design_skipped_at, design_skipped_by, design_skip_reason) values
           ('ptask_skipped', 'proj_board', 'Skipped design', 'Was skipped.', 'backlog', 0, 'feature', now(), 'local-user', 'copy only'),
           ('ptask_unskipped', 'proj_board', 'Not skipped', '', 'backlog', 1, 'feature', null, null, null)",
        "insert into project_notes (id, project_id, title, body, status) values
           ('note_refine', 'proj_board', 'Refine me', 'An idea.', 'shaping'),
           ('note_dismissed', 'proj_board', 'Dismissed', 'Gone.', 'dismissed')",
    ])
    .await;
    sqlx::query("update projects set configuration = $1::jsonb where id = 'proj_canvas'")
        .bind(serde_json::from_str::<Value>(CANVAS_WORKFLOW).unwrap())
        .execute(db)
        .await
        .unwrap();
}

async fn step(check: &mut Check<'_>, kind: &str, payload: Value) -> Value {
    let (_, answer) = check.call("POST", "/api/commands", Some(command(kind, payload))).await;
    answer
}

async fn observe(check: &mut Check<'_>, db: &PgPool, what: &str, sql: &str) {
    let rows = rows_json(db, sql).await;
    check.observe(what, None, (200, rows));
}

async fn tickets(check: &mut Check<'_>, db: &PgPool, what: &str) {
    observe(
        check,
        db,
        what,
        "select t.project_id, t.title, t.objective, t.status, t.sort_order, t.kind, t.needs_design, f.title as design_for,
                t.design_intent, t.design_mode, t.design_pack_id, t.application_id, t.external_source, t.external_number,
                t.assignee_name, t.design_skipped_by, t.design_skip_reason
           from project_tasks t left join project_tasks f on f.id = t.design_for_task_id
          order by t.project_id, t.status, t.sort_order, t.title",
    )
    .await;
    observe(
        check,
        db,
        "the design reviews",
        "select t.title as ticket, f.title as feature, r.intent, r.context, r.title, r.brief, r.mode, r.pack_id, r.design_count, r.status, r.stage
           from design_reviews r join project_tasks t on t.id = r.project_task_id join project_tasks f on f.id = r.design_for_task_id
          order by r.title",
    )
    .await;
}

async fn board(server: &Server, db: &PgPool) -> Vec<String> {
    let mut check = Check::new(server, GROUP);

    for payload in [
        json!({ "projectId": "proj_nope", "title": "Nowhere" }),
        json!({ "projectId": "proj_board", "title": "A design", "kind": "design" }),
        json!({ "projectId": "proj_board", "title": "Wrong app", "applicationId": "mobile" }),
        json!({ "projectId": "proj_board", "title": "Bad pack", "needsDesign": true, "designPackId": "nope" }),
        json!({ "projectId": "proj_board", "title": "Images only", "needsDesign": true, "designPackId": "image-explorations", "designMode": "html-prototype" }),
    ] {
        step(&mut check, "projectTask.create", payload).await;
    }
    step(
        &mut check,
        "projectTask.create",
        json!({ "projectId": "proj_board", "title": "  Plain ticket ", "objective": "Do it.", "status": "planned", "applicationId": "web-app",
                "externalSource": " linear ", "externalNumber": 12, "assigneeName": " Ada " }),
    )
    .await;
    step(&mut check, "projectTask.create", json!({ "projectId": "proj_board", "title": "New screen", "objective": "A settings screen.", "needsDesign": true })).await;
    step(
        &mut check,
        "projectTask.create",
        json!({ "projectId": "proj_board", "title": "Iterate list", "needsDesign": true, "designIntent": "iteration", "designMode": "html-prototype",
                "designPackId": "design-shotgun", "designCount": 3,
                "designContext": { "route": " /items ", "components": ["List", " "], "screens": [], "patterns": ["Cards"], "evidence": "Users scroll." } }),
    )
    .await;
    step(&mut check, "projectTask.create", json!({ "projectId": "proj_canvas", "title": "Canvas feature", "needsDesign": true })).await;
    tickets(&mut check, db, "the tickets after creating").await;

    step(&mut check, "projectTask.reenableDesign", json!({ "taskId": "ptask_nope" })).await;
    step(&mut check, "projectTask.reenableDesign", json!({ "taskId": "ptask_unskipped" })).await;
    step(&mut check, "projectTask.reenableDesign", json!({ "taskId": "ptask_skipped" })).await;
    tickets(&mut check, db, "the tickets after turning design back on").await;

    let proposal = |proposal: &str, decision: &str| {
        json!({ "projectId": "proj_board", "noteId": "note_refine", "proposalId": proposal, "title": " Refined ticket ",
                "outcome": "Users can export.", "boundaries": "CSV only.", "acceptanceCriteria": "A file downloads.",
                "status": "planned", "designDecision": decision, "designReason": "It has a new screen." })
    };
    step(&mut check, "projectNote.refineCreate", json!({ "projectId": "proj_board", "noteId": "note_dismissed", "proposalId": "prop_x", "title": "No",
        "outcome": "o", "boundaries": "b", "acceptanceCriteria": "a", "designDecision": "not_required", "designReason": "r" })).await;
    step(&mut check, "projectNote.refineCreate", json!({ "projectId": "proj_board", "noteId": "note_nope", "proposalId": "prop_y", "title": "No",
        "outcome": "o", "boundaries": "b", "acceptanceCriteria": "a", "designDecision": "not_required", "designReason": "r" })).await;
    let created = step(&mut check, "projectNote.refineCreate", proposal("prop_1", "required")).await;
    let refined = id_of(&created, "/result/taskId");
    step(&mut check, "projectNote.refineCreate", proposal("prop_1", "not_required")).await;
    step(&mut check, "projectNote.refineCreate", proposal("prop_2", "not_required")).await;

    let update = |task: &str, decision: &str| {
        json!({ "projectId": "proj_board", "noteId": "note_refine", "taskId": task, "title": "Refined again",
                "outcome": "Users can export twice.", "boundaries": "CSV and JSON.", "acceptanceCriteria": "Two files.",
                "designDecision": decision, "designReason": "Still a new screen." })
    };
    step(&mut check, "projectNote.refineUpdate", update("ptask_unskipped", "required")).await;
    step(&mut check, "projectNote.refineUpdate", update(&refined, "required")).await;
    step(&mut check, "projectNote.refineUpdate", update(&refined, "not_required")).await;
    tickets(&mut check, db, "the tickets after refining").await;
    observe(&mut check, db, "the note", "select status, revision, promoted_task_id is not null as promoted, archived_from from project_notes where id = 'note_refine'").await;
    observe(
        &mut check,
        db,
        "the note's tickets",
        "select l.proposal_id, t.title from project_note_tickets l join project_tasks t on t.id = l.task_id order by l.proposal_id nulls last, t.title",
    )
    .await;
    check.finish()
}

/// The board's starts (`projectTask.reorder`, `update`, `decideDiscovery`,
/// `chooseDiscoveryOption`) with both the plugin host and the worker hub on one
/// side or the other ("What the board's starts and the grant still need").
const STARTS: &str = "workflow_starts";

/// A design review's id and a workstream branch's suffix are generated.
fn mask_generated(value: &Value) -> Value {
    static REVIEW: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^dreview_[0-9a-f]{10}$").unwrap());
    static BRANCH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^(agent/.*)-[0-9a-f]{5}$").unwrap());
    match value {
        Value::String(text) if REVIEW.is_match(text) => json!("<generated>"),
        Value::String(text) => json!(BRANCH.replace(text, "$1-<ws>")),
        Value::Array(items) => Value::Array(items.iter().map(mask_generated).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), mask_generated(value))).collect()),
        other => other.clone(),
    }
}

async fn start_step(check: &mut Check<'_>, kind: &str, payload: Value) -> Value {
    let body = command(kind, payload);
    let (status, answer) = check.server.call(check.side(), "POST", "/api/commands", Some(&body)).await;
    check.observe("POST /api/commands", Some(body), (status, mask_generated(&answer)));
    answer
}


#[tokio::test(flavor = "multi_thread")]
async fn board_starts_answer_as_recorded_with_the_typescript_api() {
    starts_answer_as_recorded("typescript").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_starts_answer_as_recorded_with_the_rust_host_and_hub() {
    starts_answer_as_recorded("rust").await;
}

async fn starts_answer_as_recorded(side: &str) {
    if !support::parity::records_here(STARTS, side) {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let envs = [("AUTOPILOT_PLUGIN_HOST", side), ("AUTOPILOT_WORKER_HUB", side), ("GITHUB_TOKEN", ""), ("GH_TOKEN", ""), ("LINEAR_API_KEY", "")];
    let server = start_with(&database.data_dir(), &database.url, &envs).await;
    let db = database.pool().await;
    seed_starts(&db).await;
    let failures = starts(&server, &db).await;
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings ({side}):\n{}", failures.len(), failures.join("\n"));
}

/// A saved workflow with only the Project Lead: `ticket.ready` still reaches engineering.
const NO_ENGINEERING: &str = r#"{"workflow": {"entry": "lead", "nodes": [
  {"id": "lead", "title": "Project Lead", "plugin": "autopilot.planning", "agent": "autopilot.planning/pm", "order": 0, "lead": true}], "links": []}}"#;

const SPLIT: &str = r#"{"status": "split_proposed", "summary": "Too big.", "risks": ["Schema drift"], "inspected": [], "couldNotInspect": [], "asked": [],
  "packages": [{"title": "Schema first", "risk": "Schema drift"}, {"title": "Then the UI", "risk": "UI churn"}], "bug": false, "options": [], "constraints": [],
  "updatedAt": "2026-01-01T00:00:00.000Z"}"#;

const OPTIONS: &str = r#"{"status": "options_proposed", "summary": "Two ways.", "risks": [], "inspected": [], "couldNotInspect": [], "asked": [], "packages": [],
  "bug": false, "constraints": [], "updatedAt": "2026-01-01T00:00:00.000Z",
  "options": [{"title": "Migrate", "changes": "A migration.", "manualSteps": [], "repositories": ["web"], "size": "small", "risk": "Low", "violates": []},
              {"title": "Script", "changes": "A script.", "manualSteps": ["Run it by hand"], "repositories": ["web"], "size": "medium", "risk": "Manual", "violates": []}]}"#;

async fn seed_starts(db: &PgPool) {
    run(db, &[
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
        "insert into harness_profiles (id, harness_id, name) values ('prof_claude', 'claude', 'Work')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install', '{}'::jsonb)",
        r#"insert into projects (id, name, slug, configuration) values
           ('proj_go', 'Go', 'go', '{"planning": {"autonomy": "delegate"}, "applications": [{"id": "web-app", "name": "Web", "repoId": "repo_go"}]}'::jsonb),
           ('proj_review', 'Review', 'review', '{}'::jsonb),
           ('proj_noeng', 'No engineering', 'noeng', '{}'::jsonb)"#,
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_go', 'proj_go', 'web', '/mirrors/go.git', 'https://github.com/acme/go.git', 'main', 0),
           ('repo_review', 'proj_review', 'rev', '/mirrors/rev.git', 'https://github.com/acme/rev.git', 'main', 0),
           ('repo_noeng', 'proj_noeng', 'none', '/mirrors/none.git', 'https://github.com/acme/none.git', 'main', 0)",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, needs_design, design_for_task_id) values
           ('ptask_go', 'proj_go', 'Go ticket', 'Ship it.', 'backlog', 0, 'feature', false, null),
           ('ptask_blocked', 'proj_go', 'Blocked ticket', 'Needs a design.', 'backlog', 1, 'feature', true, null),
           ('ptask_gdesign', 'proj_go', 'Design: Blocked ticket', 'A brief.', 'backlog', 2, 'design', false, 'ptask_blocked'),
           ('ptask_split', 'proj_go', 'Split ticket', 'Too big.', 'planned', 0, 'feature', false, null),
           ('ptask_risk', 'proj_go', 'Risky ticket', 'Risky.', 'planned', 1, 'feature', false, null),
           ('ptask_options', 'proj_go', 'Options ticket', 'Two ways.', 'planned', 2, 'feature', false, null),
           ('ptask_gone', 'proj_go', 'Gone ticket', '', 'cancelled', 0, 'feature', false, null),
           ('ptask_review', 'proj_review', 'Review ticket', 'Ask first.', 'backlog', 3, 'feature', false, null),
           ('ptask_noeng', 'proj_noeng', 'No engineering', 'Nowhere.', 'backlog', 4, 'feature', false, null)",
    ])
    .await;
    for (task, discovery) in [("ptask_split", SPLIT), ("ptask_risk", SPLIT), ("ptask_options", OPTIONS)] {
        sqlx::query("update project_tasks set discovery = $2::jsonb where id = $1").bind(task).bind(serde_json::from_str::<Value>(discovery).unwrap()).execute(db).await.unwrap();
    }
    sqlx::query("update projects set configuration = $1::jsonb where id = 'proj_noeng'")
        .bind(serde_json::from_str::<Value>(NO_ENGINEERING).unwrap())
        .execute(db)
        .await
        .unwrap();
}

async fn start_rows(check: &mut Check<'_>, db: &PgPool, what: &str) {
    observe(
        check,
        db,
        what,
        "select t.title, t.status, t.sort_order, t.kind, t.needs_design, f.title as design_for,
                t.sync_state->'lastStart'->>'state' as start_state, t.sync_state->'lastStart'->>'kind' as start_kind,
                t.sync_state->'lastStart'->>'trigger' as start_trigger, t.sync_state->'lastStart'->>'actor' as start_actor,
                t.sync_state->'lastStart'->>'message' as start_message, t.sync_state->>'lastStartError' as start_error,
                t.sync_state->'lastStart'->>'at' is not null as start_at,
                t.discovery->>'status' as discovery, t.discovery->'decision'->>'kind' as decision, t.discovery->'decision'->>'decidedBy' as decided_by,
                t.discovery->'decision'->'accepted' as accepted, t.discovery->'choice'->>'title' as choice
           from project_tasks t left join project_tasks f on f.id = t.design_for_task_id
          order by t.project_id, t.status, t.sort_order, t.title",
    )
    .await;
    observe(
        check,
        db,
        "the workstreams, runs and approvals",
        "select t.title as ticket, w.status, r.status as run, r.adapter, a.action, a.status as approval
           from workstreams w join project_tasks t on t.id = w.project_task_id
           left join runs r on r.workstream_id = w.id left join approvals a on a.run_id = r.id
          order by t.title",
    )
    .await;
    observe(
        check,
        db,
        "the start events",
        "select t.title as ticket, e.payload->>'trigger' as trigger, e.payload->>'mode' as mode, e.payload->>'message' as message,
                e.payload->>'approvalId' is not null as has_approval, e.actor_id
           from events e join workstreams w on w.id = e.workstream_id join project_tasks t on t.id = w.project_task_id
          where e.type = 'project_task.started' order by t.title",
    )
    .await;
}

async fn starts(server: &Server, db: &PgPool) -> Vec<String> {
    let mut check = Check::new(server, STARTS);
    let reorder = |task: &str, ids: Value, trigger: &str| json!({ "taskId": task, "status": "in_progress", "taskIds": ids, "trigger": trigger });

    start_step(&mut check, "projectTask.reorder", reorder("ptask_nope", json!(["ptask_nope"]), "drag")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_go", json!(["ptask_review"]), "drag")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_go", json!(["ptask_go", "ptask_go"]), "drag")).await;
    start_step(&mut check, "projectTask.reorder", json!({ "taskId": "ptask_go", "status": "planned", "taskIds": ["ptask_split", "ptask_go"], "trigger": "reorder" })).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_go", json!(["ptask_go"]), "drag")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_go", json!(["ptask_go"]), "drag")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_go", json!(["ptask_go"]), "reorder")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_review", json!(["ptask_review", "ptask_go"]), "drag")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_review", json!(["ptask_review", "ptask_go"]), "drag")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_noeng", json!(["ptask_noeng"]), "keyboard")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_blocked", json!(["ptask_blocked"]), "drag")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_split", json!(["ptask_split"]), "drag")).await;
    start_step(&mut check, "projectTask.reorder", reorder("ptask_gone", json!(["ptask_gone"]), "drag")).await;
    start_rows(&mut check, db, "the tickets after the drops").await;

    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_nope", "title": "x" })).await;
    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_go", "applicationId": "mobile" })).await;
    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_gdesign", "needsDesign": true })).await;
    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_go", "projectId": "proj_nope" })).await;
    start_step(
        &mut check,
        "projectTask.update",
        json!({ "taskId": "ptask_go", "title": " Go ticket, renamed ", "objective": "Ship it now.", "applicationId": "web-app",
                "externalSource": " linear ", "externalNumber": 7, "assigneeName": " Ada ", "assigneeEmail": null }),
    )
    .await;
    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_gdesign", "objective": "A sharper brief.", "designIntent": "iteration" })).await;
    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_review", "status": "in_review", "trigger": "status_edit" })).await;
    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_gdesign", "status": "in_progress", "trigger": "status_edit" })).await;
    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_gdesign", "status": "in_progress", "trigger": "status_edit" })).await;
    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_blocked", "needsDesign": false })).await;
    start_step(&mut check, "projectTask.update", json!({ "taskId": "ptask_split", "status": "in_progress", "trigger": "status_edit" })).await;
    start_rows(&mut check, db, "the tickets after the edits").await;

    start_step(&mut check, "projectTask.decideDiscovery", json!({ "taskId": "ptask_nope", "decision": "split" })).await;
    start_step(&mut check, "projectTask.decideDiscovery", json!({ "taskId": "ptask_go", "decision": "accept_risk" })).await;
    start_step(&mut check, "projectTask.decideDiscovery", json!({ "taskId": "ptask_split", "decision": "split", "packages": [{ "title": "Only one", "risk": "r" }] })).await;
    start_step(&mut check, "projectTask.decideDiscovery", json!({ "taskId": "ptask_split", "decision": "split" })).await;
    start_step(&mut check, "projectTask.decideDiscovery", json!({ "taskId": "ptask_split", "decision": "split" })).await;
    start_step(&mut check, "projectTask.decideDiscovery", json!({ "taskId": "ptask_risk", "decision": "accept_risk" })).await;
    start_step(&mut check, "projectTask.chooseDiscoveryOption", json!({ "taskId": "ptask_go", "option": 1 })).await;
    start_step(&mut check, "projectTask.chooseDiscoveryOption", json!({ "taskId": "ptask_options", "option": 3 })).await;
    start_step(&mut check, "projectTask.chooseDiscoveryOption", json!({ "taskId": "ptask_options" })).await;
    start_step(&mut check, "projectTask.chooseDiscoveryOption", json!({ "taskId": "ptask_options", "option": 2, "text": " Keep it short. " })).await;
    start_step(&mut check, "projectTask.chooseDiscoveryOption", json!({ "taskId": "ptask_options", "option": 1 })).await;
    start_rows(&mut check, db, "the tickets after the decisions").await;
    check.finish()
}
