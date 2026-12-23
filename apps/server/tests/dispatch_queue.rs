mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::{admit, fence, wait_for, with, Worker, KEY, RUNTIME, SETTLE};
use support::{start, Database};

const PROJECT: &str = "insert into projects (id, name, slug) values ('proj_parity', 'Queue', 'queue')";
const ELSEWHERE: &str = "rt_elsewhere";
const OTHER_KEY: &str = "x25519:AQECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

fn one_at_a_time() -> Value {
    json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 1, "workspaces": ["shared"], "supervisorChat": true })
}

async fn execute(db: &PgPool, statement: &str) {
    sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
}

async fn wake(db: &PgPool) {
    execute(db, "select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").await;
}

async fn queue(db: &PgPool, id: &str, minutes_ago: i64, only_on: Option<&str>) {
    let only_on = only_on.map_or("null".to_string(), |runtime| format!("'{runtime}'"));
    execute(db, &format!("insert into workstreams (id, project_id, title, branch, required_runtime_id) values ('ws_{id}', 'proj_parity', '{id}', '{id}', {only_on})")).await;
    execute(db, &format!("insert into tasks (id, workstream_id, title) values ('task_{id}', 'ws_{id}', 'Task')")).await;
    execute(
        db,
        &format!(
            "insert into runs (id, task_id, workstream_id, adapter, status, created_at)
             values ('{id}', 'task_{id}', 'ws_{id}', 'scripted', 'queued', now() - interval '{minutes_ago} minutes')"
        ),
    )
    .await;
}

async fn queue_unplaceable(db: &PgPool, count: i64) {
    for index in 0..count {
        queue(db, &format!("stuck_{index}"), 600 - index, Some(ELSEWHERE)).await;
    }
}

async fn next_lease(worker: &mut Worker) -> Value {
    worker.received.clear();
    worker.until(Some("lease")).await
}

async fn complete(worker: &mut Worker, lease: &Value) {
    worker.send(with(&fence(lease), json!({ "type": "complete", "status": "completed", "summary": "Done." }))).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_no_computer_can_take_do_not_block_the_ones_behind_them() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, one_at_a_time()).await;
    admit(&server, &mut worker).await;

    queue_unplaceable(&db, 60).await;
    queue(&db, "older", 20, None).await;
    queue(&db, "younger", 10, None).await;
    wake(&db).await;

    let lease = next_lease(&mut worker).await;
    assert_eq!(lease["runId"], "older", "the oldest run this computer can take: {lease}");
    complete(&mut worker, &lease).await;
    let lease = next_lease(&mut worker).await;
    assert_eq!(lease["runId"], "younger", "{lease}");
    let still_queued: i64 = sqlx::query_scalar("select count(*) from runs where id like 'stuck_%' and status = 'queued' and waiting like 'Waiting for%'").fetch_one(&db).await.unwrap();
    assert_eq!(still_queued, 60, "every run that has to wait says why");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_run_waiting_for_a_full_computer_gets_its_next_slot() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    let mut wanted = Worker::connect_as(&server, RUNTIME, KEY, one_at_a_time()).await;
    admit(&server, &mut wanted).await;
    queue(&db, "first", 500, Some(RUNTIME)).await;
    wake(&db).await;
    let first = next_lease(&mut wanted).await;
    assert_eq!(first["runId"], "first");

    let mut other = Worker::connect_as(&server, ELSEWHERE, OTHER_KEY, one_at_a_time()).await;
    admit(&server, &mut other).await;
    queue(&db, "pinned", 400, Some(RUNTIME)).await;
    for index in 0..60 {
        queue(&db, &format!("free_{index:02}"), 300 - index, None).await;
    }
    wake(&db).await;
    let overtook = next_lease(&mut other).await;
    assert_eq!(overtook["runId"], "free_00", "a younger run may use a computer the older one cannot: {overtook}");
    wanted.received.clear();
    wanted.listen(SETTLE).await;
    assert!(wanted.received.iter().all(|frame| frame["type"] != "lease"), "the full computer takes nothing");

    complete(&mut wanted, &first).await;
    let next = next_lease(&mut wanted).await;
    assert_eq!(next["runId"], "pinned", "no younger run takes the slot the older one waits for: {next}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn turns_no_computer_can_take_do_not_block_the_ones_behind_them() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, one_at_a_time()).await;
    admit(&server, &mut worker).await;

    for index in 0..=40 {
        let (adapter, minutes_ago) = if index == 40 { ("scripted", 1) } else { ("codex", 100 - index) };
        let at = format!("now() - interval '{minutes_ago} minutes'");
        execute(
            &db,
            &format!(
                "insert into node_turns (id, project_id, agent, adapter, title, objective, status, created_at)
                 values ('node_{index}', 'proj_parity', 'autopilot.tech-debt/scanner', '{adapter}', 'Scan', 'Scan it.', 'queued', {at})"
            ),
        )
        .await;
        execute(&db, &format!("insert into planning_conversations (id, project_id, title, kind) values ('pconv_{index}', 'proj_parity', 'Plan {index}', 'planning')")).await;
        for (id, surface, chat, conversation) in [
            (format!("plan_{index}"), "planning", format!("pconv_{index}"), format!("'pconv_{index}'")),
            (format!("super_{index}"), "supervisor", format!("super_{index}"), "null".to_string()),
        ] {
            execute(
                &db,
                &format!(
                    "insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter, created_at)
                     values ('{id}', '{surface}', '{chat}', {conversation}, '{id}', 'queued', '{adapter}', {at})"
                ),
            )
            .await;
        }
    }
    wake(&db).await;
    for table_and_id in [("node_turns", "node_40"), ("chat_turns", "plan_40"), ("chat_turns", "super_40")] {
        let (table, id) = table_and_id;
        wait_for(&db, &format!("select exists (select 1 from {table} where id = '{id}' and status = 'running')")).await;
        execute(&db, &format!("update {table} set status = 'cancelled' where id = '{id}'")).await;
        wake(&db).await;
    }

    drop(server);
    db.close().await;
    database.close().await;
}
