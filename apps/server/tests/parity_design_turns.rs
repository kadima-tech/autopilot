//! A design stage turn is the same whichever side runs it ("The chat
//! engine" in `docs/server.md`): one scripted worker is leased design turns
//! by the TypeScript hub, by the Rust hub with the TypeScript turn source, and
//! by the Rust turn source (`AUTOPILOT_WORKER_HUB=rust` with
//! `AUTOPILOT_PLUGIN_HOST=rust`, under both stream values), and must receive
//! the same frames and leave the same rows: the grant with the reviewer's,
//! earlier and grounding images, heartbeats, events, a stale fence, the
//! questions a completion records, a turn stopped from the chat, an expired
//! lease, a failed completion, turns refused at the grant, a completion's
//! artifact recorded as a version with its prototype link, the Directions
//! turn a Critique continues with (its objective compared in full), and an
//! artifact refused for its format.

mod support;

use std::time::Duration;

use autopilot_contracts::runtime_identity::runtime_fingerprint;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, rows_json};
use support::worker::{admit, fence, wait_for, with, Transcript, Worker, KEY, RUNTIME, SETTLE};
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
    seed_artifacts(db).await;
}

/// Two reviews a Claude turn completes with an artifact: an HTML-prototype
/// spec past G2, and a critique after G1 that continues with Directions.
async fn seed_artifacts(db: &PgPool) {
    let grounding = json!({
        "status": "partial", "provenance": null, "requestedScreens": [{ "name": "Cart", "route": "/cart" }], "screens": [],
        "components": [{ "name": "Button", "path": "src/Button.tsx" }], "tokens": [], "conventions": [],
        "missing": [{ "kind": "runtime", "detail": "No runtime was reachable." }], "provisional": true, "notes": [],
    });
    let directions = json!({
        "kind": "directions", "format": "markdown", "title": "Cart directions", "body": "Two ways.",
        "directions": [
            { "id": "calm", "name": "Calm", "summary": "Quiet totals.", "tradeoffs": ["Slower"], "bestFor": "Returning shoppers", "impact": { "reuse": ["Button"], "change": [], "add": [] } },
            { "id": "bold", "name": "Bold", "summary": "Loud totals.", "tradeoffs": [], "bestFor": "New shoppers" },
        ],
        "options": [{ "id": "calm", "name": "Calm", "summary": "Quiet.", "html": "<main><button>Pay</button></main>" }],
    });
    let brief = json!({ "kind": "brief", "format": "markdown", "title": "Cart brief", "body": "# Brief\n\nShoppers abandon carts." });
    let critique = json!({ "kind": "critique", "format": "markdown", "title": "Cart critique", "body": "Totals jump." });
    for statement in [
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)".to_string(),
        "insert into harness_profiles (id, harness_id, name, created_at) values ('prof_claude', 'claude', 'Work', now() - interval '1 day')".into(),
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install',
            '{\"v\": 1, \"alg\": \"xchacha20poly1305-ietf\", \"nonce\": \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)"
            .into(),
        "insert into project_tasks (id, project_id, title, kind, status, design_for_task_id) values
           ('ptask_feat_cart', 'proj_design', 'Cart', 'feature', 'backlog', null),
           ('ptask_design_spec', 'proj_design', 'Design: Cart', 'design', 'in_progress', 'ptask_feat_cart'),
           ('ptask_feat_crit', 'proj_design', 'Search', 'feature', 'backlog', null),
           ('ptask_design_crit', 'proj_design', 'Design: Search', 'design', 'in_review', 'ptask_feat_crit')"
            .into(),
        format!(
            "insert into design_reviews (id, project_id, project_task_id, design_for_task_id, title, brief, mode, stage, status, grounding,
                                         chosen_direction_id, chosen_direction_version_id, created_at, updated_at) values
               ('dreview_spec', 'proj_design', 'ptask_design_spec', 'ptask_feat_cart', 'Cart', '# Brief\n\nShoppers abandon carts.', 'html-prototype', 'spec',
                'in_progress', '{grounding}'::jsonb, 'calm', 'dver_s_dir', '2026-11-01T09:00:00Z', '2026-11-01T09:00:00Z'),
               ('dreview_crit', 'proj_design', 'ptask_design_crit', 'ptask_feat_crit', 'Search', 'Find things.', 'annotated-spec', 'critique',
                'in_progress', '{grounding}'::jsonb, null, null, '2026-11-01T09:00:00Z', '2026-11-01T09:00:00Z')"
        ),
        format!(
            "insert into design_versions (id, review_id, stage, version, artifact, mode, harness, harness_reason, generator, status, created_at) values
               ('dver_s_brief', 'dreview_spec', 'brief', 1, '{brief}'::jsonb, 'html-prototype', 'claude', 'Ready.', 'harness-v2', 'approved', '2026-11-01T10:00:00Z'),
               ('dver_s_crit', 'dreview_spec', 'critique', 1, '{critique}'::jsonb, 'html-prototype', 'claude', 'Ready.', 'harness-v2', 'draft', '2026-11-01T11:00:00Z'),
               ('dver_s_dir', 'dreview_spec', 'directions', 1, '{directions}'::jsonb, 'html-prototype', 'claude', 'Ready.', 'harness-v2', 'approved', '2026-11-01T12:00:00Z'),
               ('dver_c_brief', 'dreview_crit', 'brief', 1, '{brief}'::jsonb, 'annotated-spec', 'claude', 'Ready.', 'harness-v2', 'approved', '2026-11-01T10:00:00Z')"
        ),
        "insert into design_gate_decisions (id, review_id, gate, version_id, decision, direction_id, note, actor_id, created_at) values
           ('dgate_s1', 'dreview_spec', 'g1', 'dver_s_brief', 'approved', null, '', 'local-user', '2026-11-01T10:30:00Z'),
           ('dgate_s2', 'dreview_spec', 'g2', 'dver_s_dir', 'approved', 'calm', 'Calm it is', 'local-user', '2026-11-01T12:30:00Z'),
           ('dgate_c1', 'dreview_crit', 'g1', 'dver_c_brief', 'approved', null, '', 'local-user', '2026-11-01T10:30:00Z')"
            .into(),
    ] {
        exec(db, &statement).await;
    }
}

