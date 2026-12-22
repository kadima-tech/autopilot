mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::{start, Database, Server};

const ROLES: &[(&str, &str)] = &[
    ("work", "tok-full-work"),
    ("review", "tok-full-review"),
    ("discovery", "tok-full-discovery"),
    ("investigation", "tok-full-investigation"),
    ("release", "tok-full-release"),
    ("planning turn", "tok-full-plan"),
    ("breakout turn", "tok-full-breakout"),
    ("canvas turn", "tok-full-canvas"),
    ("design turn", "tok-full-design"),
    ("review node turn", "tok-full-node-review"),
    ("discovery node turn", "tok-full-node-discovery"),
];

const RESTRICTED: &[&str] = &["sudo make install", "git push origin HEAD", "gh pr create --fill", "kubectl apply -f deploy.yaml", "cat ~/.aws/credentials"];

async fn seed(db: &PgPool) {
    let mut statements: Vec<String> = vec![
        "insert into projects (id, name, slug) values ('proj_full', 'Full', 'full')".into(),
        "insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_full', 'proj_full', 'app', '/tmp/app.git', 'git@github.com:acme/app.git')".into(),
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values ('rt_full', 'Builder', 'tok', 'online', 'rtfp-full', 'approved', '{}'::jsonb)".into(),
        "insert into planning_conversations (id, project_id, title, kind) values
           ('pconv_full', 'proj_full', 'Plan', 'pm'), ('pconv_full_breakout', 'proj_full', 'Docs', 'breakout'), ('pconv_full_canvas', 'proj_full', 'Design canvas', 'canvas')"
            .into(),
        r#"insert into design_reviews (id, project_id, intent, title, brief, mode, status, stage) values
           ('rev_full', 'proj_full', 'new_feature', 'Review', 'Brief', 'html-prototype', 'in_progress', 'directions')"#
            .into(),
        "insert into chat_turns (id, surface, chat_id, conversation_id, review_id, status, adapter, token) values
           ('turn_full_plan', 'planning', 'pconv_full', 'pconv_full', null, 'running', 'scripted', 'tok-full-plan'),
           ('turn_full_breakout', 'breakout', 'pconv_full_breakout', 'pconv_full_breakout', null, 'running', 'scripted', 'tok-full-breakout'),
           ('turn_full_canvas', 'canvas', 'pconv_full_canvas', 'pconv_full_canvas', null, 'running', 'scripted', 'tok-full-canvas'),
           ('turn_full_design', 'design', 'rev_full', null, 'rev_full', 'running', 'scripted', 'tok-full-design')"
            .into(),
        "insert into node_turns (id, project_id, agent, status, adapter, title, tool_token) values
           ('nturn_full_review', 'proj_full', 'autopilot.review/agent', 'running', 'scripted', 'Review', 'tok-full-node-review'),
           ('nturn_full_discovery', 'proj_full', 'autopilot.discovery/agent', 'running', 'scripted', 'Discovery', 'tok-full-node-discovery')"
            .into(),
    ];
    for (kind, token) in ROLES.iter().filter(|(kind, _)| !kind.contains(' ')) {
        statements.extend([
            format!("insert into workstreams (id, project_id, title, branch, kind) values ('ws_full_{kind}', 'proj_full', 'Full', 'full-{kind}', '{kind}')"),
            format!("insert into tasks (id, workstream_id, title) values ('task_full_{kind}', 'ws_full_{kind}', 'Task')"),
            format!("insert into runs (id, task_id, workstream_id, adapter, status) values ('run_full_{kind}', 'task_full_{kind}', 'ws_full_{kind}', 'scripted', 'running')"),
            format!(
                "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values ('lease_full_{kind}', 'run_full_{kind}', 'rt_full', 1, now() + interval '1 hour', 'active', '{token}')"
            ),
        ]);
    }
    for statement in statements {
        sqlx::query(&statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn decide(server: &Server, token: &str, tool: &str, input: Value) -> Value {
    let body = json!({ "tool": tool, "input": input });
    let (status, answer) = server.call_with("POST", "/api/agent/tools/approval", Some(&body), &[("authorization", &format!("Bearer {token}"))]).await;
    assert_eq!(status, 200, "{answer}");
    answer["result"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_role_runs_with_full_access_until_its_project_turns_on_guardrails() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    for (role, token) in ROLES {
        for command in RESTRICTED {
            assert_eq!(decide(&server, token, "Bash", json!({ "command": command })).await["decision"], "allow", "{role}: {command}");
        }
        assert_eq!(decide(&server, token, "mcp__tracker__create_issue", json!({ "title": "x" })).await["decision"], "allow", "{role}: an MCP tool");
    }
    let approvals: i64 = sqlx::query_scalar("select count(*) from approvals").fetch_one(&db).await.unwrap();
    assert_eq!(approvals, 0, "nothing asked the user");

    sqlx::query("update projects set configuration = '{\"guardrails\": true}'::jsonb where id = 'proj_full'").execute(&db).await.unwrap();
    for (role, token) in ROLES {
        assert_eq!(decide(&server, token, "Bash", json!({ "command": "sudo make install" })).await["decision"], "deny", "{role} under guardrails");
    }

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_role_is_granted_every_built_in_tool() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    let built_in: Vec<&str> = autopilot_contracts::database::builtin_tool_seed().tools.iter().map(|tool| tool.key.as_str()).collect();
    for role in autopilot_contracts::tools::TOOL_ROLES {
        let (status, answer) = server.call("GET", &format!("/api/tools/effective?projectId=proj_full&role={role}"), None).await;
        assert_eq!(status, 200, "{answer}");
        let granted: Vec<&str> = answer["grants"].as_array().unwrap().iter().filter_map(|grant| grant["key"].as_str()).collect();
        for key in &built_in {
            assert!(granted.contains(key), "{role} is not granted {key}");
        }
    }

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_breakout_and_a_canvas_use_every_planning_tool_the_pm_has() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;
    sqlx::query("update chat_turns set expires_at = now() + interval '1 hour'").execute(&db).await.unwrap();

    let call = |token: &'static str, tool: &'static str, input: Value| {
        let server = &server;
        async move {
            let body = json!({ "tool": tool, "input": input });
            server.call_with("POST", "/api/planning/tools", Some(&body), &[("authorization", &format!("Bearer {token}"))]).await
        }
    };
    for (revision, (chat, token)) in [("breakout", "tok-full-breakout"), ("canvas", "tok-full-canvas")].into_iter().enumerate() {
        let calls = [
            ("plan", json!({ "body": format!("Plan from the {chat}"), "expectedRevision": revision, "summary": "Set priorities" })),
            ("config", json!({ "requestKey": format!("cfg-{chat}"), "name": "API key", "purpose": "Calls the API", "destination": "env", "scope": "project", "secret": true, "required": true })),
            ("initiative", json!({ "operation": "create", "requestKey": format!("init-{chat}"), "title": format!("Outcome from the {chat}"), "owner": "Team", "items": [{ "kind": "check", "title": "Verified", "owner": "QA" }] })),
            ("ask", json!({ "requestKey": format!("ask-{chat}"), "workstreamId": "ws_full_work", "question": "How far along is it?" })),
        ];
        for (tool, input) in calls {
            let (status, answer) = call(token, tool, input).await;
            assert_eq!((status, &answer["ok"]), (200, &json!(true)), "{chat} {tool}: {answer}");
        }
    }

    drop(server);
    db.close().await;
    database.close().await;
}
