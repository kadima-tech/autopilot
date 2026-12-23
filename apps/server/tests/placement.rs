mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::{
    admit, admit_with, complete, execute, gets_no_lease, next_lease, queue_run_since, scripted_slots, wait_for, wake, Worker, KEY, OTHER_KEY, RUNTIME,
};
use support::{start, start_with, Database, Server};

const PROJECT: &str = "insert into projects (id, name, slug) values ('proj_parity', 'Placement', 'placement')";
const MAC: &str = "rt_mac";
const RANKED: &[(&str, &str)] = &[("AUTOPILOT_PLACEMENT", "ranked")];

async fn connect_mac(server: &Server, slots: i64) -> Worker {
    let mut mac = Worker::connect_as(server, MAC, OTHER_KEY, scripted_slots(slots)).await;
    let fact = |key: &str, value: &str| json!({ "key": key, "value": value });
    let hello = json!({ "name": "Mac Studio", "os": "darwin", "machineId": "machine-mac", "facts": [fact("toolchain.xcode", "16.2"), fact("gui", "true")] });
    admit_with(server, &mut mac, hello).await;
    mac
}

async fn connect_box(server: &Server, slots: i64) -> Worker {
    let mut linux = Worker::connect_as(server, RUNTIME, KEY, scripted_slots(slots)).await;
    admit(server, &mut linux).await;
    linux
}

async fn placement(server: &Server, job: &str) -> Value {
    let (status, answer) = server.call("GET", &format!("/api/placements/{job}"), None).await;
    assert_eq!(status, 200, "{answer}");
    answer["placement"].clone()
}

async fn waiting(db: &PgPool, run: &str, like: &str) -> String {
    wait_for(db, &format!("select exists (select 1 from runs where id = '{run}' and waiting like '{like}')")).await;
    sqlx::query_scalar("select waiting from runs where id = $1").bind(run).fetch_one(db).await.unwrap()
}

