mod support;

use autopilot_server::domain::design_handoff::prepare_design_handoff;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::command;
use support::worker::Rival;
use support::{seed, start_with, Database, Server};

const NO_POLLING: &[(&str, &str)] = &[("CI_RESPONDER_POLL_MS", "0")];

async fn seed_gated_ticket(db: &PgPool) {
    seed(db, &[
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
        "insert into harness_profiles (id, harness_id, name) values ('prof_claude', 'claude', 'Work')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install', '{}'::jsonb)",
        r#"insert into projects (id, name, slug, configuration) values ('proj_gate', 'Gate', 'gate', '{"planning": {"autonomy": "delegate"}}'::jsonb)"#,
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_gate', 'proj_gate', 'web', '/mirrors/gate.git', 'https://github.com/acme/gate.git', 'main', 0)",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, needs_design) values
           ('ptask_gate', 'proj_gate', 'Fix the retry', 'Retries keep failing.', 'backlog', 0, 'feature', true)",
    ])
    .await;
}

async fn needs_design(db: &PgPool) -> (bool, String) {
    sqlx::query_as("select needs_design, objective from project_tasks where id = 'ptask_gate'").fetch_one(db).await.unwrap()
}

async fn gate_refuses(db: &PgPool) -> bool {
    prepare_design_handoff(db, Some("ptask_gate"), None, true).await.unwrap().is_err()
}

async fn start(server: &Server) -> Value {
    let (status, answer) = server
        .call(
            "POST",
            "/api/commands",
            Some(&command("projectTask.reorder", json!({ "taskId": "ptask_gate", "status": "in_progress", "taskIds": ["ptask_gate"], "trigger": "drag" }))),
        )
        .await;
    assert_eq!(status, 200, "{answer}");
    answer["result"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pm_deciding_design_not_required_lets_a_worker_start() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, NO_POLLING).await;
    let db = database.pool().await;
    seed_gated_ticket(&db).await;
    let decision = json!({ "kind": "update_task", "taskId": "ptask_gate", "designDecision": "not_required", "designReason": "Bug fix in existing behaviour." });
    seed(&db, &[
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_gate', 'proj_gate', 'Project manager', 'pm')",
        &format!(
            "insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason, project_task_id, expected_updated_at, status)
               select 'pact_gate', 'pconv_gate', 'pturn_gate', 'k1', '{decision}'::jsonb, 'No design needed', id, updated_at, 'pending' from project_tasks where id = 'ptask_gate'"
        ),
    ])
    .await;
    assert!(gate_refuses(&db).await, "a ticket marked Needs design without a design is gated");

    let (status, answer) = server.call("POST", "/api/planning/conversations/pconv_gate/actions/pact_gate", Some(&json!({ "decision": "apply" }))).await;
    assert_eq!(status, 200, "{answer}");

    let (flag, objective) = needs_design(&db).await;
    assert!(!flag, "deciding design not required clears Needs design");
    assert!(objective.contains("## Design decision\n\nNot required"), "{objective}");
    assert!(!gate_refuses(&db).await, "no design gate is left");

    let started = start(&server).await;
    assert_eq!(started["started"], json!(true), "{started}");
    assert_eq!(started["startState"], "started", "{started}");
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refinement_deciding_design_not_required_lets_a_worker_start() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, NO_POLLING).await;
    let db = database.pool().await;
    seed_gated_ticket(&db).await;
    seed(&db, &[
        "insert into project_notes (id, project_id, title, body, status) values ('pnote_gate', 'proj_gate', 'Retries', 'Retries keep failing', 'raw')",
        "insert into project_note_tickets (id, project_id, note_id, task_id) values ('pnt_gate', 'proj_gate', 'pnote_gate', 'ptask_gate')",
    ])
    .await;
    assert!(gate_refuses(&db).await, "a ticket marked Needs design without a design is gated");

    let update = json!({
        "projectId": "proj_gate", "noteId": "pnote_gate", "taskId": "ptask_gate", "title": "Fix the retry",
        "outcome": "Retries succeed.", "boundaries": "The retry only.", "acceptanceCriteria": "A retry starts a worker.",
        "designDecision": "not_required", "designReason": "Bug fix in existing behaviour.",
    });
    let (status, answer) = server.call("POST", "/api/commands", Some(&command("projectNote.refineUpdate", update))).await;
    assert_eq!(status, 200, "{answer}");

    let (flag, _) = needs_design(&db).await;
    assert!(!flag, "deciding design not required clears Needs design");
    assert!(!gate_refuses(&db).await, "no design gate is left");

    let started = start(&server).await;
    assert_eq!(started["started"], json!(true), "{started}");
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ticket_can_be_deleted_while_its_note_refines_it() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, NO_POLLING).await;
    let db = database.pool().await;
    seed_gated_ticket(&db).await;
    seed(&db, &[
        "insert into project_notes (id, project_id, title, body, status) values ('pnote_gate', 'proj_gate', 'Retries', 'Retries keep failing', 'archived')",
        "insert into project_note_tickets (id, project_id, note_id, task_id) values ('pnt_gate', 'proj_gate', 'pnote_gate', 'ptask_gate')",
    ])
    .await;
    let refining = Rival::holding(&db, "select 1 from project_notes where id = 'pnote_gate' for update").await;
    let delete = command("projectTask.delete", json!({ "taskId": "ptask_gate" }));
    let ((status, answer), ()) = tokio::join!(server.call("POST", "/api/commands", Some(&delete)), refining.goes_on_to(&db, "project_tasks", "id = 'ptask_gate'"));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["result"]["revertedNoteId"], "pnote_gate", "{answer}");
    database.close().await;
}
