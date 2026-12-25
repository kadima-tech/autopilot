mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::delegation::{act_as, command, delegate, end_turn, finish, free, investigate, kinds, next_turn, park, project, prompt, say, told};
use support::worker::{
    admit, answer_probe, complete, execute, fence, gets_no_lease, next_lease, seed_claude_account, share_claude_account, wait_for, with, Worker, KEY, RUNTIME, SETTLE,
};
use support::{start, Database, Server};

struct Stage {
    database: Database,
    server: Server,
    db: PgPool,
    worker: Worker,
}

/// A worker that runs tickets with the scripted harness and project managers with Claude.
async fn connect(server: &Server) -> Worker {
    let capabilities = json!({
        "protocol": 2, "adapters": ["scripted", "claude"], "maxConcurrent": 4, "workspaces": ["shared"],
        "harnesses": [{ "id": "claude", "adapter": "claude", "status": "ready" }],
    });
    Worker::connect_as(server, RUNTIME, KEY, capabilities).await
}

async fn stage() -> Option<Stage> {
    let database = Database::open().await?;
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    project(&database, &db).await;
    seed_claude_account(&db).await;
    let mut worker = connect(&server).await;
    admit(&server, &mut worker).await;
    share_claude_account(&db).await;
    Some(Stage { database, server, db, worker })
}

impl Stage {
    async fn restart(self) -> Stage {
        let Stage { database, server, db, mut worker } = self;
        drop(server);
        worker.until(None).await;
        let server = start(&database.data_dir(), &database.url).await;
        let mut worker = connect(&server).await;
        worker.hello_listing("inc_dispatch", Some(&[]), Some(&[])).await;
        let ok = worker.until(Some("hello.ok")).await;
        answer_probe(&mut worker, &ok).await;
        Stage { database, server, db, worker }
    }

    async fn close(self) {
        drop(self.server);
        self.db.close().await;
        self.database.close().await;
    }

    /// Delegates the ticket and ends its run.
    async fn end_ticket(&mut self, ticket: &str, status: &str) -> (String, String) {
        let ids = delegate(&self.server, &self.db, ticket).await;
        self.end_run(&ids.1, status).await;
        ids
    }

    async fn end_run(&mut self, run: &str, status: &str) {
        let lease = self.lease_of(run).await;
        finish(&mut self.worker, &lease, status, (status == "failed").then_some("The tests do not pass")).await;
        wait_for(&self.db, &format!("select exists (select 1 from events where run_id = '{run}' and type = 'run.{status}')")).await;
    }

    async fn lease_of(&mut self, run: &str) -> Value {
        if let Some(lease) = self.worker.received.iter().find(|frame| frame["type"] == "lease" && frame["runId"] == run) {
            return lease.clone();
        }
        let lease = next_lease(&mut self.worker).await;
        assert_eq!(lease["runId"], run, "{lease}");
        lease
    }

