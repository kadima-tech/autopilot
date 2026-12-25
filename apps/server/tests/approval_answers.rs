mod support;

use autopilot_server::domain::store::append_workstream;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::require_cards;
use support::{start, Database};

/// One approval of every kind that is answered in its own way, with the run that asks and the user's decision.
const REQUESTS: [(&str, &str, &str, &str); 8] = [
    ("tool", "run_live", "{}", "approved"),
    ("execute", "run_gate", "{}", "denied"),
    ("execute", "run_start", "{}", "approved"),
    ("investigate_command", "run_live", "{}", "approved"),
    ("commit_limit", "run_live", "{}", "denied"),
    ("handoff_start", "run_live", "{}", "denied"),
    ("discovery_access", "run_live", r#"{"projectTaskId": "ptask_answers"}"#, "approved"),
    ("discovery_choice", "run_live", r#"{"projectTaskId": "ptask_answers"}"#, "denied"),
];

async fn seed(db: &PgPool) {
    for statement in [
        "insert into projects (id, name, slug) values ('proj_answers', 'Answers', 'answers')",
        "insert into project_tasks (id, project_id, title, status, discovery) values
           ('ptask_answers', 'proj_answers', 'Ticket', 'in_progress', '{\"status\": \"blocked\", \"summary\": \"Needs access.\", \"updatedAt\": \"2026-01-01T00:00:00.000Z\"}'::jsonb)",
        "insert into workstreams (id, project_id, title, branch) values ('ws_answers', 'proj_answers', 'Answers', 'answers')",
        "insert into tasks (id, workstream_id, title) values ('task_answers', 'ws_answers', 'Answers')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_live', 'task_answers', 'ws_answers', 'scripted', 'running'),
           ('run_gate', 'task_answers', 'ws_answers', 'scripted', 'pending_approval'),
           ('run_start', 'task_answers', 'ws_answers', 'scripted', 'pending_approval')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn ask(db: &PgPool, id: &str, action: &str, run: &str, scope: &str) {
    let scope: Value = serde_json::from_str(scope).unwrap();
    let mut tx = db.begin().await.unwrap();
    sqlx::query("insert into approvals (id, workstream_id, task_id, run_id, action, scope) values ($1, 'ws_answers', 'task_answers', $2, $3, $4)")
        .bind(id)
        .bind(run)
        .bind(action)
        .bind(&scope)
        .execute(&mut *tx)
        .await
        .unwrap();
    let requested = json!({ "approvalId": id, "runId": run, "action": action, "title": action, "detail": "", "severity": "normal", "scope": scope });
    append_workstream(&mut tx, "ws_answers", &[("approval.requested", requested)], "worker").await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_and_the_end_of_its_card_are_one_step() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;
    require_cards(&db).await;

    let mut wrong = Vec::new();
    for (index, (action, run, scope, decision)) in REQUESTS.into_iter().enumerate() {
        let id = format!("apv_{index}");
        ask(&db, &id, action, run, scope).await;
        let payload = json!({ "approvalId": id, "decision": decision, "note": "because" });
        let (status, answer) = server.call("POST", "/api/commands", Some(&json!({ "type": "approval.resolve", "payload": payload }))).await;
        let stored: (String, Option<String>, bool, Option<Value>) = sqlx::query_as(
            "select status, note, exists (select 1 from attention_items where approval_id = a.id),
                    (select payload from events where type = 'approval.resolved' and payload->>'approvalId' = a.id)
               from approvals a where id = $1",
        )
        .bind(&id)
        .fetch_one(&db)
        .await
        .unwrap();
        let event = json!({ "approvalId": id, "decision": decision, "note": "because" });
        if status != 200 || stored != (decision.into(), Some("because".into()), false, Some(event)) {
            wrong.push(format!("{action} {decision}: {status} {answer} {stored:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");

    let runs: Vec<(String, bool)> = sqlx::query_as("select status, finished_at is not null from runs where id in ('run_gate', 'run_start') order by id").fetch_all(&db).await.unwrap();
    assert_eq!(runs[0], ("cancelled".into(), true), "the refused run ends with the answer");
    assert_eq!(runs[1].0, "queued", "the approved run waits for a computer");
    let discovery: String = sqlx::query_scalar("select discovery->>'status' from project_tasks where id = 'ptask_answers'").fetch_one(&db).await.unwrap();
    assert_eq!(discovery, "discovering", "the access it waited for is given");

    drop(server);
    db.close().await;
    database.close().await;
}
