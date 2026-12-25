mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::delegation::{command, delegate, finish, stage, told, Stage};
use support::forge::{engineer, reviewed};
use support::git::git;
use support::worker::{accept_events, execute, fence, gets_no_lease, next_lease, refuse_events, refused, wait_for, with, HeldBack};

/// The next lease of a run that works on a ticket; a project manager's turn is not one.
async fn next_run(stage: &mut Stage) -> Value {
    loop {
        let lease = next_lease(&mut stage.worker).await;
        if lease["purpose"] != "planning" {
            return lease;
        }
    }
}

/// A delegated ticket whose first run is leased.
async fn working(stage: &mut Stage) -> (String, Value) {
    let (workstream, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = stage.lease_of(&run).await;
    (workstream, lease)
}

async fn send(stage: &Stage, kind: &str, payload: Value) -> Value {
    let (status, answer) = command(&stage.server, kind, payload).await;
    assert_eq!(status, 200, "{answer}");
    answer["result"].clone()
}

async fn say(stage: &Stage, workstream: &str, text: &str) -> Value {
    send(stage, "workstream.message", json!({ "workstreamId": workstream, "text": text })).await
}

async fn message_run(stage: &Stage, lease: &Value, text: &str) {
    send(stage, "run.message", json!({ "runId": lease["runId"], "text": text })).await;
}

fn objective(lease: &Value) -> &str {
    lease["task"]["objective"].as_str().unwrap()
}

async fn count(db: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}

async fn ended(db: &PgPool, lease: &Value, how: &str) {
    wait_for(db, &format!("select status = '{how}' from runs where id = '{}'", lease["runId"].as_str().unwrap())).await;
}

/// Which runs were given a message, and how often the conversation has it.
async fn given(db: &PgPool, text: &str) -> (i64, i64) {
    sqlx::query_as("select (select count(*) from tasks where objective like '%' || $1 || '%'), (select count(*) from events where type = 'user.message' and payload->>'text' = $1)")
        .bind(text)
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_queued_during_a_run_starts_the_next_one_after_the_server_was_killed_in_between() {
    let Some(mut stage) = stage().await else { return };
    let (_, lease) = working(&mut stage).await;
    message_run(&stage, &lease, "Round the totals").await;
    let held = HeldBack::events(&stage.db, "run.queued").await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    let mut stage = stage.killed_at(held).await;

    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    assert_eq!(given(&stage.db, "Round the totals").await, (1, 1));
    finish(&mut stage.worker, &next, "completed", None).await;
    ended(&stage.db, &next, "completed").await;
    gets_no_lease(&mut stage.worker).await;
    assert_eq!(count(&stage.db, "select count(*) from runs").await, 2, "the message started one run");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_queued_during_a_run_starts_the_next_one_after_the_database_refused_it() {
    let Some(mut stage) = stage().await else { return };
    let (_, lease) = working(&mut stage).await;
    message_run(&stage, &lease, "Round the totals").await;
    refuse_events(&stage.db, "run.queued").await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    refused(&stage.db, 1).await;
    ended(&stage.db, &lease, "completed").await;
    accept_events(&stage.db).await;

    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    assert_eq!(given(&stage.db, "Round the totals").await, (1, 1));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_arrives_just_after_its_run_ended_starts_the_next_one() {
    let Some(mut stage) = stage().await else { return };
    let (_, lease) = working(&mut stage).await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    ended(&stage.db, &lease, "completed").await;
    message_run(&stage, &lease, "Round the totals").await;

    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    assert_eq!(given(&stage.db, "Round the totals").await, (1, 1));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_messages_at_once_start_one_run_after_the_other() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    ended(&stage.db, &lease, "completed").await;

    let held = HeldBack::events(&stage.db, "user.message").await;
    let (first, second, ()) = tokio::join!(say(&stage, &workstream, "Round the totals"), say(&stage, &workstream, "Add the tax"), async {
        held.reached(&stage.db).await;
        wait_for(&stage.db, "select count(*) >= 2 from pg_stat_activity where wait_event_type = 'Lock' and wait_event = 'advisory' and datname = current_database()").await;
        held.release(&stage.db).await;
    });
    let queued = [&first, &second].iter().filter(|answer| answer["queued"] == true).count();
    assert_eq!(queued, 1, "{first} {second}");
    let busy = count(&stage.db, "select count(*) from runs where status not in ('completed','failed','cancelled')").await;
    assert_eq!(busy, 1, "one run works on the branch at a time");

    let next = next_run(&mut stage).await;
    finish(&mut stage.worker, &next, "completed", None).await;
    let last = next_run(&mut stage).await;
    let said = format!("{}\n{}", objective(&next), objective(&last));
    assert!(said.contains("Round the totals") && said.contains("Add the tax"), "{said}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_to_a_run_that_waits_to_be_resumed_starts_no_second_run() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    execute(&stage.db, "with lost as (update leases set status = 'expired') update runs set status = 'recovering'").await;
    say(&stage, &workstream, "Round the totals").await;
    assert_eq!(count(&stage.db, "select count(*) from runs").await, 1);
    let resumed = next_run(&mut stage).await;
    assert_eq!(resumed["runId"], lease["runId"]);
    finish(&mut stage.worker, &resumed, "completed", None).await;
    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_interrupts_a_run_survives_the_server_being_killed_before_the_next_run() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    steer(&stage, &workstream, "Round the totals").await;
    let held = HeldBack::events(&stage.db, "run.queued").await;
    finish(&mut stage.worker, &lease, "cancelled", None).await;
    let mut stage = stage.killed_at(held).await;

    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    assert_eq!(given(&stage.db, "Round the totals").await, (1, 1));
    assert_eq!(told(&stage.db).await, Vec::<Value>::new(), "the work goes on, so nothing is reported");
    let archived = count(&stage.db, "select count(*) from workstreams where archived").await;
    assert_eq!(archived, 0, "its work goes on");
    finish(&mut stage.worker, &next, "completed", None).await;
    wait_for(&stage.db, "select exists (select 1 from agent_reports)").await;
    let reports: Vec<(i32, String)> = sqlx::query_as("select episode, outcome from agent_reports").fetch_all(&stage.db).await.unwrap();
    assert_eq!(reports, [(1, "done".to_string())]);
    stage.close().await;
}

async fn steer(stage: &Stage, workstream: &str, text: &str) {
    send(stage, "workstream.message", json!({ "workstreamId": workstream, "text": text, "interrupt": true })).await;
}

async fn cancellations(db: &PgPool) -> Vec<String> {
    sqlx::query_scalar("select payload->>'reason' from events where type = 'run.cancelled' order by seq").fetch_all(db).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_run_waits_until_the_work_of_the_one_it_interrupted_is_kept() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    message_run(&stage, &lease, "Round the totals").await;
    steer(&stage, &workstream, "Add the tax").await;
    gets_no_lease(&mut stage.worker).await;
    let mut stage = stage.restart().await;
    gets_no_lease(&mut stage.worker).await;
    assert_eq!(count(&stage.db, "select count(*) from runs").await, 1, "the stopped run's work is not kept yet");

    finish(&mut stage.worker, &lease, "cancelled", None).await;
    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    assert_eq!(count(&stage.db, "select count(*) from runs").await, 2);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_run_is_ended_after_the_server_was_killed_while_it_ended() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    steer(&stage, &workstream, "Add the tax").await;
    let held = HeldBack::events(&stage.db, "run.cancelled").await;
    finish(&mut stage.worker, &lease, "cancelled", None).await;
    let mut stage = stage.killed_at(held).await;

    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Add the tax"), "{next}");
    assert_eq!(cancellations(&stage.db).await, ["interrupted for steering"]);
    assert_eq!(count(&stage.db, "select count(*) from run_steering_interrupts").await, 0);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_is_not_retried_beside_the_one_a_message_started() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    finish(&mut stage.worker, &lease, "failed", Some("The harness crashed")).await;
    ended(&stage.db, &lease, "failed").await;
    say(&stage, &workstream, "Round the totals").await;
    next_run(&mut stage).await;
    let (_, answer) = command(&stage.server, "task.retry", json!({ "runId": lease["runId"] })).await;
    assert_eq!(answer["ok"], false, "{answer}");
    assert_eq!(count(&stage.db, "select count(*) from runs").await, 2);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_holds_the_messages_that_wait_until_someone_writes_again() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    message_run(&stage, &lease, "Round the totals").await;
    send(&stage, "run.cancel", json!({ "runId": lease["runId"] })).await;
    finish(&mut stage.worker, &lease, "cancelled", None).await;
    let mut stage = stage.restart().await;
    gets_no_lease(&mut stage.worker).await;
    assert_eq!(count(&stage.db, "select count(*) from runs").await, 1);

    say(&stage, &workstream, "Add the tax").await;
    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals") && objective(&next).contains("Add the tax"), "{next}");
    assert_eq!(count(&stage.db, "select count(*) from runs").await, 2);
    stage.close().await;
}

/// The workflow sends the change to no review agent, so the run's ending opens the pull request itself.
async fn unreviewed() -> Option<(Stage, support::http_stub::Stub)> {
    let (stage, stub) = reviewed().await?;
    execute(
        &stage.db,
        "update projects set configuration = jsonb_set(configuration, '{workflow,links}',
           (select coalesce(jsonb_agg(link), '[]'::jsonb) from jsonb_array_elements(configuration#>'{workflow,links}') link where link->>'to' <> 'review' and link->>'from' <> 'review'))",
    )
    .await;
    Some((stage, stub))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_runs_pull_request_is_opened_after_the_server_was_killed_in_between() {
    let Some((mut stage, _stub)) = unreviewed().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    let held = HeldBack::events(&stage.db, "change.opened").await;
    engineer(&mut stage, &lease).await;
    let stage = stage.killed_at(held).await;

    wait_for(&stage.db, &format!("select pr_url is not null from workstreams where id = '{workstream}'")).await;
    let changes: Vec<String> = sqlx::query_scalar("select type from events where type like 'change.%' order by seq").fetch_all(&stage.db).await.unwrap();
    assert_eq!(changes, ["change.opened"]);
    assert_eq!(count(&stage.db, "select count(*) from events where type = 'run.completed'").await, 1);
    stage.close().await;
}

/// Discovery of `ptask_b` waits for an investigation whose run is leased.
async fn investigating(stage: &mut Stage) -> Value {
    for statement in [
        "insert into workstreams (id, project_id, title, objective, branch, base_branch, repo_ready, kind) values ('ws_inv', 'proj_del', 'Discovery: Fix the login', 'Is staging up?', '', 'main', true, 'investigation')",
        "insert into tasks (id, workstream_id, title, objective) values ('task_inv', 'ws_inv', 'Discovery: Fix the login', 'Is staging up?')",
        "update project_tasks set status = 'in_progress', discovery = '{\"status\":\"discovering\",\"workstreamId\":\"ws_inv\",\"updatedAt\":\"2026-12-14T09:00:00.000Z\"}'::jsonb where id = 'ptask_b'",
        "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_inv', 'task_inv', 'ws_inv', 'scripted', 'queued')",
        "select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')",
    ] {
        execute(&stage.db, statement).await;
    }
    let lease = next_run(stage).await;
    assert_eq!(lease["runId"], "run_inv", "{lease}");
    lease
}

async fn discovery_goes_on_once(stage: &Stage) {
    wait_for(&stage.db, "select exists (select 1 from node_turns where project_task_id = 'ptask_b')").await;
    let (turns, status): (i64, String) =
        sqlx::query_as("select (select count(*) from node_turns where project_task_id = 'ptask_b'), discovery->>'status' from project_tasks where id = 'ptask_b'").fetch_one(&stage.db).await.unwrap();
    assert_eq!((turns, status.as_str()), (1, "discovering"));
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_goes_on_after_an_investigation_when_the_server_was_killed_in_between() {
    let Some(mut stage) = stage().await else { return };
    let lease = investigating(&mut stage).await;
    let held = HeldBack::writes(&stage.db, "node_turns", "true").await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    let stage = stage.killed_at(held).await;
    discovery_goes_on_once(&stage).await;
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_goes_on_after_an_investigation_when_the_database_refused_its_turn() {
    let Some(mut stage) = stage().await else { return };
    let lease = investigating(&mut stage).await;
    execute(&stage.db, "create sequence refused").await;
    execute(&stage.db, "create function refuse_turn() returns trigger language plpgsql as $$ begin perform nextval('refused'); raise exception 'the turn is refused'; end $$").await;
    execute(&stage.db, "create trigger refuse_turn before insert on node_turns for each row execute function refuse_turn()").await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    refused(&stage.db, 1).await;
    let settled = autopilot_server::plugins::discovery::settle_stopped(&stage.db, Some("ptask_b"), 0.0).await.unwrap();
    assert_eq!(settled, Vec::<String>::new(), "discovery has not stopped");
    execute(&stage.db, "drop function refuse_turn() cascade").await;
    discovery_goes_on_once(&stage).await;
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_over_the_file_limit_asks_for_approval_after_the_server_was_killed_in_between() {
    use autopilot_contracts::commit_limit::{CommitLimitRefusal, COMMIT_LIMIT_ACTION};
    let Some(mut stage) = stage().await else { return };
    let (_, lease) = working(&mut stage).await;
    let held = HeldBack::events(&stage.db, "approval.requested").await;
    let refusal = CommitLimitRefusal { files: 1060, limit: 1000, largest: vec![("apps/web/".into(), 900)] }.message();
    finish(&mut stage.worker, &lease, "failed", Some(&refusal)).await;
    let stage = stage.killed_at(held).await;

    ended(&stage.db, &lease, "failed").await;
    wait_for(&stage.db, &format!("select exists (select 1 from approvals where action = '{COMMIT_LIMIT_ACTION}')")).await;
    let asked: Vec<(String, i64)> = sqlx::query_as("select status, (select count(*) from attention_items where approval_id = a.id) from approvals a").fetch_all(&stage.db).await.unwrap();
    assert_eq!(asked, [("pending".to_string(), 1)]);
    assert_eq!(count(&stage.db, "select count(*) from events where type = 'run.failed'").await, 1);
    stage.close().await;
}

async fn chat(stage: &Stage, workstream: &str, text: &str) -> Value {
    let answer = send(stage, "chat.send", json!({ "ref": { "surface": "workstream", "id": workstream }, "text": text, "requestKey": format!("key {text}") })).await;
    assert_eq!(answer["queued"], true, "{answer}");
    answer["pendingId"].clone()
}

async fn waiting(db: &PgPool) -> Vec<(String, String, bool)> {
    sqlx::query_as("select text, status, error is not null from chat_pending_messages order by position").fetch_all(db).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_chat_messages_go_on_after_a_turn_that_failed() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    chat(&stage, &workstream, "Round the totals").await;
    finish(&mut stage.worker, &lease, "failed", Some("The harness crashed")).await;
    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    assert_eq!(waiting(&stage.db).await, [("Round the totals".into(), "delivered".into(), false)]);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_chat_messages_wait_after_a_stop_also_across_a_restart() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    chat(&stage, &workstream, "Round the totals").await;
    send(&stage, "chat.stop", json!({ "ref": { "surface": "workstream", "id": workstream } })).await;
    finish(&mut stage.worker, &lease, "cancelled", None).await;
    ended(&stage.db, &lease, "cancelled").await;
    gets_no_lease(&mut stage.worker).await;
    let mut stage = stage.restart().await;
    gets_no_lease(&mut stage.worker).await;
    assert_eq!(waiting(&stage.db).await, [("Round the totals".into(), "pending".into(), false)]);

    send(&stage, "chat.pending.deliver", json!({ "ref": { "surface": "workstream", "id": workstream } })).await;
    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_could_not_be_delivered_stays_visible_and_lets_the_next_one_pass() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    chat(&stage, &workstream, "Round the totals").await;
    execute(&stage.db, "update chat_pending_messages set status = 'failed', error = 'No account'").await;
    chat(&stage, &workstream, "Add the tax").await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Add the tax"), "{next}");
    assert_eq!(waiting(&stage.db).await, [("Round the totals".into(), "failed".into(), true), ("Add the tax".into(), "delivered".into(), false)]);
    let (_, view) = stage.server.call("GET", &format!("/api/chat/workstream/{workstream}"), None).await;
    let pending = &view["pending"];
    assert_eq!((pending[0]["text"].as_str(), pending[0]["status"].as_str(), pending[0]["error"].as_str()), (Some("Round the totals"), Some("failed"), Some("No account")), "{pending}");
    stage.close().await;
}

fn left_in_the_queue(workstream: &str) -> String {
    format!("insert into chat_pending_messages (id, surface, chat_id, request_key, position, text) values ('pmsg_left', 'workstream', '{workstream}', 'left', 1, 'Round the totals')")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_whose_last_turn_failed_goes_on_with_its_queue_after_a_restart() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    finish(&mut stage.worker, &lease, "failed", Some("The harness crashed")).await;
    ended(&stage.db, &lease, "failed").await;
    let mut stage = stage.restart_after(&left_in_the_queue(&workstream)).await;
    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn work_that_a_stop_archived_and_a_message_took_up_again_goes_on_with_its_queue_after_a_restart() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    send(&stage, "run.cancel", json!({ "runId": lease["runId"] })).await;
    finish(&mut stage.worker, &lease, "cancelled", None).await;
    let archived = format!("select archived from workstreams where id = '{workstream}'");
    wait_for(&stage.db, &archived).await;

    let mut stage = stage.restart_after(&left_in_the_queue(&workstream)).await;
    gets_no_lease(&mut stage.worker).await;
    execute(&stage.db, "delete from chat_pending_messages").await;
    say(&stage, &workstream, "Add the tax").await;
    let taken_up = next_run(&mut stage).await;
    finish(&mut stage.worker, &taken_up, "failed", Some("The harness crashed")).await;
    ended(&stage.db, &taken_up, "failed").await;
    assert_eq!(count(&stage.db, "select count(*) from workstreams where archived").await, 1);
    let mut stage = stage.restart_after(&left_in_the_queue(&workstream)).await;
    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_chat_message_starts_one_run_when_the_server_is_killed_while_it_is_delivered() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    chat(&stage, &workstream, "Round the totals").await;
    let held = HeldBack::writes(&stage.db, "chat_pending_messages", "new.status = 'delivered'").await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    let mut stage = stage.killed_at(held).await;

    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    finish(&mut stage.worker, &next, "completed", None).await;
    ended(&stage.db, &next, "completed").await;
    gets_no_lease(&mut stage.worker).await;
    assert_eq!(given(&stage.db, "Round the totals").await, (1, 1));
    assert_eq!(waiting(&stage.db).await, [("Round the totals".into(), "delivered".into(), false)]);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_workstream_is_not_archived_before_its_queued_message_after_the_server_was_killed_in_between() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    execute(&stage.db, &format!("update workstreams set kind = 'investigation' where id = '{workstream}'")).await;
    chat(&stage, &workstream, "Round the totals").await;
    let held = HeldBack::writes(&stage.db, "chat_pending_messages", "new.status = 'delivering'").await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    let mut stage = stage.killed_at(held).await;
    let next = next_run(&mut stage).await;
    assert!(objective(&next).contains("Round the totals"), "{next}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_queued_during_a_run_that_moves_its_work_reaches_the_next_workstream() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, lease) = working(&mut stage).await;
    let data_dir = stage.database.data_dir();
    git(&data_dir, &["clone", "-q", "--bare", "source", "repos/repo_two.git"]);
    let elsewhere = "insert into repos (id, project_id, name, mirror_path, default_branch) select 'repo_two', project_id, 'web', replace(mirror_path, 'repo_del', 'repo_two'), 'main' from repos where id = 'repo_del'";
    execute(&stage.db, elsewhere).await;
    let switch = json!({ "repoId": "repo_two", "repoName": "web", "fromRepoId": "repo_del", "fromRepoName": "app", "reason": "it belongs there", "requestedAt": "2026-12-14T10:00:00.000Z" });
    sqlx::query("update runs set repo_switch = $1").bind(switch).execute(&stage.db).await.unwrap();
    message_run(&stage, &lease, "Round the totals").await;
    chat(&stage, &workstream, "Add the tax").await;
    finish(&mut stage.worker, &lease, "completed", None).await;
    let moved = next_run(&mut stage).await;
    assert_ne!(moved["workstreamId"], json!(workstream));
    stage.worker.send(with(&fence(&moved), json!({ "type": "complete", "status": "completed", "summary": "Moved." }))).await;
    let next = next_run(&mut stage).await;
    assert_eq!(next["workstreamId"], moved["workstreamId"]);
    assert!(objective(&next).contains("Round the totals"), "{next}");
    finish(&mut stage.worker, &next, "completed", None).await;
    let last = next_run(&mut stage).await;
    assert_eq!(last["workstreamId"], moved["workstreamId"]);
    assert!(objective(&last).contains("Add the tax"), "{last}");
    stage.close().await;
}
