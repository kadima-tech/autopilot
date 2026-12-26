mod support;

use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use autopilot_server::plugin_host::ToolCaller;
use autopilot_server::plugins::tech_debt::{call_debt_tool, debt_tool_available, item_id, queue_merged, record_debt_turn, start_scan, DebtSource, DebtStore, POST_MERGE_AGENT, SCANNER_AGENT};
use serde_json::{json, Value};
use sqlx::PgPool;

use support::{start, Database};

const NOW: &str = "2026-12-01T10:00:00.000Z";

fn node(id: &str, agent: &str, order: u32, harness: Option<Value>) -> Value {
    let mut node = json!({ "id": id, "title": id, "plugin": agent.split('/').next().unwrap(), "agent": agent, "order": order, "lead": false });
    if let Some(harness) = harness {
        node["harness"] = harness;
    }
    node
}

fn workflow() -> Value {
    json!({
        "version": 1, "name": "With debt", "description": "", "entry": "planning",
        "nodes": [
            { "id": "planning", "title": "planning", "plugin": "autopilot.planning", "agent": "autopilot.planning/pm", "order": 0, "lead": true },
            node("engineering", "autopilot.engineering/agent", 1, None),
            node("debt", POST_MERGE_AGENT, 2, Some(json!({ "adapter": "scripted" }))),
            node("scanner", SCANNER_AGENT, 3, Some(json!({ "adapter": "scripted" }))),
        ],
        "links": [{ "from": "engineering", "to": "debt", "trigger": "pr.merged" }],
    })
}

fn harness_node(harness: Value) -> ProjectWorkflowNode {
    serde_json::from_value(node("debt", POST_MERGE_AGENT, 2, Some(harness))).unwrap()
}

async fn seed(db: &PgPool, project: &str, with_nodes: bool) {
    let configuration = if with_nodes { json!({ "workflow": workflow() }) } else { json!({}) };
    sqlx::query("insert into projects (id, name, slug, configuration) values ($1, $1, $1, $2)").bind(project).bind(configuration).execute(db).await.unwrap();
    sqlx::query("insert into repos (id, project_id, name, mirror_path, remote_url) values ($1 || '_api', $1, 'api', '/tmp/api', 'https://example.com/acme/api.git')").bind(project).execute(db).await.unwrap();
    sqlx::query("insert into workstreams (id, project_id, title, branch) values ($1 || '_ws', $1, 'Add the queue', 'agent/queue')").bind(project).execute(db).await.unwrap();
}

async fn turn(db: &PgPool, id: &str) -> Value {
    sqlx::query_scalar("select json_build_object('agent', agent, 'workstreamId', workstream_id, 'adapter', adapter, 'objective', objective, 'instructions', instructions)::jsonb from node_turns where id = $1")
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
}

fn result(project: &str, turn_id: &str, output: Value, status: &str, error: Option<&str>) -> Value {
    json!({ "turnId": turn_id, "projectId": project, "agent": POST_MERGE_AGENT, "status": status, "summary": null, "error": error, "output": output })
}

async fn pending(db: &PgPool, project: &str, source: Value) {
    let source: DebtSource = serde_json::from_value(source).unwrap();
    DebtStore::new(db).remember_turn(project, &source).await.unwrap();
}

async fn seeded_item(db: &PgPool, project: &str) -> String {
    pending(db, project, json!({ "kind": "scan", "turnId": "nturn_seed" })).await;
    let found = json!({ "checked": true, "summary": "ok", "findings": [{ "title": "Slow query", "description": "N+1.", "location": "src/db.ts", "whyItMatters": "Latency.", "priority": "medium" }] });
    record_debt_turn(db, &result(project, "nturn_seed", found, "completed", None), "existing", NOW).await.unwrap();
    item_id(project, "src/db.ts", "Slow query")
}

fn pm(project: &str, conversation: Option<&str>) -> ToolCaller {
    ToolCaller { project_id: project.into(), role: "pm".into(), workstream_id: None, conversation_id: conversation.map(str::to_string) }
}

