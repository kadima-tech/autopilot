//! Recording discovery (`POST /api/agent/tools/discovery`) answers as
//! recorded: every refusal and its wording, a record of each shape, and the
//! ticket's record, approvals and workstream events each leaves
//! (`tests/support/parity.rs`; `docs/server.md` says how a group is recorded).

mod support;

use serde_json::{json, Value};

use support::parity::{rows_json, Check};
use support::{start, Database, Side};

const LIVE: &str = "tok-disc-live";
const PATH: &str = "/api/agent/tools/discovery";

async fn exec(db: &sqlx::PgPool, statement: &str) {
    sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
}

/// The approval ids this server generated, which also appear inside messages.
async fn mask_approvals(db: &sqlx::PgPool, value: &Value) -> Value {
    let ids: Vec<String> = sqlx::query_scalar("select id from approvals").fetch_all(db).await.unwrap();
    let text = ids.iter().fold(serde_json::to_string(value).unwrap(), |text, id| text.replace(id, "<generated>"));
    serde_json::from_str(&text).unwrap()
}

/// One record with the run token as a bearer header (or none).
async fn record(check: &mut Check<'_>, db: &sqlx::PgPool, token: Option<&str>, body: Value) {
    let mut request = check.server.http.post(format!("{}{PATH}", check.server.base)).json(&body);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if check.side() == Side::TypeScript {
        request = request.header("x-autopilot-legacy", "1");
    }
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    let answer = mask_approvals(db, &serde_json::from_str(&text).unwrap_or(Value::String(text))).await;
    check.observe(&format!("POST {PATH} as {}", token.unwrap_or("nobody")), Some(body), (status, answer));
}

/// What the record left: the ticket's discovery, the approvals and the events, then cleared for the next.
async fn left(check: &mut Check<'_>, db: &sqlx::PgPool, label: &str) {
    let mut rows = serde_json::Map::new();
    // The PM's report on an approval lands in its own chat whenever its process gets to it.
    for (name, sql) in [
        ("discovery", "select id, discovery from project_tasks where discovery is not null order by id"),
        ("approvals", "select workstream_id, task_id, run_id, action, scope, status from approvals order by action"),
        ("events", "select workstream_id, run_id, type, actor_id, payload from events where workstream_id is not null order by seq"),
        ("workstreams", "select id, status from workstreams order by id"),
    ] {
        rows.insert(name.into(), rows_json(db, sql).await);
    }
    let rows = mask_approvals(db, &Value::Object(rows)).await;
    check.observe(label, None, (200, rows));
    exec(db, "delete from approvals").await;
    exec(db, "delete from events").await;
}

/// The ticket's discovery back to "discovering", as the run's start leaves it.
async fn discovering(db: &sqlx::PgPool, extra: Value) {
    let mut discovery = json!({
        "status": "discovering", "inspected": [], "couldNotInspect": [], "risks": [], "summary": "", "recommendation": null,
        "missingAccess": null, "asked": [], "unrequestable": null, "packages": [], "bug": false, "reproduction": null,
        "decision": null, "options": [], "constraints": [], "choice": null, "workstreamId": "ws_disc",
        "updatedAt": "2026-01-01T00:00:00.000Z", "failed": false,
    });
    for (key, value) in extra.as_object().unwrap() {
        discovery[key] = value.clone();
    }
    sqlx::query("update project_tasks set discovery = $1, external_metadata = '{}'::jsonb where id = 'ptask_disc'").bind(&discovery).execute(db).await.unwrap();
}

