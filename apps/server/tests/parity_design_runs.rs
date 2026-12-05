//! The design commands this server runs when the design turns are its own
//! (`AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust`, "A design
//! turn's lifecycle" in `docs/server.md`) answer as the TypeScript commands
//! did, with the versions, gates, turns, tickets and transcript rows each
//! leaves: starting a design ticket (its review created and grounded by the
//! TypeScript collector over the hub's link), a reply with an image, starting
//! a review, the gates with the stage each opens, a prototype, picking a
//! design (its spec compiled here and handed off), the design chat's send,
//! and every refusal on the way.
//!
//! No worker is connected, so a queued turn stays queued; each is cancelled
//! in SQL before the next command, as both sides would find it. The control
//! plane runs with both switches at `rust` for recording and verifying
//! alike, since the TypeScript side answers `x-autopilot-legacy` requests
//! whatever they are.

mod support;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::{command, rows_json, Check};
use support::{start_with, Database};

const GROUP: &str = "design-runs";
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

async fn exec(db: &PgPool, sql: &str) {
    sqlx::query(sql).execute(db).await.unwrap_or_else(|err| panic!("{err}: {sql}"));
}

fn direction(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "summary": format!("{name} totals."), "tradeoffs": ["Slower"], "bestFor": "Returning shoppers",
            "impact": { "reuse": ["Button"], "change": ["Cart"], "add": [] } })
}

