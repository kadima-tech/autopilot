mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::{admit, Worker, KEY, RUNTIME};
use support::{start, Database, Server};

const CAPABILITIES: fn() -> Value = || json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["shared"], "desktop": true, "desktopKinds": [] });

async fn device(server: &Server) -> Value {
    let (status, answer) = server.call("GET", "/api/devices", None).await;
    assert_eq!(status, 200, "{answer}");
    answer["devices"].as_array().unwrap().iter().find(|device| device["id"] == RUNTIME).cloned().unwrap_or(Value::Null)
}

fn facts(device: &Value) -> Vec<String> {
    let text = |fact: &Value, key: &str| fact[key].as_str().unwrap().to_string();
    device["facts"].as_array().unwrap().iter().map(|fact| format!("{}={} {}", text(fact, "key"), text(fact, "value"), text(fact, "source"))).collect()
}

async fn reported(worker: &mut Worker, more: Value) {
    worker.hello_with("inc_dispatch", more).await;
    worker.until(Some("hello.ok")).await;
}

async fn tool(server: &Server, token: &str, name: &str) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": {} } });
    let response = server.http.post(format!("{}/api/mcp", server.base)).bearer_auth(token).json(&body).send().await.unwrap();
    response.json::<Value>().await.unwrap()["result"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_tells_what_it_has_and_a_person_adds_what_cannot_be_measured() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, CAPABILITIES()).await;
    admit(&server, &mut worker).await;

    let older = device(&server).await;
    assert_eq!(facts(&older), ["arch=x64 probed", "os=linux probed"], "a worker that sends no facts still has its system");
    assert_eq!(older["host"], json!({ "id": "host_rt_parity", "name": "Parity worker", "drivers": [] }));

    let drivers = json!([{ "driver": "docker", "ready": false, "problem": "Docker is not running" }]);
    let all = json!([{ "key": "kind", "value": "vm" }, { "key": "toolchain.rust", "value": "1.92.0" }, { "key": "kvm", "value": "true" }]);
    reported(&mut worker, json!({ "facts": all, "drivers": drivers })).await;
    let now = device(&server).await;
    assert_eq!(facts(&now), ["arch=x64 probed", "kvm=true probed", "os=linux probed", "toolchain.rust=1.92.0 probed"]);
    assert_eq!((&now["kind"], &now["online"], &now["host"]["drivers"]), (&json!("vm"), &json!(true), &drivers));

    let compared = server.call("GET", "/api/devices?needs=linux,rust%3E%3D2,docker", None).await;
    let found = compared.1["matches"].as_array().unwrap().iter().find(|found| found["deviceId"] == RUNTIME);
    assert_eq!(found, Some(&json!({ "deviceId": RUNTIME, "missing": ["it has Rust 1.92.0", "it has no working Docker"] })), "{}", compared.1);
    assert_eq!(server.call("GET", "/api/devices?needs=linux,Not%20A%20Need", None).await.0, 400);

    let path = format!("/api/devices/{RUNTIME}/facts");
    let (status, answer) = server.call("POST", &path, Some(&json!({ "key": "access.gcloud", "value": "proj-x" }))).await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = server.call("POST", &path, Some(&json!({ "key": "toolchain.go", "value": "1.20" }))).await;
    assert_eq!(status, 200, "{answer}");
    let (status, answer) = server.call("POST", &path, Some(&json!({ "key": "toolchain.rust", "value": "1.0" }))).await;
    assert_eq!(status, 409, "{answer}");
    assert!(answer["error"].as_str().unwrap().contains("1.92.0"), "{answer}");
    assert_eq!(server.call("POST", &path, Some(&json!({ "key": "Not A Key" }))).await.0, 400);
    assert_eq!(server.call("POST", "/api/devices/rt_nope/facts", Some(&json!({ "key": "net.vpn" }))).await.0, 404);

    let fewer = json!([{ "key": "toolchain.rust", "value": "1.93.0" }, { "key": "toolchain.go", "value": "1.25.1" }]);
    reported(&mut worker, json!({ "facts": fewer, "drivers": drivers })).await;
    let changed = device(&server).await;
    assert_eq!(changed["kind"], "physical");
    assert_eq!(
        facts(&changed),
        ["access.gcloud=proj-x declared", "arch=x64 probed", "os=linux probed", "toolchain.go=1.25.1 probed", "toolchain.rust=1.93.0 probed"],
        "what is gone is dropped, what a person said stays, and a measurement wins over a declaration"
    );

    for key in ["access.gcloud", "toolchain.go"] {
        assert_eq!(server.call("DELETE", &format!("{path}/{key}"), None).await.0, 200, "{key}");
    }
    assert_eq!(server.call("DELETE", &format!("{path}/toolchain.rust"), None).await.0, 404, "a measured fact is not a person's to remove");
    assert_eq!(facts(&device(&server).await).len(), 4);

    server.call("POST", &format!("/api/runtimes/{RUNTIME}/remove"), None).await;
    assert!(device(&server).await.is_null(), "a removed computer is no device");
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_and_granted_clients_list_the_devices_work_can_run_on() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, CAPABILITIES()).await;
    admit(&server, &mut worker).await;
    worker.hello("inc_dispatch").await;
    let ok = worker.until(Some("hello.ok")).await;
    let ids = |result: &Value| -> Vec<String> {
        result["structuredContent"]["devices"].as_array().unwrap_or_else(|| panic!("{result}")).iter().map(|device| device["id"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(ids(&tool(&server, ok["toolbelt"]["token"].as_str().unwrap(), "list_devices").await), [RUNTIME], "only approved computers");

    let client = |body: Value| {
        let server = &server;
        async move { server.call("POST", "/api/mcp/clients", Some(&body)).await.1["token"].as_str().unwrap().to_string() }
    };
    sqlx::query("insert into projects (id, name, slug) values ('proj_dev', 'Devices', 'devices')").execute(&db).await.unwrap();
    assert_eq!(ids(&tool(&server, &client(json!({ "name": "Laptop", "projectId": "proj_dev" })).await, "list_devices").await), [RUNTIME]);
    let refused = tool(&server, &client(json!({ "name": "Stranger" })).await, "list_devices").await;
    assert_eq!(refused["isError"], true, "{refused}");
}

async fn seed_desktop_run(db: &PgPool) {
    for statement in [
        r#"insert into projects (id, name, slug, configuration) values ('proj_desk', 'Desk', 'desk', '{"virtualDesktop":{"enabled":true,"kind":"macos"}}')"#,
        "insert into workstreams (id, project_id, title, branch) values ('ws_desk', 'proj_desk', 'Desk', 'desk')",
        "insert into tasks (id, workstream_id, title) values ('task_desk', 'ws_desk', 'T')",
        "insert into runs (id, task_id, workstream_id, adapter, status, runtime_id) values ('run_desk', 'task_desk', 'ws_desk', 'scripted', 'running', 'rt_parity')",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values ('lease_desk', 'run_desk', 'rt_parity', 1, now() + interval '1 hour', 'active', 'tok-desk')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_desktop_the_computer_cannot_start_is_refused_with_its_own_reason() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, CAPABILITIES()).await;
    admit(&server, &mut worker).await;
    let reason = "this kind of virtual desktop needs an Apple Silicon Mac";
    reported(&mut worker, json!({ "facts": [], "drivers": [{ "driver": "tart", "ready": false, "problem": reason }] })).await;
    seed_desktop_run(&db).await;

    let asked = server.http.post(format!("{}/api/agent/tools/desktop/start", server.base)).bearer_auth("tok-desk").json(&json!({})).send();
    let answering = async {
        let request = worker.until(Some("desktop.exec")).await;
        assert_eq!(request["kind"], "macos");
        worker.send(json!({ "type": "workspace.exec.result", "requestId": request["requestId"], "ok": false, "detail": reason })).await;
    };
    let (answer, ()) = tokio::join!(asked, answering);
    let body = answer.unwrap().text().await.unwrap();
    assert!(body.contains(reason) && !body.contains("too old"), "{body}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_from_an_older_build_gets_its_host_at_the_next_start() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    sqlx::query("insert into runtimes (id, name, token, machine_id, approval_state) values ('rt_old', 'Old Mac', 'tok', 'mach_old', 'approved')").execute(&db).await.unwrap();
    for _ in 0..2 {
        autopilot_server::db::apply_schema(&db).await.unwrap();
    }
    let (_, answer) = server.call("GET", "/api/devices", None).await;
    let old = answer["devices"].as_array().unwrap().iter().find(|device| device["id"] == "rt_old").unwrap();
    assert_eq!((&old["host"]["id"], &old["host"]["name"], &old["kind"]), (&json!("host_rt_old"), &json!("Old Mac"), &json!("physical")));
}