async fn seed(db: &sqlx::PgPool) {
    for statement in [
        "insert into projects (id, name, slug) values ('proj_disc', 'Discovery', 'discovery')",
        "insert into project_tasks (id, project_id, title, objective, kind) values
           ('ptask_disc', 'proj_disc', 'Move webhooks', 'Deliver through the queue.', 'feature'),
           ('ptask_design', 'proj_disc', 'Design it', 'Draw it.', 'design'),
           ('ptask_fresh', 'proj_disc', 'Not started', 'Nothing yet.', 'feature')",
        "insert into workstreams (id, project_id, project_task_id, title, branch) values
           ('ws_disc', 'proj_disc', 'ptask_disc', 'Webhooks', 'disc'),
           ('ws_design', 'proj_disc', 'ptask_design', 'Design', 'design'),
           ('ws_fresh', 'proj_disc', 'ptask_fresh', 'Fresh', 'fresh'),
           ('ws_loose', 'proj_disc', null, 'No ticket', 'loose')",
        "insert into tasks (id, workstream_id, title) values
           ('task_disc', 'ws_disc', 'Task'), ('task_design', 'ws_design', 'Task'), ('task_fresh', 'ws_fresh', 'Task'), ('task_loose', 'ws_loose', 'Task')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_disc', 'task_disc', 'ws_disc', 'scripted', 'running'),
           ('run_pinned', 'task_disc', 'ws_disc', 'scripted', 'running'),
           ('run_ask', 'task_disc', 'ws_disc', 'scripted', 'running'),
           ('run_done', 'task_disc', 'ws_disc', 'scripted', 'completed'),
           ('run_design', 'task_design', 'ws_design', 'scripted', 'running'),
           ('run_fresh', 'task_fresh', 'ws_fresh', 'scripted', 'running'),
           ('run_loose', 'task_loose', 'ws_loose', 'scripted', 'running')",
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values
           ('rt_disc', 'Builder', 'tok', 'online', 'rtfp-disc', 'approved', '{}'::jsonb)",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values
           ('lease_disc', 'run_disc', 'rt_disc', 1, now() + interval '1 hour', 'active', 'tok-disc-live'),
           ('lease_pinned', 'run_pinned', 'rt_disc', 1, now() + interval '1 hour', 'active', 'tok-disc-pinned'),
           ('lease_ask', 'run_ask', 'rt_disc', 1, now() + interval '1 hour', 'active', 'tok-disc-cannot-ask'),
           ('lease_done', 'run_done', 'rt_disc', 1, now() + interval '1 hour', 'active', 'tok-disc-done'),
           ('lease_design', 'run_design', 'rt_disc', 1, now() + interval '1 hour', 'active', 'tok-disc-design'),
           ('lease_fresh', 'run_fresh', 'rt_disc', 1, now() + interval '1 hour', 'active', 'tok-disc-fresh'),
           ('lease_loose', 'run_loose', 'rt_disc', 1, now() + interval '1 hour', 'active', 'tok-disc-loose')",
        "insert into tool_leases (lease_id, tool_key, tool_id, version, scope_kind, scope_id) values
           ('lease_pinned', 'image.add', 'tool_image', 1, 'role', 'engineering'),
           ('lease_ask', 'discovery.record', 'tool_discovery', 1, 'role', 'engineering')",
    ] {
        exec(db, statement).await;
    }
}

const INSPECTED: [&str; 2] = ["Webhook dispatcher", "Retry tests"];

fn packages() -> Value {
    json!([
        { "title": "Make delivery idempotent", "risk": "Prevents duplicate webhooks." },
        { "title": "Route delivery through the queue", "risk": "Gives operators a rollback path." },
    ])
}

fn options() -> Value {
    json!([
        {
            "title": "No-op migration plus a runbook", "changes": "Marks P3009 as applied.",
            "manualSteps": ["Run `prisma migrate resolve` against dev"], "repositories": ["iam-service"], "size": "small",
            "violates": ["\"no database operations by hand\""],
        },
        { "title": "Resolve mode in the migration runner", "changes": "Adds a resolve mode.", "repositories": ["iam-service", "migration-runner"], "size": "medium", "risk": "Touches the shared runner." },
    ])
}

