mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use autopilot_server::domain::review_handoffs::queue_review;
use autopilot_server::domain::store::append_workstream;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::delegation::{act, act_as, command, delegate, end_turn, free, next_turn, stage, Stage, PM_TOKEN};
use support::forge::{engineer, pushed_head, reviewed, reviewed_on, Forge};
use support::git::git;
use support::review::{reported, review_lease, run_lease, ticket_to_review, to_review, verdict};
use support::worker::{execute, wait_for};
use support::{seed, start, Database, Server, TOKEN};

async fn pending(server: &Server, query: &str) -> Vec<Value> {
    let (status, feed) = server.call("GET", &format!("/api/pending{query}"), None).await;
    assert_eq!(status, 200, "{feed}");
    let items = feed["items"].as_array().unwrap().clone();
    assert_eq!(feed["count"], items.len(), "{feed}");
    items
}

async fn handled(server: &Server, query: &str) -> Value {
    let (status, feed) = server.call("GET", &format!("/api/pending/handled{query}"), None).await;
    assert_eq!(status, 200, "{feed}");
    feed
}

fn each<'a>(items: &'a [Value], key: &str) -> Vec<&'a str> {
    items.iter().map(|item| item[key].as_str().unwrap_or_default()).collect()
}

async fn record(db: &PgPool, workstream: &str, events: &[(&str, Value)], actor: &str) {
    let mut tx = db.begin().await.unwrap();
    append_workstream(&mut tx, workstream, events, actor).await.unwrap();
    tx.commit().await.unwrap();
}

