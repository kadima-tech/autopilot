//! A host that makes devices, played by a fake worker: what it is told, and what its answers lead to.

mod support;

use autopilot_contracts::handoff::{open_package, package_digest, seal_package, HandoffRecipient, PACKAGE_DIGEST_HEADER, PACKAGE_KEYS_HEADER};
use autopilot_contracts::harness_credentials::{create_vault_key, sealed_box_public_key_for};
use serde_json::{json, Value};
use sqlx::PgPool;

use support::git::{commit, git};
use support::worker::{admit_with, answer_probe, complete, execute, gets_no_lease, lease_token, next_lease, run_tool, wait_for, wake, with, HeldBack, Rival, Worker, RUNTIME, SETTLE};
use support::{start, Database, Server};

const DEVICE_TOKEN: &str = "a-token-the-worker-in-the-container-chose-0123456789";

/// A project with one repository, and one computer with Docker that makes containers.
struct Bench {
    database: Database,
    server: Server,
    db: PgPool,
    secret: String,
    key: &'static str,
    host: Worker,
    drivers: Value,
}

/// What the worker finds in a device made from the Linux template.
const PROMISED: [(&str, &str); 5] = [("harness.claude", "2"), ("harness.codex", "1"), ("harness.opencode", "1"), ("toolchain.node", "22.1.0"), ("toolchain.python", "3.13.5")];

fn capabilities(more: Value) -> Value {
    with(&json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["shared"], "envSwitch": true }), more)
}

impl Bench {
    async fn open() -> Option<Bench> {
        Self::with_host(json!({ "makesDevices": true })).await
    }

    async fn with_host(offers: Value) -> Option<Bench> {
        Self::with_drivers(offers, &["docker"]).await
    }

    /// A Mac on which every driver is ready.
    async fn on_a_mac() -> Option<Bench> {
        let all = ["docker", "apple-container", "tart"];
        Self::with_drivers(json!({ "makesDevices": true, "deviceDrivers": all }), &all).await
    }

