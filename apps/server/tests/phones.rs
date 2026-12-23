mod support;

use serde_json::{json, Value};

use support::worker::{admit, admit_with, execute, gets_no_lease, next_lease, queue_run_since, scripted_slots, wait_for, wake, Worker, KEY, OTHER_KEY, RUNTIME};
use support::{start, Database, Server};

const PROJECT: &str = "insert into projects (id, name, slug) values ('proj_parity', 'Phones', 'phones')";
const MAC: &str = "rt_mac";

fn pixel(attention: Option<&str>) -> Value {
    let fact = |key: &str, value: &str| json!({ "key": key, "value": value });
    json!({ "hardwareId": "SERIAL1", "platform": "android", "physical": true, "name": "Pixel 9a", "attention": attention,
            "facts": [fact("os.version", "17"), fact("form", "phone"), fact("link", "usb")] })
}

/// The phone as its owner has not let this computer in yet.
fn stranger() -> Value {
    json!({ "hardwareId": "SERIAL1", "platform": "android", "physical": true, "name": null, "attention": "Tap Allow.", "facts": [] })
}

async fn reports(worker: &mut Worker, phones: Value) {
    worker.send(json!({ "type": "phones.report", "phones": phones })).await;
}

async fn attached(server: &Server, device: &str) -> Vec<Value> {
    let answer = server.call("GET", "/api/devices", None).await.1;
    answer["devices"].as_array().unwrap().iter().find(|known| known["id"] == device).unwrap()["attached"].as_array().unwrap().clone()
}

async fn permit(server: &Server, phone: &Value, allowed: &str) -> u16 {
    server.call("POST", &format!("/api/attached-devices/{}/permission", phone["id"].as_str().unwrap()), Some(&json!({ "allowed": allowed }))).await.0
}

async fn two_computers(server: &Server) -> (Worker, Worker) {
    let mut linux = Worker::connect_as(server, RUNTIME, KEY, scripted_slots(2)).await;
    admit(server, &mut linux).await;
    let mut mac = Worker::connect_as(server, MAC, OTHER_KEY, scripted_slots(2)).await;
    admit_with(server, &mut mac, json!({ "name": "Mac Studio", "os": "darwin", "machineId": "machine-mac" })).await;
    (linux, mac)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_keeps_its_name_and_permission_wherever_it_is_plugged_in() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let (mut linux, mut mac) = two_computers(&server).await;
    let is = |state: &str, parent: &str| format!("select exists (select 1 from attached_devices where state = '{state}' and parent_id = '{parent}')");

    reports(&mut mac, json!([stranger()])).await;
    wait_for(&db, &is("attention", MAC)).await;
    let asked = &attached(&server, MAC).await[0];
    assert_eq!((&asked["name"], &asked["allowed"], &asked["attention"]), (&json!("Android phone"), &json!("ask"), &json!("Tap Allow.")));
    assert!(asked.get("hardwareId").is_none(), "{asked}");

    reports(&mut mac, json!([pixel(None)])).await;
    wait_for(&db, &is("ready", MAC)).await;
    let ready = attached(&server, MAC).await.remove(0);
    assert_eq!((&ready["id"], &ready["name"], &ready["attention"]), (&asked["id"], &json!("Pixel 9a"), &Value::Null));
    assert_eq!(permit(&server, &ready, "yes").await, 200);
    assert_eq!(permit(&server, &ready, "perhaps").await, 400);
    assert_eq!(permit(&server, &json!({ "id": "phone_nope" }), "yes").await, 404);

    reports(&mut linux, json!([pixel(None)])).await;
    linux.listen(support::worker::SETTLE).await;
    assert_eq!(attached(&server, RUNTIME).await, Vec::<Value>::new(), "a second worker that sees it does not take it over");

    reports(&mut mac, json!([])).await;
    wait_for(&db, &is("absent", MAC)).await;
    reports(&mut linux, json!([stranger()])).await;
    wait_for(&db, &is("attention", RUNTIME)).await;
    let moved = &attached(&server, RUNTIME).await[0];
    assert_eq!((&moved["id"], &moved["name"], &moved["allowed"]), (&ready["id"], &json!("Pixel 9a"), &json!("yes")));
    assert!(moved["facts"].as_array().unwrap().iter().any(|fact| fact["key"] == "os.version"), "what it told before is kept: {moved}");
    assert_eq!(attached(&server, MAC).await, Vec::<Value>::new());

    linux.socket = None;
    wait_for(&db, &format!("select exists (select 1 from runtimes where id = '{RUNTIME}' and status = 'offline')")).await;
    assert_eq!(attached(&server, RUNTIME).await[0]["state"], "absent", "nobody can reach a phone on a lost computer");

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_waits_for_its_phone_and_then_runs_next_to_it() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    let (mut linux, mut mac) = two_computers(&server).await;
    queue_run_since(&db, "app", 5, None).await;
    execute(&db, r#"update runs set needs = '[{"need":"android>=14+physical","strength":"must","origin":"user"}]' where id = 'app'"#).await;
    wake(&db).await;
    let says = |text: &str| format!("select exists (select 1 from runs where id = 'app' and waiting like '%{text}%')");
    wait_for(&db, &says("none is connected to your computers")).await;

    reports(&mut mac, json!([pixel(Some("Unlock the phone."))])).await;
    wait_for(&db, &says("allow agents to use Pixel 9a on Mac Studio")).await;
    let phone = attached(&server, MAC).await.remove(0);
    assert_eq!(permit(&server, &phone, "yes").await, 200);
    wait_for(&db, &says("Waiting for Pixel 9a on Mac Studio. Unlock the phone.")).await;
    gets_no_lease(&mut linux).await;

    let compared = server.call("GET", "/api/devices?needs=android,physical", None).await.1;
    let missing = |device: &str| compared["matches"].as_array().unwrap().iter().find(|found| found["deviceId"] == device).unwrap()["missing"].clone();
    assert_eq!(missing(MAC), json!(["its Pixel 9a will not do: it needs you. Unlock the phone."]));
    assert_eq!(missing(RUNTIME), json!(["a physical Android device is not connected to it"]));

    reports(&mut mac, json!([pixel(None)])).await;
    assert_eq!(next_lease(&mut mac).await["runId"], "app");

    drop(server);
    db.close().await;
    database.close().await;
}
