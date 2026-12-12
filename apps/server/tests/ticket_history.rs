mod support;

use autopilot_server::domain::{planning_context, ticket_history};
use serde_json::{json, Value};

use support::parity::command;
use support::{seed, start_with, Database};

const NO_POLLING: &[(&str, &str)] = &[("CI_RESPONDER_POLL_MS", "0")];

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_continued_on_another_harness_reads_as_in_review_then_landed() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, NO_POLLING).await;
    let db = database.pool().await;
    seed(&db, &[
        "insert into runtimes (id, name, host, machine_id, status, token, last_seen, capabilities) values
           ('rt_chain', 'Chain box', 'chain.local', 'mach_chain', 'online', 'x', now(),
            '{\"adapters\": [\"claude\", \"scripted\"],
              \"harnesses\": [{\"id\": \"claude\", \"adapter\": \"claude\", \"status\": \"ready\", \"models\": {\"status\": \"ok\", \"models\": [{\"id\": \"opus\", \"default\": true}]}}]}'::jsonb)",
        "insert into projects (id, name, slug, configuration) values ('proj_chain', 'Chain', 'chain', '{}'::jsonb)",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_chain', 'proj_chain', 'web', '/mirrors/chain-web.git', 'https://github.com/acme/web.git', 'main', 0)",
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values
           ('ptask_chain', 'proj_chain', 'Login', 'Make login work', 'in_progress', 0, 'feature')",
        "insert into workstreams (id, project_id, project_task_id, repo_id, title, objective, branch, base_branch, status) values
           ('ws_src', 'proj_chain', 'ptask_chain', 'repo_chain', 'Fix the login form', 'Make login work', 'agent/login', 'main', 'needs_action')",
        "insert into tasks (id, workstream_id, title, objective, risk) values ('task_src', 'ws_src', 'Login', 'Make login work', 'low')",
        "insert into runs (id, task_id, workstream_id, adapter, model, status, error, created_at) values
           ('run_src', 'task_src', 'ws_src', 'claude', 'opus', 'cancelled', 'Spend limit reached for this account', now() - interval '1 hour')",
    ])
    .await;

    let (status, answer) = server
        .call("POST", "/api/commands", Some(&command("workstream.forkTranscript", json!({ "workstreamId": "ws_src", "adapter": "scripted" }))))
        .await;
    assert_eq!(status, 200, "{answer}");
    let continuation = answer.pointer("/result/workstreamId").and_then(Value::as_str).unwrap_or_else(|| panic!("no workstream in {answer}")).to_string();

    let (from, archived): (Option<String>, bool) =
        sqlx::query_as(
            "select (select from_workstream_id from workstream_links where to_workstream_id = $1 and relation = 'continue'),
                    (select archived from workstreams where id = 'ws_src')",
        )
        .bind(&continuation)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(from.as_deref(), Some("ws_src"), "the continuation is linked to its source");
    assert!(archived, "the source is archived");

    let history = planning_context::ticket_history_view(&db, "ptask_chain").await.unwrap();
    assert_ne!(history["outcome"]["state"], "failed", "{history}");

    sqlx::query("update runs set status = 'completed', summary = 'Fixed the login form' where workstream_id = $1").bind(&continuation).execute(&db).await.unwrap();
    sqlx::query("update workstreams set status = 'ready_for_review' where id = $1").bind(&continuation).execute(&db).await.unwrap();

    let history = planning_context::ticket_history_view(&db, "ptask_chain").await.unwrap();
    assert_eq!(history["outcome"]["state"], "in_review", "{history}");
    assert_eq!(history["outcome"]["workstreamId"], json!(continuation));
    assert_eq!(history["liveWorkstreamId"], json!(continuation));
    let chain = history["workstreams"].as_array().unwrap();
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[0]["id"], "ws_src");
    assert_eq!(chain[0]["archived"], true);
    assert_eq!(chain[0]["continuedBy"], json!([continuation]));
    assert_eq!(chain[0]["runs"][0]["status"], "cancelled");
    assert_eq!(chain[0]["runs"][0]["error"], "Spend limit reached for this account");
    assert_eq!(chain[1]["continuedFrom"], "ws_src");
    assert_eq!(chain[1]["runs"][0]["adapter"], "scripted");
    assert_eq!(chain[1]["runs"][0]["status"], "completed");

    let context = planning_context::context(&db, "proj_chain", None).await.unwrap().unwrap_or_else(|error| panic!("{}", error.0));
    let ticket = context["tasks"].as_array().unwrap().iter().find(|task| task["id"] == "ptask_chain").unwrap();
    assert_eq!(ticket["history"]["outcome"]["state"], "in_review", "{ticket}");
    assert_eq!(ticket["outcome"]["state"], "in_review", "{ticket}");
    let live = context["workstreams"].as_array().unwrap().iter().find(|ws| ws["id"] == json!(continuation)).unwrap();
    assert_eq!(live["continuedFrom"], "ws_src");
    let source = context["archivedWorkstreams"].as_array().unwrap().iter().find(|ws| ws["id"] == "ws_src").unwrap();
    assert_eq!(source["continuedBy"], json!([continuation]));

    let read = planning_context::workstream_conversation(&db, "ws_src", "proj_chain", None).await.unwrap().unwrap();
    assert_eq!(read["workstream"]["liveSuccessor"], json!(continuation));
    assert_eq!(read["workstream"]["ticketHistory"]["outcome"]["state"], "in_review");

    assert_eq!(ticket_history::live_successor(&db, "ws_src").await.unwrap(), Some(continuation.clone()));
    assert_eq!(ticket_history::live_successor(&db, &continuation).await.unwrap(), None);

    sqlx::query("update workstreams set pr_number = 77, pr_url = 'https://github.com/acme/web/pull/77', archived = true where id = $1")
        .bind(&continuation)
        .execute(&db)
        .await
        .unwrap();
    sqlx::query(
        "update workstreams set pr_status = '{\"provider\":\"github\",\"number\":77,\"url\":\"https://github.com/acme/web/pull/77\",\"state\":\"closed\",\"merged\":true,\"mergeableState\":\"clean\"}'::jsonb where id = $1",
    )
    .bind(&continuation)
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("update project_tasks set status = 'done' where id = 'ptask_chain'").execute(&db).await.unwrap();
    let context = planning_context::context(&db, "proj_chain", None).await.unwrap().unwrap_or_else(|error| panic!("{}", error.0));
    let ticket = context["tasks"].as_array().unwrap().iter().find(|task| task["id"] == "ptask_chain").unwrap();
    assert_eq!(ticket["outcome"]["state"], "landed", "{ticket}");
    assert_eq!(ticket["outcome"]["mergedChange"], json!({ "workstreamId": continuation, "number": 77, "url": "https://github.com/acme/web/pull/77", "archived": true }));
    assert!(ticket.get("doneWithoutMergedChange").is_none(), "{ticket}");
    assert!(planning_context::turn_brief(&context)["board"].get("doneWithoutMergedChange").is_none());

    sqlx::query("update workstreams set pr_status = null, pr_number = null, pr_url = null, status = 'ready_for_review' where id = $1").bind(&continuation).execute(&db).await.unwrap();
    let context = planning_context::context(&db, "proj_chain", None).await.unwrap().unwrap_or_else(|error| panic!("{}", error.0));
    let flagged = &planning_context::turn_brief(&context)["board"]["doneWithoutMergedChange"];
    assert_eq!(flagged[0]["id"], "ptask_chain", "{flagged}");
    assert_eq!(flagged[0]["outcome"]["state"], "in_review", "{flagged}");


    drop(server);
    db.close().await;
    database.close().await;
}

