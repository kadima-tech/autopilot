mod support;

use serde_json::{json, Value};
use sqlx::Row;
use support::worker::{admit, wait_for, Worker, RUNTIME};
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

    let (status, view) = server.call("GET", &format!("/api/workstreams/{workstream_id}"), None).await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["kind"], "investigation");
    assert_eq!(view["presentation"]["state"], "queued");

    let run_id: String = sqlx::query_scalar("select id from runs where workstream_id = $1").bind(&workstream_id).fetch_one(&db).await.unwrap();
    let (status, cancelled) = server.call("POST", "/api/commands", Some(&json!({ "type": "run.cancel", "payload": { "runId": run_id } }))).await;
    assert_eq!(status, 200, "{cancelled}");
    wait_for(&db, "select exists (select 1 from agent_exchanges where status <> 'asked')").await;
    let reply = sqlx::query("select payload from events where type = 'agent.reply' and chat_id = 'pconv_inv'").fetch_one(&db).await.unwrap();
    let payload: Value = reply.get("payload");
    let text = payload["text"].as_str().unwrap();
    assert!(text.contains("Investigation: Are there render errors") && text.contains("stopped before it answered"), "{text}");

    let (status, chat) = server.call("GET", &format!("/api/chat/workstream/{workstream_id}"), None).await;
    assert_eq!(status, 200, "{chat}");
    assert!(chat.to_string().contains("## Question"), "the question stays in its own log: {chat}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_paused_run_does_not_answer_for_the_investigation() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed_pm(&db).await;

    let answer = tool(&server, "action", investigate(None)).await;
    assert_eq!(answer["result"]["status"], "applied", "{answer}");
    let workstream_id: String = sqlx::query_scalar("select id from workstreams where project_id = 'proj_inv'").fetch_one(&db).await.unwrap();
    let first: String = sqlx::query_scalar("select id from runs where workstream_id = $1").bind(&workstream_id).fetch_one(&db).await.unwrap();

    let pause = |run: String| {
        let db = db.clone();
        async move {
            sqlx::query("update runs set status = 'paused', paused_until = now() + interval '1 hour' where id = $1").bind(run).execute(&db).await.unwrap();
        }
    };
    let command = |kind: &str, payload: Value| {
        let (kind, server) = (kind.to_string(), &server);
        async move {
            let (status, answer) = server.call("POST", "/api/commands", Some(&json!({ "type": kind, "payload": payload }))).await;
            assert_eq!(status, 200, "{answer}");
        }
    };
    let exchange_status = || async { sqlx::query_scalar::<_, String>("select status from agent_exchanges").fetch_one(&db).await.unwrap() };

    // A paused run replaced by a retry of the same task: the retry's report is the answer.
    pause(first.clone()).await;
    command("task.retry", json!({ "runId": first })).await;
    let retry: String = sqlx::query_scalar("select id from runs where workstream_id = $1 and id <> $2").bind(&workstream_id).bind(&first).fetch_one(&db).await.unwrap();
    // It pauses too, then a follow-up replaces it: the superseded pause is cancelled, which answers nothing.
    pause(retry.clone()).await;
    command("workstream.message", json!({ "workstreamId": workstream_id, "text": "Look at the render queue as well" })).await;
    wait_for(&db, "select exists (select 1 from events where type = 'run.cancelled' and payload->>'reason' like 'Superseded%')").await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(exchange_status().await, "asked", "the replacement run has not reported yet");
    let replies: i64 = sqlx::query_scalar("select count(*) from events where type = 'agent.reply' and chat_id = 'pconv_inv'").fetch_one(&db).await.unwrap();
    assert_eq!(replies, 0, "the PM heard nothing yet");

    let mut worker = Worker::connect(&server).await;
    // Admitted by hand: the lease comes while it settles, and `admit` would discard it.
    worker.hello("inc_dispatch").await;
    let ok = worker.until(Some("hello.ok")).await;
    let (status, approved) = server.call("POST", &format!("/api/runtimes/{}/approve", worker.runtime), None).await;
    assert_eq!(status, 200, "{approved}");
    worker.until(Some("plugins.update")).await;
    support::worker::answer_probe(&mut worker, &ok).await;
    let lease = worker.until(Some("lease")).await;
    let latest: String = sqlx::query_scalar("select id from runs where workstream_id = $1 order by created_at desc, id desc limit 1").bind(&workstream_id).fetch_one(&db).await.unwrap();
    assert_eq!(lease["runId"], latest.as_str(), "{lease}");
    let event = json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": "The render queue is healthy.", "final": true } } });
    worker.send(support::worker::with(&support::worker::fence(&lease), event)).await;
    let complete = json!({ "type": "complete", "status": "completed", "summary": "The render queue is healthy." });
    worker.send(support::worker::with(&support::worker::fence(&lease), complete)).await;
    wait_for(&db, "select exists (select 1 from agent_exchanges where status = 'answered')").await;
    let reply: Value = sqlx::query_scalar("select payload from events where type = 'agent.reply' and chat_id = 'pconv_inv'").fetch_one(&db).await.unwrap();
    assert!(reply["text"].as_str().unwrap().contains("The render queue is healthy."), "{reply}");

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

async fn seed_pm(db: &sqlx::PgPool) {
    for statement in [
        r#"insert into projects (id, name, slug, configuration) values ('proj_inv', 'Render', 'render', '{"planning":{"autonomy":"delegate","adapter":"scripted"}}'::jsonb)"#,
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_inv', 'proj_inv', 'Project manager', 'pm')",
        "insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter, model, token, expires_at, started_at)
           values ('pturn_inv', 'planning', 'pconv_inv', 'pconv_inv', 'seed-pm', 'running', 'claude', 'sonnet', 'pm-turn-token-0123456789', now() + interval '1 day', now())",
        "insert into runtimes (id, name, host, machine_id, status, token, last_seen, capabilities)
           values ('rt_prod', 'Prod bastion', 'prod-host', 'machine-prod', 'offline', 'tok-prod', now(), '{}'::jsonb)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

fn investigate(computer: Option<&str>) -> Value {
    let mut action = json!({ "kind": "start_investigation", "question": "Is the prod database healthy?" });
    if let Some(computer) = computer {
        action["computer"] = json!(computer);
    }
    json!({ "requestKey": "inv-pin", "reason": "Needs the cloud login only that computer has", "action": action })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_computer_pins_the_investigation_to_its_id() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed_pm(&db).await;

    let answer = tool(&server, "action", investigate(Some("prod BASTION"))).await;
    assert_eq!(answer["result"]["status"], "applied", "{answer}");
    let pinned: Option<String> = sqlx::query_scalar("select required_runtime_id from workstreams where project_id = 'proj_inv'").fetch_one(&db).await.unwrap();
    assert_eq!(pinned.as_deref(), Some("rt_prod"));
    let recorded: Value = sqlx::query_scalar("select action from planning_actions where request_key = 'inv-pin'").fetch_one(&db).await.unwrap();
    assert_eq!(recorded["computer"], "Prod bastion", "the card names the computer: {recorded}");
    assert_eq!(recorded["runtimeId"], "rt_prod");

    let forged = tool(
        &server,
        "action",
        json!({ "requestKey": "inv-forged", "reason": "x", "action": { "kind": "start_investigation", "question": "Q?", "runtimeId": "rt_prod" } }),
    )
    .await;
    assert_eq!(forged["result"]["status"], "applied", "{forged}");
    let unpinned: Option<String> = sqlx::query_scalar("select required_runtime_id from workstreams where title = 'Q?'").fetch_one(&db).await.unwrap();
    assert_eq!(unpinned, None);

    let any = tool(&server, "action", json!({ "requestKey": "inv-any", "reason": "x", "action": { "kind": "start_investigation", "question": "Anywhere?" } })).await;
    assert_eq!(any["result"]["status"], "applied", "{any}");
    let any_pin: Option<String> = sqlx::query_scalar("select required_runtime_id from workstreams where title = 'Anywhere?'").fetch_one(&db).await.unwrap();
    assert_eq!(any_pin, None);

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_computer_is_refused_and_names_the_ones_there_are() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed_pm(&db).await;

    let refused = tool(&server, "action", investigate(Some("Nowhere box"))).await;
    let text = refused.to_string();
    assert!(text.contains("No computer is called") && text.contains("Prod bastion"), "{text}");
    let started: i64 = sqlx::query_scalar("select count(*) from workstreams where project_id = 'proj_inv'").fetch_one(&db).await.unwrap();
    assert_eq!(started, 0, "nothing starts for a computer that does not exist");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pinned_run_waits_for_its_computer_and_only_that_one_takes_it() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed_pm(&db).await;
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    let answer = tool(&server, "action", investigate(Some("Prod bastion"))).await;
    assert_eq!(answer["result"]["status"], "applied", "{answer}");
    wait_for(&db, "select exists (select 1 from runs where status = 'queued' and waiting like '%Prod bastion%')").await;
    worker.listen(std::time::Duration::from_secs(2)).await;
    assert!(worker.received.iter().all(|frame| frame["type"] != "lease"), "another computer must not take it: {:?}", worker.received);

    let name: String = sqlx::query_scalar("select name from runtimes where id = $1").bind(RUNTIME).fetch_one(&db).await.unwrap();
    let mut mine = investigate(Some(&name));
    mine["requestKey"] = json!("inv-mine");
    mine["action"]["question"] = json!("Is the render queue healthy?");
    let answer = tool(&server, "action", mine).await;
    assert_eq!(answer["result"]["status"], "applied", "{answer}");
    let lease = worker.until(Some("lease")).await;
    let leased: String = sqlx::query_scalar("select id from workstreams where title = 'Is the render queue healthy?'").fetch_one(&db).await.unwrap();
    assert_eq!(lease["workstreamId"], leased.as_str(), "the lease is for the run pinned to this computer");
    assert_eq!(lease["chat"]["workspace"], "scratch", "an investigation never gets a repository checkout: {lease}");

    drop(server);
    db.close().await;
    database.close().await;
}

fn investigate_on(request_key: &str, question: &str, choice: Value) -> Value {
    let mut action = json!({ "kind": "start_investigation", "question": question });
    for (key, value) in choice.as_object().cloned().unwrap_or_default() {
        action[key] = value;
    }
    json!({ "requestKey": request_key, "reason": "The default account is at its usage limit", "action": action })
}

async fn run_of(db: &sqlx::PgPool, title: &str) -> (String, String, Option<String>) {
    sqlx::query_as("select r.adapter, r.model, r.profile_id from runs r join workstreams w on w.id = r.workstream_id where w.title = $1")
        .bind(title)
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_investigation_runs_on_the_harness_and_account_the_pm_names() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed_pm(&db).await;

    let routed = tool(&server, "action", investigate_on("inv-routed", "Routed?", json!({}))).await;
    assert_eq!(routed["result"]["status"], "applied", "{routed}");
    assert_eq!(run_of(&db, "Routed?").await, ("scripted".into(), "scripted/deterministic".into(), None));

    let named = tool(&server, "action", investigate_on("inv-named", "Named?", json!({ "adapter": "scripted", "model": "scripted/chosen" }))).await;
    assert_eq!(named["result"]["status"], "applied", "{named}");
    assert_eq!(run_of(&db, "Named?").await, ("scripted".into(), "scripted/chosen".into(), None));
    let recorded: Value = sqlx::query_scalar("select action from planning_actions where request_key = 'inv-named'").fetch_one(&db).await.unwrap();
    assert_eq!(recorded["adapter"], "scripted", "the card records the choice: {recorded}");

    // The fallback is on by default, but no other harness is online to fall back to.
    for (key, question, choice, reason) in [
        ("inv-gone-harness", "No harness?", json!({ "adapter": "claude", "profileId": "prof_nope" }), "No other allowed harness is available to fall back to"),
        ("inv-gone-account", "No account?", json!({ "adapter": "scripted", "profileId": "prof_nope" }), "Unknown harness profile"),
    ] {
        let unavailable = tool(&server, "action", investigate_on(key, question, choice)).await;
        assert_eq!(unavailable["result"]["status"], "failed", "{unavailable}");
        let error = unavailable["result"]["outcome"]["error"].as_str().unwrap_or_default();
        assert!(error.contains(reason), "the failure says why: {unavailable}");
        let stored: Value = sqlx::query_scalar("select result from planning_actions where request_key = $1").bind(key).fetch_one(&db).await.unwrap();
        assert_eq!(stored["ok"], false, "{stored}");
    }

    sqlx::query("update projects set configuration = configuration || '{\"harnessFallback\":false}'::jsonb where id = 'proj_inv'").execute(&db).await.unwrap();
    let refused = tool(&server, "action", investigate_on("inv-no-fallback", "No fallback?", json!({ "adapter": "claude" }))).await;
    assert_eq!(refused["result"]["status"], "failed", "{refused}");
    let error = refused["result"]["outcome"]["error"].as_str().unwrap_or_default();
    assert!(error.contains("is not installed") && !error.contains("fall back"), "the chosen harness is refused, not replaced: {refused}");

    let headless = tool(&server, "action", investigate_on("inv-headless", "Headless?", json!({ "profileId": "prof_claude" }))).await;
    assert!(headless.to_string().contains("Name the harness too"), "{headless}");
    let recorded: i64 = sqlx::query_scalar("select count(*) from planning_actions where request_key = 'inv-headless'").fetch_one(&db).await.unwrap();
    assert_eq!(recorded, 0, "a refused proposal is not recorded");

    sqlx::query("insert into project_tasks (id, project_id, title, kind, status) values ('ptask_inv', 'proj_inv', 'Fix renders', 'feature', 'backlog')").execute(&db).await.unwrap();
    let delegate = tool(
        &server,
        "action",
        json!({ "requestKey": "del-headless", "reason": "x", "action": { "kind": "delegate", "taskId": "ptask_inv", "objective": "Fix it", "profileId": "prof_claude" } }),
    )
    .await;
    assert!(delegate.to_string().contains("Name the harness too"), "{delegate}");
    let recorded: i64 = sqlx::query_scalar("select count(*) from planning_actions where request_key = 'del-headless'").fetch_one(&db).await.unwrap();
    assert_eq!(recorded, 0, "a refused delegation is not recorded");

    let started: Vec<String> = sqlx::query_scalar("select title from workstreams where project_id = 'proj_inv' order by title").fetch_all(&db).await.unwrap();
    assert_eq!(started, vec!["Named?".to_string(), "Routed?".to_string()]);

    drop(server);
    db.close().await;
    database.close().await;
}