async fn seed(db: &PgPool) {
    let grounding = json!({
        "status": "partial", "provenance": null, "requestedScreens": [{ "name": "Cart", "route": "/cart" }], "screens": [],
        "components": [{ "name": "Button", "path": "src/Button.tsx" }], "tokens": [], "conventions": [],
        "missing": [{ "kind": "runtime", "detail": "No runtime was reachable." }], "provisional": true, "notes": [],
    });
    let brief = json!({ "kind": "brief", "format": "markdown", "title": "Brief", "body": "# Brief\n\n## Problem\nTotals jump.\n\n## Success\n- Totals stay put." });
    let critique = json!({ "kind": "critique", "format": "markdown", "title": "Critique", "body": "Coupons move the totals." });
    let directions = json!({
        "kind": "directions", "format": "markdown", "title": "Directions", "body": "Two ways.",
        "directions": [direction("calm", "Calm"), direction("bold", "Bold")],
        "options": [
            { "id": "calm", "name": "Calm", "summary": "Quiet.", "html": "<main><button>Pay</button></main>",
              "annotations": [{ "id": "a1", "target": "Pay", "note": "One button." }], "impact": { "reuse": ["Button"], "change": [], "add": [] } },
            { "id": "bold", "name": "Bold", "summary": "Loud." },
        ],
    });
    let statements = [
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values
           ('rt_design', 'Designer', 'tok', 'online', 'rtfp-design', 'approved',
            '{\"protocol\": 2, \"adapters\": [\"claude\"], \"harnesses\": [{\"id\": \"claude\", \"adapter\": \"claude\", \"status\": \"ready\"}]}'::jsonb)"
            .to_string(),
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)".into(),
        "insert into harness_profiles (id, harness_id, name, created_at) values ('prof_claude', 'claude', 'Work', now() - interval '1 day')".into(),
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install', '{}'::jsonb)"
            .into(),
        "insert into projects (id, name, slug, description) values ('proj_dr', 'Shop', 'shop', 'Sells things')".into(),
        "insert into project_tasks (id, project_id, title, objective, kind, status, sort_order, design_for_task_id, design_mode) values
           ('ptask_f_start', 'proj_dr', 'Checkout', 'Pay faster.', 'feature', 'backlog', 0, null, null),
           ('ptask_d_start', 'proj_dr', 'Design: Checkout', 'Design the checkout.', 'design', 'backlog', 1, 'ptask_f_start', 'annotated-spec'),
           ('ptask_f_review', 'proj_dr', 'Search', 'Find things.', 'feature', 'backlog', 2, null, null),
           ('ptask_f_gate', 'proj_dr', 'Cart', 'Calmer cart.', 'feature', 'backlog', 3, null, null),
           ('ptask_d_gate', 'proj_dr', 'Design: Cart', 'Design the cart.', 'design', 'in_review', 4, 'ptask_f_gate', 'annotated-spec'),
           ('ptask_f_proto', 'proj_dr', 'Totals', 'Stable totals.', 'feature', 'backlog', 5, null, null),
           ('ptask_d_proto', 'proj_dr', 'Design: Totals', 'Design the totals.', 'design', 'in_review', 6, 'ptask_f_proto', 'html-prototype'),
           ('ptask_f_pick', 'proj_dr', 'Coupons', 'Apply coupons.', 'feature', 'backlog', 7, null, null),
           ('ptask_d_pick', 'proj_dr', 'Design: Coupons', 'Design the coupons.', 'design', 'in_review', 8, 'ptask_f_pick', 'annotated-spec')"
            .into(),
        format!(
            "insert into design_reviews (id, project_id, project_task_id, design_for_task_id, title, brief, mode, stage, status, grounding, created_at, updated_at) values
               ('dreview_gate', 'proj_dr', 'ptask_d_gate', 'ptask_f_gate', 'Cart', 'Make the cart calmer.', 'annotated-spec', 'brief', 'in_progress', '{grounding}'::jsonb, '2026-11-01T09:00:00Z', '2026-11-01T09:00:00Z'),
               ('dreview_proto', 'proj_dr', 'ptask_d_proto', 'ptask_f_proto', 'Totals', 'Keep totals put.', 'html-prototype', 'directions', 'in_progress', '{grounding}'::jsonb, '2026-11-01T09:00:00Z', '2026-11-01T09:00:00Z'),
               ('dreview_pick', 'proj_dr', 'ptask_d_pick', 'ptask_f_pick', 'Coupons', '# Coupons\n\n## Problem\nCoupons hide.\n\n## Out of scope\nGift cards.', 'annotated-spec', 'directions', 'in_progress', '{grounding}'::jsonb, '2026-11-01T09:00:00Z', '2026-11-01T09:00:00Z')"
        ),
        format!(
            "insert into design_versions (id, review_id, stage, version, artifact, mode, harness, harness_reason, generator, status, created_at) values
               ('dver_g_brief', 'dreview_gate', 'brief', 1, '{brief}'::jsonb, 'annotated-spec', 'claude', 'Ready.', 'harness-v2', 'draft', '2026-11-01T10:00:00Z'),
               ('dver_p_brief', 'dreview_proto', 'brief', 1, '{brief}'::jsonb, 'html-prototype', 'claude', 'Ready.', 'harness-v2', 'approved', '2026-11-01T10:00:00Z'),
               ('dver_p_crit', 'dreview_proto', 'critique', 1, '{critique}'::jsonb, 'html-prototype', 'claude', 'Ready.', 'harness-v2', 'draft', '2026-11-01T11:00:00Z'),
               ('dver_p_dir', 'dreview_proto', 'directions', 1, '{directions}'::jsonb, 'html-prototype', 'claude', 'Ready.', 'harness-v2', 'draft', '2026-11-01T12:00:00Z'),
               ('dver_k_brief', 'dreview_pick', 'brief', 1, '{brief}'::jsonb, 'annotated-spec', 'claude', 'Ready.', 'harness-v2', 'approved', '2026-11-01T10:00:00Z'),
               ('dver_k_crit', 'dreview_pick', 'critique', 1, '{critique}'::jsonb, 'annotated-spec', 'claude', 'Ready.', 'harness-v2', 'draft', '2026-11-01T11:00:00Z'),
               ('dver_k_dir', 'dreview_pick', 'directions', 1, '{directions}'::jsonb, 'annotated-spec', 'claude', 'Ready.', 'harness-v2', 'draft', '2026-11-01T12:00:00Z')"
        ),
        "insert into design_gate_decisions (id, review_id, gate, version_id, decision, direction_id, note, actor_id, created_at) values
           ('dgate_p1', 'dreview_proto', 'g1', 'dver_p_brief', 'approved', null, '', 'local-user', '2026-11-01T10:30:00Z'),
           ('dgate_k1', 'dreview_pick', 'g1', 'dver_k_brief', 'approved', null, '', 'local-user', '2026-11-01T10:30:00Z')"
            .into(),
        "insert into design_direction_decisions (id, review_id, version_id, direction_id, decision, note, actor_id, created_at) values
           ('dsel_p_bold', 'dreview_proto', 'dver_p_dir', 'bold', 'discard', 'Too loud', 'local-user', '2026-11-01T12:10:00Z')"
            .into(),
    ];
    for statement in statements {
        exec(db, &statement).await;
    }
}