/// Two projects with one wait of every kind, asked hours apart, and a third project of another profile.
async fn waits(db: &PgPool) {
    seed(
        db,
        &[
            "insert into profiles (id, name) values ('profile_other', 'Other')",
            "insert into projects (id, name, slug, owner_profile_id) values ('proj_one', 'One', 'one', 'profile_default'), ('proj_two', 'Two', 'two', 'profile_default'), ('proj_away', 'Away', 'away', 'profile_other')",
            "insert into project_tasks (id, project_id, title, external_identifier) values ('ptask_one', 'proj_one', 'Add search', 'ONE-1'), ('ptask_design', 'proj_two', 'Design the menu', null)",
            "insert into workstreams (id, project_id, title, branch, project_task_id) values ('ws_one', 'proj_one', 'Search', 'search', 'ptask_one'), ('ws_two', 'proj_two', 'Menu', 'menu', null), ('ws_away', 'proj_away', 'Secret', 'secret', null)",
            "insert into tasks (id, workstream_id, title) values ('task_one', 'ws_one', 'Search'), ('task_two', 'ws_two', 'Menu')",
            "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_one', 'task_one', 'ws_one', 'scripted', 'running'), ('run_two', 'task_two', 'ws_two', 'scripted', 'failed')",
            "insert into planning_conversations (id, project_id, title, kind) values ('pconv_one', 'proj_one', 'PM', 'pm'), ('pconv_two', 'proj_two', 'PM', 'pm')",
            r#"insert into approvals (id, workstream_id, run_id, action, scope, requested_at) values
                 ('apv_tool', 'ws_one', 'run_one', 'tool', '{"rule": "bash:git push"}', now() - interval '3 hours'),
                 ('apv_chat', null, 'pturn_one', 'tool', '{"chat": {"surface": "planning", "id": "pconv_two", "projectId": "proj_two"}}', now() - interval '6 hours'),
                 ('apv_away', 'ws_away', null, 'tool', '{}', now() - interval '9 hours')"#,
            r#"insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason, created_at) values
                 ('paction_new', 'pconv_two', 'pturn_x', 'k1', '{"kind": "create_task", "title": "Dark mode", "objective": "Dim it", "status": "backlog", "designDecision": "not_required", "designReason": "It is small"}', 'Users ask for it', now() - interval '5 hours')"#,
            "insert into configuration_requests (id, project_id, conversation_id, request_key, name, purpose, created_at) values ('creq_key', 'proj_one', 'pconv_one', 'k1', 'MAPS_KEY', 'the map', now() - interval '4 hours')",
            "insert into design_reviews (id, project_id, project_task_id, title, brief, mode) values ('drev_menu', 'proj_two', 'ptask_design', 'Menu', 'A menu', 'annotated-spec')",
            "insert into design_versions (id, review_id, stage, version, artifact, mode, harness, harness_reason, created_at) values ('dver_1', 'drev_menu', 'brief', 1, '{}', 'annotated-spec', 'claude', 'default', now() - interval '2 hours')",
        ],
    )
    .await;
    let asked = json!({ "approvalId": "apv_tool", "runId": "run_one", "action": "tool", "title": "Run git push", "detail": "git push origin", "severity": "normal", "scope": { "rule": "bash:git push" } });
    record(db, "ws_one", &[("approval.requested", asked)], "worker").await;
    record(db, "ws_two", &[("run.queued", json!({ "runId": "run_two", "taskId": "task_two", "adapter": "scripted", "model": "" })), ("run.failed", json!({ "runId": "run_two", "error": "boom" }))], "worker").await;
    execute(db, "update attention_items set created_at = now() - interval '1 hour' where dedupe_key = 'run-failed:run_two'").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_waits_is_listed_across_projects_with_the_oldest_first() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    waits(&db).await;

    let items = pending(&server, "").await;
    assert_eq!(each(&items, "id"), ["approval:apv_chat", "action:paction_new", "setting:creq_key", "approval:apv_tool", "design:drev_menu:g1", "run-failed:run_two"]);
    assert_eq!(each(&items, "kind"), ["approval", "proposal", "setting", "approval", "design", "failure"]);
    assert_eq!(each(&items, "projectName"), ["Two", "Two", "One", "One", "Two", "Two"]);
    assert_eq!(each(&items, "title"), ["Approval needed", "Create the ticket \"Dark mode\"", "Enter MAPS_KEY", "Run git push", "Approve the brief", "Run failed"]);
    let hours: Vec<i64> = items.iter().map(|item| item["ageSeconds"].as_i64().unwrap() / 3600).collect();
    assert_eq!(hours, [6, 5, 4, 3, 2, 1]);
    let offers: Vec<&Value> = items.iter().map(|item| &item["actions"]).collect();
    assert_eq!(offers, [&json!(["approve", "deny"]), &json!(["apply", "dismiss"]), &json!(["set_value"]), &json!(["approve", "always_allow", "deny"]), &json!(["approve", "request_changes"]), &json!(["retry", "view_log"])]);
    let tool = &items[3];
    assert_eq!((&tool["subject"], &tool["detail"], &tool["links"]["ticketIdentifier"]), (&json!("Add search"), &json!("git push origin"), &json!("ONE-1")));
    assert_eq!(tool["links"]["chat"], json!({ "surface": "workstream", "id": "ws_one" }));
    assert_eq!(items[0]["links"]["chat"], json!({ "surface": "planning", "id": "pconv_two" }));

    assert_eq!(each(&pending(&server, "?projectId=proj_one").await, "id"), ["setting:creq_key", "approval:apv_tool"]);
    execute(&db, "update approvals set requested_at = (select created_at from configuration_requests) where id = 'apv_tool'").await;
    let tied = pending(&server, "?projectId=proj_one").await;
    assert_eq!(each(&tied, "id"), ["approval:apv_tool", "setting:creq_key"], "what waits equally long is ordered by id");
    assert_eq!(pending(&server, "?projectId=proj_one").await.iter().map(|item| &item["id"]).collect::<Vec<_>>(), tied.iter().map(|item| &item["id"]).collect::<Vec<_>>());

    record(&db, "ws_two", &[("run.progress", json!({ "runId": "run_two", "message": "Halfway", "step": 1, "total": 2 }))], "worker").await;
    let failure = pending(&server, "?projectId=proj_two").await.pop().unwrap();
    assert_eq!((failure["id"].as_str(), failure["ageSeconds"].as_i64().unwrap() / 3600), (Some("run-failed:run_two"), 1), "what goes on waiting keeps its age");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_carries_what_its_page_decides_on() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    waits(&db).await;

    let items = pending(&server, "").await;
    let of = |id: &str| items.iter().find(|item| item["id"] == id).unwrap();
    assert_eq!(of("approval:apv_tool")["approval"], json!({ "action": "tool", "scope": { "rule": "bash:git push" } }));
    let proposal = &of("action:paction_new")["proposal"];
    assert_eq!((&proposal["kind"], &proposal["title"], &proposal["objective"]), (&json!("create_task"), &json!("Dark mode"), &json!("Dim it")), "{proposal}");
    let setting = &of("setting:creq_key")["setting"];
    assert_eq!((&setting["key"], &setting["secret"], &setting["requestedScope"], &setting["status"]), (&json!("k1"), &json!(true), &json!("project"), &json!("pending")), "{setting}");
    for item in &items {
        let given = ["approval", "proposal", "setting"].iter().filter(|field| !item[**field].is_null()).count();
        assert_eq!(given, usize::from(!matches!(item["kind"].as_str(), Some("design" | "failure"))), "{item}");
    }

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_history_names_the_approach_the_user_chose() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    waits(&db).await;
    let way = |title: &str| json!({ "title": title, "changes": "", "manualSteps": [], "repositories": [], "size": "small", "risk": "", "violates": [] });
    let discovery = json!({ "status": "options_proposed", "summary": "Two ways.", "risks": [], "inspected": [], "couldNotInspect": [], "asked": [], "packages": [], "bug": false, "constraints": [], "updatedAt": "2026-01-01T00:00:00.000Z", "options": [way("Migrate"), way("Script")] });
    sqlx::query("update project_tasks set discovery = $1 where id = 'ptask_one'").bind(&discovery).execute(&db).await.unwrap();
    let scope = json!({ "projectTaskId": "ptask_one", "options": [{ "number": 1, "title": "Migrate" }, { "number": 2, "title": "Script" }] });
    sqlx::query("update approvals set action = 'discovery_choice', scope = $1 where id = 'apv_tool'").bind(&scope).execute(&db).await.unwrap();

    let (status, answer) = command(&server, "approval.resolve", json!({ "approvalId": "apv_tool", "decision": "approved", "option": 2 })).await;
    assert_eq!((status, &answer["ok"]), (200, &json!(true)), "{answer}");
    let items = handled(&server, "").await["items"].clone();
    assert_eq!((&items[0]["id"], &items[0]["kind"], &items[0]["outcome"]), (&json!("approval:apv_tool"), &json!("question"), &json!("Answered: Script")), "{items}");
    let told: Value = sqlx::query_scalar("select payload from events where type = 'approval.resolved'").fetch_one(&db).await.unwrap();
    assert_eq!((&told["option"], &told["answer"]), (&json!(2), &json!("Script")), "{told}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_decides_moves_to_the_history() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    waits(&db).await;
    assert_eq!(handled(&server, "").await, json!({ "items": [], "nextCursor": null }));

    let (status, answer) = command(&server, "approval.resolve", json!({ "approvalId": "apv_tool", "decision": "denied", "note": "Not to main" })).await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = server.call("POST", "/api/planning/conversations/pconv_two/actions/paction_new", Some(&json!({ "decision": "dismiss" }))).await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = command(&server, "workstream.archive", json!({ "workstreamId": "ws_two" })).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(each(&pending(&server, "").await, "id"), ["approval:apv_chat", "setting:creq_key", "design:drev_menu:g1"]);

    let all = handled(&server, "").await;
    let items = all["items"].as_array().unwrap();
    assert_eq!(each(items, "id"), ["run-failed:run_two", "action:paction_new", "approval:apv_tool"], "newest first");
    assert_eq!(each(items, "decision"), ["archived", "dismissed", "denied"]);
    assert_eq!(each(items, "handledBy"), ["user"; 3]);
    assert_eq!((&items[2]["title"], &items[2]["note"], &items[2]["links"]["workstreamId"]), (&json!("Run git push"), &json!("Not to main"), &json!("ws_one")));
    assert_eq!(all["nextCursor"], Value::Null);

    let first = handled(&server, "?limit=2").await;
    assert_eq!(first["items"].as_array().unwrap()[..], items[..2]);
    let cursor = first["nextCursor"].as_str().unwrap();
    let last = handled(&server, &format!("?limit=2&before={cursor}")).await;
    assert_eq!((last["items"].as_array().unwrap().as_slice(), &last["nextCursor"]), (&items[2..], &Value::Null));
    assert_eq!(handled(&server, "?projectId=proj_one").await["items"].as_array().unwrap()[..], items[2..]);
    assert_eq!(server.call("GET", "/api/pending/handled?before=soon", None).await.0, 400);
    assert_eq!(server.call("GET", "/api/pending/handled?limit=0", None).await.0, 400);

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_project_manager_decides_itself_is_not_the_users() {
    let Some(stage) = stage().await else { return };
    let ticket = |title: &str| json!({ "kind": "create_task", "title": title, "objective": "Do it", "status": "backlog", "designDecision": "not_required", "designReason": "It is small" });
    let made = act(&stage.server, "own", ticket("By itself")).await;
    assert_eq!(made["result"]["status"], "applied", "{made}");
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new());
    assert_eq!(handled(&stage.server, "").await["items"], json!([]));

    execute(&stage.db, "update projects set configuration = jsonb_set(configuration, '{planning,autonomy}', '\"review\"') where id = 'proj_del'").await;
    let asked = act_as(&stage.server, PM_TOKEN, "asked", ticket("With approval")).await;
    let id = asked["result"]["actionId"].as_str().unwrap_or_else(|| panic!("{asked}"));
    assert_eq!(each(&pending(&stage.server, "").await, "title"), ["Create the ticket \"With approval\""]);
    let (status, answer) = stage.server.call("POST", &format!("/api/planning/conversations/pconv_del/actions/{id}"), Some(&json!({ "decision": "apply" }))).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new());
    let history = handled(&stage.server, "").await;
    let items = history["items"].as_array().unwrap();
    assert_eq!((each(items, "title"), each(items, "outcome")), (vec!["Create the ticket \"With approval\""], vec!["Ticket saved"]));
    let deciders: Vec<Option<String>> = sqlx::query_scalar("select decided_by from planning_actions order by created_at").fetch_all(&stage.db).await.unwrap();
    assert_eq!(deciders, [Some("planning:pconv_del".into()), Some("local-user".into())]);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_the_review_leaves_to_a_person_waits_until_they_send_it_back() {
    let Some((mut stage, _stub)) = reviewed().await else { return };
    let (workstream, review) = ticket_to_review(&mut stage, "ptask_b").await;
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new(), "a change in review waits on nobody");
    verdict(&mut stage, &review, "approve", "Sessions end after an hour now.").await;
    reported(&stage, "needs_person").await;

    let items = pending(&stage.server, "").await;
    assert_eq!((each(&items, "kind"), each(&items, "title")), (vec!["review"], vec!["Review Fix the login"]), "{items:?}");
    let item = &items[0];
    assert_eq!((&item["actions"], &item["review"]["stage"]), (&json!(["request_changes"]), &json!("needs_person")), "{item}");
    assert!(item["detail"].as_str().unwrap().contains("Sessions end after an hour now."), "{item}");
    let links = &item["links"];
    assert_eq!((&links["workstreamId"], &links["ticketId"], &links["changeNumber"]), (&json!(workstream), &json!("ptask_b"), &json!(13)), "{item}");
    let delegation: String = sqlx::query_scalar("select id from delegations").fetch_one(&stage.db).await.unwrap();
    assert_eq!(links["delegationId"], delegation.as_str());

    let (status, answer) = command(&stage.server, "workstream.message", json!({ "workstreamId": workstream, "text": "Make it half an hour." })).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new());
    let history = handled(&stage.server, "").await;
    assert_eq!((&history["items"][0]["id"], &history["items"][0]["decision"]), (&item["id"], &json!("changes_requested")), "{history}");
    stage.close().await;
}