async fn user_says(db: &PgPool, conversation: &str, text: &str) {
    sqlx::query("insert into events (type, payload, chat_surface, chat_id) values ('user.message', $1, 'planning', $2)").bind(json!({ "text": text })).bind(conversation).execute(db).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn technical_debt_is_queued_recorded_and_acted_on_only_after_asking() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let store = DebtStore::new(&db);

    seed(&db, "proj_merge", true).await;
    for (kind, text) in [("user.message", "Add a queue for webhooks"), ("agent.message", "I hard-coded the retry count and skipped the dead-letter queue for now.")] {
        sqlx::query("insert into events (workstream_id, type, payload, chat_surface, chat_id) values ('proj_merge_ws', $1, $2, 'workstream', 'proj_merge_ws')").bind(kind).bind(json!({ "text": text })).execute(&db).await.unwrap();
    }
    let payload = json!({ "workstreamId": "proj_merge_ws", "title": "Add the queue", "number": 7 });
    let queued = queue_merged(&db, "proj_merge", &payload, None, Some(&harness_node(json!({ "adapter": "scripted" })))).await.unwrap().expect("queued");
    let request = turn(&db, &queued).await;
    assert_eq!((request["agent"].as_str(), request["workstreamId"].as_str(), request["adapter"].as_str()), (Some(POST_MERGE_AGENT), Some("proj_merge_ws"), Some("scripted")));
    let instructions = request["instructions"].to_string();
    assert!(instructions.contains("hard-coded the retry count and skipped the dead-letter queue"), "{instructions}");
    assert!(instructions.contains("User: Add a queue for webhooks"));
    assert!(instructions.contains("code changes could not be read"));
    let remembered = store.recall_turn("proj_merge", &queued).await.unwrap().unwrap();
    assert_eq!(json!(remembered), json!({ "kind": "merge", "workstreamId": "proj_merge_ws", "title": "Add the queue", "number": 7, "turnId": queued }));

    let unread = queue_merged(&db, "proj_merge", &payload, Some(Err("the forge is down".into())), Some(&harness_node(json!({ "adapter": "scripted" })))).await.unwrap().unwrap();
    assert!(turn(&db, &unread).await["instructions"].to_string().contains("could not be read (the forge is down)"));
    let read = queue_merged(&db, "proj_merge", &payload, Some(Ok(json!({ "patch": "+retries = 3" }))), Some(&harness_node(json!({ "adapter": "scripted" })))).await.unwrap().unwrap();
    assert!(turn(&db, &read).await["instructions"].to_string().contains("+retries = 3"));

    let mut signalled = payload.clone();
    signalled["signalSeq"] = json!(41);
    let node = harness_node(json!({ "adapter": "scripted" }));
    let once = queue_merged(&db, "proj_merge", &signalled, None, Some(&node)).await.unwrap().unwrap();
    let again = queue_merged(&db, "proj_merge", &signalled, None, Some(&node)).await.unwrap().unwrap();
    assert_eq!(once, again, "a signal that comes twice queues one turn");
    signalled["signalSeq"] = json!(42);
    assert_ne!(once, queue_merged(&db, "proj_merge", &signalled, None, Some(&node)).await.unwrap().unwrap());
    sqlx::query("alter table node_turns add constraint refused check (title <> 'Technical debt after Add the queue') not valid").execute(&db).await.unwrap();
    signalled["signalSeq"] = json!(43);
    queue_merged(&db, "proj_merge", &signalled, None, Some(&node)).await.expect_err("a database that refuses is no refusal of the check");
    sqlx::query("alter table node_turns drop constraint refused").execute(&db).await.unwrap();

    let before: i64 = sqlx::query_scalar("select count(*) from node_turns").fetch_one(&db).await.unwrap();
    let refused = queue_merged(&db, "proj_merge", &json!({ "workstreamId": "proj_merge_ws" }), None, Some(&harness_node(json!({ "adapter": "claude", "model": "opus" })))).await.unwrap();
    assert!(refused.is_err());
    assert_eq!(sqlx::query_scalar::<_, i64>("select count(*) from node_turns").fetch_one(&db).await.unwrap(), before);

    seed(&db, "proj_rec", true).await;
    let source = json!({ "kind": "merge", "turnId": "nturn_1", "workstreamId": "ws_1", "taskId": "pt_1", "number": 7, "url": "https://example.com/pr/7" });
    pending(&db, "proj_rec", source.clone()).await;
    let found = json!({ "checked": true, "summary": "Read the transcript and diff.", "findings": [{ "title": "Hard-coded retry count", "description": "Retries are fixed at 3.", "location": "src/queue.ts", "whyItMatters": "Cannot tune under load.", "priority": "high" }] });
    let check = record_debt_turn(&db, &result("proj_rec", "nturn_1", found, "completed", None), "code_change", NOW).await.unwrap().unwrap();
    assert_eq!((check.state.as_str(), check.found), ("checked", 1));
    let items = store.items("proj_rec").await.unwrap();
    assert_eq!(items[0].id, item_id("proj_rec", "src/queue.ts", "Hard-coded retry count"));
    assert_eq!((items[0].origin.as_str(), items[0].status.as_str()), ("code_change", "open"));
    assert_eq!(json!(items[0].source), source);
    assert!(store.recall_turn("proj_rec", "nturn_1").await.unwrap().is_none(), "the pending note is gone once recorded");

    pending(&db, "proj_rec", json!({ "kind": "scan", "turnId": "clean" })).await;
    record_debt_turn(&db, &result("proj_rec", "clean", json!({ "checked": true, "summary": "Nothing worth recording.", "findings": [] }), "completed", None), "existing", "2026-12-02T00:00:00.000Z").await.unwrap();
    let newest = &store.checks("proj_rec").await.unwrap()[0];
    assert_eq!((newest.state.as_str(), newest.found, newest.summary.as_str()), ("checked", 0, "Nothing worth recording."));
    pending(&db, "proj_rec", json!({ "kind": "merge", "turnId": "a" })).await;
    pending(&db, "proj_rec", json!({ "kind": "merge", "turnId": "b" })).await;
    assert_eq!(record_debt_turn(&db, &result("proj_rec", "a", Value::Null, "failed", Some("The lease ran out.")), "code_change", NOW).await.unwrap().unwrap().summary, "The lease ran out.");
    assert_eq!(record_debt_turn(&db, &result("proj_rec", "b", json!({ "nonsense": true }), "completed", None), "code_change", NOW).await.unwrap().unwrap().state, "failed");
    assert!(record_debt_turn(&db, &result("proj_rec", "never-queued", json!({}), "completed", None), "code_change", NOW).await.unwrap().is_none());
    assert_eq!(store.items("proj_rec").await.unwrap().len(), 1);

    for (id, priority) in [("t1", "low"), ("t2", "critical")] {
        pending(&db, "proj_rec", json!({ "kind": "scan", "turnId": id })).await;
        let found = json!({ "checked": true, "summary": "ok", "findings": [{ "title": "Duplicated parser", "description": "Two parsers.", "location": "src/a.ts", "whyItMatters": "Drift.", "priority": priority }] });
        record_debt_turn(&db, &result("proj_rec", id, found, "completed", None), "existing", NOW).await.unwrap();
    }
    let duplicated: Vec<_> = store.items("proj_rec").await.unwrap().into_iter().filter(|item| item.title == "Duplicated parser").collect();
    assert_eq!(duplicated.len(), 1);
    assert_eq!(duplicated[0].priority, "low");

    seed(&db, "proj_scan", true).await;
    let scan = start_scan(&db, "proj_scan", Some("the queue module"), Some(&harness_node(json!({ "adapter": "scripted" })))).await.unwrap().unwrap();
    let scanned = turn(&db, &scan).await;
    assert!(scanned["objective"].as_str().unwrap().contains("api: https://example.com/acme/api.git"));
    assert!(scanned["objective"].as_str().unwrap().contains("Scope: the queue module"));
    assert!(scanned["workstreamId"].is_null(), "a scan runs outside any ticket");
    sqlx::query("delete from repos where project_id = 'proj_scan'").execute(&db).await.unwrap();
    assert!(start_scan(&db, "proj_scan", None, None).await.unwrap().is_err());

    seed(&db, "proj_pm", true).await;
    let id = seeded_item(&db, "proj_pm").await;
    sqlx::query("insert into planning_conversations (id, project_id, title) values ('conv_1', 'proj_pm', 'PM')").execute(&db).await.unwrap();
    let call = |tool: &'static str, input: Value, conversation: Option<&'static str>| {
        let db = db.clone();
        async move { call_debt_tool(&db, tool, &input, &pm("proj_pm", conversation), NOW).await.unwrap() }
    };
    assert_eq!(call("act", json!({ "id": id, "answer": "yes" }), Some("conv_1")).await["ok"], false, "no question was asked yet");
    assert_eq!(call("ask", json!({ "id": id, "kind": "prioritise", "question": "Make this high?", "priority": "high" }), None).await["ok"], false, "a worker run cannot ask the user");
    assert_eq!(call("ask", json!({ "id": id, "kind": "prioritise", "question": "Make this high?", "priority": "high" }), Some("conv_1")).await["ok"], true);
    let early = call("act", json!({ "id": id, "answer": "yes" }), Some("conv_1")).await;
    assert!(early["error"].as_str().unwrap().contains("has not answered yet"));
    assert_eq!(store.items("proj_pm").await.unwrap()[0].priority, "medium", "nothing changed without the answer");
    user_says(&db, "conv_1", "yes, do it").await;
    let done = call("act", json!({ "id": id, "answer": "yes" }), Some("conv_1")).await;
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(store.items("proj_pm").await.unwrap()[0].priority, "high");
    assert_eq!(call("act", json!({ "id": id, "answer": "yes" }), Some("conv_1")).await["ok"], false, "an answer is used once");

    call("ask", json!({ "id": id, "kind": "solve", "question": "Should I start a workstream for it?" }), Some("conv_1")).await;
    user_says(&db, "conv_1", "not now").await;
    assert!(call("act", json!({ "id": id, "answer": "no" }), Some("conv_1")).await["message"].as_str().unwrap().contains("declined"));
    assert_eq!(store.items("proj_pm").await.unwrap()[0].status, "open");
    call("ask", json!({ "id": id, "kind": "solve", "question": "How about now?" }), Some("conv_1")).await;
    user_says(&db, "conv_1", "yes").await;
    let agreed = call("act", json!({ "id": id, "answer": "yes" }), Some("conv_1")).await;
    assert!(agreed["brief"]["title"].as_str().unwrap().contains("Slow query"));
    assert!(agreed["brief"]["objective"].as_str().unwrap().contains("src/db.ts"));
    assert_eq!(store.items("proj_pm").await.unwrap()[0].status, "solving");
    let workstreams: i64 = sqlx::query_scalar("select count(*) from workstreams where project_id = 'proj_pm'").fetch_one(&db).await.unwrap();
    assert_eq!(workstreams, 1, "no workstream was started");

    seed(&db, "proj_plain", false).await;
    assert!(!debt_tool_available(&db, "list", "proj_plain").await);
    assert!(debt_tool_available(&db, "list", "proj_pm").await);
    assert!(debt_tool_available(&db, "scan", "proj_pm").await);

    let listed = call("list", json!({}), Some("conv_1")).await;
    assert_eq!(listed["items"][0]["id"], json!(id));
    assert_eq!(listed["items"][0]["location"], "src/db.ts");
    assert_eq!(listed["checks"][0]["state"], "checked");

    drop(server);
    db.close().await;
    database.close().await;
}