fn verdict<'a>(placement: &'a Value, device: &str) -> (&'a str, Option<&'a str>) {
    let found = placement["considered"].as_array().unwrap().iter().find(|considered| considered["deviceId"] == device);
    let found = found.unwrap_or_else(|| panic!("{device} is not in {placement}"));
    (found["verdict"].as_str().unwrap(), found["reason"].as_str())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_asks_for_openshell_goes_to_the_computer_that_has_it() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    execute(&db, "insert into harness_profiles (id, harness_id, name, settings) values ('hprof_box', 'scripted', 'Boxed', '{\"openshell\": true}')").await;
    let mut plain = connect_box(&server, 2).await;
    let mut capabilities = scripted_slots(1);
    capabilities["sandbox"] = json!({ "status": "ready" });
    let mut boxed = Worker::connect_as(&server, MAC, OTHER_KEY, capabilities).await;
    admit(&server, &mut boxed).await;

    for (id, minutes_ago) in [("first", 20), ("second", 10)] {
        queue_run_since(&db, id, minutes_ago, None).await;
        execute(&db, &format!("update runs set profile_id = 'hprof_box' where id = '{id}'")).await;
    }
    wake(&db).await;
    let lease = next_lease(&mut boxed).await;
    assert_eq!(lease["runId"], "first", "{lease}");
    gets_no_lease(&mut plain).await;
    let (status, error): (String, Option<String>) = sqlx::query_as("select status, error from runs where id = 'second'").fetch_one(&db).await.unwrap();
    assert_eq!((status.as_str(), error), ("queued", None), "it waits for the computer with OpenShell instead of starting without it");
    let why = placement(&server, "second").await;
    assert_eq!(verdict(&why, RUNTIME), ("unfit", Some("it has no usable OpenShell gateway")), "{why}");
    assert_eq!(verdict(&why, MAC).0, "busy", "{why}");

    complete(&mut boxed, &lease).await;
    assert_eq!(next_lease(&mut boxed).await["runId"], "second");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_waits_for_a_computer_with_what_it_needs_and_says_so() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    let mut linux = connect_box(&server, 2).await;

    let create = |needs: Value| json!({ "type": "task.create", "payload": { "projectId": "proj_parity", "title": "Build it", "objective": "Build the app", "investigation": true, "adapter": "scripted", "needs": needs } });
    let (status, refused) = server.call("POST", "/api/commands", Some(&create(json!(["Not A Need"])))).await;
    assert_eq!(status, 400, "{refused}");
    let (status, created) = server.call("POST", "/api/commands", Some(&create(json!(["macos", "xcode>=16"])))).await;
    assert_eq!(status, 200, "{created}");
    let run = created["result"]["runId"].as_str().unwrap_or_else(|| panic!("{created}")).to_string();
    let workstream = created["result"]["workstreamId"].as_str().unwrap().to_string();
    let said = waiting(&db, &run, "Waiting for a computer%").await;
    assert_eq!(said, "Waiting for a computer with macOS and Xcode 16 or later: none of yours has that. Connect one that does, or change what the work needs.");
    gets_no_lease(&mut linux).await;
    let why = placement(&server, &run).await;
    assert_eq!((&why["deviceId"], &why["reason"]), (&Value::Null, &json!(said)));
    assert_eq!(verdict(&why, RUNTIME), ("unfit", Some("it runs Linux and it has no Xcode")), "{why}");

    let mut mac = connect_mac(&server, 1).await;
    wait_for(&db, &format!("select exists (select 1 from placements where job_id = '{run}' and device_id = '{MAC}')")).await;
    let why = placement(&server, &run).await;
    assert_eq!((&why["deviceName"], &why["epoch"], &why["preferred"]), (&json!("Mac Studio"), &json!(1), &Value::Null), "{why}");
    assert_eq!(verdict(&why, MAC).0, "chosen", "{why}");
    let needs: Vec<&str> = why["needs"].as_array().unwrap().iter().map(|need| need["need"].as_str().unwrap()).collect();
    assert_eq!(needs, ["os=macos", "toolchain.xcode>=16"], "{why}");
    let (_, snapshot) = server.call("GET", &format!("/api/workstreams/{workstream}/task-snapshot"), None).await;
    assert_eq!(snapshot["placement"], why);
    assert_eq!(server.call("GET", "/api/placements/run_nope", None).await.0, 404);

    let lease: String = sqlx::query_scalar("select id from leases where run_id = $1").bind(&run).fetch_one(&db).await.unwrap();
    complete(&mut mac, &json!({ "runId": run, "leaseId": lease, "epoch": 1 })).await;
    wait_for(&db, &format!("select exists (select 1 from runs where id = '{run}' and status = 'completed')")).await;
    mac.socket = None;
    wait_for(&db, &format!("select exists (select 1 from runtimes where id = '{MAC}' and status <> 'online')")).await;
    let message = json!({ "type": "workstream.message", "payload": { "workstreamId": workstream, "text": "Now sign it" } });
    let (status, sent) = server.call("POST", "/api/commands", Some(&message)).await;
    assert_eq!(status, 200, "{sent}");
    let next: String = sqlx::query_scalar("select id from runs where workstream_id = $1 order by created_at desc limit 1").bind(&workstream).fetch_one(&db).await.unwrap();
    assert_ne!(next, run);
    let said = waiting(&db, &next, "Waiting for a computer%").await;
    assert!(said.ends_with("Mac Studio has it but is offline."), "the follow-up needs what the first run needed: {said}");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guessed_need_steers_a_run_and_never_holds_it_back() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    let mut linux = connect_box(&server, 1).await;
    let guess = |run: &str| format!(r#"update runs set needs = '[{{"need": "toolchain.xcode", "strength": "guess", "origin": "detected"}}]' where id = '{run}'"#);

    queue_run_since(&db, "alone", 5, None).await;
    execute(&db, &guess("alone")).await;
    wake(&db).await;
    let lease = next_lease(&mut linux).await;
    assert_eq!(lease["runId"], "alone", "{lease}");
    assert_eq!(placement(&server, "alone").await["dropped"], json!(["toolchain.xcode"]));
    complete(&mut linux, &lease).await;

    let mut mac = connect_mac(&server, 1).await;
    queue_run_since(&db, "steered", 5, None).await;
    execute(&db, &guess("steered")).await;
    wake(&db).await;
    assert_eq!(next_lease(&mut mac).await["runId"], "steered");
    let why = placement(&server, "steered").await;
    assert_eq!((verdict(&why, RUNTIME), &why["dropped"]), (("unfit", Some("it has no Xcode")), &json!([])), "{why}");

    drop(server);
    db.close().await;
    database.close().await;
}

async fn two_free_computers(envs: &[(&str, &str)]) -> Option<Value> {
    let database = Database::open().await?;
    let server = start_with(&database.data_dir(), &database.url, envs).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    let _mac = connect_mac(&server, 1).await;
    let _linux = connect_box(&server, 1).await;
    queue_run_since(&db, "plain", 5, None).await;
    wake(&db).await;
    wait_for(&db, "select exists (select 1 from placements where job_id = 'plain' and device_id is not null)").await;
    let why = placement(&server, "plain").await;
    drop(server);
    db.close().await;
    database.close().await;
    Some(why)
}

#[tokio::test(flavor = "multi_thread")]
async fn ranking_is_only_recorded_until_it_is_turned_on() {
    let (Some(observed), Some(ranked)) = tokio::join!(two_free_computers(&[]), two_free_computers(RANKED)) else { return };
    assert_eq!(observed["deviceId"], MAC, "the computer that connected first takes it, as before: {observed}");
    assert_eq!(observed["preferred"]["deviceId"], RUNTIME, "{observed}");
    assert!(observed["preferred"]["reason"].as_str().unwrap().contains("least specialised"), "{observed}");
    assert_eq!((&ranked["deviceId"], &ranked["preferred"]), (&json!(RUNTIME), &Value::Null), "the Mac stays free for work that needs it: {ranked}");
}