/// A change that the review agent approved, on a forge where the test can do what people do there.
struct Approved {
    stage: Stage,
    forge: Arc<Forge>,
    workstream: String,
    branch: String,
    item: Value,
}

async fn approved() -> Option<Approved> {
    let forge = Arc::<Forge>::default();
    let (mut stage, _) = reviewed_on(forge.clone()).await?;
    let (workstream, review) = to_review(&mut stage).await;
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new(), "a change in review waits on nobody");
    let branch: String = sqlx::query_scalar("select branch from workstreams where id = $1").bind(&workstream).fetch_one(&stage.db).await.unwrap();
    forge.set(&stage, &branch, "opened");
    verdict(&mut stage, &review, "approve", "The totals are right.").await;
    reported(&stage, "approved").await;
    let item = ready(&stage).await;
    Some(Approved { stage, forge, workstream, branch, item })
}

/// The one thing that waits, which is a change to merge.
async fn ready(stage: &Stage) -> Value {
    let items = pending(&stage.server, "").await;
    assert_eq!(each(&items, "kind"), ["ready_to_merge"], "{items:?}");
    items[0].clone()
}

/// Reads the change from the forge again, as the app does when it is open.
async fn sync(stage: &Stage, workstream: &str) {
    let (status, answer) = stage.server.call("GET", &format!("/api/workstreams/{workstream}/change"), None).await;
    assert_eq!(status, 200, "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_change_waits_until_the_user_merges_it() {
    let Some(Approved { stage, workstream, item, .. }) = approved().await else { return };
    assert_eq!((&item["title"], &item["actions"], &item["review"]["stage"]), (&json!("Merge Fix the cart"), &json!(["merge", "request_changes"]), &json!("approved")), "{item}");
    assert_eq!((&item["links"]["workstreamId"], &item["links"]["changeNumber"]), (&json!(workstream), &json!(12)), "{item}");
    assert_eq!((&item["headMoved"], &item["mergeBlocked"]), (&json!(false), &Value::Null), "{item}");

    let (status, answer) = command(&stage.server, "workstream.integrate", json!({ "workstreamId": workstream })).await;
    assert_eq!((status, &answer["ok"]), (200, &json!(true)), "{answer}");
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new());
    let history = handled(&stage.server, "").await;
    let merged = &history["items"][0];
    assert_eq!((&merged["id"], &merged["kind"]), (&item["id"], &json!("ready_to_merge")), "{history}");
    assert_eq!((&merged["decision"], &merged["outcome"], &merged["handledBy"]), (&json!("merged"), &json!("Merged"), &json!("user")), "{history}");
    assert_eq!(history["items"].as_array().unwrap().len(), 1, "{history}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_merged_or_closed_on_the_forge_waits_no_longer_and_is_nobodys() {
    for state in ["merged", "closed"] {
        let Some(Approved { stage, forge, workstream, branch, .. }) = approved().await else { return };
        forge.set(&stage, &branch, state);
        sync(&stage, &workstream).await;
        assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new(), "{state}");
        assert_eq!(handled(&stage.server, "").await["items"], json!([]), "{state}");
        let ended: (Option<String>, Option<String>) = sqlx::query_as("select resolved_by, resolved_with from review_handoffs").fetch_one(&stage.db).await.unwrap();
        assert_eq!(ended, (Some("system".into()), Some(state.into())));
        stage.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_push_takes_an_approved_change_off_the_list_until_it_is_approved_again() {
    let Some(Approved { mut stage, workstream, item, .. }) = approved().await else { return };
    let (status, answer) = command(&stage.server, "workstream.message", json!({ "workstreamId": workstream, "text": "Round the totals." })).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new());
    let history = handled(&stage.server, "").await;
    assert_eq!((&history["items"][0]["id"], &history["items"][0]["decision"]), (&item["id"], &json!("changes_requested")), "{history}");

    let run = run_lease(&mut stage).await;
    engineer(&mut stage, &run).await;
    let review = review_lease(&mut stage).await;
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new(), "the new push is in review");
    verdict(&mut stage, &review, "approve", "The totals are round.").await;
    wait_for(&stage.db, "select count(*) = 2 from review_handoffs where stage = 'approved'").await;
    let again = ready(&stage).await;
    assert_ne!(again["id"], item["id"]);
    assert_eq!(again["review"]["summary"], "Review approved: The totals are round.", "{again}");
    assert_eq!((&again["headMoved"], &again["actions"]), (&json!(false), &json!(["merge", "request_changes"])), "the reading from before this round does not count: {again}");
    stage.close().await;
}