/// The migration links a continuation older than the link from the objective the fork wrote.
#[tokio::test(flavor = "multi_thread")]
async fn continuations_from_before_the_link_are_backfilled() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, NO_POLLING).await;
    let db = database.pool().await;
    seed(&db, &[
        "insert into projects (id, name, slug, configuration) values ('proj_old', 'Old', 'old', '{}'::jsonb)",
        "insert into workstreams (id, project_id, title, objective, branch, archived) values
           ('ws_old', 'proj_old', 'Old', 'Make it work', 'agent/old', true),
           ('ws_new', 'proj_old', 'Continue: Old', 'This continues workstream `ws_old`. It was closed', 'agent/old', false),
           ('ws_gone', 'proj_old', 'Continue: Gone', 'This continues workstream `ws_missing`. It was closed', 'agent/gone', false)",
    ])
    .await;
    autopilot_server::db::apply_schema(&db).await.unwrap();
    let links: Vec<(String, String, String)> =
        sqlx::query_as("select from_workstream_id, to_workstream_id, relation from workstream_links order by id").fetch_all(&db).await.unwrap();
    assert_eq!(links, vec![("ws_old".into(), "ws_new".into(), "continue".into())]);

    drop(server);
    db.close().await;
    database.close().await;
}

/// An archived workstream's whole conversation, older than one page, is reachable by paging back.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_archived_conversation_pages_back_to_its_first_message() {
    let Some(database) = Database::open().await else { return };
    let server = start_with(&database.data_dir(), &database.url, NO_POLLING).await;
    let db = database.pool().await;
    seed(&db, &[
        "insert into projects (id, name, slug, configuration) values ('proj_long', 'Long', 'long', '{}'::jsonb)",
        "insert into workstreams (id, project_id, title, objective, branch, archived) values ('ws_long', 'proj_long', 'Long', 'Talk a lot', 'agent/long', true)",
        "insert into events (workstream_id, type, payload, chat_surface, chat_id)
           select 'ws_long', 'user.message', jsonb_build_object('text', 'message ' || n), 'workstream', 'ws_long' from generate_series(1, 200) n",
    ])
    .await;

    let mut texts: Vec<String> = Vec::new();
    let mut before = None;
    loop {
        let page = planning_context::workstream_conversation(&db, "ws_long", "proj_long", before).await.unwrap().unwrap();
        assert_eq!(page["workstream"]["archived"], true);
        let mut older: Vec<String> = page["conversation"].as_array().unwrap().iter().map(|entry| entry["text"].as_str().unwrap().to_string()).collect();
        older.append(&mut texts);
        texts = older;
        if page["hasEarlier"] != true {
            assert!(page["earlierBefore"].is_null());
            break;
        }
        before = page["earlierBefore"].as_i64();
        assert!(before.is_some(), "{page}");
    }
    assert_eq!(texts.len(), 200);
    assert_eq!(texts.first().map(String::as_str), Some("message 1"));
    assert_eq!(texts.last().map(String::as_str), Some("message 200"));

    drop(server);
    db.close().await;
    database.close().await;
}
