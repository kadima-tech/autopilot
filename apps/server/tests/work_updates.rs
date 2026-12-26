mod support;

use serde_json::{json, Value};

use support::delegation::{command, delegate, end_turn, finish, free, kinds, next_turn, prompt, stage, told, Stage};
use support::worker::{fence, lease_token, next_lease, run_tool, tool_names, wait_for, with};

const HANDLED: &str = "select not exists (select 1 from agent_updates where handled_at is null)";

async fn reads(stage: &mut Stage, says: &[&str]) {
    let turn = next_turn(&mut stage.worker).await;
    let said = prompt(&turn);
    for part in says {
        assert!(said.contains(part), "{part} is missing in {said}");
    }
    end_turn(&mut stage.worker, &turn, "completed", "NOTHING_TO_ADD").await;
    wait_for(&stage.db, HANDLED).await;
}

async fn stays_asleep(stage: &mut Stage, turns: i64) {
    stage.worker.listen(std::time::Duration::from_secs(6)).await;
    assert_eq!(stage.turns().await, turns);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agents_update_wakes_the_pm_once_and_the_work_goes_on() {
    let Some(mut stage) = stage().await else { return };
    let (_, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = stage.lease_of(&run).await;
    free(&stage.db).await;
    let update = json!({ "text": "The replica is back.\n\nIt lags 40 s, so I wait.", "requestKey": "replica" });
    let sent = run_tool(&stage.server, lease_token(&lease), "report_update", update.clone()).await.unwrap();
    assert_eq!((&sent["duplicate"], &sent["chat"]["id"]), (&json!(false), &json!("pconv_del")), "{sent}");
    let again = run_tool(&stage.server, lease_token(&lease), "report_update", update).await.unwrap();
    assert_eq!((&again["duplicate"], &again["updateId"]), (&json!(true), &sent["updateId"]));

    reads(&mut stage, &["\"event\": \"update\"", "\"from\": \"agent\"", "It lags 40 s, so I wait."]).await;
    stays_asleep(&mut stage, 1).await;
    let said = told(&stage.db).await;
    assert_eq!(kinds(&said), ["update"], "{said:?}");
    assert!(said[0]["happened"].as_str().unwrap().contains("It lags 40 s, so I wait."), "{said:?}");
    let (_, listed) = stage.server.call("GET", "/api/projects/proj_del/delegations", None).await;
    let delegation = &listed["delegations"][0];
    assert_eq!((&delegation["open"], &delegation["reports"]), (&json!(true), &json!([])), "{listed}");
    assert_eq!((&delegation["updates"][0]["runId"], &delegation["updates"][0]["author"]), (&json!(run), &json!("agent")), "{listed}");

    finish(&mut stage.worker, &lease, "completed", None).await;
    let turn = next_turn(&mut stage.worker).await;
    let news = prompt(&turn).rsplit("How work you delegated ended").next().unwrap().to_string();
    assert!(news.contains("\"outcome\": \"done\"") && !news.contains("It lags 40 s"), "{news}");
    let late = run_tool(&stage.server, lease_token(&lease), "report_update", json!({ "text": "Late" })).await;
    assert!(late.unwrap_err().contains("invalid or has been revoked"), "the token is refused altogether");
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_repeat_of_the_last_update_is_the_same_without_a_key() {
    let Some(mut stage) = stage().await else { return };
    let (_, run) = delegate(&stage.server, &stage.db, "ptask_a").await;
    let lease = stage.lease_of(&run).await;
    let mut duplicates = Vec::new();
    for text in ["Waiting", "Waiting", "Running", "Waiting"] {
        duplicates.push(run_tool(&stage.server, lease_token(&lease), "report_update", json!({ "text": text })).await.unwrap()["duplicate"] == true);
    }
    assert_eq!(duplicates, [false, true, false, false]);
    assert!(run_tool(&stage.server, lease_token(&lease), "report_update", json!({ "text": " " })).await.is_err());
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_survives_a_restart_and_a_failed_turn() {
    let Some(mut stage) = stage().await else { return };
    let (workstream, _) = stage.end_ticket("ptask_a", "completed").await;
    free(&stage.db).await;
    reads_reports(&mut stage).await;
    let (status, sent) = command(&stage.server, "workstream.report", json!({ "workstreamId": workstream, "text": "The customer agreed." })).await;
    assert_eq!((status, &sent["ok"]), (200, &json!(true)), "{sent}");
    let mut stage = stage.restart().await;
    let turn = next_turn(&mut stage.worker).await;
    assert!(prompt(&turn).contains("The customer agreed.") && prompt(&turn).contains("\"from\": \"user\""), "{}", prompt(&turn));
    end_turn(&mut stage.worker, &turn, "failed", "").await;
    wait_for(&stage.db, "select exists (select 1 from chat_wakes)").await;
    sqlx::query("update chat_wakes set next_at = now()").execute(&stage.db).await.unwrap();
    reads(&mut stage, &["The customer agreed."]).await;
    let ended: bool = sqlx::query_scalar("select ended_at is not null and episode = 1 from delegations where ticket_id = 'ptask_a'").fetch_one(&stage.db).await.unwrap();
    assert!(ended, "an update neither ends nor reopens the work");
    let (_, refused) = command(&stage.server, "workstream.report", json!({ "workstreamId": "ws_none", "text": "x" })).await;
    assert_eq!(refused["ok"], false, "{refused}");
    stage.close().await;
}

async fn reads_reports(stage: &mut Stage) {
    let turn = next_turn(&mut stage.worker).await;
    end_turn(&mut stage.worker, &turn, "completed", "NOTHING_TO_ADD").await;
    wait_for(&stage.db, "select not exists (select 1 from agent_reports where handled_at is null)").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_breakout_updates_its_pm_as_often_as_it_likes_and_closes_once() {
    let Some(mut stage) = stage().await else { return };
    free(&stage.db).await;
    let open = json!({ "title": "Pricing", "problem": "Decide how usage is priced" });
    let (status, opened) = stage.server.call("POST", "/api/planning/conversations/pconv_del/breakouts", Some(&open)).await;
    assert_eq!(status, 200, "{opened}");
    let breakout = format!("/api/planning/breakouts/{}", opened["breakout"]["id"].as_str().unwrap());
    let send = async |stage: &Stage, step: &str, body: Value| -> Value { stage.server.call("POST", &format!("{breakout}/{step}"), Some(&body)).await.1 };

    let first = send(&stage, "updates", json!({ "summary": "Two of three plans are clear.", "requestKey": "one" })).await;
    send(&stage, "updates", json!({ "summary": "Two of three plans are clear.", "requestKey": "one" })).await;
    assert_eq!(first["breakout"]["status"], "open", "{first}");
    reads(&mut stage, &["Two of three plans are clear.", "\"from\": \"breakout\""]).await;
    let second = send(&stage, "updates", json!({ "summary": "The third is clear too." })).await;
    assert_eq!(second["breakout"]["updates"].as_array().unwrap().iter().map(|update| update["summary"].as_str().unwrap()).collect::<Vec<_>>(), ["The third is clear too.", "Two of three plans are clear."]);
    reads(&mut stage, &["The third is clear too."]).await;

    let closed = send(&stage, "return", json!({ "summary": "The third is clear too." })).await;
    assert_eq!((&closed["breakout"]["status"], closed["breakout"]["updates"].as_array().unwrap().len()), (&json!("returned"), 2), "{closed}");
    reads(&mut stage, &["\"event\": \"breakout_returned\""]).await;
    let late = send(&stage, "updates", json!({ "summary": "One more" })).await;
    assert!(late["error"].as_str().unwrap().contains("already returned"), "{late}");
    stays_asleep(&mut stage, 3).await;
    let shown: Vec<String> = sqlx::query_scalar("select type from events where chat_id = 'pconv_del' and type like 'breakout.%' order by seq").fetch_all(&stage.db).await.unwrap();
    assert_eq!(shown, ["breakout.opened", "breakout.updated", "breakout.updated", "breakout.returned"]);
    stage.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_breakouts_own_agent_updates_the_pm_and_can_do_nothing_else() {
    let Some(mut stage) = stage().await else { return };
    free(&stage.db).await;
    let open = json!({ "title": "Pricing", "problem": "Decide how usage is priced" });
    let (_, opened) = stage.server.call("POST", "/api/planning/conversations/pconv_del/breakouts", Some(&open)).await;
    let conversation = opened["breakout"]["conversationId"].as_str().unwrap().to_owned();
    let ask = json!({ "text": "Compare the plans", "requestId": "ask-1" });
    let (status, asked) = stage.server.call("POST", &format!("/api/planning/conversations/{conversation}/messages"), Some(&ask)).await;
    assert_eq!(status, 200, "{asked}");
    let turn = next_lease(&mut stage.worker).await;
    assert_eq!(turn["purpose"], "breakout", "{turn}");
    assert!(turn["tools"]["mcpUrl"].as_str().unwrap().ends_with("/api/mcp"), "{}", turn["tools"]);
    let token = lease_token(&turn);
    assert_eq!(tool_names(&stage.server, token).await, ["report_update"]);
    assert_eq!(run_tool(&stage.server, token, "list_projects", json!({})).await.unwrap_err(), "Unknown tool.");

    let update = json!({ "text": "Two of three plans are clear." });
    let sent = run_tool(&stage.server, token, "report_update", update.clone()).await.unwrap();
    assert_eq!((&sent["duplicate"], &sent["chat"]["id"]), (&json!(false), &json!("pconv_del")), "{sent}");
    let again = run_tool(&stage.server, token, "report_update", update).await.unwrap();
    assert_eq!((&again["duplicate"], &again["updateId"]), (&json!(true), &sent["updateId"]));
    let pm = next_turn(&mut stage.worker).await;
    assert!(prompt(&pm).contains("Two of three plans are clear.") && prompt(&pm).contains("\"from\": \"breakout\""), "{}", prompt(&pm));
    assert!(tool_names(&stage.server, lease_token(&pm)).await.is_empty(), "the PM has its own tools");
    end_turn(&mut stage.worker, &pm, "completed", "NOTHING_TO_ADD").await;
    wait_for(&stage.db, HANDLED).await;

    let (_, seen) = stage.server.call("GET", &format!("/api/planning/conversations/{conversation}"), None).await;
    let breakout = &seen["breakout"];
    assert_eq!((&breakout["status"], &breakout["updates"][0]["author"], breakout["updates"].as_array().unwrap().len()), (&json!("open"), &json!("agent"), 1), "{breakout}");
    stage.worker.send(with(&fence(&turn), json!({ "type": "complete", "status": "completed", "summary": "Compared.", "surface": "breakout" }))).await;
    wait_for(&stage.db, &format!("select exists (select 1 from chat_turns where chat_id = '{conversation}' and status = 'completed')")).await;
    let late = run_tool(&stage.server, token, "report_update", json!({ "text": "Late" })).await;
    assert!(late.unwrap_err().contains("invalid or has been revoked"), "the token ends with the turn");
    stage.close().await;
}
