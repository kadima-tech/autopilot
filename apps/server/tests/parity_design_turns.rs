//! A design stage turn is the same whichever side runs it ("The chat
//! engine" in `docs/server.md`): one scripted worker is leased design turns
//! by the TypeScript hub, by the Rust hub with the TypeScript turn source, and
//! by the Rust turn source (`AUTOPILOT_WORKER_HUB=rust` with
//! `AUTOPILOT_PLUGIN_HOST=rust`, under both stream values), and must receive
//! the same frames and leave the same rows: the grant with the reviewer's,
//! earlier and grounding images, heartbeats, events, a stale fence, the
//! questions a completion records, a turn stopped from the chat, an expired
//! lease, a failed completion, and turns refused at the grant.

mod support;

use std::time::Duration;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, rows_json};
use support::worker::{admit, fence, wait_for, with, Transcript, Worker, SETTLE};
use support::{start_with, Database, Side};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

async fn exec(db: &PgPool, sql: &str) {
    sqlx::query(sql).execute(db).await.unwrap_or_else(|err| panic!("{err}: {sql}"));
}

async fn seed(db: &PgPool) {
    let grounding = json!({
        "status": "partial",
        "provenance": null,
        "requestedScreens": [{ "name": "Checkout", "route": "/checkout" }],
        "screens": [
            { "id": "s1", "name": "Checkout", "route": "/checkout", "url": null, "attachmentId": "att_grounding", "alt": "Checkout", "captured": true, "missingReason": null },
            { "id": "s2", "name": "Cart", "route": "/cart", "url": null, "attachmentId": "att_unreadable", "alt": "Cart", "captured": true, "missingReason": null },
        ],
        "components": [],
        "tokens": [],
        "conventions": [],
        "missing": [{ "kind": "screen", "detail": "The empty cart has no route." }],
        "provisional": false,
        "notes": [],
    });
    for statement in [
        "insert into projects (id, name, slug, configuration) values ('proj_design', 'Shop', 'shop', '{\"playbook\":{\"run\":\"pnpm dev\"}}'::jsonb)".to_string(),
        format!(
            "insert into design_reviews (id, project_id, title, brief, mode, grounding) values ('dreview_one', 'proj_design', 'Checkout', 'Brief', 'annotated-spec', '{grounding}'::jsonb)"
        ),
        "insert into design_reviews (id, project_id, title, brief, mode) values ('dreview_two', 'proj_design', 'Cart', 'Brief', 'annotated-spec')".into(),
        "insert into project_tasks (id, project_id, title, kind, status) values ('ptask_closed', 'proj_design', 'Design: Done', 'design', 'done')".into(),
        "insert into design_reviews (id, project_id, title, brief, mode, project_task_id) values ('dreview_closed', 'proj_design', 'Done', 'Brief', 'annotated-spec', 'ptask_closed')".into(),
        format!("insert into attachments (id, name, mime_type, size, data) values ('att_reviewer', 'reviewer.png', 'image/png', 70, '{PNG}')"),
        format!("insert into attachments (id, name, mime_type, size, data) values ('att_earlier', 'earlier.png', 'image/png', 70, '{PNG}')"),
        format!("insert into attachments (id, name, mime_type, size, data) values ('att_grounding', 'checkout.png', 'image/png', 70, '{PNG}')"),
        "insert into events (type, payload, actor_id, chat_surface, chat_id, turn_id) values
           ('user.message', '{\"text\":\"Before\",\"attachments\":[{\"id\":\"att_earlier\",\"name\":\"earlier.png\",\"mimeType\":\"image/png\",\"size\":70}]}'::jsonb, 'local-user', 'design', 'dreview_one', 'dturn_before')"
            .into(),
        "insert into events (type, payload, actor_id, chat_surface, chat_id, turn_id) values
           ('user.message', '{\"text\":\"Make it calmer\",\"attachments\":[{\"id\":\"att_reviewer\",\"name\":\"reviewer.png\",\"mimeType\":\"image/png\",\"size\":70}]}'::jsonb, 'local-user', 'design', 'dreview_one', 'dturn_one')"
            .into(),
    ] {
        exec(db, &statement).await;
    }
}

async fn queue(db: &PgPool, id: &str, review: &str, profile: Option<&str>) {
    let profile = profile.map_or("null".to_string(), |profile| format!("'{profile}'"));
    exec(
        db,
        &format!(
            "insert into chat_turns (id, surface, chat_id, review_id, adapter, model, profile_id, data)
             values ('{id}', 'design', '{review}', '{review}', 'scripted', '', {profile},
                     jsonb_build_object('stage', 'brief', 'notes', '', 'request', jsonb_build_object('objective', 'Design {review}', 'model', null)))"
        ),
    )
    .await;
    exec(db, "select pg_notify('autopilot_stream', '{\"kind\":\"design\"}')").await;
}

async fn rows(db: &PgPool) -> Value {
    json!({
        "turns": rows_json(
            db,
            "select id, status, runtime_id, epoch, error, summary, progress, waiting, data->'questions' as questions,
                    token is not null as has_token, status <> 'running' or expires_at > now() + interval '30 seconds' as fresh
               from chat_turns order by id",
        )
        .await,
        "events": rows_json(db, "select chat_id, turn_id, type, actor_id, payload from events where chat_surface = 'design' order by seq").await,
        "reviews": rows_json(db, "select id, status, last_error from design_reviews order by id").await,
    })
}

