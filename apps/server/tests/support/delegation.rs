use serde_json::{json, Value};
use sqlx::PgPool;

use super::git::{commit, git};
use super::worker::{execute, fence, wait_for, with, Worker};
use super::{seed, Database, Server};

pub const PM_TOKEN: &str = "pm-turn-token-0123456789";

/// A project that delegates by itself, with a repository, a project manager's turn and four tickets.
pub async fn project(database: &Database, db: &PgPool) {
    let data_dir = database.data_dir();
    let source = data_dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    commit(&source, "README.md", "hello\n", "Initial commit");
    std::fs::create_dir_all(data_dir.join("repos")).unwrap();
    let mirror = data_dir.join("repos/repo_del.git");
    git(&data_dir, &["clone", "-q", "--bare", source.to_str().unwrap(), mirror.to_str().unwrap()]);
    let repo = format!("insert into repos (id, project_id, name, mirror_path, default_branch) values ('repo_del', 'proj_del', 'app', '{}', 'main')", mirror.display());
    seed(
        db,
        &[
            r#"insert into projects (id, name, slug, configuration) values ('proj_del', 'Shop', 'shop', '{"planning":{"autonomy":"delegate","adapter":"scripted","workerAdapter":"scripted"}}'::jsonb)"#,
            &repo,
            "insert into planning_conversations (id, project_id, title, kind) values ('pconv_del', 'proj_del', 'Project manager', 'pm')",
            "insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter, model, token, expires_at, started_at)
               values ('pturn_del', 'planning', 'pconv_del', 'pconv_del', 'seed-pm', 'running', 'claude', 'sonnet', 'pm-turn-token-0123456789', now() + interval '1 day', now())",
            "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values
               ('ptask_a', 'proj_del', 'Fix the cart', 'Make it add up', 'backlog', 0, 'feature'),
               ('ptask_b', 'proj_del', 'Fix the login', 'Make it log in', 'backlog', 1, 'feature'),
               ('ptask_c', 'proj_del', 'Fix the search', 'Make it find', 'backlog', 2, 'feature'),
               ('ptask_d', 'proj_del', 'Fix the menu', 'Make it open', 'backlog', 3, 'feature')",
        ],
    )
    .await;
}

pub async fn act(server: &Server, key: &str, action: Value) -> Value {
    act_as(server, PM_TOKEN, key, action).await
}

pub async fn act_as(server: &Server, token: &str, key: &str, action: Value) -> Value {
    let body = json!({ "tool": "action", "input": { "requestKey": key, "reason": "It is next", "action": action } });
    let response = server.http.post(format!("{}/api/planning/tools", server.base)).bearer_auth(token).json(&body).send().await.unwrap();
    let text = response.text().await.unwrap();
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

pub async fn delegate(server: &Server, db: &PgPool, ticket: &str) -> (String, String) {
    let answer = act(server, &format!("del-{ticket}"), json!({ "kind": "delegate", "taskId": ticket, "objective": "Do it" })).await;
    assert_eq!(answer["result"]["status"], "applied", "{answer}");
    sqlx::query_as("select w.id, r.id from workstreams w join runs r on r.workstream_id = w.id where w.project_task_id = $1 order by r.created_at desc limit 1")
        .bind(ticket)
        .fetch_one(db)
        .await
        .unwrap_or_else(|err| panic!("{err}: {answer}"))
}

pub async fn park(db: &PgPool, run: &str) {
    execute(db, &format!("insert into run_checkpoints (run_id, workstream_id, recoveries) values ('{run}', (select workstream_id from runs where id = '{run}'), 99) on conflict (run_id) do update set recoveries = 99")).await;
    execute(db, "update leases set expires_at = now() - interval '1 minute' where status = 'active'").await;
    wait_for(db, "select exists (select 1 from events where type = 'run.stalled')").await;
}

pub async fn investigate(server: &Server, db: &PgPool, question: &str) -> (String, String) {
    let answer = act(server, question, json!({ "kind": "start_investigation", "question": question })).await;
    assert_eq!(answer["result"]["status"], "applied", "{answer}");
    sqlx::query_as("select w.id, r.id from workstreams w join runs r on r.workstream_id = w.id where w.title = $1").bind(question).fetch_one(db).await.unwrap()
}

/// What the project manager's chat was told, oldest first.
pub async fn told(db: &PgPool) -> Vec<Value> {
    sqlx::query_scalar("select payload from events where chat_surface = 'planning' and chat_id = 'pconv_del' and type in ('pm.report', 'agent.reply') order by seq")
        .fetch_all(db)
        .await
        .unwrap()
}

pub fn kinds(told: &[Value]) -> Vec<&str> {
    told.iter().map(|report| report["kind"].as_str().unwrap_or("reply")).collect()
}

pub async fn command(server: &Server, kind: &str, payload: Value) -> (u16, Value) {
    server.call("POST", "/api/commands", Some(&json!({ "type": kind, "payload": payload }))).await
}

pub async fn finish(worker: &mut Worker, lease: &Value, status: &str, error: Option<&str>) {
    worker.send(with(&fence(lease), json!({ "type": "complete", "status": status, "summary": "The totals add up now.", "error": error }))).await;
}

/// Ends the turn `project` seeds, so the project manager is free to be woken.
pub async fn free(db: &PgPool) {
    execute(db, "update chat_turns set status = 'completed', finished_at = now() where id = 'pturn_del'").await;
}

pub async fn next_turn(worker: &mut Worker) -> Value {
    loop {
        let lease = super::worker::next_lease(worker).await;
        if lease["purpose"] == "planning" {
            return lease;
        }
    }
}

pub async fn say(worker: &mut Worker, turn: &Value, text: &str) {
    worker.send(with(&turn_fence(turn), json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": text } } }))).await;
}

pub async fn end_turn(worker: &mut Worker, turn: &Value, status: &str, summary: &str) {
    let error = (status == "failed").then_some("The model is overloaded");
    worker.send(with(&turn_fence(turn), json!({ "type": "complete", "status": status, "summary": summary, "error": error }))).await;
}

fn turn_fence(turn: &Value) -> Value {
    with(&fence(turn), json!({ "surface": "planning" }))
}

pub fn prompt(turn: &Value) -> String {
    format!("{}\n{}", turn["task"]["objective"].as_str().unwrap_or_default(), turn["task"]["message"].as_str().unwrap_or_default())
}