    async fn turns(&self) -> i64 {
        sqlx::query_scalar("select count(*) from chat_turns where id <> 'pturn_del'").fetch_one(&self.db).await.unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_that_land_together_start_one_turn_that_reads_them_all() {
    let Some(mut stage) = stage().await else { return };
    stage.end_ticket("ptask_a", "completed").await;
    stage.end_ticket("ptask_b", "failed").await;
    free(&stage.db).await;

    let turn = next_turn(&mut stage.worker).await;
    let said = prompt(&turn);
    assert!(said.contains("Fix the cart") && said.contains("The totals add up now."), "{said}");
    assert!(said.contains("Fix the login") && said.contains("The tests do not pass"), "{said}");
    end_turn(&mut stage.worker, &turn, "completed", "Both are in.").await;
    wait_for(&stage.db, "select not exists (select 1 from agent_reports where handled_at is null)").await;
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    assert_eq!(stage.turns().await, 1, "a handled report starts nothing");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_is_handled_by_the_turn_that_completes_with_it() {
    let Some(mut stage) = stage().await else { return };
    stage.end_ticket("ptask_a", "completed").await;
    free(&stage.db).await;
    let cut = next_turn(&mut stage.worker).await;
    let handled: bool = sqlx::query_scalar("select handled_at is not null from agent_reports").fetch_one(&stage.db).await.unwrap();
    assert!(!handled, "a turn that only started has not handled it");

    let mut stage = stage.restart().await;
    let again = next_turn(&mut stage.worker).await;
    assert_ne!(again["runId"], cut["runId"]);
    assert!(prompt(&again).contains("Fix the cart"), "{}", prompt(&again));
    end_turn(&mut stage.worker, &again, "completed", "The cart is in.").await;
    wait_for(&stage.db, "select exists (select 1 from agent_reports where handled_at is not null)").await;

    let mut stage = stage.restart().await;
    stage.worker.listen(std::time::Duration::from_secs(5)).await;
    assert_eq!(stage.turns().await, 2, "and not again after another restart");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_turn_is_tried_again_and_the_user_hears_when_it_keeps_failing() {
    let Some(mut stage) = stage().await else { return };
    stage.end_ticket("ptask_a", "completed").await;
    free(&stage.db).await;
    for _ in 0..3 {
        assert_eq!(kinds(&told(&stage.db).await), ["completed"]);
        let turn = next_turn(&mut stage.worker).await;
        assert!(prompt(&turn).contains("Fix the cart"));
        end_turn(&mut stage.worker, &turn, "failed", "").await;
        wait_for(&stage.db, "select exists (select 1 from chat_wakes where next_at > now() + interval '5 seconds')").await;
        execute(&stage.db, "update chat_wakes set next_at = now()").await;
    }
    let reports = told(&stage.db).await;
    assert_eq!(kinds(&reports), ["completed", "blocked"], "{reports:?}");
    assert!(reports[1]["text"].as_str().unwrap().contains("The model is overloaded"), "{reports:?}");
    let turn = next_turn(&mut stage.worker).await;
    end_turn(&mut stage.worker, &turn, "completed", "The cart is in.").await;
    wait_for(&stage.db, "select not exists (select 1 from chat_wakes)").await;
    assert_eq!(told(&stage.db).await.len(), 2, "said once");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_turn_is_not_started_again_and_the_next_one_reads_its_reports() {
    let Some(mut stage) = stage().await else { return };
    stage.end_ticket("ptask_a", "completed").await;
    free(&stage.db).await;
    next_turn(&mut stage.worker).await;
    let chat = json!({ "surface": "planning", "id": "pconv_del" });
    let (status, answer) = command(&stage.server, "chat.stop", json!({ "ref": chat })).await;
    assert_eq!(status, 200, "{answer}");
    stage.worker.listen(SETTLE).await;
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    gets_no_lease(&mut stage.worker).await;

    let (status, answer) = command(&stage.server, "chat.send", json!({ "ref": chat, "text": "What is new?", "requestKey": "ask" })).await;
    assert_eq!(status, 200, "{answer}");
    let turn = next_turn(&mut stage.worker).await;
    assert!(prompt(&turn).contains("The totals add up now."), "{}", prompt(&turn));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_whose_work_goes_on_wakes_nobody() {
    let Some(mut stage) = stage().await else { return };
    let (_, run) = stage.end_ticket("ptask_a", "failed").await;
    let (status, answer) = command(&stage.server, "task.retry", json!({ "runId": run })).await;
    assert_eq!(status, 200, "{answer}");
    free(&stage.db).await;
    let next = next_lease(&mut stage.worker).await;
    assert_eq!(next["purpose"], Value::Null, "the retry, not the project manager: {next}");
    stage.worker.listen(std::time::Duration::from_secs(5)).await;
    assert_eq!(stage.turns().await, 0);
    finish(&mut stage.worker, &next, "completed", None).await;
    let turn = next_turn(&mut stage.worker).await;
    let said = prompt(&turn);
    let said = said.rsplit("How work you delegated ended").next().unwrap();
    assert!(said.contains("The totals add up now.") && !said.contains("The tests do not pass"), "{said}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_ended_before_the_update_wakes_nobody() {
    let Some(mut stage) = stage().await else { return };
    stage.end_ticket("ptask_a", "completed").await;
    for statement in [
        "alter table agent_reports drop column chat_surface, drop column chat_id, drop column turn_id, drop column handled_at",
        "alter table agent_exchanges drop column read_turn_id",
        "drop table chat_wakes",
    ] {
        execute(&stage.db, statement).await;
    }

    let mut stage = stage.restart().await;
    free(&stage.db).await;
    stage.worker.listen(std::time::Duration::from_secs(5)).await;
    assert_eq!(stage.turns().await, 0);
    let handled: bool = sqlx::query_scalar("select handled_at is not null from agent_reports").fetch_one(&stage.db).await.unwrap();
    assert!(handled);

    execute(&stage.db, "update chat_turns set status = 'running', finished_at = null, token = 'pm-turn-token-0123456789', expires_at = now() + interval '1 day' where id = 'pturn_del'").await;
    stage.end_ticket("ptask_b", "completed").await;
    free(&stage.db).await;
    let turn = next_turn(&mut stage.worker).await;
    let said = prompt(&turn);
    let said = said.rsplit("How work you delegated ended").next().unwrap();
    assert!(said.contains("Fix the login") && !said.contains("Fix the cart"), "{said}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_chat_that_delegated_is_woken() {
    let Some(mut stage) = stage().await else { return };
    let (_, for_a_run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let (_, for_a_client) = delegate(&stage.server, &stage.db, "ptask_b").await;
    for statement in [
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_mcp', 'proj_del', 'External agents', 'mcp')",
        "update delegations set asker_kind = 'workstream', asker_id = 'ws_other', asker_surface = null, asker_chat_id = null where ticket_id = 'ptask_a'",
        "update delegations set asker_kind = 'client', asker_id = 'mcp_other', asker_chat_id = 'pconv_mcp' where ticket_id = 'ptask_b'",
    ] {
        execute(&stage.db, statement).await;
    }
    stage.end_run(&for_a_run, "completed").await;
    stage.end_run(&for_a_client, "completed").await;
    free(&stage.db).await;
    stage.worker.listen(std::time::Duration::from_secs(6)).await;
    let reports: i64 = sqlx::query_scalar("select count(*) from agent_reports where chat_id is null").fetch_one(&stage.db).await.unwrap();
    assert_eq!((reports, stage.turns().await), (2, 0));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_wakes_its_asker_after_a_restart_and_again_when_it_is_replaced() {
    let Some(mut stage) = stage().await else { return };
    let (_, run) = investigate(&stage.server, &stage.db, "Is the queue backed up?").await;
    next_lease(&mut stage.worker).await;
    park(&stage.db, &run).await;
    let mut stage = stage.restart().await;
    free(&stage.db).await;
    let first = next_turn(&mut stage.worker).await;
    assert!(prompt(&first).contains("could not answer"), "{}", prompt(&first));
    end_turn(&mut stage.worker, &first, "completed", "It is parked.").await;
    wait_for(&stage.db, "select exists (select 1 from agent_exchanges where delivered_at is not null)").await;

    let (status, answer) = command(&stage.server, "task.retry", json!({ "runId": run })).await;
    assert_eq!(status, 200, "{answer}");
    let lease = next_lease(&mut stage.worker).await;
    stage.worker.send(with(&fence(&lease), json!({ "type": "event", "event": { "type": "agent.message", "payload": { "text": "The queue is empty.", "final": true } } }))).await;
    complete(&mut stage.worker, &lease).await;
    let second = next_turn(&mut stage.worker).await;
    assert!(prompt(&second).contains("The queue is empty."), "{}", prompt(&second));
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_woken_turn_acts_within_the_projects_autonomy() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, _) = stage.end_ticket("ptask_a", "failed").await;
    free(&stage.db).await;
    let retry = json!({ "kind": "retry_workstream", "workstreamId": workstream });
    let turn = next_turn(&mut stage.worker).await;
    let answer = act_as(&stage.server, turn["tools"]["token"].as_str().unwrap(), "retry", retry.clone()).await;
    assert_eq!(answer["result"]["status"], "applied", "{answer}");
    end_turn(&mut stage.worker, &turn, "completed", "Retried.").await;

    execute(&stage.db, "update projects set configuration = jsonb_set(configuration, '{planning,autonomy}', '\"review\"')").await;
    let run: String = sqlx::query_scalar("select id from runs order by created_at desc limit 1").fetch_one(&stage.db).await.unwrap();
    stage.end_run(&run, "failed").await;
    let turn = next_turn(&mut stage.worker).await;
    let answer = act_as(&stage.server, turn["tools"]["token"].as_str().unwrap(), "retry again", retry).await;
    assert_eq!(answer["result"]["status"], "pending", "{answer}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn work_that_keeps_failing_waits_for_the_user() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, _) = stage.end_ticket("ptask_a", "failed").await;
    free(&stage.db).await;
    for (attempt, status) in ["applied", "applied", "pending"].into_iter().enumerate() {
        let turn = next_turn(&mut stage.worker).await;
        let retry = json!({ "kind": "retry_workstream", "workstreamId": workstream });
        let answer = act_as(&stage.server, turn["tools"]["token"].as_str().unwrap(), &format!("retry {attempt}"), retry).await;
        assert_eq!(answer["result"]["status"], status, "after {} failures: {answer}", attempt + 1);
        end_turn(&mut stage.worker, &turn, "completed", "On it.").await;
        if status == "applied" {
            let run: String = sqlx::query_scalar("select id from runs order by created_at desc limit 1").fetch_one(&stage.db).await.unwrap();
            stage.end_run(&run, "failed").await;
        }
    }
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_with_nothing_to_say_stays_out_of_the_conversation() {
    let Some(mut stage) = stage().await else { return };
    stage.end_ticket("ptask_a", "completed").await;
    free(&stage.db).await;
    let turn = next_turn(&mut stage.worker).await;
    assert!(prompt(&turn).contains("NOTHING_TO_ADD"), "{}", prompt(&turn));
    say(&mut stage.worker, &turn, "NOTHING").await;
    say(&mut stage.worker, &turn, "NOTHING_TO_ADD").await;
    end_turn(&mut stage.worker, &turn, "completed", "NOTHING_TO_ADD").await;
    wait_for(&stage.db, "select exists (select 1 from agent_reports where handled_at is not null)").await;
    stage.worker.listen(SETTLE).await;
    let said: i64 = sqlx::query_scalar("select count(*) from events where chat_id = 'pconv_del' and type = 'agent.message'").fetch_one(&stage.db).await.unwrap();
    assert_eq!(said, 0);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_paused_on_a_usage_limit_continues_by_itself() {
    let Some(mut stage) = stage().await else { return };
    let (_, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = next_lease(&mut stage.worker).await;
    let limit = "5-hour limit reached, resets in 1h 0m";
    finish(&mut stage.worker, &lease, "failed", Some(limit)).await;
    wait_for(&stage.db, "select exists (select 1 from events where type = 'run.paused')").await;
    assert!(told(&stage.db).await.is_empty(), "a run that continues by itself has not ended");
    execute(&stage.db, "update runs set paused_until = now()").await;
    let next = next_lease(&mut stage.worker).await;
    assert_ne!(next["runId"], run.as_str());
    let continues: i32 = sqlx::query_scalar("select continues from runs where id = $1").bind(next["runId"].as_str()).fetch_one(&stage.db).await.unwrap();
    assert_eq!(continues, 1);

    finish(&mut stage.worker, &next, "failed", Some(limit)).await;
    wait_for(&stage.db, "select count(*) = 2 from events where type = 'run.paused'").await;
    execute(&stage.db, "update projects set configuration = jsonb_set(configuration, '{planning,autoContinue}', 'false')").await;
    execute(&stage.db, "update runs set paused_until = now() where paused_until is not null").await;
    wait_for(&stage.db, "select exists (select 1 from agent_reports where outcome = 'stalled')").await;
    let reports = told(&stage.db).await;
    assert_eq!(kinds(&reports), ["blocked"]);
    assert!(reports[0]["text"].as_str().unwrap().contains("switched off"), "{reports:?}");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_works_on_without_progress_ends_as_stalled() {
    let Some(mut stage) = stage().await else { return };
    delegate(&stage.server, &stage.db, "ptask_a").await;
    delegate(&stage.server, &stage.db, "ptask_b").await;
    delegate(&stage.server, &stage.db, "ptask_c").await;
    stage.worker.until(Some("lease")).await;
    wait_for(&stage.db, "select count(*) = 3 from leases where status = 'active'").await;
    stage.worker.listen(SETTLE).await;
    let leases: Vec<Value> = stage.worker.received.iter().filter(|frame| frame["type"] == "lease").cloned().collect();
    let progress = |message: &str| json!({ "type": "event", "event": { "type": "run.progress", "payload": { "message": message } } });
    for lease in &leases {
        stage.worker.send(with(&fence(lease), progress("Running the tests"))).await;
    }
    wait_for(&stage.db, "select count(*) = 3 from events where type = 'run.progress'").await;
    execute(&stage.db, "update leases set created_at = now() - interval '2 hours'").await;
    let (stuck, busy, waited) = (&leases[0], &leases[1], leases[2]["runId"].as_str().unwrap());
    let approved = "insert into approvals (id, workstream_id, run_id, action, status, resolved_at) select 'apr_late', workstream_id, id, 'permission', 'approved', now() from runs where id";
    execute(&stage.db, &format!("{approved} = '{waited}'")).await;
    stage.worker.send(with(&fence(stuck), progress("Running the tests"))).await;
    wait_for(&stage.db, "select count(*) = 4 from events where type = 'run.progress'").await;
    execute(&stage.db, "update events set created_at = now() - interval '90 minutes' where seq < (select max(seq) from events where type = 'run.progress')").await;
    stage.worker.send(with(&fence(busy), progress("Fixing the last test"))).await;

    let run = stuck["runId"].as_str().unwrap();
    wait_for(&stage.db, &format!("select exists (select 1 from agent_reports where run_id = '{run}' and outcome = 'stalled')")).await;
    let reports = told(&stage.db).await;
    assert_eq!(kinds(&reports), ["blocked"], "the run that got somewhere goes on, and so does the one that waited for a person");
    assert!(reports[0]["text"].as_str().unwrap().contains("No progress for 60 minutes"), "{reports:?}");
    stage.worker.listen(SETTLE).await;
    assert!(stage.worker.received.iter().any(|frame| frame["type"] == "cancel" && frame["runId"] == run), "{:?}", stage.worker.received);
    stage.close().await;
}