/// Ids and times generated by a write, also where they sit inside a longer text (an objective, a transcript entry's id).
fn scrub(value: &Value) -> Value {
    static GENERATED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(designrun|dver|dsel|dgate|dreview|ptask|att)_[0-9a-f]{10}\b|\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z").unwrap()
    });
    match value {
        Value::String(text) => json!(GENERATED.replace_all(text, "<generated>")),
        Value::Array(items) => Value::Array(items.iter().map(scrub).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), scrub(value))).collect()),
        other => other.clone(),
    }
}

/// What the commands left: every design row, the turns with what they ask the agent, the tickets and the design transcript.
async fn left(db: &PgPool) -> Value {
    scrub(&json!({
        "reviews": rows_json(db, "select project_task_id, design_for_task_id, title, brief, mode, pack_id, stage, status, design_count, last_error, grounding,
                                         chosen_direction_id, pinned_spec_version_id is not null as pinned, handoff_project_task_id
                                    from design_reviews order by title").await,
        "versions": rows_json(db, "select r.title as review, v.stage, v.version, v.artifact, v.mode, v.pack_id, v.harness, v.harness_reason, v.generator, v.prompt, v.notes, v.status, v.approved_by
                                     from design_versions v join design_reviews r on r.id = v.review_id order by r.title, v.stage, v.version").await,
        "gates": rows_json(db, "select r.title as review, g.gate, g.decision, g.direction_id, g.note, g.actor_id
                                  from design_gate_decisions g join design_reviews r on r.id = g.review_id order by r.title, g.created_at").await,
        "selections": rows_json(db, "select r.title as review, s.direction_id, s.decision, s.note, s.actor_id
                                       from design_direction_decisions s join design_reviews r on r.id = s.review_id order by r.title, s.created_at").await,
        "turns": rows_json(db, "select r.title as review, t.status, t.adapter, t.model, t.profile_id, t.error, t.progress, t.data
                                  from chat_turns t join design_reviews r on r.id = t.review_id order by t.created_at, t.id").await,
        "tickets": rows_json(db, "select title, objective, kind, status, needs_design, design_spec_version_id is not null as pinned from project_tasks order by title").await,
        "events": rows_json(db, "select r.title as review, e.type, e.actor_id, e.payload from events e join design_reviews r on r.id = e.chat_id
                                   where e.chat_surface = 'design' order by e.seq").await,
        "attachments": rows_json(db, "select name, mime_type, size, workstream_id from attachments order by name").await,
        "requests": rows_json(db, "select surface, request_key, status, result is not null as answered from chat_requests order by request_key").await,
    }))
}

/// No worker takes a queued turn here; the next command finds the review idle, as after a cancelled turn.
async fn cancel_queued(db: &PgPool) {
    exec(db, "update chat_turns set status = 'cancelled', error = 'Stopped by user', finished_at = now() where status = 'queued'").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn design_commands_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(
        &database.data_dir(),
        &database.url,
        &[("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust"), ("GITHUB_TOKEN", ""), ("GH_TOKEN", ""), ("AUTOPILOT_WORKBENCH_URL", "")],
    )
    .await;
    let db = database.pool().await;
    seed(&db).await;

    let image = json!([{ "name": "sketch.png", "mimeType": "image/png", "data": PNG }]);
    let steps: Vec<(Value, bool)> = vec![
        (command("design.stage.run", json!({ "reviewId": "dreview_unknown", "stage": "brief" })), false),
        (command("design.ticket.start", json!({ "taskId": "ptask_f_start" })), false),
        (command("design.ticket.start", json!({ "taskId": "ptask_d_start", "notes": "Mobile first" })), true),
        (command("design.message.send", json!({ "reviewId": "dreview_gate", "text": "", "attachments": [] })), false),
        (command("design.review.start", json!({ "projectId": "proj_dr", "title": "Search", "brief": "Find faster.", "mode": "annotated-spec" })), false),
        (command("design.review.start", json!({ "projectId": "proj_dr", "projectTaskId": "ptask_f_review", "title": "Search", "brief": "Find faster.", "mode": "annotated-spec", "packId": "nope" })), false),
        (command("design.review.start", json!({ "projectId": "proj_dr", "projectTaskId": "ptask_f_review", "title": "Search", "brief": "Find faster.", "mode": "annotated-spec", "packId": "discovery-shotgun", "designCount": 3 })), false),
        (command("design.gate.decide", json!({ "reviewId": "dreview_gate", "gate": "g2", "decision": "approved", "versionId": "dver_g_brief" })), false),
        (command("design.gate.decide", json!({ "reviewId": "dreview_gate", "gate": "g1", "decision": "rejected", "versionId": "dver_g_brief", "note": "Say who it is for." })), true),
        (command("design.message.send", json!({ "reviewId": "dreview_gate", "text": "Shoppers on phones", "attachments": image })), true),
        (command("chat.send", json!({ "ref": { "surface": "design", "id": "dreview_gate" }, "text": "  ", "requestKey": "req-empty" })), false),
        (command("design.gate.decide", json!({ "reviewId": "dreview_gate", "gate": "g1", "decision": "approved", "versionId": "dver_g_brief", "note": "Good" })), false),
        (command("chat.send", json!({ "ref": { "surface": "design", "id": "dreview_gate" }, "text": "Busy?", "requestKey": "req-busy" })), true),
        (command("chat.send", json!({ "ref": { "surface": "design", "id": "dreview_gate" }, "text": "Look at coupons", "requestKey": "req-crit", "adapter": "codex" })), false),
        (command("chat.send", json!({ "ref": { "surface": "design", "id": "dreview_gate" }, "text": "Look at coupons", "requestKey": "req-crit" })), true),
        (command("design.stage.run", json!({ "reviewId": "dreview_gate", "stage": "critique", "count": 3 })), false),
        (command("design.stage.run", json!({ "reviewId": "dreview_gate", "stage": "spec" })), false),
        (command("design.prototype.run", json!({ "reviewId": "dreview_pick", "directionId": "calm" })), false),
        (command("design.prototype.run", json!({ "reviewId": "dreview_proto", "directionId": "ghost" })), false),
        (command("design.prototype.run", json!({ "reviewId": "dreview_proto", "directionId": "bold" })), false),
        (command("design.prototype.run", json!({ "reviewId": "dreview_proto", "directionId": "calm" })), false),
        (command("design.direction.decide", json!({ "reviewId": "dreview_proto", "directionId": "calm", "decision": "keep", "note": "Quiet wins" })), false),
        (command("design.prototype.run", json!({ "reviewId": "dreview_proto", "directionId": "calm", "notes": "Click through paying" })), true),
        (command("design.design.pick", json!({ "reviewId": "dreview_pick", "optionId": "ghost" })), false),
        (command("design.design.pick", json!({ "reviewId": "dreview_pick", "optionId": "calm", "note": "Ship the calm one" })), false),
        (command("design.design.pick", json!({ "reviewId": "dreview_pick", "optionId": "calm" })), false),
        (command("design.stage.run", json!({ "reviewId": "dreview_pick", "stage": "handoff" })), false),
    ];

    let mut check = Check::new(&server, GROUP);
    for (body, queues) in steps {
        let label = format!("{} {}", body["type"].as_str().unwrap_or_default(), body["payload"]);
        let (status, answer) = server.call(check.side(), "POST", "/api/commands", Some(&body)).await;
        check.observe(&label, Some(body.clone()), (status, scrub(&answer)));
        check.observe(&format!("{label} leaves"), None, (200, left(&db).await));
        if queues {
            cancel_queued(&db).await;
        }
    }
    let failures = check.finish();

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}
