mod support;

use autopilot_contracts::agent_roles::AgentJob;
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::harness_credentials::{open_sealed_value, sealed_box_public_key};
use autopilot_contracts::project_mcps::project_mcp_oauth_key;
use autopilot_contracts::views::WorkstreamKind;
use autopilot_server::domain::configuration::store_project_value;
use autopilot_server::domain::mcp_oauth::forget_mcp_oauth;
use autopilot_server::domain::project_mcp_roles::convert_harness_access;
use autopilot_server::domain::project_mcps::lease_project_mcp;
use serde_json::{json, Value};
use sqlx::PgPool;
use support::Database;

const PM: AgentJob<'static> = AgentJob::Chat(ChatSurface::Planning);

fn names(lease: &Option<Value>) -> Vec<String> {
    let servers = lease.as_ref().and_then(|lease| lease["servers"].as_array()).cloned().unwrap_or_default();
    servers.iter().filter_map(|server| server["name"].as_str().map(str::to_string)).collect()
}

async fn run(db: &PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_in_server_granted_to_the_pm_is_leased_to_its_turn() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    autopilot_server::db::apply_schema(&db).await.unwrap();
    let secret = [7u8; 32];
    let key = sealed_box_public_key(&secret);
    run(
        &db,
        &[
            "insert into projects (id, name, slug) values ('proj_pm', 'P', 'proj-pm')",
            "insert into project_mcp_servers (id, project_id, name, transport, url, auth, access, oauth_connected)
             values ('pmcp_posthog', 'proj_pm', 'PostHog', 'http', 'https://mcp.example/mcp', 'oauth', '[\"pm\"]'::jsonb, false)",
            &format!("insert into runtimes (id, name, token, public_key) values ('rt_mcp', 'Mac', 'tok-mcp', '{key}')"),
        ],
    )
    .await;
    let leased = || lease_project_mcp(&db, Some("proj_pm"), PM, "rt_mcp");

    assert!(names(&leased().await.unwrap()).is_empty());

    let record = json!({ "client": { "clientId": "c" }, "accessToken": "tok-1", "expiresAt": chrono::Utc::now().timestamp_millis() + 3_600_000 });
    let mut conn = db.acquire().await.unwrap();
    store_project_value(&mut conn, "proj_pm", &project_mcp_oauth_key("pmcp_posthog"), &record.to_string(), "oauth").await.unwrap();
    run(&db, &["update project_mcp_servers set oauth_connected = true where id = 'pmcp_posthog'"]).await;
    let lease = leased().await.unwrap();
    assert_eq!(names(&lease), ["PostHog"]);
    let sealed = serde_json::from_value(lease.unwrap()["secrets"].clone()).unwrap();
    let secrets: Value = serde_json::from_slice(&open_sealed_value(&sealed, &base64_secret(&secret)).unwrap()).unwrap();
    assert_eq!(secrets["AUTOPILOT_MCP_1_OAUTH_TOKEN"], "tok-1");

    run(&db, &["update project_mcp_servers set access = '[\"engineering\"]'::jsonb"]).await;
    assert!(names(&leased().await.unwrap()).is_empty(), "the PM does not get what its harness's other roles have");
    run(&db, &["update project_mcp_servers set access = '[\"pm\"]'::jsonb"]).await;
    assert_eq!(names(&leased().await.unwrap()), ["PostHog"]);

    forget_mcp_oauth(&mut conn, "proj_pm", "pmcp_posthog").await.unwrap();
    assert!(names(&leased().await.unwrap()).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn each_role_is_leased_exactly_its_own_servers() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    autopilot_server::db::boot_database(&db).await.unwrap();
    run(&db, &["insert into projects (id, name, slug) values ('proj_roles', 'P', 'proj-roles')", "insert into projects (id, name, slug) values ('proj_none', 'N', 'proj-none')"]).await;
    let jobs = [
        ("pm", vec![PM, AgentJob::Chat(ChatSurface::Breakout)]),
        ("engineering", vec![AgentJob::Run(WorkstreamKind::Work), AgentJob::Run(WorkstreamKind::Release)]),
        ("design", vec![AgentJob::Chat(ChatSurface::Design)]),
        ("canvas", vec![AgentJob::Chat(ChatSurface::Canvas)]),
        ("discovery", vec![AgentJob::Step("autopilot.discovery/agent"), AgentJob::Run(WorkstreamKind::Investigation)]),
        ("review", vec![AgentJob::Step("autopilot.review/agent")]),
        ("debt", vec![AgentJob::Step("autopilot.tech-debt/post-merge"), AgentJob::Step("autopilot.tech-debt/scanner")]),
        ("formal", vec![AgentJob::Step("autopilot.formal-verification/scanner")]),
    ];
    for (role, _) in &jobs {
        sqlx::query("insert into project_mcp_servers (id, project_id, name, command, access) values ($1, 'proj_roles', $2, 'npx', $3::jsonb)")
            .bind(format!("pmcp_{role}"))
            .bind(role)
            .bind(json!([role]))
            .execute(&db)
            .await
            .unwrap();
    }
    for (role, does) in &jobs {
        for job in does {
            assert_eq!(names(&lease_project_mcp(&db, Some("proj_roles"), *job, "rt_none").await.unwrap()), [*role], "{job:?}");
        }
    }
    for job in [AgentJob::Chat(ChatSurface::Supervisor), AgentJob::Step("gone.plugin/agent")] {
        assert!(names(&lease_project_mcp(&db, Some("proj_roles"), job, "rt_none").await.unwrap()).is_empty(), "{job:?}");
    }
    assert!(lease_project_mcp(&db, Some("proj_none"), PM, "rt_none").await.unwrap().is_none());
}

async fn access(db: &PgPool, id: &str) -> Value {
    sqlx::query_scalar("select access from project_mcp_servers where id = $1").bind(id).fetch_one(db).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn access_by_harness_becomes_the_roles_that_run_on_it() {
    let Some(database) = Database::open().await else { return };
    let db = database.pool().await;
    autopilot_server::db::boot_database(&db).await.unwrap();
    let workflow = {
        let mut workflow = serde_json::to_value(autopilot_contracts::project_workflow::default_project_workflow()).unwrap();
        let review = json!({ "id": "review", "title": "Review", "plugin": "autopilot.review", "agent": "autopilot.review/agent", "order": 9, "harness": { "adapter": "codex" } });
        workflow["nodes"].as_array_mut().unwrap().push(review);
        workflow
    };
    let pinned = json!({ "planning": { "adapter": "claude", "workerAdapter": "claude" }, "workflow": workflow });
    sqlx::query("insert into projects (id, name, slug, configuration) values ('proj_pinned', 'P', 'pinned', $1), ('proj_auto', 'A', 'auto', '{}'::jsonb)")
        .bind(&pinned)
        .execute(&db)
        .await
        .unwrap();
    let server = |id: &str, project: &str, access: Value| {
        let (db, id, project) = (db.clone(), id.to_string(), project.to_string());
        async move {
            sqlx::query("insert into project_mcp_servers (id, project_id, name, command, access) values ($1, $2, $1, 'npx', $3::jsonb)").bind(id).bind(project).bind(access).execute(&db).await.unwrap();
        }
    };
    server("pmcp_claude", "proj_pinned", json!(["claude"])).await;
    server("pmcp_codex", "proj_pinned", json!(["codex", "pm"])).await;
    server("pmcp_roles", "proj_pinned", json!(["review"])).await;
    server("pmcp_auto", "proj_auto", json!(["codex"])).await;
    server("pmcp_nobody", "proj_auto", json!([])).await;
    run(
        &db,
        &[
            "insert into node_turns (id, project_id, agent, adapter, title) values ('nturn_1', 'proj_pinned', 'autopilot.tech-debt/scanner', 'codex', 'Scan')",
            "insert into project_tasks (id, project_id, title, worker_adapter) values ('ptask_1', 'proj_pinned', 'On Codex', 'codex')",
        ],
    )
    .await;

    assert_eq!(convert_harness_access(&db).await.unwrap(), 3);
    assert_eq!(access(&db, "pmcp_claude").await, json!(["pm", "engineering", "canvas", "discovery", "formal", "debt"]), "review is set to another harness");
    assert_eq!(access(&db, "pmcp_codex").await, json!(["engineering", "review", "debt", "pm"]), "by the ticket, the step's setting and the earlier scan");
    assert_eq!(access(&db, "pmcp_roles").await, json!(["review"]));
    assert_eq!(access(&db, "pmcp_auto").await, json!(["pm", "engineering", "canvas", "discovery", "formal", "review", "debt"]), "Autopilot may pick the harness for any role; design never had servers");
    assert_eq!(access(&db, "pmcp_nobody").await, json!([]));
    assert_eq!(convert_harness_access(&db).await.unwrap(), 0, "a second start changes nothing");
}

fn base64_secret(secret: &[u8; 32]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret)
}
