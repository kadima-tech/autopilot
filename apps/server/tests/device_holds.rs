mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::{admit_with, complete, execute, lease_token, next_lease, queue_run_since, run_tool, scripted_slots, wait_for, wake, Worker, KEY, OTHER_KEY, RUNTIME};
use support::{start, Database, Server};

const MAC: &str = "rt_mac";

/// A Linux box and a Mac with a phone on it that agents may use, and two runs that hold a lease.
struct Bench {
    database: Database,
    server: Server,
    db: PgPool,
    linux: Worker,
    mac: Worker,
}

fn phone(access: Value) -> Value {
    json!([{ "hardwareId": "SERIAL1", "platform": "android", "physical": true, "name": "Pixel 9a", "attention": null, "facts": [{ "key": "os.version", "value": "17" }], "access": access }])
}

impl Bench {
    async fn open() -> Option<Bench> {
        let database = Database::open().await?;
        let server = start(&database.data_dir(), &database.url).await;
        let db = database.pool().await;
        execute(&db, "insert into projects (id, name, slug) values ('proj_parity', 'Phones', 'phones')").await;
        let mut linux = Worker::connect_as(&server, RUNTIME, KEY, scripted_slots(4)).await;
        admit_with(&server, &mut linux, json!({ "name": "Linux box", "os": "linux", "machineId": "machine-box" })).await;
        let mut mac = Worker::connect_as(&server, MAC, OTHER_KEY, scripted_slots(4)).await;
        admit_with(&server, &mut mac, json!({ "name": "Mac Studio", "os": "darwin", "machineId": "machine-mac" })).await;
        let mut bench = Bench { database, server, db, linux, mac };
        bench.says(Value::Null).await;
        wait_for(&bench.db, "select exists (select 1 from attached_devices where state = 'ready')").await;
        execute(&bench.db, "update attached_devices set allowed = 'yes'").await;
        Some(bench)
    }

    /// The Mac reports its phone, with how far it is with the hold on it.
    async fn says(&mut self, access: Value) {
        self.mac.received.clear();
        self.mac.send(json!({ "type": "phones.report", "phones": phone(access) })).await;
    }

    async fn answers(&mut self, order: &Value, state: &str, installed: &[&str]) {
        let access = json!({ "holdId": order["holdId"], "state": state, "installed": installed, "updated": [], "idleSeconds": 0, "rebooting": false, "failures": 0, "problem": null });
        self.says(access).await;
    }

    /// The next order about the phone that says to open or to close it.
    async fn order(&mut self, open: bool) -> Value {
        for _ in 0..20 {
            let known = self.mac.received.iter().rev().find(|message| message["type"] == "phones.holds").and_then(|message| message["holds"].get(0).cloned());
            if let Some(order) = known.filter(|order| order["open"] == open) {
                return order;
            }
            self.mac.received.clear();
            self.mac.until(Some("phones.holds")).await;
        }
        panic!("no order with open = {open}");
    }

    async fn run(&mut self, id: &str, on_mac: bool) -> Value {
        queue_run_since(&self.db, id, 5, Some(if on_mac { MAC } else { RUNTIME })).await;
        wake(&self.db).await;
        next_lease(if on_mac { &mut self.mac } else { &mut self.linux }).await
    }

    fn attach(&self, lease: &Value) -> tokio::task::JoinHandle<Result<Value, String>> {
        self.ask(lease, "android-device")
    }