async fn notes(db: &PgPool, project: &str) -> Vec<(String, String, String)> {
    sqlx::query_as("select title, body, status from project_notes where project_id = $1 and captured_via = 'tech-debt' order by created_at, id").bind(project).fetch_all(db).await.unwrap()
}

fn one_finding(title: &str) -> Value {
    json!({ "checked": true, "summary": "ok", "findings": [{ "title": title, "description": "d", "location": "src/x.ts", "whyItMatters": "Cost.", "priority": "high" }] })
}

#[tokio::test(flavor = "multi_thread")]
async fn new_debt_is_reported_once_to_the_note_inbox_and_closed_items_are_closed_visibly() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let store = DebtStore::new(&db);
    seed(&db, "proj_rep", true).await;

    pending(&db, "proj_rep", json!({ "kind": "merge", "turnId": "m1", "title": "Add the queue" })).await;
    record_debt_turn(&db, &result("proj_rep", "m1", one_finding("Hard-coded retries"), "completed", None), "code_change", NOW).await.unwrap();
    let filed = notes(&db, "proj_rep").await;
    assert_eq!(filed.len(), 1);
    assert!(filed[0].0.contains("1 item found") && filed[0].0.contains("Add the queue"), "{:?}", filed[0]);
    assert!(filed[0].1.contains("Hard-coded retries") && filed[0].1.contains("1 of 1 still open"));
    assert_eq!(filed[0].2, "raw", "it waits in the inbox for triage");

    pending(&db, "proj_rep", json!({ "kind": "scan", "turnId": "s1" })).await;
    record_debt_turn(&db, &result("proj_rep", "s1", one_finding("Hard-coded retries"), "completed", None), "existing", NOW).await.unwrap();
    pending(&db, "proj_rep", json!({ "kind": "scan", "turnId": "s2" })).await;
    record_debt_turn(&db, &result("proj_rep", "s2", json!({ "checked": true, "summary": "clean", "findings": [] }), "completed", None), "existing", NOW).await.unwrap();
    assert_eq!(notes(&db, "proj_rep").await.len(), 1);

    pending(&db, "proj_rep", json!({ "kind": "merge", "turnId": "f1" })).await;
    let failed = record_debt_turn(&db, &result("proj_rep", "f1", Value::Null, "failed", Some("lease ran out")), "code_change", NOW).await.unwrap().unwrap();
    assert_eq!(failed.state, "failed");
    assert_eq!(notes(&db, "proj_rep").await.len(), 1);

    pending(&db, "proj_rep", json!({ "kind": "scan", "turnId": "s3" })).await;
    let mixed = json!({ "checked": true, "summary": "ok", "findings": [
        { "title": "Hard-coded retries", "description": "d", "location": "src/x.ts", "whyItMatters": "Cost.", "priority": "high" },
        { "title": "No dead-letter queue", "description": "d", "location": "src/y.ts", "whyItMatters": "Lost jobs.", "priority": "medium" } ] });
    record_debt_turn(&db, &result("proj_rep", "s3", mixed, "completed", None), "existing", NOW).await.unwrap();
    let filed = notes(&db, "proj_rep").await;
    assert_eq!(filed.len(), 2);
    assert!(filed[1].1.contains("No dead-letter queue") && !filed[1].1.contains("Hard-coded retries"));

    let id = item_id("proj_rep", "src/y.ts", "No dead-letter queue");
    sqlx::query("insert into planning_conversations (id, project_id, title) values ('conv_rep', 'proj_rep', 'PM')").execute(&db).await.unwrap();
    let call = |tool: &'static str, input: Value| {
        let db = db.clone();
        async move { call_debt_tool(&db, tool, &input, &pm("proj_rep", Some("conv_rep")), NOW).await.unwrap() }
    };
    assert_eq!(call("ask", json!({ "id": id, "kind": "dismiss", "question": "Dismiss it?" })).await["ok"], true);
    assert!(call("act", json!({ "id": id, "answer": "yes" })).await["error"].as_str().is_some(), "not before the user answers");
    assert_eq!(store.item("proj_rep", &id).await.unwrap().unwrap().status, "open");
    user_says(&db, "conv_rep", "yes dismiss it").await;
    assert_eq!(call("act", json!({ "id": id, "answer": "yes" })).await["ok"], true);
    assert_eq!(store.item("proj_rep", &id).await.unwrap().unwrap().status, "dismissed");
    let closed = notes(&db, "proj_rep").await;
    assert_eq!(closed.len(), 2, "closing files no extra note");
    assert_eq!(closed[0].2, "raw", "the other check's note still has an open item");
    assert!(closed[1].1.contains("[dismissed] No dead-letter queue") && closed[1].1.contains("0 of 1 still open"), "{:?}", closed[1]);
    assert_eq!(closed[1].2, "archived", "a note with nothing left open leaves the inbox");

    pending(&db, "proj_rep", json!({ "kind": "scan", "turnId": "s4" })).await;
    let again = json!({ "checked": true, "summary": "ok", "findings": [{ "title": "No dead-letter queue", "description": "d", "location": "src/y.ts", "whyItMatters": "Lost jobs.", "priority": "medium" }] });
    record_debt_turn(&db, &result("proj_rep", "s4", again, "completed", None), "existing", NOW).await.unwrap();
    assert_eq!(store.item("proj_rep", &id).await.unwrap().unwrap().status, "dismissed");
    assert_eq!(notes(&db, "proj_rep").await.len(), 2);

    let solving = item_id("proj_rep", "src/x.ts", "Hard-coded retries");
    assert_eq!(call("ask", json!({ "id": solving, "kind": "solve", "question": "Start a ticket?" })).await["ok"], true);
    user_says(&db, "conv_rep", "yes please").await;
    let agreed = call("act", json!({ "id": solving, "answer": "yes" })).await;
    assert_eq!(store.item("proj_rep", &solving).await.unwrap().unwrap().status, "solving");
    sqlx::query("insert into project_tasks (id, project_id, title, objective) values ('ptask_debt', 'proj_rep', 'Resolve', $1)").bind(agreed["brief"]["objective"].as_str().unwrap()).execute(&db).await.unwrap();
    queue_merged(&db, "proj_rep", &json!({ "workstreamId": "proj_rep_ws", "taskId": "ptask_debt", "title": "Fix retries" }), None, Some(&harness_node(json!({ "adapter": "scripted" })))).await.unwrap().unwrap();
    assert_eq!(store.item("proj_rep", &solving).await.unwrap().unwrap().status, "done");
    let merged = notes(&db, "proj_rep").await;
    assert_eq!(merged.len(), 2);
    assert!(merged[0].0.contains("1 item") && merged[0].0.contains("0 still open"), "{:?}", merged[0]);
    assert!(merged[0].1.contains("[done] Hard-coded retries"));
    assert_eq!(merged[0].2, "archived");

    queue_merged(&db, "proj_rep", &json!({ "workstreamId": "proj_rep_ws", "title": "Unrelated" }), None, Some(&harness_node(json!({ "adapter": "scripted" })))).await.unwrap().unwrap();

    pending(&db, "proj_rep", json!({ "kind": "scan", "turnId": "s5" })).await;
    record_debt_turn(&db, &result("proj_rep", "s5", one_finding("Hard-coded retries"), "completed", None), "existing", "2026-12-05T00:00:00.000Z").await.unwrap();
    assert_eq!(store.item("proj_rep", &solving).await.unwrap().unwrap().status, "open");
    let reopened = notes(&db, "proj_rep").await;
    assert_eq!(reopened.len(), 3);
    assert_eq!(reopened[2].2, "raw");

    drop(server);
    db.close().await;
    database.close().await;
}