/// Adds a commit to the branch in this repository, as someone does outside Autopilot.
fn push_past(repo: &Path, branch: &str) -> String {
    let branch = format!("refs/heads/{branch}");
    let made = git(repo, &["commit-tree", &format!("{branch}^{{tree}}"), "-p", &branch, "-m", "One more thing"]);
    git(repo, &["update-ref", &branch, &made]);
    made
}

/// The refusal of the command that merges the change.
async fn refused(stage: &Stage, workstream: &str) -> String {
    let (_, answer) = command(&stage.server, "workstream.integrate", json!({ "workstreamId": workstream })).await;
    assert_eq!(answer["ok"], json!(false), "{answer}");
    answer["error"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_change_with_a_newer_commit_is_stale_and_is_not_merged() {
    let Some(Approved { stage, workstream, branch, item, .. }) = approved().await else { return };
    let source = stage.database.data_dir().join("source");
    let main = git(&source, &["rev-parse", "main"]);
    let mut stream = listen(&stage.server).await;
    let newer = push_past(&source, &branch);
    sync(&stage, &workstream).await;
    hears(&mut stream, &json!({ "kind": "pending", "projectId": "proj_del" })).await;

    let stale = ready(&stage).await;
    assert_eq!((&stale["id"], &stale["headMoved"], &stale["actions"]), (&item["id"], &json!(true), &json!(["approve", "request_changes"])), "{stale}");
    assert_eq!(stale["mergeBlocked"], "The change has commits that the review did not read.", "{stale}");
    let why = refused(&stage, &workstream).await;
    assert!(why.contains(&newer) && why.contains(item["review"]["reviewedHead"].as_str().unwrap()), "{why}");
    assert_eq!(git(&source, &["rev-parse", "main"]), main, "nothing was merged");
    assert_eq!(handled(&stage.server, "").await["items"], json!([]));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn merging_finds_the_commits_nobody_reviewed_itself() {
    let Some(Approved { stage, workstream, branch, .. }) = approved().await else { return };
    let data_dir = stage.database.data_dir();
    let (source, mirror) = (data_dir.join("source"), data_dir.join("repos/repo_del.git"));
    let pushed = pushed_head(&stage, &branch);
    let unpushed = push_past(&mirror, &branch);
    let why = refused(&stage, &workstream).await;
    assert!(why.contains(&unpushed), "{why}");
    assert_eq!(pushed_head(&stage, &branch), pushed, "what Autopilot has beyond the review is not pushed either");
    assert_eq!(ready(&stage).await["headMoved"], false);

    git(&mirror, &["update-ref", &format!("refs/heads/{branch}"), &pushed]);
    let newer = push_past(&source, &branch);
    let why = refused(&stage, &workstream).await;
    assert!(why.contains(&newer), "{why}");
    assert_eq!(ready(&stage).await["headMoved"], true, "the refused merge told that the head moved");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_that_names_no_commit_is_not_merged() {
    let Some(Approved { stage, workstream, .. }) = approved().await else { return };
    execute(&stage.db, "update review_handoffs set reviewed_head = null").await;
    let item = ready(&stage).await;
    assert_eq!((&item["headMoved"], &item["actions"]), (&json!(false), &json!(["approve", "request_changes"])), "{item}");
    let why = refused(&stage, &workstream).await;
    assert!(why.starts_with(item["mergeBlocked"].as_str().unwrap()), "{why}");
    stage.close().await;
}

/// The failure of delegated work: whether it is in the feed, and whether the workstream's view leaves it to the project manager.
async fn failure(stage: &Stage, workstream: &str) -> (bool, bool) {
    let items = pending(&stage.server, "").await;
    let (_, view) = stage.server.call("GET", &format!("/api/workstreams/{workstream}"), None).await;
    let attentions = view["attentions"].as_array().unwrap();
    assert_eq!(each(attentions, "kind"), ["failure"], "the workstream itself always says that it failed: {view}");
    (items.iter().any(|item| item["links"]["workstreamId"] == workstream && item["kind"] == "failure"), attentions[0]["withProjectManager"] == true)
}

const HELD: (bool, bool) = (false, true);
const SHOWN: (bool, bool) = (true, false);

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_waits_for_the_user_once_the_project_manager_leaves_it() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, _) = stage.end_ticket("ptask_a", "failed").await;
    assert_eq!(failure(&stage, &workstream).await, HELD, "its report is not read yet");
    free(&stage.db).await;
    let turn = next_turn(&mut stage.worker).await;
    assert_eq!(failure(&stage, &workstream).await, HELD, "the project manager is on it");

    let mut stream = listen(&stage.server).await;
    end_turn(&mut stage.worker, &turn, "completed", "This one is for the user.").await;
    let mut announced = false;
    hears_where(&mut stream, "the pending hint and the workstream's new view", |message| {
        announced |= message["kind"] == "pending" && message["projectId"] == "proj_del";
        let view = &message["workstream"];
        announced && view["id"] == workstream.as_str() && view["attentions"][0]["withProjectManager"].is_null()
    })
    .await;
    assert_eq!(failure(&stage, &workstream).await, SHOWN);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_the_project_manager_resolves_never_waits_for_the_user() {
    let Some(mut stage) = stage().await else { return };
    let (retried, _) = stage.end_ticket("ptask_a", "failed").await;
    let (closed, _) = stage.end_ticket("ptask_b", "failed").await;
    free(&stage.db).await;
    let turn = next_turn(&mut stage.worker).await;
    let token = turn["tools"]["token"].as_str().unwrap();
    for (key, kind, workstream) in [("retry", "retry_workstream", &retried), ("close", "archive_workstream", &closed)] {
        let answer = act_as(&stage.server, token, key, json!({ "kind": kind, "workstreamId": workstream })).await;
        assert_eq!(answer["result"]["status"], "applied", "{answer}");
        assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new(), "{kind}");
    }
    end_turn(&mut stage.worker, &turn, "completed", "Both are settled.").await;
    wait_for(&stage.db, "select not exists (select 1 from agent_reports where handled_at is null)").await;
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new());
    assert_eq!(handled(&stage.server, "").await["items"], json!([]), "and it is not in the user's history");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_waits_for_the_user_when_the_project_manager_cannot_be_woken() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, _) = stage.end_ticket("ptask_a", "failed").await;
    free(&stage.db).await;
    for failures in 1..=3 {
        assert_eq!(failure(&stage, &workstream).await, HELD, "before failure {failures}");
        let turn = next_turn(&mut stage.worker).await;
        end_turn(&mut stage.worker, &turn, "failed", "").await;
        wait_for(&stage.db, &format!("select exists (select 1 from chat_wakes where failures = {failures})")).await;
        if failures < 3 {
            execute(&stage.db, "update chat_wakes set next_at = now()").await;
        }
    }
    assert_eq!(failure(&stage, &workstream).await, SHOWN);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_waits_for_the_user_while_a_stopped_turn_holds_its_report() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, _) = stage.end_ticket("ptask_a", "failed").await;
    free(&stage.db).await;
    next_turn(&mut stage.worker).await;
    let chat = json!({ "surface": "planning", "id": "pconv_del" });
    let (status, answer) = command(&stage.server, "chat.stop", json!({ "ref": chat })).await;
    assert_eq!(status, 200, "{answer}");
    wait_for(&stage.db, "select exists (select 1 from chat_turns where status = 'cancelled')").await;
    assert_eq!(failure(&stage, &workstream).await, SHOWN, "nothing wakes the project manager for it again");

    let (status, answer) = command(&stage.server, "chat.send", json!({ "ref": chat, "text": "Look at it again.", "requestKey": "again" })).await;
    assert_eq!(status, 200, "{answer}");
    next_turn(&mut stage.worker).await;
    assert_eq!(failure(&stage, &workstream).await, HELD);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_without_a_project_manager_waits_for_the_user_at_once() {
    let Some(mut stage) = stage().await else { return };
    execute(&stage.db, "insert into planning_conversations (id, project_id, title, kind) values ('pconv_mcp', 'proj_del', 'Client', 'mcp')").await;
    for (ticket, whose) in [
        ("ptask_a", "delete from delegations"),
        ("ptask_b", "update delegations set asker_kind = 'workstream', asker_id = 'ws_asker', asker_surface = null, asker_chat_id = null"),
        ("ptask_c", "update delegations set asker_kind = 'client', asker_id = 'client_one', asker_chat_id = 'pconv_mcp'"),
        ("ptask_d", "update delegations set asker_kind = 'client', asker_id = 'client_one', asker_chat_id = 'pconv_del'"),
    ] {
        let (workstream, run) = delegate(&stage.server, &stage.db, ticket).await;
        execute(&stage.db, &format!("{whose} where ticket_id = '{ticket}'")).await;
        stage.end_run(&run, "failed").await;
        assert_eq!(failure(&stage, &workstream).await, SHOWN, "{whose}");
    }
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_waits_for_the_user_at_once_where_the_project_manager_only_proposes() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, _) = stage.end_ticket("ptask_a", "failed").await;
    assert_eq!(failure(&stage, &workstream).await, HELD);
    let mut stream = listen(&stage.server).await;
    for (autonomy, expected) in [("review", SHOWN), ("delegate", HELD), ("board", SHOWN)] {
        execute(&stage.db, &format!("update projects set configuration = jsonb_set(configuration, '{{planning,autonomy}}', '\"{autonomy}\"') where id = 'proj_del'")).await;
        hears(&mut stream, &json!({ "kind": "pending", "projectId": "proj_del" })).await;
        assert_eq!(failure(&stage, &workstream).await, expected, "{autonomy}");
    }
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_that_starts_again_takes_an_approved_change_off_the_list() {
    let Some(Approved { stage, workstream, .. }) = approved().await else { return };
    let turn = json!({ "agent": "autopilot.review/agent", "projectId": "proj_del", "title": "Review", "objective": "Look again", "adapter": "scripted", "workstreamId": workstream });
    queue_review(&stage.db, &turn, &workstream, 3).await.unwrap();
    assert_eq!(pending(&stage.server, "").await, Vec::<Value>::new());
    assert_eq!(handled(&stage.server, "").await["items"], json!([]));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_says_what_its_manager_is_doing_and_work_says_whose_it_is() {
    let Some(stage) = stage().await else { return };
    let activity = async || stage.server.call("GET", "/api/projects/proj_del", None).await.1["project"]["activity"].clone();
    let working = activity().await;
    assert_eq!((&working["state"], &working["conversationId"]), (&json!("working"), &json!("pconv_del")), "{working}");
    let (first, _) = delegate(&stage.server, &stage.db, "ptask_a").await;
    delegate(&stage.server, &stage.db, "ptask_b").await;
    free(&stage.db).await;
    let delegating = activity().await;
    assert_eq!((&delegating["state"], &delegating["text"]), (&json!("delegating"), &json!("Fix the login + 1 more")), "{delegating}");
    let (_, view) = stage.server.call("GET", &format!("/api/workstreams/{first}"), None).await;
    let parent = &view["parent"];
    assert_eq!((&parent["kind"], &parent["id"], &parent["title"]), (&json!("chat"), &json!("pconv_del"), &json!("Project manager")), "{view}");
    assert_eq!(parent["chat"], json!({ "surface": "planning", "id": "pconv_del" }));

    execute(&stage.db, "update delegations set ended_at = now()").await;
    execute(&stage.db, "insert into configuration_requests (id, project_id, conversation_id, request_key, name) values ('creq_key', 'proj_del', 'pconv_del', 'k1', 'MAPS_KEY')").await;
    let waiting = activity().await;
    assert_eq!((&waiting["state"], &waiting["text"]), (&json!("waiting"), &json!("Waiting for you: Enter MAPS_KEY")), "{waiting}");
    execute(&stage.db, "delete from configuration_requests").await;
    assert_eq!(activity().await, Value::Null);
    execute(&stage.db, "insert into project_initiatives (id, project_id, title) values ('init_cart', 'proj_del', 'Checkout')").await;
    assert_eq!(activity().await["state"], "tracking");
    stage.close().await;
}

/// The stream of what changes, from now on.
async fn listen(server: &Server) -> reqwest::Response {
    let mut stream = server.http.get(format!("{}/api/stream", server.base)).bearer_auth(TOKEN).send().await.unwrap();
    let mut read = String::new();
    while !read.contains("\"kind\":\"snapshot\"") {
        read.push_str(&String::from_utf8_lossy(&stream.chunk().await.unwrap().unwrap()));
    }
    stream
}

async fn hears(stream: &mut reqwest::Response, wanted: &Value) {
    hears_where(stream, &wanted.to_string(), |message| message == wanted).await;
}

/// Reads the stream until it has carried this message.
async fn hears_where(stream: &mut reqwest::Response, wanted: &str, mut is_it: impl FnMut(&Value) -> bool) {
    let mut read = String::new();
    let heard = tokio::time::timeout(Duration::from_secs(20), async {
        while let Ok(Some(chunk)) = stream.chunk().await {
            read.push_str(&String::from_utf8_lossy(&chunk));
            let found = read.lines().filter_map(|line| line.strip_prefix("data: ")).filter_map(|data| serde_json::from_str::<Value>(data).ok()).any(|message| is_it(&message));
            if found {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(heard, Ok(true), "{wanted} was not sent: {read}");
}

#[tokio::test(flavor = "multi_thread")]
async fn clients_hear_that_the_list_changed() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    waits(&db).await;
    let mut stream = listen(&server).await;
    command(&server, "approval.resolve", json!({ "approvalId": "apv_tool", "decision": "approved" })).await;
    hears(&mut stream, &json!({ "kind": "pending", "projectId": "proj_one" })).await;
    execute(&db, "insert into configuration_requests (id, project_id, conversation_id, request_key, name) values ('creq_two', 'proj_two', 'pconv_two', 'k2', 'FONT_KEY')").await;
    hears(&mut stream, &json!({ "kind": "pending", "projectId": "proj_two" })).await;
    execute(&db, "insert into project_initiatives (id, project_id, title) values ('init_menu', 'proj_two', 'Menu')").await;
    hears(&mut stream, &json!({ "kind": "activity", "projectId": "proj_two" })).await;
    drop(server);
    db.close().await;
    database.close().await;
}