async fn transcript(envs: &[(&str, &str)]) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let server = start_with(&data_dir, &database.url, envs).await;
    let db = database.pool().await;
    seed(&db).await;
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    queue(&db, "dturn_one", "dreview_one", None).await;
    let lease = worker.until(Some("lease")).await;
    t.step("a design turn is leased with its images, grounding and playbook", &mut worker, rows(&db).await);

    let design = |extra: Value| with(&with(&fence(&lease), json!({ "surface": "design" })), extra);
    worker.send(design(json!({ "type": "heartbeat" }))).await;
    // The TypeScript hub handles a worker's frames concurrently, so each waits for the one before.
    for (event, stored) in [
        (json!({ "type": "agent.message", "payload": { "text": "Sketching" } }), 3),
        (json!({ "type": "run.progress", "payload": { "message": "Drafting the brief" } }), 4),
        (json!({ "type": "run.started", "payload": {} }), 4),
        (json!({ "type": "tool.call", "payload": "{\"name\":\"read\"}" }), 5),
    ] {
        worker.send(design(json!({ "type": "event", "event": event }))).await;
        wait_for(&db, &format!("select count(*) = {stored} from events where chat_surface = 'design'")).await;
    }
    worker.listen(SETTLE).await;
    t.step("heartbeats renew it and its stream reaches the chat", &mut worker, rows(&db).await);

    worker.send(with(&design(json!({ "type": "heartbeat" })), json!({ "epoch": 99 }))).await;
    worker.send(with(&design(json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": "late" } } })), json!({ "leaseId": "forged" }))).await;
    worker.until(Some("error")).await;
    t.step("a stale and a forged fence write nothing", &mut worker, rows(&db).await);

    worker.send(design(json!({ "type": "complete", "status": "completed", "summary": "Which payment methods matter most?" }))).await;
    wait_for(&db, "select status = 'completed' from chat_turns where id = 'dturn_one'").await;
    worker.listen(SETTLE).await;
    t.step("a completion without an artifact records the agent's question", &mut worker, rows(&db).await);

    queue(&db, "dturn_two", "dreview_two", None).await;
    worker.until(Some("lease")).await;
    let (status, answer) =
        server.call(Side::Rust, "POST", "/api/commands", Some(&command("chat.stop", json!({ "ref": { "surface": "design", "id": "dreview_two" } })))).await;
    assert_eq!(status, 200, "{answer}");
    worker.until(Some("cancel")).await;
    t.step("a turn stopped from the chat is cancelled on its worker", &mut worker, rows(&db).await);

    queue(&db, "dturn_three", "dreview_two", None).await;
    let third = worker.until(Some("lease")).await;
    exec(&db, "update chat_turns set expires_at = now() - interval '1 second' where id = 'dturn_three'").await;
    wait_for(&db, "select status = 'failed' from chat_turns where id = 'dturn_three'").await;
    worker.send(with(&with(&fence(&third), json!({ "surface": "design" })), json!({ "type": "heartbeat" }))).await;
    worker.until(Some("error")).await;
    t.step("an expired lease fails its turn and fences out its worker", &mut worker, rows(&db).await);

    queue(&db, "dturn_four", "dreview_two", None).await;
    let fourth = worker.until(Some("lease")).await;
    worker.send(with(&with(&fence(&fourth), json!({ "surface": "design" })), json!({ "type": "complete", "status": "failed", "error": "credential rejected: expired" }))).await;
    wait_for(&db, "select status = 'failed' from chat_turns where id = 'dturn_four'").await;
    worker.listen(SETTLE).await;
    t.step("a failed completion blocks the review", &mut worker, rows(&db).await);

    queue(&db, "dturn_closed", "dreview_closed", None).await;
    queue(&db, "dturn_unknown_account", "dreview_two", Some("prof_missing")).await;
    wait_for(&db, "select count(*) = 2 from chat_turns where id in ('dturn_closed', 'dturn_unknown_account') and status = 'failed'").await;
    worker.listen(Duration::from_secs(1)).await;
    t.step("turns that cannot run fail at the grant", &mut worker, rows(&db).await);

    drop(server);
    db.close().await;
    database.close().await;
    t.steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_design_turn_is_the_same_whichever_side_runs_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = transcript(&[("AUTOPILOT_WORKER_HUB", "typescript"), ("AUTOPILOT_PLUGIN_HOST", "typescript")]).await;
    let mut sides = vec![("rust hub, TypeScript source", transcript(&[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "typescript")]).await)];
    for stream in ["typescript", "rust"] {
        let envs = [("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust"), ("AUTOPILOT_STREAM", stream)];
        sides.push((if stream == "rust" { "all rust" } else { "rust source" }, transcript(&envs).await));
    }
    for (name, steps) in &sides {
        for (expected, actual) in typescript.iter().zip(steps) {
            assert_eq!(
                expected,
                actual,
                "{name}: step {} differs\n typescript: {}\n {name}: {}",
                expected["step"],
                serde_json::to_string_pretty(expected).unwrap(),
                serde_json::to_string_pretty(actual).unwrap()
            );
        }
        assert_eq!(typescript.len(), steps.len(), "{name}");
    }
}