    fn ask(&self, lease: &Value, needs: &str) -> tokio::task::JoinHandle<Result<Value, String>> {
        let needs = needs.to_owned();
        let (http, base, token) = (self.server.http.clone(), self.server.base.clone(), lease_token(lease).to_owned());
        tokio::spawn(async move {
            let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "attach_device", "arguments": { "needs": needs } } });
            let answer: Value = http.post(format!("{base}/api/mcp")).bearer_auth(token).json(&body).send().await.unwrap().json().await.unwrap();
            let content = answer["result"]["structuredContent"].clone();
            if answer["result"]["isError"] == true { Err(content["error"].to_string()) } else { Ok(content) }
        })
    }

    async fn has(&self, what: &str) {
        wait_for(&self.db, &format!("select exists (select 1 from {what})")).await;
    }

    async fn close(self) {
        drop(self.server);
        self.db.close().await;
        self.database.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_run_gets_a_phone_only_once_the_last_one_is_shut_out_and_cleaned_up() {
    let Some(mut bench) = Bench::open().await else { return };
    let (first, second) = (bench.run("first", true).await, bench.run("second", true).await);

    let attaching = bench.attach(&first);
    let order = bench.order(true).await;
    assert_eq!((&order["hardwareId"], &order["leaseId"]), (&json!("SERIAL1"), &first["leaseId"]));
    assert!(!attaching.is_finished(), "the phone is not promised before its computer opened it");
    bench.answers(&order, "open", &[]).await;
    let attached = attaching.await.unwrap().unwrap();
    assert_eq!((&attached["status"], &attached["devices"][0]["here"], &attached["devices"][0]["serial"]), (&json!("attached"), &json!(true), &json!("SERIAL1")), "{attached}");
    let shown = bench.server.call("GET", "/api/devices", None).await.1.to_string();
    assert!(shown.contains(r#""runId":"first""#) && !shown.contains("SERIAL1"), "{shown}");

    bench.mac.received.clear();
    let unseen = async {
        let exec = bench.mac.until(Some("phone.exec")).await;
        assert_eq!(exec["source"]["path"], "/sandbox/app.apk");
        bench.mac.send(json!({ "type": "workspace.exec.result", "requestId": exec["requestId"], "ok": false, "detail": "not there", "exitCode": 66 })).await;
    };
    let install = json!({ "op": "install", "path": "/sandbox/app.apk" });
    let (answer, ()) = tokio::join!(run_tool(&bench.server, lease_token(&first), "use_device", install), unseen);
    assert_eq!(answer.unwrap()["status"], "upload", "a sandboxed run hands its app over");

    let waiting = bench.attach(&second);
    bench.has("device_waits where run_id = 'second'").await;
    bench.answers(&order, "open", &["com.example.first"]).await;
    bench.has("device_holds where installed @> '[\"com.example.first\"]'").await;
    complete(&mut bench.mac, &first).await;
    let closing = bench.order(false).await;
    assert_eq!((&closing["holdId"], &closing["installed"]), (&order["holdId"], &json!(["com.example.first"])));
    bench.answers(&closing, "closed", &["com.example.first"]).await;
    bench.has("device_holds where run_id = 'first' and state = 'cleaning'").await;
    assert!(!waiting.is_finished());
    bench.answers(&closing, "cleaned", &["com.example.first"]).await;
    let next = bench.order(true).await;
    assert_eq!(next["leaseId"], second["leaseId"]);
    bench.answers(&next, "open", &[]).await;
    assert_eq!(waiting.await.unwrap().unwrap()["status"], "attached");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_loses_a_phone_that_stays_away_or_that_it_does_not_use_while_another_waits() {
    let Some(mut bench) = Bench::open().await else { return };
    let (first, second) = (bench.run("first", true).await, bench.run("second", true).await);
    let attaching = bench.attach(&first);
    let order = bench.order(true).await;
    bench.answers(&order, "open", &[]).await;
    attaching.await.unwrap().unwrap();

    execute(&bench.db, "update device_holds set used_at = now() - interval '11 minutes'").await;
    run_tool(&bench.server, lease_token(&first), "list_devices", json!({})).await.unwrap();
    bench.has("device_holds where state = 'held'").await;
    let waiting = bench.attach(&second);
    let order = bench.order(false).await;
    bench.answers(&order, "cleaned", &[]).await;
    let order = bench.order(true).await;
    bench.answers(&order, "open", &["com.example.second"]).await;
    waiting.await.unwrap().unwrap();
    bench.has("events where run_id = 'first' and payload->>'message' like 'Gave Pixel 9a back: this run did not use it%'").await;

    bench.mac.send(json!({ "type": "phones.report", "phones": [] })).await;
    bench.has("device_holds where state = 'held' and absent_since is not null").await;
    bench.mac.received.clear();
    let kept = bench.order(true).await;
    assert_eq!(kept["holdId"], order["holdId"], "a phone that is away for a moment stays open for its run");
    execute(&bench.db, "update device_holds set absent_since = now() - interval '4 minutes', rebooting = true").await;
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    bench.has("device_holds where state = 'held'").await;
    execute(&bench.db, "update device_holds set rebooting = false").await;
    bench.has("device_holds where state = 'closing'").await;
    bench.has("events where run_id = 'second' and payload->>'message' = 'Gave Pixel 9a back: it has been away for too long'").await;

    bench.says(Value::Null).await;
    let order = bench.order(false).await;
    assert_eq!(order["installed"], json!(["com.example.second"]), "a phone that returns is cleaned before anyone gets it");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_on_another_computer_is_used_through_that_computer_and_a_refused_one_is_taken_back() {
    let Some(mut bench) = Bench::open().await else { return };
    let lease = bench.run("far", false).await;
    let token = lease_token(&lease).to_owned();
    let none = run_tool(&bench.server, &token, "use_device", json!({ "op": "launch", "app": "com.example" })).await.unwrap_err();
    assert!(none.contains("Attach one first"), "{none}");
    let attaching = bench.attach(&lease);
    let order = bench.order(true).await;
    bench.answers(&order, "open", &[]).await;
    let attached = attaching.await.unwrap().unwrap();
    assert!(attached["message"].as_str().unwrap().contains("It is connected to Mac Studio, so `adb` here does not reach it"), "{attached}");

    let install = json!({ "op": "install", "path": "/work/app.apk" });
    let slot = run_tool(&bench.server, &token, "use_device", install.clone()).await.unwrap();
    assert_eq!(slot["status"], "upload");
    let url = format!("{}{}", bench.server.base, slot["url"].as_str().unwrap());
    let put = |token: String| bench.server.http.put(&url).bearer_auth(token).body("APK").send();
    assert_eq!(put(token.clone()).await.unwrap().status(), 401);
    assert_eq!(put(slot["fileToken"].as_str().unwrap().into()).await.unwrap().status(), 204);
    let mut again = install;
    again["fileId"] = slot["fileId"].clone();
    bench.mac.received.clear();
    let carried_out = async {
        let exec = bench.mac.until(Some("phone.exec")).await;
        bench.mac.send(json!({ "type": "workspace.exec.result", "requestId": exec["requestId"], "ok": true, "detail": "Installed." })).await;
        exec
    };
    let (done, exec) = tokio::join!(run_tool(&bench.server, &token, "use_device", again), carried_out);
    assert_eq!(done.unwrap()["message"], "Installed.");
    assert_eq!((&exec["op"], &exec["holdId"], &exec["source"]["url"], &exec["source"]["name"]), (&json!("install"), &order["holdId"], &slot["url"], &json!("app.apk")));
    let got = bench.server.http.get(&url).bearer_auth(exec["source"]["token"].as_str().unwrap()).send().await.unwrap();
    assert_eq!(got.text().await.unwrap(), "APK");

    let id: String = sqlx::query_scalar("select id from attached_devices").fetch_one(&bench.db).await.unwrap();
    assert_eq!(bench.server.call("POST", &format!("/api/attached-devices/{id}/permission"), Some(&json!({ "allowed": "no" }))).await.0, 200);
    bench.order(false).await;
    bench.has("events where run_id = 'far' and payload->>'message' = 'Gave Pixel 9a back: you no longer let agents use it'").await;
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_adb_reaches_a_phone_on_another_computer_when_both_workers_can() {
    let Some(mut bench) = Bench::open().await else { return };
    for (worker, name) in [(&mut bench.linux, "Linux box"), (&mut bench.mac, "Mac Studio")] {
        worker.capabilities["reach"] = json!(true);
        worker.hello_with("inc_dispatch", json!({ "name": name, "facts": [{ "key": "toolchain.android-sdk", "value": "36" }] })).await;
        worker.until(Some("hello.ok")).await;
    }
    bench.has_made(&[]).await;
    let lease = bench.run("far", false).await;
    let token = lease_token(&lease).to_owned();
    let link = json!({ "device": "Mac Studio", "phones": true });
    assert!(run_tool(&bench.server, &token, "link_device", link.clone()).await.unwrap_err().contains("Attach one first"));

    let attaching = bench.attach(&lease);
    let name = bench.asked_for(1).await.remove(0);
    bench.has_made(&[made(&name, "phone", Value::Null)]).await;
    let order = bench.order(true).await;
    bench.has_made(&[made(&name, "phone", opened(&order, "open"))]).await;
    let attached = attaching.await.unwrap().unwrap();
    assert!(attached["message"].as_str().unwrap().contains(&format!("reaches it over the network (serial {name})")), "{attached}");
    assert_eq!(bench.far(1).await, json!([{ "leaseId": lease["leaseId"], "hardwareId": name, "address": "emulator-5584", "deviceId": MAC, "computer": "Mac Studio" }]));

    bench.mac.received.clear();
    let connects = async {
        let order = bench.mac.until(Some("device.link")).await;
        bench.mac.send(json!({ "type": "workspace.exec.result", "requestId": order["requestId"], "ok": true, "detail": "" })).await;
        order
    };
    let (linked, order) = tokio::join!(run_tool(&bench.server, &token, "link_device", link), connects);
    assert_eq!((&linked.unwrap()["status"], &order["phonesOnly"], &order["leaseId"]), (&json!("ready"), &json!(true), &lease["leaseId"]));

    bench.linux.received.clear();
    bench.mac.socket = None;
    bench.has("runtimes where id = 'rt_mac' and status = 'offline'").await;
    bench.linux.send(json!({ "type": "phones.report", "phones": [] })).await;
    bench.far(1).await;

    run_tool(&bench.server, &token, "detach_device", json!({})).await.unwrap();
    bench.far(0).await;
    bench.close().await;
}

fn template(form: &str) -> Value {
    json!({ "platform": "android", "name": format!("Android {form} emulator"), "facts": [{ "key": "os.version", "value": "17" }, { "key": "form", "value": form }] })
}

fn made(name: &str, form: &str, access: Value) -> Value {
    let template = template(form);
    json!({ "hardwareId": name, "platform": "android", "physical": false, "name": template["name"], "attention": null, "facts": template["facts"], "access": access, "address": "emulator-5584" })
}

fn opened(order: &Value, state: &str) -> Value {
    json!({ "holdId": order["holdId"], "state": state, "installed": [], "updated": [], "idleSeconds": 0, "rebooting": false, "failures": 0, "problem": null })
}

impl Bench {
    /// The Mac reports these emulators, and that it can make a phone, a tablet and a foldable.
    async fn has_made(&mut self, devices: &[Value]) {
        self.mac.received.clear();
        self.mac.send(json!({ "type": "phones.report", "phones": devices, "makes": [template("phone"), template("tablet"), template("foldable")] })).await;
    }

    /// The names of the emulators the Mac is told to keep, once there are this many.
    async fn asked_for(&mut self, count: usize) -> Vec<String> {
        for _ in 0..20 {
            let told = self.mac.received.iter().rev().find(|message| message["type"] == "phones.holds").and_then(|message| message["made"].as_array().cloned()).unwrap_or_default();
            if told.len() == count {
                return told.iter().map(|device| device["name"].as_str().unwrap().to_owned()).collect();
            }
            self.mac.received.clear();
            self.mac.until(Some("phones.holds")).await;
        }
        panic!("the Mac was never told to keep {count}");
    }

    /// The phones on other computers that the Linux box shows its runs, once there are this many.
    async fn far(&mut self, count: usize) -> Value {
        for _ in 0..20 {
            let told = self.linux.received.iter().rev().find(|message| message["type"] == "phones.holds").map(|message| message["far"].clone());
            if let Some(far) = told.filter(|far| far.as_array().is_some_and(|far| far.len() == count)) {
                return far;
            }
            self.linux.received.clear();
            self.linux.until(Some("phones.holds")).await;
        }
        panic!("the Linux box was never told of {count}");
    }

    async fn is_free(&self) {
        self.has("attached_devices d where template is not null and not exists (select 1 from device_holds h where h.device_id = d.id)").await;
    }

    async fn made(&self, state: &str) -> i64 {
        sqlx::query_scalar("select count(*) from attached_devices where template is not null and state = $1").bind(state).fetch_one(&self.db).await.unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_emulator_is_made_for_the_first_run_that_needs_one_and_kept_for_the_next() {
    let Some(mut bench) = Bench::open().await else { return };
    bench.has_made(&[]).await;
    let (first, second) = (bench.run("first", true).await, bench.run("second", true).await);
    let attaching = bench.attach(&first);
    let name = bench.asked_for(1).await.remove(0);
    assert!(name.starts_with("ap-"), "{name}");
    assert_eq!(bench.made("making").await, 1, "it is known before its computer has made it");
    assert!(!attaching.is_finished());

    bench.has_made(&[made(&name, "phone", Value::Null)]).await;
    let order = bench.order(true).await;
    assert_eq!(order["hardwareId"], json!(name));
    bench.has_made(&[made(&name, "phone", opened(&order, "open"))]).await;
    let attached = attaching.await.unwrap().unwrap();
    assert_eq!((&attached["devices"][0]["kind"], &attached["devices"][0]["serial"]), (&json!("emulator"), &json!("emulator-5584")), "{attached}");
    let id = attached["devices"][0]["id"].as_str().unwrap().to_owned();
    let reset = format!("/api/attached-devices/{id}/reset");
    assert_eq!(bench.server.call("POST", &reset, None).await.0, 409);

    complete(&mut bench.mac, &first).await;
    let order = bench.order(false).await;
    bench.has_made(&[made(&name, "phone", opened(&order, "cleaned"))]).await;
    bench.is_free().await;
    let attaching = bench.attach(&second);
    let order = bench.order(true).await;
    assert_eq!((&order["hardwareId"], &order["leaseId"]), (&json!(name), &second["leaseId"]));
    bench.has_made(&[made(&name, "phone", opened(&order, "open"))]).await;
    attaching.await.unwrap().unwrap();

    complete(&mut bench.mac, &second).await;
    let order = bench.order(false).await;
    bench.has_made(&[made(&name, "phone", opened(&order, "cleaned"))]).await;
    bench.is_free().await;
    assert_eq!(bench.server.call("POST", &reset, None).await.0, 200);
    bench.asked_for(0).await;
    assert_eq!(bench.made("removing").await, 1, "it counts until its computer has deleted it");
    bench.has_made(&[]).await;
    bench.has("runtimes where not exists (select 1 from attached_devices where template is not null)").await;
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fourth_emulator_takes_the_place_of_the_one_unused_longest_and_never_of_one_in_use() {
    let Some(mut bench) = Bench::open().await else { return };
    let first = bench.run("first", true).await;
    for (name, form, days) in [("ap-held", "phone", 9), ("ap-old", "phone", 5), ("ap-new", "phone", 1)] {
        execute(
            &bench.db,
            &format!(
                "insert into attached_devices (id, parent_id, platform, physical, hardware_id, name, allowed, state, template, used_at)
                 values ('{name}', '{MAC}', 'android', false, '{name}', 'Android {form} emulator', 'yes', 'ready', '{}', now() - interval '{days} days')",
                template(form)
            ),
        )
        .await;
    }
    execute(&bench.db, &format!("insert into device_holds (id, device_id, run_id, lease_id, state) values ('hold_1', 'ap-held', 'first', '{}', 'held')", first["leaseId"].as_str().unwrap())).await;
    let all = |names: &[&str]| names.iter().map(|name| made(name, if name.len() > 7 { "tablet" } else { "phone" }, Value::Null)).collect::<Vec<_>>();
    bench.has_made(&all(&["ap-held", "ap-old", "ap-new"])).await;
    bench.asked_for(3).await;

    let second = bench.run("second", true).await;
    let asking = bench.ask(&second, "android-device,form=tablet");
    let watch = async {
        assert_eq!(bench.mac.until(Some("phones.holds")).await["made"].as_array().unwrap().iter().map(|device| device["name"].clone()).collect::<Vec<_>>(), [json!("ap-held"), json!("ap-new")]);
        let (removing, making): (i64, i64) = sqlx::query_as("select count(*) filter (where state = 'removing'), count(*) filter (where state = 'making') from attached_devices").fetch_one(&bench.db).await.unwrap();
        assert_eq!((removing, making), (1, 0), "the new one waits until the old one is gone");
        let left = json!({ "type": "phones.report", "phones": all(&["ap-held", "ap-new"]), "makes": [template("phone"), template("tablet")] });
        bench.mac.send(left).await;
        bench.asked_for(3).await
    };
    let ordered = watch.await;
    asking.abort();
    assert_eq!(ordered[..2], ["ap-held", "ap-new"]);
    bench.has("attached_devices where state = 'making' and name = 'Android tablet emulator'").await;
    bench.close().await;
}