    async fn with_drivers(offers: Value, ready: &[&str]) -> Option<Bench> {
        let database = Database::open().await?;
        let data_dir = database.data_dir();
        let source = data_dir.join("source");
        std::fs::create_dir_all(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        commit(&source, "README.md", "hello\n", "Initial commit");
        std::fs::create_dir_all(data_dir.join("repos")).unwrap();
        let mirror = data_dir.join("repos/repo_md.git");
        git(&data_dir, &["clone", "-q", "--bare", source.to_str().unwrap(), mirror.to_str().unwrap()]);
        let server = start(&data_dir, &database.url).await;
        let db = database.pool().await;
        execute(&db, "insert into projects (id, name, slug) values ('proj_md', 'Made', 'made')").await;
        execute(&db, &format!("insert into repos (id, project_id, name, mirror_path) values ('repo_md', 'proj_md', 'app', '{}')", mirror.display())).await;
        let secret = create_vault_key().unwrap();
        let key: &'static str = Box::leak(sealed_box_public_key_for(&secret).unwrap().into_boxed_str());
        let drivers: Value = ready.iter().map(|driver| json!({ "driver": driver, "ready": true, "problem": null })).collect();
        let mut host = Worker::connect_as(&server, RUNTIME, key, capabilities(offers)).await;
        admit_with(&server, &mut host, json!({ "name": "Studio", "drivers": drivers })).await;
        Some(Bench { database, server, db, secret, key, host, drivers })
    }

    async fn queue(&self, id: &str, needs: &[&str]) {
        for statement in [
            format!("insert into workstreams (id, project_id, repo_id, title, branch, base_branch, repo_ready) values ('ws_{id}', 'proj_md', 'repo_md', '{id}', 'work/{id}', 'main', true)"),
            format!("insert into tasks (id, workstream_id, title) values ('task_{id}', 'ws_{id}', 'Task')"),
        ] {
            execute(&self.db, &statement).await;
        }
        self.again(id, id, needs).await;
    }

    /// Another run of the same workstream.
    async fn again(&self, of: &str, id: &str, needs: &[&str]) {
        let needs: Vec<Value> = needs.iter().map(|need| json!({ "need": need, "strength": "must", "origin": "ticket", "because": null })).collect();
        execute(&self.db, &format!("insert into runs (id, task_id, workstream_id, adapter, status, needs) values ('{id}', 'task_{of}', 'ws_{of}', 'scripted', 'queued', '{}')", json!(needs))).await;
        wake(&self.db).await;
    }

    /// What the host is to have, as the answer to what it says it has.
    async fn report(&mut self, devices: Value) -> Vec<Value> {
        self.report_without(devices, json!([])).await
    }

    /// The same from a host on which some drivers do not answer.
    async fn report_without(&mut self, devices: Value, silent: Value) -> Vec<Value> {
        self.host.received.clear();
        self.host.send(json!({ "type": "devices.report", "devices": devices, "silent": silent })).await;
        self.answered().await
    }

    /// Queues `run_a` and has it work on a device that is made for it.
    async fn works_on_a_device(&mut self) -> (String, Worker) {
        self.queue("run_a", &["isolated"]).await;
        let (id, mut device) = self.start_device("run_a").await;
        device.until(Some("lease")).await;
        (id, device)
    }

    async fn says_it_failed(&mut self, id: &str) {
        self.host.received.clear();
        self.host.send(json!({ "type": "devices.report", "devices": [{ "deviceId": id, "state": "failed", "detail": "its container is no longer there" }], "silent": [] })).await;
    }

    async fn answered(&mut self) -> Vec<Value> {
        self.host.until(Some("devices.made")).await;
        let last = self.host.received.iter().rfind(|frame| frame["type"] == "devices.made").unwrap();
        last["devices"].as_array().unwrap().clone()
    }

    async fn device_of(&self, run: &str) -> String {
        let made = format!("from device_claims c join made_devices m using (device_id) where c.holder_id = 'ws_{run}' and m.state in ('creating', 'ready')");
        wait_for(&self.db, &format!("select exists (select 1 {made})")).await;
        sqlx::query_scalar(&format!("select m.device_id {made}")).fetch_one(&self.db).await.unwrap()
    }

    /// Plays the worker inside a device that says hello.
    async fn hello(&self, id: &str, hello: Value) -> Worker {
        let id: &'static str = Box::leak(id.to_owned().into_boxed_str());
        let mut device = Worker::connect_as(&self.server, id, self.key, capabilities(json!({}))).await;
        let facts: Vec<Value> = PROMISED.iter().map(|(key, value)| json!({ "key": key, "value": value })).collect();
        let hello = with(&json!({ "name": id, "token": DEVICE_TOKEN, "machineId": id, "facts": facts }), hello);
        device.hello_with(&format!("inc_{id}"), hello).await;
        device
    }

    /// The code a device's hello is refused with.
    async fn refused(&self, id: &str, hello: Value) -> Option<u16> {
        let mut device = self.hello(id, hello).await;
        device.until(None).await;
        device.closed.map(|(code, _)| code)
    }

    /// Has the host make the device for a run, and connects its worker.
    async fn start_device(&mut self, run: &str) -> (String, Worker) {
        let id = self.device_of(run).await;
        let device = self.admit(&id).await;
        (id, device)
    }

    /// Connects the worker of a device with the ticket its host was given.
    async fn admit(&self, id: &str) -> Worker {
        self.admit_saying(id, json!({})).await
    }

    async fn admit_saying(&self, id: &str, more: Value) -> Worker {
        let ticket: String = sqlx::query_scalar("select ticket from made_devices where device_id = $1").bind(id).fetch_one(&self.db).await.unwrap();
        let mut device = self.hello(id, with(&json!({ "ticket": ticket }), more)).await;
        let ok = device.until(Some("hello.ok")).await;
        answer_probe(&mut device, &ok).await;
        device
    }

    /// A workstream with a device of its own that has finished its run.
    async fn finished(&mut self, run: &str) -> (String, Worker) {
        self.queue(run, &["isolated"]).await;
        let (id, mut device) = self.start_device(run).await;
        let lease = device.until(Some("lease")).await;
        assert_eq!(lease["runId"], *run);
        complete(&mut device, &lease).await;
        wait_for(&self.db, &format!("select status = 'completed' from runs where id = '{run}'")).await;
        (id, device)
    }

    /// A run that needs a device, of a project with services.
    async fn queue_with_services(&self) {
        let data_dir = self.database.data_dir();
        let (source, mirror) = (data_dir.join("source-svc"), data_dir.join("repos/repo_svc_md.git"));
        std::fs::create_dir_all(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        commit(&source, "compose.yaml", "services:\n  db:\n    image: postgres:17-alpine\n    ports: ['5432:5432']\n    x-autopilot: true\n", "Initial commit");
        git(&data_dir, &["clone", "-q", "--bare", source.to_str().unwrap(), mirror.to_str().unwrap()]);
        for statement in [
            "insert into projects (id, name, slug) values ('proj_svc_md', 'Services', 'services')".to_owned(),
            format!("insert into repos (id, project_id, name, mirror_path, default_branch) values ('repo_svc_md', 'proj_svc_md', 'svc', '{}', 'main')", mirror.display()),
            "insert into workstreams (id, project_id, repo_id, title, branch, base_branch, repo_ready) values ('ws_svc', 'proj_svc_md', 'repo_svc_md', 'svc', 'work/svc', 'main', true)".to_owned(),
            "insert into tasks (id, workstream_id, title) values ('task_svc', 'ws_svc', 'Task')".to_owned(),
        ] {
            execute(&self.db, &statement).await;
        }
        self.again("svc", "svc", &["isolated"]).await;
        self.waits("svc", "its worker does not run services for the devices it makes").await;
    }

    /// The host says hello again: now it runs services for its devices, and has these drivers.
    async fn host_runs_services(&mut self, drivers: Value) {
        let docker = json!({ "installed": true, "running": true, "loopback": true, "version": "29", "problem": null, "checkedAt": "2026-12-24T00:00:00Z" });
        self.host.capabilities = with(&self.host.capabilities, json!({ "deviceServices": true, "docker": docker }));
        self.host.hello_with("inc_dispatch", json!({ "name": "Studio", "drivers": drivers })).await;
    }

    async fn nothing_to_save(&self, device: &mut Worker) {
        let ask = device.until(Some("device.rescue")).await;
        device.send(json!({ "type": "workspace.exec.result", "requestId": ask["requestId"], "ok": true, "detail": "nothing to save" })).await;
    }

    async fn share(&self) {
        let (status, answer) = self.server.call("POST", &format!("/api/devices/{RUNTIME}/facts"), Some(&json!({ "key": "shared" }))).await;
        assert_eq!(status, 200, "{answer}");
    }

    /// Whether what the run asked was taken back, in the approval and in its activity.
    async fn withdrawn(&self, run: &str) -> bool {
        let taken_back = "select exists (select 1 from approvals a join events e on e.payload->>'approvalId' = a.id where a.run_id = $1 and a.status = 'withdrawn' and e.type = 'approval.resolved' and e.payload->>'withdrawn' = 'true')";
        sqlx::query_scalar(taken_back).bind(run).fetch_one(&self.db).await.unwrap()
    }

    async fn waits(&self, run: &str, text: &str) {
        wait_for(&self.db, &format!("select coalesce(waiting, '') like '%{text}%' from runs where id = '{run}'")).await;
    }

    async fn close(self) {
        drop(self.server);
        self.db.close().await;
        self.database.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_no_computer_can_take_gets_a_device_that_lives_as_long_as_its_workstream() {
    let Some(mut bench) = Bench::open().await else { return };
    bench.queue("plain", &[]).await;
    let lease = next_lease(&mut bench.host).await;
    assert_eq!(lease["runId"], "plain", "work that fits a computer of the user's own runs there");
    bench.queue("full", &[]).await;
    bench.queue("full_too", &[]).await;
    bench.waits("full", "").await;
    let made: i64 = sqlx::query_scalar("select count(*) from made_devices").fetch_one(&bench.db).await.unwrap();
    assert_eq!(made, 0, "a queue alone makes no device");

    bench.queue("run_a", &["isolated"]).await;
    let id = bench.device_of("run_a").await;
    let wanted = bench.report(json!([{ "deviceId": id, "state": "making", "detail": "downloading its image" }])).await;
    assert_eq!((wanted.len(), &wanted[0]["deviceId"], &wanted[0]["driver"], &wanted[0]["image"]), (1, &json!(id), &json!("docker"), &json!("autopilot-device")));
    bench.waits("run_a", "downloading its image").await;

    let refused = bench.refused(&id, json!({ "ticket": "another" })).await;
    assert_eq!(refused, Some(4001), "only its own ticket lets a device in");
    let refused = bench.refused(&id, json!({ "token": support::TOKEN })).await;
    assert_eq!(refused, Some(4001), "the workers' shared token does not");

    let (_, mut device) = bench.start_device("run_a").await;
    let settings = bench.server.call("GET", "/api/vault/settings", None).await.1;
    let computers: Vec<&Value> = settings["computers"].as_array().unwrap().iter().filter(|computer| computer["online"] == true).map(|computer| &computer["name"]).collect();
    assert_eq!(computers, ["Studio"], "a made device is not one of the user's computers");
    let lease = device.until(Some("lease")).await;
    assert_eq!(lease["runId"], "run_a");
    let ticket: Option<String> = sqlx::query_scalar("select ticket from made_devices where device_id = $1").bind(&id).fetch_one(&bench.db).await.unwrap();
    assert_eq!(ticket, None, "a ticket works once");
    complete(&mut device, &lease).await;
    wait_for(&bench.db, "select status = 'completed' from runs where id = 'run_a'").await;

    bench.queue("other", &["isolated"]).await;
    let other = bench.device_of("other").await;
    assert_ne!(other, id, "a device serves one workstream");
    gets_no_lease(&mut device).await;
    bench.again("run_a", "run_a2", &["isolated"]).await;
    let lease = next_lease(&mut device).await;
    assert_eq!(lease["runId"], "run_a2", "the next run of its workstream is on the same device");
    let listed = run_tool(&bench.server, lease_token(&lease), "list_devices", json!({})).await.unwrap();
    let listed: Vec<&str> = listed["devices"].as_array().unwrap().iter().map(|device| device["id"].as_str().unwrap()).collect();
    assert!(listed.contains(&id.as_str()) && !listed.contains(&other.as_str()), "a device made for other work is not offered: {listed:?}");
    complete(&mut device, &lease).await;
    wait_for(&bench.db, "select status = 'completed' from runs where id = 'run_a2'").await;

    execute(&bench.db, "update workstreams set archived = true where id = 'ws_run_a'").await;
    bench.nothing_to_save(&mut device).await;
    wait_for(&bench.db, &format!("select saved from made_devices where device_id = '{id}'")).await;
    let wanted = bench.report(json!([{ "deviceId": id, "state": "running", "detail": null }])).await;
    assert!(wanted.iter().all(|device| device["deviceId"] != *id), "{wanted:?}");
    let state: String = sqlx::query_scalar("select state from made_devices where device_id = $1").bind(&id).fetch_one(&bench.db).await.unwrap();
    assert_eq!(state, "draining", "it is gone when its host says so");
    bench.report(json!([])).await;
    wait_for(&bench.db, &format!("select state = 'gone' from made_devices where device_id = '{id}'")).await;
    let removed: String = sqlx::query_scalar("select approval_state from runtimes where id = $1").bind(&id).fetch_one(&bench.db).await.unwrap();
    assert_eq!(removed, "removed");
    let refused = bench.refused(&id, json!({})).await;
    assert_eq!(refused, Some(4001), "a device that is gone does not come back");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_ends_its_lease_and_a_failed_one_says_why() {
    let Some(mut bench) = Bench::open().await else { return };
    let (id, _device) = bench.works_on_a_device().await;
    bench.says_it_failed(&id).await;
    bench.answered().await;
    let (state, lease, run): (String, String, String) = sqlx::query_as(
        "select m.state, l.status, r.status from made_devices m join leases l on l.runtime_id = m.device_id join runs r on r.id = l.run_id where m.device_id = $1",
    )
    .bind(&id)
    .fetch_one(&bench.db)
    .await
    .unwrap();
    assert_eq!((state.as_str(), lease.as_str(), run.as_str()), ("draining", "expired", "recovering"));
    let said = "select exists (select 1 from placements where job_id = 'run_a' and device_id is null and reason like 'Could not make a Linux container on Studio: its container is no longer there.%')";
    wait_for(&bench.db, said).await;
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_can_fail_while_its_run_moves_to_another() {
    let Some(mut bench) = Bench::open().await else { return };
    let (id, _device) = bench.works_on_a_device().await;
    let moving = Rival::of_workstream(&bench.db, "ws_run_a").await;
    bench.says_it_failed(&id).await;
    moving.goes_on_to(&bench.db, "made_devices", &format!("device_id = '{id}'")).await;
    bench.answered().await;
    let lease: String = sqlx::query_scalar("select status from leases where runtime_id = $1").bind(&id).fetch_one(&bench.db).await.unwrap();
    assert_eq!(lease, "expired");
    bench.close().await;
}

/// The upkeep of the devices takes a claim before its device, and a failure the other way around.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_device_is_taken_down_apart_from_the_upkeep() {
    let Some(mut bench) = Bench::open().await else { return };
    let (id, _device) = bench.works_on_a_device().await;
    let held = HeldBack::writes(&bench.db, "made_devices", "new.problem is not null").await;
    bench.says_it_failed(&id).await;
    held.reached(&bench.db).await;
    let alone = held.holder_has(&bench.db, "device_holds").await;
    held.release(&bench.db).await;
    bench.answered().await;
    assert!(alone);
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_template_is_given_up_only_when_two_devices_in_a_row_lack_the_same() {
    let Some(mut bench) = Bench::open().await else { return };
    bench.queue("run_a", &["isolated"]).await;
    let mut before = String::new();
    for (missing, said) in [("harness.claude", "Could not make a Linux container on Studio"), ("harness.codex", "Could not make a Linux container on Studio"), ("harness.codex", "The template Linux is not used any more, because a device made from it does not have")] {
        wait_for(&bench.db, &format!("select exists (select 1 from made_devices where state = 'creating' and device_id <> '{before}')")).await;
        let id = bench.device_of("run_a").await;
        let facts: Vec<Value> = PROMISED.iter().filter(|(key, _)| *key != missing).map(|(key, value)| json!({ "key": key, "value": value })).collect();
        let _device = bench.admit_saying(&id, json!({ "facts": facts })).await;
        wait_for(&bench.db, &format!("select state = 'draining' from made_devices where device_id = '{id}'")).await;
        bench.waits("run_a", said).await;
        bench.report(json!([])).await;
        execute(&bench.db, "update made_devices set drained_at = now() - interval '1 hour'").await;
        wake(&bench.db).await;
        before = id;
    }
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_projects_services_run_on_the_computer_that_made_its_device() {
    let Some(mut bench) = Bench::open().await else { return };
    bench.queue_with_services().await;
    bench.host_runs_services(bench.drivers.clone()).await;
    let (id, mut device) = bench.start_device("svc").await;
    let lease = device.until(Some("lease")).await;
    assert_eq!(lease["runId"], "svc");
    let wanted = bench.report(json!([{ "deviceId": id, "state": "running", "detail": null }])).await;
    assert_eq!(wanted[0]["serves"], json!([{ "workstreamId": "ws_svc", "projectId": "proj_svc_md" }]));
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_device_is_made_from_half_of_what_a_computer_says() {
    let Some(mut bench) = Bench::open().await else { return };
    bench.queue_with_services().await;
    let half = HeldBack::writes(&bench.db, "hosts", "true").await;
    bench.host_runs_services(json!([])).await;
    half.reached(&bench.db).await;
    bench.queue("plain", &["isolated"]).await;
    bench.device_of("plain").await;
    let made: Vec<String> = sqlx::query_scalar("select holder_id from device_claims").fetch_all(&bench.db).await.unwrap();
    assert_eq!(made, ["ws_plain"], "the computer never said that it has a driver and runs services");
    half.release(&bench.db).await;
    bench.host.until(Some("hello.ok")).await;
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sign_ins_inside_a_made_device_are_not_found_on_the_users_computers() {
    let Some(mut bench) = Bench::open().await else { return };
    bench.queue("run_a", &["isolated"]).await;
    let (id, _device) = bench.start_device("run_a").await;
    for (runtime, path) in [(RUNTIME, "/Users/me/.claude"), (id.as_str(), "/root/.claude")] {
        let found = json!({
            "configCandidates": [{ "harnessId": "claude", "path": path, "label": "Default", "kind": "dir", "files": 3, "alreadyImported": false }],
            "instances": [{ "id": format!("{runtime}:claude"), "harnessId": "claude", "name": "Default", "configPath": path, "runtimeId": runtime, "kind": "detected", "usage": null }],
        });
        sqlx::query("update runtimes set capabilities = capabilities || $2 where id = $1").bind(runtime).bind(found).execute(&bench.db).await.unwrap();
    }
    let harnesses = bench.server.call("GET", "/api/harnesses", None).await.1;
    let claude = harnesses["harnesses"].as_array().unwrap().iter().find(|harness| harness["id"] == "claude").unwrap();
    let paths = |list: &str, path: &str| -> Vec<Value> { claude[list].as_array().unwrap().iter().map(|found| found[path].clone()).collect() };
    assert_eq!((paths("configCandidates", "path"), paths("found", "configPath")), (vec![json!("/Users/me/.claude")], vec![json!("/Users/me/.claude")]));
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_full_host_the_device_unused_longest_gives_way_for_the_oldest_job() {
    let Some(mut bench) = Bench::open().await else { return };
    let (first, mut first_device) = bench.finished("run_a").await;
    let (second, mut second_device) = bench.finished("run_b").await;
    execute(&bench.db, &format!("update made_devices set used_at = now() - interval '5 minutes' where device_id = '{first}'")).await;
    execute(
        &bench.db,
        "insert into attached_devices (id, parent_id, platform, physical, hardware_id, name, allowed, state, template) values ('phone_x', 'rt_parity', 'android', false, 'ap-x', 'Pixel', 'yes', 'making', '{}')",
    )
    .await;

    bench.queue("run_c", &["isolated"]).await;
    bench.waits("run_c", "Waiting for room on Studio").await;
    wait_for(&bench.db, &format!("select state = 'draining' from made_devices where device_id = '{first}'")).await;
    bench.again("run_b", "run_b2", &["isolated"]).await;
    gets_no_lease(&mut second_device).await;
    bench.waits("run_b2", "Waiting for older work").await;

    bench.nothing_to_save(&mut first_device).await;
    wait_for(&bench.db, &format!("select saved from made_devices where device_id = '{first}'")).await;
    second_device.received.clear();
    bench.report(json!([{ "deviceId": second, "state": "running", "detail": null }])).await;
    let third = bench.device_of("run_c").await;
    assert!(third != first && third != second);
    let lease = second_device.until(Some("lease")).await;
    assert_eq!(lease["runId"], "run_b2", "the younger run goes on once the older one has its room");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mac_makes_what_a_run_needs_and_never_more_macos_than_apple_allows() {
    let Some(mut bench) = Bench::on_a_mac().await else { return };
    for (run, needs) in [("mac_a", &["macos", "isolated"][..]), ("mac_b", &["macos", "isolated"]), ("linux", &["linux", "isolated"])] {
        bench.queue(run, needs).await;
        bench.device_of(run).await;
    }
    let wanted = bench.report(json!([])).await;
    let drivers: Vec<&str> = wanted.iter().map(|device| device["driver"].as_str().unwrap()).collect();
    assert_eq!(drivers, ["tart", "tart", "docker"]);
    assert!(wanted[0]["image"].as_str().unwrap().contains("macos"), "{wanted:?}");
    let kinds: Vec<(String, String)> =
        sqlx::query_as("select kind, os from runtimes join made_devices on device_id = id order by made_devices.created_at, id").fetch_all(&bench.db).await.unwrap();
    assert_eq!(kinds.iter().map(|(kind, os)| (kind.as_str(), os.as_str())).collect::<Vec<_>>(), [("vm", "macos"), ("vm", "macos"), ("container", "linux")]);

    execute(&bench.db, "update runs set status = 'cancelled' where id = 'linux'").await;
    execute(&bench.db, "update workstreams set archived = true where id = 'ws_linux'").await;
    wait_for(&bench.db, "select state = 'draining' from made_devices where driver = 'docker'").await;
    bench.report_without(json!([]), json!(["docker"])).await;
    let state: String = sqlx::query_scalar("select state from made_devices where driver = 'docker'").fetch_one(&bench.db).await.unwrap();
    assert_eq!(state, "draining", "nothing is known about a device whose driver does not answer");
    bench.report(json!([])).await;
    wait_for(&bench.db, "select state = 'gone' from made_devices where driver = 'docker'").await;

    bench.queue("mac_c", &["macos", "isolated"]).await;
    bench.waits("mac_c", "2 macOS virtual machines").await;
    let made: i64 = sqlx::query_scalar("select count(*) from made_devices where state <> 'gone'").fetch_one(&bench.db).await.unwrap();
    assert_eq!(made, 2, "there is room for a third device, but not for a third macOS");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linux_computer_with_only_kvm_makes_micro_vms_and_no_more_than_three() {
    let offers = json!({ "makesDevices": true, "deviceDrivers": ["docker", "apple-container", "tart", "firecracker"] });
    let Some(mut bench) = Bench::with_drivers(offers, &["firecracker"]).await else { return };
    for run in ["run_a", "run_b", "run_c"] {
        bench.queue(run, &["linux", "isolated"]).await;
        bench.device_of(run).await;
    }
    let wanted = bench.report(json!([])).await;
    let made: Vec<(&str, &str)> = wanted.iter().map(|device| (device["driver"].as_str().unwrap(), device["image"].as_str().unwrap())).collect();
    assert_eq!(made, [("firecracker", "autopilot-device"); 3]);
    let (_, mut device) = bench.start_device("run_a").await;
    let lease = device.until(Some("lease")).await;
    assert_eq!(lease["runId"], "run_a");
    let (kind, os): (String, String) = sqlx::query_as("select kind, os from runtimes join made_devices on device_id = id limit 1").fetch_one(&bench.db).await.unwrap();
    assert_eq!((kind.as_str(), os.as_str()), ("microvm", "linux"));

    bench.queue("run_d", &["isolated"]).await;
    bench.waits("run_d", "3 devices").await;
    let made: i64 = sqlx::query_scalar("select count(*) from made_devices where state <> 'gone'").fetch_one(&bench.db).await.unwrap();
    assert_eq!(made, 3);
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_second_macos_image_is_downloaded_in_place_of_one_that_failed_or_is_on_its_way() {
    let Some(mut bench) = Bench::on_a_mac().await else { return };
    let made = "select count(*) from made_devices where state <> 'gone'";
    bench.queue("failing", &["macos", "isolated"]).await;
    let id = bench.device_of("failing").await;
    bench.report(json!([{ "deviceId": id, "state": "failed", "detail": "it did not start" }])).await;
    bench.waits("failing", "Could not make a macOS virtual machine on Studio: it did not start.").await;
    bench.report(json!([])).await;
    wait_for(&bench.db, &format!("select state = 'gone' from made_devices where device_id = '{id}'")).await;
    execute(&bench.db, "update made_devices set problem = null").await;
    execute(&bench.db, "update device_templates set problem = 'a device made from it has no Claude' where id = 'template_macos'").await;
    wake(&bench.db).await;
    bench.waits("failing", "The template macOS is not used any more, because a device made from it has no Claude.").await;
    execute(&bench.db, "update device_templates set problem = null").await;
    execute(&bench.db, "update runs set status = 'cancelled'").await;

    bench.queue("coming", &["xcode", "isolated"]).await;
    let id = bench.device_of("coming").await;
    execute(&bench.db, "update runs set status = 'cancelled'").await;
    bench.again("coming", "coming_2", &["macos", "isolated"]).await;
    bench.waits("coming_2", "macOS").await;
    let left: i64 = sqlx::query_scalar(made).fetch_one(&bench.db).await.unwrap();
    assert_eq!((left, bench.device_of("coming").await), (1, id), "it already gets a device that has what it needs");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_needs_an_ios_device_gets_a_mac_that_makes_simulators_inside_itself() {
    let Some(mut bench) = Bench::on_a_mac().await else { return };
    bench.queue("run_ios", &["ios", "isolated"]).await;
    let id = bench.device_of("run_ios").await;
    let wanted = bench.report(json!([])).await;
    assert!(wanted[0]["image"].as_str().unwrap().contains("xcode"), "{wanted:?}");
    let has = [("harness.claude", "2"), ("harness.codex", "1"), ("harness.opencode", "1"), ("toolchain.node", "24.1.0"), ("toolchain.xcode", "27.2"), ("gui", "true")];
    let facts: Vec<Value> = has.iter().map(|(key, value)| json!({ "key": key, "value": value })).collect();
    let mut device = bench.admit_saying(&id, json!({ "facts": facts, "os": "darwin" })).await;
    gets_no_lease(&mut device).await;
    let simulator = |platform: &str| json!({ "platform": platform, "name": format!("{platform} one"), "facts": [{ "key": "form", "value": "phone" }] });
    let plugged_in = json!({ "platform": "ios", "physical": true, "hardwareId": "UDID1", "name": "iPhone", "facts": [], "attention": null });
    device.send(json!({ "type": "phones.report", "phones": [plugged_in], "makes": [simulator("ios"), simulator("android")] })).await;
    let lease = device.until(Some("lease")).await;
    assert_eq!(lease["runId"], "run_ios");
    let (inside, on_the_host): (Value, Value) =
        sqlx::query_as("select m.makes, h.makes from made_devices m join runtimes rt on rt.id = m.device_id join hosts h on h.id = rt.host_id").fetch_one(&bench.db).await.unwrap();
    assert_eq!((inside.as_array().unwrap().len(), &inside[0]["platform"], on_the_host), (1, &json!("ios"), json!([])), "only its own runs can use what is inside");
    let phones: i64 = sqlx::query_scalar("select count(*) from attached_devices").fetch_one(&bench.db).await.unwrap();
    assert_eq!(phones, 0, "a virtual machine has no USB, so a phone it names is not its own");

    let attaching = tokio::spawn({
        let ask = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "attach_device", "arguments": { "needs": "ios" } } });
        let ask = bench.server.http.post(format!("{}/api/mcp", bench.server.base)).bearer_auth(lease_token(&lease)).json(&ask);
        async move { ask.send().await }
    });
    wait_for(&bench.db, &format!("select exists (select 1 from attached_devices where parent_id = '{id}' and state = 'making')")).await;
    attaching.abort();
    complete(&mut device, &lease).await;
    execute(&bench.db, "update workstreams set archived = true where id = 'ws_run_ios'").await;
    bench.nothing_to_save(&mut device).await;
    wait_for(&bench.db, &format!("select saved from made_devices where device_id = '{id}'")).await;
    bench.report(json!([])).await;
    wait_for(&bench.db, &format!("select state = 'gone' from made_devices where device_id = '{id}'")).await;
    let left: i64 = sqlx::query_scalar("select count(*) from attached_devices").fetch_one(&bench.db).await.unwrap();
    assert_eq!(left, 0, "its simulators go with it");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_lost_its_only_driver_for_a_need_says_nothing_can_be_made() {
    let Some(bench) = Bench::with_host(json!({ "makesDevices": true })).await else { return };
    bench.queue("mac_a", &["macos", "isolated"]).await;
    bench.waits("mac_a", "").await;
    let made: i64 = sqlx::query_scalar("select count(*) from made_devices").fetch_one(&bench.db).await.unwrap();
    assert_eq!(made, 0, "Docker makes no macOS");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn work_that_was_never_pushed_is_saved_before_a_device_is_destroyed() {
    let Some(mut bench) = Bench::open().await else { return };
    let (id, mut device) = bench.finished("run_a").await;
    let held = "update workstreams set unpushed_runtime_id = '{id}', unpushed_sha = 'abc1234' where id = 'ws_run_a'".replace("{id}", &id);
    execute(&bench.db, &held).await;
    execute(&bench.db, "delete from device_claims").await;
    let ask = device.until(Some("device.rescue")).await;
    let recipients: Vec<HandoffRecipient> = serde_json::from_value(ask["recipients"].clone()).unwrap();
    assert_eq!(recipients.iter().map(|one| one.runtime_id.as_str()).collect::<Vec<_>>(), [RUNTIME], "a made device never opens another's work itself");
    let sealed = seal_package(ask["switchId"].as_str().unwrap(), b"the work", &recipients).unwrap();
    let put = |token: String| {
        let url = format!("{}{}", bench.server.base, ask["packageUrl"].as_str().unwrap());
        let put = bench.server.http.put(url).bearer_auth(token).header(PACKAGE_KEYS_HEADER, serde_json::to_string(&sealed.keys).unwrap());
        put.header(PACKAGE_DIGEST_HEADER, package_digest(&sealed.bytes)).body(sealed.bytes.clone()).send()
    };
    assert_eq!(put("another".into()).await.unwrap().status().as_u16(), 401);
    assert_eq!(put(ask["token"].as_str().unwrap().to_owned()).await.unwrap().status().as_u16(), 200);
    let saved: bool = sqlx::query_scalar("select saved from made_devices where device_id = $1").bind(&id).fetch_one(&bench.db).await.unwrap();
    assert!(!saved, "the device says itself that it is done");
    device.send(json!({ "type": "workspace.exec.result", "requestId": ask["requestId"], "ok": true, "detail": "saved" })).await;
    wait_for(&bench.db, &format!("select saved from made_devices where device_id = '{id}'")).await;
    bench.report(json!([])).await;
    wait_for(&bench.db, "select unpushed_runtime_id is null from workstreams where id = 'ws_run_a'").await;

    bench.again("run_a", "run_a2", &[]).await;
    let lease = next_lease(&mut bench.host).await;
    let handoff = &lease["handoff"];
    assert_eq!((&lease["runId"], &handoff["switchId"]), (&json!("run_a2"), &ask["switchId"]), "{lease}");
    let url = format!("{}{}", bench.server.base, handoff["packageUrl"].as_str().unwrap());
    let bytes = bench.server.http.get(url).bearer_auth(lease_token(&lease)).send().await.unwrap().bytes().await.unwrap();
    let key = serde_json::from_value(handoff["key"].clone()).unwrap();
    assert_eq!(open_package(handoff["switchId"].as_str().unwrap(), &bytes, &key, &bench.secret).unwrap(), b"the work");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_makes_no_devices_is_asked_for_too() {
    let Some(bench) = Bench::with_host(json!({})).await else { return };
    bench.share().await;
    bench.queue("run_a", &[]).await;
    wait_for(&bench.db, "select exists (select 1 from approvals where run_id = 'run_a' and action = 'device_reach')").await;
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_asks_once_before_it_starts_on_a_shared_computer() {
    let Some(mut bench) = Bench::open().await else { return };
    bench.share().await;
    bench.queue("run_a", &[]).await;
    bench.waits("run_a", "Studio is marked shared, so the user is asked first.").await;
    gets_no_lease(&mut bench.host).await;
    let asked: Vec<String> = sqlx::query_scalar("select id from approvals where run_id = 'run_a' and action = 'device_reach'").fetch_all(&bench.db).await.unwrap();
    assert_eq!(asked.len(), 1);
    execute(&bench.db, &format!("update approvals set status = 'approved' where id = '{}'", asked[0])).await;
    wake(&bench.db).await;
    assert_eq!(next_lease(&mut bench.host).await["runId"], "run_a");

    bench.queue("run_c", &[]).await;
    wait_for(&bench.db, "select exists (select 1 from approvals where run_id = 'run_c')").await;
    let (status, answer) = bench.server.call("POST", "/api/commands", Some(&json!({ "type": "run.cancel", "payload": { "runId": "run_c" } }))).await;
    assert_eq!(status, 200, "{answer}");
    assert!(bench.withdrawn("run_c").await);

    bench.queue("run_b", &[]).await;
    wait_for(&bench.db, "select exists (select 1 from approvals where run_id = 'run_b')").await;
    execute(&bench.db, "update approvals set status = 'rejected' where run_id = 'run_b'").await;
    wake(&bench.db).await;
    bench.waits("run_b", "The user does not want this run to use Studio").await;
    let made: i64 = sqlx::query_scalar("select count(*) from made_devices").fetch_one(&bench.db).await.unwrap();
    assert_eq!(made, 0, "a container on that computer is using it too");

    execute(&bench.db, "insert into workstreams (id, project_id, repo_id, title, branch, base_branch, repo_ready, required_runtime_id) values ('ws_pinned', 'proj_md', 'repo_md', 'p', 'work/p', 'main', true, 'rt_parity')").await;
    execute(&bench.db, "insert into tasks (id, workstream_id, title) values ('task_pinned', 'ws_pinned', 'Task')").await;
    bench.again("pinned", "pinned", &[]).await;
    assert_eq!(next_lease(&mut bench.host).await["runId"], "pinned", "the user chose that computer for it already");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_is_taken_back_when_the_run_starts_without_an_answer() {
    let Some(mut bench) = Bench::open().await else { return };
    bench.share().await;
    bench.queue("run_a", &[]).await;
    wait_for(&bench.db, "select exists (select 1 from approvals where run_id = 'run_a')").await;
    let (status, answer) = bench.server.call("DELETE", &format!("/api/devices/{RUNTIME}/facts/shared"), None).await;
    assert_eq!(status, 200, "{answer}");
    wake(&bench.db).await;
    assert_eq!(next_lease(&mut bench.host).await["runId"], "run_a");
    wait_for(&bench.db, "select status = 'withdrawn' from approvals where run_id = 'run_a'").await;
    assert!(bench.withdrawn("run_a").await);
    let status: String = sqlx::query_scalar("select status from workstreams where id = 'ws_run_a'").fetch_one(&bench.db).await.unwrap();
    assert_eq!(status, "running");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_moves_to_a_device_that_is_made_for_it_and_an_ended_switch_cleans_it_up() {
    let Some(mut bench) = Bench::open().await else { return };
    bench.queue("run_a", &[]).await;
    let lease = next_lease(&mut bench.host).await;
    let token = lease_token(&lease).to_owned();
    let (base, http) = (bench.server.base.clone(), bench.server.http.clone());
    let asking = tokio::spawn(async move {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "switch_computer", "arguments": { "needs": "isolated", "why": "try it safely" } } });
        http.post(format!("{base}/api/mcp")).bearer_auth(token).json(&body).send().await.unwrap().json::<Value>().await.unwrap()
    });
    wait_for(&bench.db, "select exists (select 1 from device_claims where holder_kind = 'switch')").await;
    let id: String = sqlx::query_scalar("select device_id from device_claims").fetch_one(&bench.db).await.unwrap();
    let mut device = bench.admit(&id).await;
    let request = bench.host.until(Some("run.handoff")).await;
    bench.host.send(json!({ "type": "workspace.exec.result", "requestId": request["requestId"], "ok": true, "detail": "" })).await;
    let answer = asking.await.unwrap();
    assert_eq!(answer["result"]["structuredContent"]["status"], "ready", "{answer}");

    let recipients: Vec<HandoffRecipient> = serde_json::from_value(request["recipients"].clone()).unwrap();
    let sealed = seal_package(request["switchId"].as_str().unwrap(), b"the work", &recipients).unwrap();
    let url = format!("{}{}", bench.server.base, request["packageUrl"].as_str().unwrap());
    let put = bench.server.http.put(url).bearer_auth(lease_token(&lease)).header(PACKAGE_KEYS_HEADER, serde_json::to_string(&sealed.keys).unwrap());
    let moved: Value = put.header(PACKAGE_DIGEST_HEADER, package_digest(&sealed.bytes)).body(sealed.bytes.clone()).send().await.unwrap().json().await.unwrap();
    assert_eq!(moved["moved"], true, "{moved}");
    let new = device.until(Some("lease")).await;
    assert_eq!((&new["runId"], new["epoch"].as_i64()), (&json!("run_a"), Some(2)));
    let key = serde_json::from_value(new["handoff"]["key"].clone()).unwrap();
    assert!(open_package(request["switchId"].as_str().unwrap(), &sealed.bytes, &key, &bench.secret).is_ok(), "the key is the host's, which opens it for the device");
    let claims: Vec<(String, String)> = sqlx::query_as("select holder_kind, holder_id from device_claims").fetch_all(&bench.db).await.unwrap();
    assert_eq!(claims, [("workstream".to_owned(), "ws_run_a".to_owned())]);

    bench.queue("run_b", &[]).await;
    let lease = next_lease(&mut bench.host).await;
    let (server, token) = (&bench.server, lease_token(&lease).to_owned());
    let waiting = tokio::time::timeout(SETTLE * 10, run_tool(server, &token, "switch_computer", json!({ "needs": "isolated", "why": "x" }))).await;
    assert!(waiting.is_err(), "it waits for its container");
    wait_for(&bench.db, "select exists (select 1 from device_claims where holder_kind = 'switch')").await;
    let second: String = sqlx::query_scalar("select device_id from device_claims where holder_kind = 'switch'").fetch_one(&bench.db).await.unwrap();
    complete(&mut bench.host, &lease).await;
    wait_for(&bench.db, &format!("select state <> 'creating' from made_devices where device_id = '{second}'")).await;
    let wanted = bench.report(json!([])).await;
    assert!(wanted.iter().all(|device| device["deviceId"] != *second), "nobody waits for it any more: {wanted:?}");
    bench.close().await;
}