/// Who may record, on which ticket, and every refusal of the record itself.
async fn refusals(check: &mut Check<'_>, db: &sqlx::PgPool) {
    let proceed = json!({ "recommendation": "proceed", "inspected": INSPECTED });
    for token in [None, Some("tok-unknown"), Some("tok-disc-done"), Some("tok-disc-pinned"), Some("tok-disc-design"), Some("tok-disc-fresh"), Some("tok-disc-loose")] {
        record(check, db, token, proceed.clone()).await;
    }
    discovering(db, json!({ "status": "proceed" })).await;
    record(check, db, Some(LIVE), proceed.clone()).await;
    discovering(db, json!({ "constraints": ["No database operations by hand"] })).await;
    let mut one_option = options();
    one_option.as_array_mut().unwrap().truncate(1);
    let mut unstated = options();
    unstated[0]["violates"] = json!(["No downtime"]);
    for body in [
        json!({}),
        json!({ "recommendation": "merge" }),
        json!([1]),
        json!("proceed"),
        json!({ "recommendation": "proceed" }),
        json!({ "recommendation": "proceed", "inspected": INSPECTED, "couldNotInspect": ["Staging queue"] }),
        json!({ "recommendation": "proceed", "summary": "x".repeat(4001), "inspected": INSPECTED }),
        json!({ "recommendation": "proceed", "inspected": ["  "] }),
        json!({ "recommendation": "split", "inspected": INSPECTED, "packages": [packages()[0]] }),
        json!({ "recommendation": "split", "inspected": INSPECTED, "packages": [{ "title": "A" }] }),
        json!({ "recommendation": "blocked", "couldNotInspect": ["Staging queue"] }),
        json!({ "recommendation": "blocked", "missingAccess": "Read access to the staging queue" }),
        json!({ "recommendation": "options", "inspected": INSPECTED, "options": one_option }),
        json!({ "recommendation": "options", "inspected": INSPECTED, "options": unstated }),
        json!({ "recommendation": "options", "inspected": INSPECTED, "options": [{ "title": "A", "changes": "a", "size": "huge" }, options()[1]] }),
        json!({ "recommendation": "proceed", "inspected": INSPECTED, "reproduction": { "how": "guess", "command": "x", "observed": "y" } }),
    ] {
        record(check, db, Some(LIVE), body).await;
    }
    exec(db, r#"update project_tasks set external_metadata = '{"labels": ["type: bug"]}'::jsonb where id = 'ptask_disc'"#).await;
    record(check, db, Some(LIVE), proceed.clone()).await;
    record(check, db, Some(LIVE), json!({ "recommendation": "split", "inspected": INSPECTED, "packages": packages() })).await;
    left(check, db, "nothing recorded").await;
}

/// A record of each shape, with what it left.
async fn records(check: &mut Check<'_>, db: &sqlx::PgPool) {
    let asked = json!({ "asked": ["Autopilot control plane · asked the user"] });
    let cases: Vec<(&str, Value, Option<&str>, Value)> = vec![
        ("proceed", json!({}), None, json!({ "recommendation": "proceed", "summary": "  The retry guard covers replays.  ", "inspected": INSPECTED, "risks": ["Bounded retries"], "token": "ignored" })),
        ("split", json!({}), None, json!({ "recommendation": "split", "summary": "Two risks.", "inspected": INSPECTED, "risks": ["Duplicates"], "packages": packages(), "options": options() })),
        ("options", json!({ "constraints": ["No database operations by hand"] }), None, json!({ "recommendation": "options", "summary": "P3009 blocks deploys.", "inspected": INSPECTED, "options": options() })),
        ("options without a summary", json!({}), None, json!({ "recommendation": "options", "inspected": INSPECTED, "options": [{ "title": "A", "changes": "a", "size": "large" }, options()[1]] })),
        (
            "blocked after asking",
            asked.clone(),
            None,
            json!({ "recommendation": "blocked", "inspected": ["Dispatcher"], "couldNotInspect": ["Queue config", "Dead letters"], "missingAccess": "Read access to staging", "packages": packages() }),
        ),
        ("blocked, unrequestable", json!({}), None, json!({ "recommendation": "blocked", "missingAccess": "The vendor's status page", "unrequestable": "Behind the vendor's login" })),
        ("blocked by a run that cannot ask", json!({}), Some("tok-disc-cannot-ask"), json!({ "recommendation": "blocked", "missingAccess": "Read access" })),
        ("bug blocked", json!({ "bug": true, "asked": ["one", "two"] }), None, json!({ "recommendation": "blocked", "missingAccess": "A target for MyApp" })),
        (
            "bug reproduced",
            json!({ "bug": true }),
            None,
            json!({ "recommendation": "proceed", "inspected": INSPECTED, "reproduction": { "how": "investigate", "target": " MyApp on Mac Studio ", "command": "tail -n 3 app.log", "observed": "capture failed" } }),
        ),
        ("bug reproduced by a test", json!({ "bug": true }), None, json!({ "recommendation": "proceed", "inspected": INSPECTED, "reproduction": { "how": "test", "target": "", "command": "pnpm test", "observed": "1 failing" } })),
    ];
    for (label, current, token, body) in cases {
        discovering(db, current).await;
        record(check, db, Some(token.unwrap_or(LIVE)), body).await;
        left(check, db, label).await;
    }
    discovering(db, json!({})).await;
    exec(db, r#"update project_tasks set external_metadata = '{"labels": [{"name": "Regression"}]}'::jsonb where id = 'ptask_disc'"#).await;
    record(check, db, Some(LIVE), json!({ "recommendation": "proceed", "inspected": INSPECTED, "reproduction": { "how": "tool", "command": "autopilot tool x", "observed": "error" } })).await;
    left(check, db, "bug labelled on its tracker").await;
    record(check, db, Some(LIVE), json!({ "recommendation": "proceed", "inspected": INSPECTED })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_records_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    let mut failures = Vec::new();
    let mut check = Check::new(&server, "discovery-refusals");
    refusals(&mut check, &db).await;
    failures.extend(check.finish());
    let mut check = Check::new(&server, "discovery-records");
    records(&mut check, &db).await;
    failures.extend(check.finish());

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}