/// A Claude design turn queued as the stage engine queues one.
async fn queue_stage(db: &PgPool, id: &str, review: &str, stage: &str) {
    exec(
        db,
        &format!(
            "insert into chat_turns (id, surface, chat_id, review_id, adapter, model, profile_id, data)
             values ('{id}', 'design', '{review}', '{review}', 'claude', '', null,
                     jsonb_build_object('stage', '{stage}', 'notes', '', 'request', jsonb_build_object('objective', 'Design {review}', 'model', null, 'expectedVersion', 1)))"
        ),
    )
    .await;
    exec(db, "select pg_notify('autopilot_stream', '{\"kind\":\"design\"}')").await;
}

/// Ids and times the stage engine generates differ between two runs, also inside an objective's text.
fn scrub(value: &Value) -> Value {
    static GENERATED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\b(designrun|designlease|dver|dsel|dgate)_[0-9a-f]{10}\b|\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z").unwrap()
    });
    match value {
        Value::String(text) => json!(GENERATED.replace_all(text, "<generated>")),
        Value::Array(items) => Value::Array(items.iter().map(scrub).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), scrub(value))).collect()),
        other => other.clone(),
    }
}

async fn artifact_rows(db: &PgPool) -> Value {
    json!({
        "versions": rows_json(
            db,
            "select id, review_id, stage, version, artifact, mode, harness, harness_reason, generator, prompt, notes, status
               from design_versions where review_id in ('dreview_spec', 'dreview_crit') order by review_id, stage, version",
        )
        .await,
        "reviews": rows_json(db, "select id, status, stage, last_error from design_reviews where id in ('dreview_spec', 'dreview_crit') order by id").await,
        "tickets": rows_json(db, "select id, status from project_tasks where id like 'ptask_design_%' order by id").await,
        "turns": rows_json(
            db,
            "select id, status, adapter, model, profile_id, error, progress, data from chat_turns where review_id in ('dreview_spec', 'dreview_crit') order by created_at, id",
        )
        .await,
    })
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
    let capabilities = json!({
        "protocol": 2, "adapters": ["scripted", "claude"], "maxConcurrent": 2, "workspaces": ["shared"],
        "harnesses": [{ "id": "claude", "adapter": "claude", "status": "ready" }],
    });
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, capabilities).await;
    admit(&server, &mut worker).await;
    sqlx::query("insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope) values ('vault_install', 'runtime', $1, $2, '{}'::jsonb)")
        .bind(RUNTIME)
        .bind(runtime_fingerprint(KEY).unwrap())
        .execute(&db)
        .await
        .unwrap();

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

    queue_stage(&db, "dturn_spec", "dreview_spec", "spec").await;
    let spec = worker.until(Some("lease")).await;
    let artifact = json!({
        "kind": "spec", "format": "html", "title": "Calm prototype", "body": "<main><button>Pay</button></main>",
        "impact": { "reuse": ["Button"], "change": ["Cart"], "add": [] },
        "annotations": { "flow": "Tap pay", "states": ["Empty", "Error"] },
        "grounding": { "ignored": true },
    });
    let spec_fence = with(&fence(&spec), json!({ "surface": "design" }));
    worker.send(with(&spec_fence, json!({ "type": "complete", "status": "completed", "summary": "Done", "output": artifact }))).await;
    wait_for(&db, "select status = 'completed' from chat_turns where id = 'dturn_spec'").await;
    wait_for(&db, "select exists (select 1 from design_versions where review_id = 'dreview_spec' and generator = 'harness-v2' and artifact->'prototype'->>'sourceVersionId' = 'dver_s_dir')").await;
    worker.listen(SETTLE).await;
    t.step("a completion records its artifact as a version with its prototype link", &mut worker, artifact_rows(&db).await);

    queue_stage(&db, "dturn_crit", "dreview_crit", "critique").await;
    let critique = worker.until(Some("lease")).await;
    let output = json!({ "kind": "critique", "format": "markdown", "title": "Search critique", "body": "Results jump around." });
    worker.send(with(&with(&fence(&critique), json!({ "surface": "design" })), json!({ "type": "complete", "status": "completed", "output": output }))).await;
    let directions = worker.until(Some("lease")).await;
    assert_eq!(directions["task"]["title"], "Design: directions", "{directions}");
    t.step("a critique without a gate continues with a Directions turn, leased at once", &mut worker, artifact_rows(&db).await);

    worker.send(with(&with(&fence(&directions), json!({ "surface": "design" })), json!({ "type": "complete", "status": "completed", "output": { "kind": "brief" } }))).await;
    wait_for(&db, "select status = 'blocked' and last_error like 'Design review stopped before producing output: The design agent''s output didn''t match%' from design_reviews where id = 'dreview_crit'").await;
    worker.listen(SETTLE).await;
    t.step("an artifact that does not match the format blocks the review", &mut worker, artifact_rows(&db).await);

    drop(server);
    db.close().await;
    database.close().await;
    t.steps.iter().map(scrub).collect()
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
