//! The board commands that ask the project's workflow for a design ticket
//! answer the same whichever side hosts the plugins (`AUTOPILOT_PLUGIN_HOST`,
//! "The plugin host" in `docs/server.md`): `projectTask.create` (with and
//! without Needs design, a refused design configuration, a workflow that
//! routes `design.requested` to Canvas with its own breadth), turning a
//! skipped design gate back on, and creating and updating a ticket from a
//! refinement proposal, with the tickets, design tickets and reviews each
//! leaves, held to the answers the TypeScript commands gave.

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
