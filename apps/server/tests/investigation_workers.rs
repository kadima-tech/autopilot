//! A PM starts a read-only investigation engineer: it runs as a workstream with
//! no repository, branch or change request, and what it answers (or why it
//! stopped) comes back to the PM as a reply in its conversation.

mod support;

use serde_json::{json, Value};
use sqlx::Row;
use support::worker::wait_for;
use support::{start, Database, Server};

const PM_TOKEN: &str = "pm-turn-token-0123456789";

async fn tool(server: &Server, tool: &str, input: Value) -> Value {
    let response = server
        .http
        .post(format!("{}/api/planning/tools", server.base))
        .bearer_auth(PM_TOKEN)
        .json(&json!({ "tool": tool, "input": input }))
        .send()
        .await
        .expect("request");
    let text = response.text().await.unwrap();
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pm_starts_an_investigation_and_hears_how_it_ended() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    for statement in [
        // The project has a repository: the investigation must still get none of it.
        r#"insert into projects (id, name, slug, configuration) values ('proj_inv', 'Render', 'render', '{"planning":{"autonomy":"delegate","adapter":"scripted"}}'::jsonb)"#,
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch) values ('repo_inv', 'proj_inv', 'render', '/nowhere', 'https://example.test/render.git', 'main')",
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_inv', 'proj_inv', 'Project manager', 'pm')",
        "insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter, model, token, expires_at, started_at)
           values ('pturn_inv', 'planning', 'pconv_inv', 'pconv_inv', 'seed-pm', 'running', 'claude', 'sonnet', 'pm-turn-token-0123456789', now() + interval '1 day', now())",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }

    let answer = tool(
        &server,
        "action",
        json!({
            "requestKey": "inv-1",
            "reason": "Check the render service before recommending the rollout",
            "action": { "kind": "start_investigation", "question": "Are there render errors in production since Monday?", "scope": "Read-only: render-service logs" }
        }),
    )
    .await;
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["result"]["status"], "applied", "delegate autonomy applies it: {answer}");

    let workstream = sqlx::query("select id, kind, repo_id, branch, title, objective from workstreams where project_id = 'proj_inv'").fetch_one(&db).await.unwrap();
    let workstream_id: String = workstream.get("id");
    assert_eq!(workstream.get::<String, _>("kind"), "investigation");
    assert_eq!(workstream.get::<Option<String>, _>("repo_id"), None, "no repository, so nothing it does can write to one");
    assert_eq!(workstream.get::<String, _>("branch"), "", "no branch");
    assert_eq!(workstream.get::<String, _>("title"), "Are there render errors in production since Monday?");
    let objective: String = workstream.get("objective");
    assert!(objective.contains("read-only") && objective.contains("## Question") && objective.contains("## Scope"), "{objective}");
    assert!(objective.contains("- render: https://example.test/render.git") && objective.contains("git clone --depth 1") && objective.contains("no `git push`"), "it may read the repository but not write: {objective}");

    let exchange = sqlx::query(
        "select t.asker_kind, t.answerer_kind, t.answerer_chat_id, t.answerer_name, e.status, e.question
           from agent_threads t join agent_exchanges e on e.thread_id = t.id where t.project_id = 'proj_inv'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(exchange.get::<String, _>("asker_kind"), "pm");
    assert_eq!(exchange.get::<String, _>("answerer_kind"), "workstream");
    assert_eq!(exchange.get::<String, _>("answerer_chat_id"), workstream_id);
    assert_eq!(exchange.get::<String, _>("status"), "asked");

    // Its view says what it is, and presents it without a branch to merge.
    let (status, view) = server.call("GET", &format!("/api/workstreams/{workstream_id}"), None).await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["kind"], "investigation");
    assert_eq!(view["presentation"]["state"], "queued");

    // The run ending answers the PM's question, here by being stopped.
    let run_id: String = sqlx::query_scalar("select id from runs where workstream_id = $1").bind(&workstream_id).fetch_one(&db).await.unwrap();
    let (status, cancelled) = server.call("POST", "/api/commands", Some(&json!({ "type": "run.cancel", "payload": { "runId": run_id } }))).await;
    assert_eq!(status, 200, "{cancelled}");
    wait_for(&db, "select exists (select 1 from agent_exchanges where status <> 'asked')").await;
    let reply = sqlx::query("select payload from events where type = 'agent.reply' and chat_id = 'pconv_inv'").fetch_one(&db).await.unwrap();
    let payload: Value = reply.get("payload");
    let text = payload["text"].as_str().unwrap();
    assert!(text.contains("Investigation: Are there render errors") && text.contains("stopped before it answered"), "{text}");

    // Its transcript is its own: the run that answers the PM is not hidden from the engineering panel.
    let (status, chat) = server.call("GET", &format!("/api/chat/workstream/{workstream_id}"), None).await;
    assert_eq!(status, 200, "{chat}");
    assert!(chat.to_string().contains("## Question"), "the question stays in its own log: {chat}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_investigation_waits_for_approval_below_delegate_autonomy() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    for statement in [
        r#"insert into projects (id, name, slug, configuration) values ('proj_inv', 'Render', 'render', '{"planning":{"autonomy":"board"}}'::jsonb)"#,
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_inv', 'proj_inv', 'Project manager', 'pm')",
        "insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter, model, token, expires_at, started_at)
           values ('pturn_inv', 'planning', 'pconv_inv', 'pconv_inv', 'seed-pm', 'running', 'claude', 'sonnet', 'pm-turn-token-0123456789', now() + interval '1 day', now())",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let answer = tool(&server, "action", json!({ "requestKey": "inv-1", "reason": "Need evidence", "action": { "kind": "start_investigation", "question": "Is the queue backed up?" } })).await;
    assert_eq!(answer["result"]["status"], "pending", "{answer}");
    let started: i64 = sqlx::query_scalar("select count(*) from workstreams where project_id = 'proj_inv'").fetch_one(&db).await.unwrap();
    assert_eq!(started, 0, "a worker start waits for the user under board autonomy");
    drop(server);
    db.close().await;
    database.close().await;
}
