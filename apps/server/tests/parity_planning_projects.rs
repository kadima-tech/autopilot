//! A project's planning answers as the TypeScript planning routes did
//! (`domain/planning_projects.rs`): what Planning opens on
//! (`GET /api/projects/:id/planning`), a new PM thread (`POST`), the canvas
//! agent's conversation for the project and for a design ticket, started
//! fresh (`POST …/planning/canvas`), and saving the settings
//! (`PUT …/planning/settings`), with every refusal and the rows each leaves.

mod support;

use serde_json::json;
use sqlx::PgPool;

use support::parity::{rows_json, Check};
use support::{start, Database};

const GROUP: &str = "planning-projects";

async fn seed(db: &PgPool) {
    for statement in [
        "insert into projects (id, name, slug, description) values ('proj_pm', 'Release', 'release', 'Ship the release'), ('proj_other', 'Billing', 'billing', 'Invoices')",
        "insert into planning_conversations (id, project_id, title, kind) values
           ('pconv_pm', 'proj_pm', 'Project manager', 'pm'),
           ('pconv_breakout', 'proj_pm', 'Docs', 'breakout'),
           ('pconv_mcp', 'proj_pm', 'External agents', 'mcp'),
           ('pconv_agent', 'proj_pm', 'Head of Product ↔ Release PM', 'agent'),
           ('pconv_billing', 'proj_other', 'Project manager', 'pm')",
        "insert into planning_breakouts (id, project_id, parent_conversation_id, conversation_id, title, problem) values
           ('pbreakout_docs', 'proj_pm', 'pconv_pm', 'pconv_breakout', 'Docs', 'Write the docs')",
        "insert into planning_plans (project_id, body, revision) values ('proj_pm', 'Ship the changelog, then the build.', 3)",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values
           ('ptask_screens', 'proj_pm', 'Design the release page', 'A page per release', 'backlog', 0, 'design'),
           ('ptask_log', 'proj_pm', 'Write the changelog', 'Every change since the last release', 'backlog', 1, 'feature'),
           ('ptask_elsewhere', 'proj_other', 'Design the invoice', 'An invoice layout', 'backlog', 0, 'design')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_projects_planning_answers_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;
    let mut check = Check::new(&server, GROUP);
    let conversations = "select id, project_id, title, kind, design_task_id from planning_conversations order by project_id, kind, design_task_id nulls first, title, id";
    let observe_rows = async |check: &mut Check<'_>, step: &str| {
        let rows = json!({
            "conversations": rows_json(&db, conversations).await,
            "planning": rows_json(&db, "select id, configuration->'planning' as planning from projects where id in ('proj_pm','proj_other') order by id").await,
        });
        check.observe(step, None, (200, rows));
    };

    check.same("GET", "/api/projects/proj_missing/planning", None).await;
    check.same("GET", "/api/projects/proj_pm/planning", None).await;

    // A new PM thread.
    check.same("POST", "/api/projects/proj_pm/planning", Some(json!({}))).await;
    check.same("POST", "/api/projects/proj_pm/planning", Some(json!({ "title": "  Launch  " }))).await;
    check.same("POST", "/api/projects/proj_pm/planning", Some(json!({ "title": "   " }))).await;
    check.same("POST", "/api/projects/proj_pm/planning", Some(json!({ "title": 5 }))).await;
    check.same("POST", "/api/projects/proj_pm/planning", Some(json!({ "title": "x".repeat(161) }))).await;
    check.same("POST", "/api/projects/proj_missing/planning", Some(json!({}))).await;
    observe_rows(&mut check, "rows after the PM threads").await;

    // The canvas agent's conversation: the project's, then a design ticket's.
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({}))).await;
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({ "title": "Another title" }))).await;
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({ "title": "Release page agent", "designTaskId": "ptask_screens" }))).await;
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({ "designTaskId": "ptask_screens" }))).await;
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({ "title": "Fresh agent", "designTaskId": "ptask_screens", "fresh": true }))).await;
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({ "fresh": true }))).await;
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({ "designTaskId": "ptask_log" }))).await;
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({ "designTaskId": "ptask_elsewhere" }))).await;
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({ "designTaskId": " " }))).await;
    check.same("POST", "/api/projects/proj_pm/planning/canvas", Some(json!({ "fresh": "yes", "designTaskId": 7 }))).await;
    check.same("POST", "/api/projects/proj_missing/planning/canvas", Some(json!({}))).await;
    observe_rows(&mut check, "rows after the canvas conversations").await;

    // The settings.
    let settings = json!({ "autonomy": "board", "adapter": "claude", "model": "sonnet", "instructions": "Keep tickets small.", "maxWorkers": 3, "autoContinue": false });
    check.same("PUT", "/api/projects/proj_pm/planning/settings", Some(settings.clone())).await;
    check.same("PUT", "/api/projects/proj_other/planning/settings", Some(json!({}))).await;
    check.same("PUT", "/api/projects/proj_pm/planning/settings", Some(json!({ "autonomy": "wild", "maxWorkers": 9 }))).await;
    check.same("PUT", "/api/projects/proj_missing/planning/settings", Some(settings)).await;
    observe_rows(&mut check, "rows after the settings").await;

    check.same("GET", "/api/projects/proj_pm/planning", None).await;
    check.same("GET", "/api/projects/proj_other/planning", None).await;

    let failures = check.finish();
    assert!(failures.is_empty(), "{} step(s) differ from the recording:\n{}", failures.len(), failures.join("\n"));
    drop(server);
    db.close().await;
    database.close().await;
}

/// The canvas plugin opens its agent's conversation by asking its own app for
/// The canvas plugin's `POST /api/canvas/:projectId/agent` opens the
/// project's canvas conversation through the same `open_canvas` as
/// `POST …/planning/canvas`.
#[tokio::test(flavor = "multi_thread")]
async fn the_canvas_plugin_opens_its_agent_conversation() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    let (status, opened) = server.call("POST", "/api/canvas/proj_pm/agent", Some(&json!({}))).await;
    assert_eq!(status, 200, "{opened}");
    let id = opened["conversationId"].as_str().unwrap_or_else(|| panic!("no conversationId in {opened}")).to_string();
    let (kind, title): (String, String) = sqlx::query_as("select kind, title from planning_conversations where id=$1").bind(&id).fetch_one(&db).await.unwrap();
    assert_eq!((kind.as_str(), title.as_str()), ("canvas", "Design canvas"));

    let (status, again) = server.call("POST", "/api/canvas/proj_pm/agent", Some(&json!({}))).await;
    assert_eq!((status, again["conversationId"].as_str()), (200, Some(id.as_str())), "the project's canvas conversation is reused");

    drop(server);
    db.close().await;
    database.close().await;
}
