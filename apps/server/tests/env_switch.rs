mod support;

use autopilot_contracts::handoff::{open_package, package_digest, seal_package, HandoffRecipient, PACKAGE_DIGEST_HEADER, PACKAGE_KEYS_HEADER};
use autopilot_contracts::harness_credentials::{create_vault_key, sealed_box_public_key_for};
use autopilot_server::domain::repo_manager::home_path;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::git::{commit, git};
use support::worker::{admit_with, answer_probe, complete, execute, fence, gets_no_lease, lease_token as token, next_lease, run_tool, wait_for, wake, with, Worker, RUNTIME, SETTLE};
use support::{start, Database, Server};

const MAC: &str = "rt_mac";
const NEEDS: &str = "macos,xcode>=16";

/// A project with one repository, a Linux box and a Mac. The box starts every run, because only it is connected then.
struct Bench {
    database: Database,
    server: Server,
    db: PgPool,
    secret: String,
    key: &'static str,
}

impl Bench {
    async fn open() -> Option<Bench> {
        let database = Database::open().await?;
        let data_dir = database.data_dir();
        let source = data_dir.join("source");
        std::fs::create_dir_all(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        commit(&source, "README.md", "hello\n", "Initial commit");
        std::fs::create_dir_all(data_dir.join("repos")).unwrap();
        let mirror = data_dir.join("repos/repo_sw.git");
        git(&data_dir, &["clone", "-q", "--bare", source.to_str().unwrap(), mirror.to_str().unwrap()]);
        let server = start(&data_dir, &database.url).await;
        let db = database.pool().await;
        execute(&db, "insert into projects (id, name, slug) values ('proj_sw', 'Switch', 'switch')").await;
        execute(&db, &format!("insert into repos (id, project_id, name, mirror_path) values ('repo_sw', 'proj_sw', 'app', '{}')", mirror.display())).await;
        let secret = create_vault_key().unwrap();
        let key = Box::leak(sealed_box_public_key_for(&secret).unwrap().into_boxed_str());
        Some(Bench { database, server, db, secret, key })
    }

    async fn socket(&self, runtime: &'static str) -> (Worker, Value) {
        let capabilities = json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["shared"], "envSwitch": true });
        let mac = runtime == MAC;
        let facts = if mac { json!([{ "key": "toolchain.xcode", "value": "16.2" }]) } else { json!([]) };
        let hello = json!({ "name": runtime, "os": if mac { "darwin" } else { "linux" }, "machineId": format!("machine-{runtime}"), "facts": facts });
        (Worker::connect_as(&self.server, runtime, self.key, capabilities).await, hello)
    }

    async fn connect(&self, runtime: &'static str) -> Worker {
        let (mut worker, hello) = self.socket(runtime).await;
        admit_with(&self.server, &mut worker, hello).await;
        worker
    }

    /// An approved computer that comes back, still running these leases.
    async fn back(&self, runtime: &'static str, incarnation: &str, leases: &[&Value]) -> Worker {
        let (mut worker, hello) = self.socket(runtime).await;
        let list = |key: &str| leases.iter().map(|lease| lease[key].clone()).collect::<Vec<_>>();
        worker.hello_with(incarnation, with(&hello, json!({ "activeRuns": list("runId"), "activeLeases": list("leaseId") }))).await;
        let ok = worker.until(Some("hello.ok")).await;
        answer_probe(&mut worker, &ok).await;
        worker
    }

    async fn run_on(&self, worker: &mut Worker, id: &str) -> Value {
        for statement in [
            format!("insert into project_tasks (id, project_id, title, objective, status, sort_order, kind) values ('ptask_{id}', 'proj_sw', '{id}', 'x', 'in_progress', 0, 'feature')"),
            format!("insert into workstreams (id, project_id, repo_id, project_task_id, title, branch, base_branch, repo_ready) values ('ws_{id}', 'proj_sw', 'repo_sw', 'ptask_{id}', '{id}', 'work/{id}', 'main', true)"),
            format!("insert into tasks (id, workstream_id, title) values ('task_{id}', 'ws_{id}', 'Task')"),
            format!("insert into runs (id, task_id, workstream_id, adapter, status) values ('{id}', 'task_{id}', 'ws_{id}', 'scripted', 'queued')"),
        ] {
            execute(&self.db, &statement).await;
        }
        wake(&self.db).await;
        let lease = next_lease(worker).await;
        assert_eq!(lease["runId"], *id, "{lease}");
        lease
    }

    async fn switch(&self, lease: &Value, needs: &str) -> Result<Value, String> {
        run_tool(&self.server, token(lease), "switch_computer", json!({ "needs": needs, "why": "sign the build" })).await
    }

    /// Asks to move while the computer that holds the run agrees. Gives the request that computer got.
    async fn ready(&self, holder: &mut Worker, lease: &Value) -> Value {
        self.ready_for(holder, lease, NEEDS).await
    }

    async fn ready_for(&self, holder: &mut Worker, lease: &Value, needs: &str) -> Value {
        holder.received.clear();
        let agreeing = async {
            let request = holder.until(Some("run.handoff")).await;
            holder.send(json!({ "type": "workspace.exec.result", "requestId": request["requestId"], "ok": true, "detail": "" })).await;
            request
        };
        let (answer, request) = tokio::join!(self.switch(lease, needs), agreeing);
        let answer = answer.unwrap();
        assert_eq!((answer["status"].as_str(), answer["computer"].as_str()), (Some("ready"), Some(MAC)), "{answer}");
        assert_eq!((&request["leaseId"], &request["switchId"]), (&lease["leaseId"], &answer["switchId"]));
        request
    }

    fn sealed(&self, request: &Value) -> (Vec<u8>, String) {
        let recipients: Vec<HandoffRecipient> = serde_json::from_value(request["recipients"].clone()).unwrap();
        let sealed = seal_package(request["switchId"].as_str().unwrap(), b"the work", &recipients).unwrap();
        (sealed.bytes, serde_json::to_string(&sealed.keys).unwrap())
    }

    async fn send(&self, request: &Value, token: &str, (bytes, keys): &(Vec<u8>, String)) -> (u16, Value) {
        let url = format!("{}{}", self.server.base, request["packageUrl"].as_str().unwrap());
        let put = self.server.http.put(url).bearer_auth(token).header(PACKAGE_KEYS_HEADER, keys).header(PACKAGE_DIGEST_HEADER, package_digest(bytes));
        let answer = put.body(bytes.clone()).send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap_or(Value::Null))
    }

    async fn package(&self, lease: &Value) -> (u16, Vec<u8>) {
        let url = format!("{}{}", self.server.base, lease["handoff"]["packageUrl"].as_str().unwrap());
        let answer = self.server.http.get(url).bearer_auth(token(lease)).send().await.unwrap();
        (answer.status().as_u16(), answer.bytes().await.unwrap().to_vec())
    }

    fn opened(&self, lease: &Value, bytes: &[u8]) -> Vec<u8> {
        let handoff = &lease["handoff"];
        open_package(handoff["switchId"].as_str().unwrap(), bytes, &serde_json::from_value(handoff["key"].clone()).unwrap(), &self.secret).unwrap()
    }

    /// Every lease of a run as `runtime:status`, oldest first.
    async fn leases(&self, run: &str) -> Vec<String> {
        sqlx::query_scalar("select runtime_id || ':' || status from leases where run_id = $1 order by epoch").bind(run).fetch_all(&self.db).await.unwrap()
    }

    async fn status(&self, run: &str) -> String {
        sqlx::query_scalar("select status from env_switches where run_id = $1 order by created_at desc limit 1").bind(run).fetch_one(&self.db).await.unwrap()
    }

    async fn close(self) {
        drop(self.server);
        self.db.close().await;
        self.database.close().await;
    }
}

async fn landed(worker: &mut Worker, lease: &Value) {
    let event = json!({ "type": "run.progress", "payload": { "message": "Restored the work", "landed": lease["handoff"]["switchId"] } });
    worker.send(with(&fence(lease), json!({ "type": "event", "event": event }))).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_moves_with_its_work_to_the_computer_that_has_what_it_needs() {
    let Some(bench) = Bench::open().await else { return };
    let mut linux = bench.connect(RUNTIME).await;
    let old = bench.run_on(&mut linux, "run_a").await;
    let delegated = "insert into delegations (id, request_key, project_id, title, asker_kind, asker_id, workstream_id, run_id) values ('dlg_a', 'a', 'proj_sw', 'run_a', 'client', 'mcp_a', 'ws_run_a', 'run_a')";
    execute(&bench.db, delegated).await;
    let mut mac = bench.connect(MAC).await;

    let request = bench.ready(&mut linux, &old).await;
    assert_eq!(bench.leases("run_a").await, ["rt_parity:active"], "nothing moves before the work is here");
    let sealed = bench.sealed(&request);
    assert_eq!(bench.send(&request, "another-token", &sealed).await.0, 401);
    let (wrong, _) = bench.send(&request, token(&old), &(sealed.0.clone(), "{}".into())).await;
    assert_eq!(wrong, 400);
    mac.received.clear();
    assert_eq!(bench.send(&request, token(&old), &sealed).await, (200, json!({ "moved": true, "reason": null })));
    let new = mac.until(Some("lease")).await;
    assert_eq!((&new["runId"], new["epoch"].as_i64()), (&json!("run_a"), Some(2)), "{new}");
    assert_eq!(bench.leases("run_a").await, ["rt_parity:moved", "rt_mac:active"]);
    assert_eq!(bench.send(&request, token(&old), &sealed).await.1["moved"], true, "asking again gives the same answer");
    assert_eq!(bench.leases("run_a").await.len(), 2);

    wait_for(&bench.db, "select exists (select 1 from placements where job_id = 'run_a' and epoch = 2)").await;
    let (_, moved) = bench.server.call("GET", "/api/placements/run_a", None).await;
    let moved = &moved["placement"];
    let mac_stood = moved["considered"].as_array().unwrap().iter().find(|considered| considered["deviceId"] == MAC).unwrap();
    assert_eq!((&moved["preferred"], &mac_stood["verdict"]), (&Value::Null, &json!("chosen")), "{moved}");
    assert_eq!((&mac_stood["standing"]["inUse"], &mac_stood["standing"]["free"]), (&json!(0), &json!(2)), "the slot kept for the move is not counted: {moved}");

    linux.received.clear();
    linux.send(with(&fence(&old), json!({ "type": "complete", "status": "completed", "summary": "Mine" }))).await;
    let refused = linux.until(Some("error")).await;
    assert!(refused["message"].as_str().unwrap().contains("stale lease epoch"), "{refused}");

    let handoff = &new["handoff"];
    assert_eq!((handoff["from"].as_str(), handoff["why"].as_str()), (Some(RUNTIME), Some("sign the build")), "{handoff}");
    let (status, bytes) = bench.package(&new).await;
    assert_eq!((status, package_digest(&bytes)), (200, handoff["sha256"].as_str().unwrap().to_owned()));
    assert_eq!(bench.opened(&new, &bytes), b"the work");
    let mut stale = new.clone();
    stale["tools"]["token"] = json!(token(&old));
    assert_eq!(bench.package(&stale).await.0, 401, "the old computer no longer reads the work");

    let needs: Value = sqlx::query_scalar("select needs from runs where id = 'run_a'").fetch_one(&bench.db).await.unwrap();
    assert!(needs.to_string().contains("xcode"), "{needs}");
    landed(&mut mac, &new).await;
    wait_for(&bench.db, "select landed_runtime_id is not distinct from 'rt_mac' from env_switches where run_id = 'run_a'").await;
    complete(&mut mac, &new).await;
    wait_for(&bench.db, "select settled_at is not null from env_switches where run_id = 'run_a'").await;
    wait_for(&bench.db, "select status = 'completed' from runs where id = 'run_a'").await;
    let told: Vec<String> = sqlx::query_scalar("select payload->>'message' from events where run_id = 'run_a' and type = 'run.progress'").fetch_all(&bench.db).await.unwrap();
    assert!(told.iter().any(|line| line == "Moved from rt_parity to rt_mac: sign the build"), "{told:?}");
    let reports: Vec<(i32, String, String)> = sqlx::query_as("select episode, outcome, summary from agent_reports").fetch_all(&bench.db).await.unwrap();
    assert_eq!(reports, [(1, "done".into(), "Done.".into())], "one report, from the computer that has the run");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switch_that_cannot_happen_leaves_the_run_where_it_is() {
    let Some(bench) = Bench::open().await else { return };
    let mut linux = bench.connect(RUNTIME).await;
    let lease = bench.run_on(&mut linux, "run_a").await;

    let nowhere = bench.switch(&lease, NEEDS).await.unwrap_err();
    assert!(nowhere.starts_with("No other computer can take this run over, so it stays here."), "{nowhere}");
    assert_eq!(bench.switch(&lease, "linux").await.unwrap()["status"], "here");
    assert!(bench.switch(&lease, "  ").await.is_err());
    let switches: i64 = sqlx::query_scalar("select count(*) from env_switches").fetch_one(&bench.db).await.unwrap();
    assert_eq!(switches, 0, "nothing was started");

    let mut mac = bench.connect(MAC).await;
    let request = bench.ready(&mut linux, &lease).await;
    mac.socket = None;
    wait_for(&bench.db, "select status <> 'online' from runtimes where id = 'rt_mac'").await;
    let (_, stayed) = bench.send(&request, token(&lease), &bench.sealed(&request)).await;
    assert_eq!(stayed["moved"], false, "{stayed}");
    assert_eq!((bench.status("run_a").await.as_str(), bench.leases("run_a").await), ("rolled_back", vec!["rt_parity:active".to_owned()]));

    let mut mac = bench.back(MAC, "inc_dispatch", &[]).await;
    mac.listen(SETTLE).await;
    let request = bench.ready(&mut linux, &lease).await;
    let url = format!("{}{}", bench.server.base, request["packageUrl"].as_str().unwrap());
    let decline = |token: String| bench.server.http.delete(&url).bearer_auth(token).json(&json!({ "reason": "a merge is half done" })).send();
    assert_eq!(decline("another-token".into()).await.unwrap().status(), 401);
    assert_eq!(decline(token(&lease).to_owned()).await.unwrap().status(), 204);
    assert_eq!(bench.status("run_a").await, "rolled_back");
    gets_no_lease(&mut mac).await;

    let request = bench.ready(&mut linux, &lease).await;
    execute(&bench.db, "update runs set status = 'cancelled' where id = 'run_a'").await;
    let (_, stayed) = bench.send(&request, token(&lease), &bench.sealed(&request)).await;
    assert_eq!(stayed["moved"], false, "a run that ended does not move: {stayed}");
    gets_no_lease(&mut mac).await;
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_control_plane_that_restarts_finishes_the_switch_and_a_later_computer_restores_the_work() {
    let Some(mut bench) = Bench::open().await else { return };
    let mut linux = bench.connect(RUNTIME).await;
    let old = bench.run_on(&mut linux, "run_a").await;
    let mut mac = bench.connect(MAC).await;
    let request = bench.ready(&mut linux, &old).await;

    drop(bench.server);
    linux.until(None).await;
    mac.until(None).await;
    bench.server = start(&bench.database.data_dir(), &bench.database.url).await;
    let _linux = bench.back(RUNTIME, "inc_dispatch", &[&old]).await;
    let mut mac = bench.back(MAC, "inc_dispatch", &[]).await;
    mac.listen(SETTLE).await;
    assert_eq!(bench.leases("run_a").await, ["rt_parity:active"], "the run kept its computer");

    let (_, answer) = bench.send(&request, token(&old), &bench.sealed(&request)).await;
    assert_eq!(answer["moved"], true, "{answer}");
    mac.until(Some("lease")).await;
    mac.socket = None;
    let mut mac = bench.back(MAC, "inc_restarted", &[]).await;
    let again = match mac.received.iter().find(|frame| frame["type"] == "lease") {
        Some(lease) => lease.clone(),
        None => mac.until(Some("lease")).await,
    };
    assert_eq!((again["epoch"].as_i64(), &again["handoff"]["switchId"]), (Some(3), &request["switchId"]), "the work goes to whoever takes the run next: {again}");
    let (_, bytes) = bench.package(&again).await;
    assert_eq!(bench.opened(&again, &bytes), b"the work");
    assert_eq!(bench.leases("run_a").await, ["rt_parity:moved", "rt_mac:expired", "rt_mac:active"]);
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_runs_that_moved_for_the_same_reason_teach_the_project_a_rule() {
    let Some(bench) = Bench::open().await else { return };
    execute(&bench.db, "insert into planning_conversations (id, project_id, kind, title) values ('pconv_sw', 'proj_sw', 'pm', 'PM')").await;
    let mut linux = bench.connect(RUNTIME).await;
    drop(bench.connect(MAC).await);
    for (run, part, proposals) in [("run_a", "Shop", 0), ("run_b", "Pay", 1), ("run_c", "Shop", 1)] {
        wait_for(&bench.db, "select status <> 'online' from runtimes where id = 'rt_mac'").await;
        let old = bench.run_on(&mut linux, run).await;
        let mut mac = bench.back(MAC, "inc_dispatch", &[]).await;
        mac.listen(SETTLE).await;
        let request = bench.ready(&mut linux, &old).await;
        mac.received.clear();
        assert_eq!(bench.send(&request, token(&old), &bench.sealed(&request)).await.1["moved"], true);
        let new = mac.until(Some("lease")).await;
        landed(&mut mac, &new).await;
        let checkout = home_path(&bench.database.data_dir(), &format!("ws_{run}"));
        std::fs::create_dir_all(checkout.join("apps/ios").join(part)).unwrap();
        commit(&checkout, &format!("apps/ios/{part}/App.swift"), "app\n", "Work on the app");
        complete(&mut mac, &new).await;
        wait_for(&bench.db, &format!("select status = 'completed' from runs where id = '{run}'")).await;
        tokio::time::sleep(SETTLE).await;
        let proposed: Vec<Value> = sqlx::query_scalar("select action from planning_actions where conversation_id = 'pconv_sw'").fetch_all(&bench.db).await.unwrap();
        assert_eq!(proposed.len(), proposals, "{run}: {proposed:?}");
        if let Some(action) = proposed.first() {
            assert_eq!((&action["kind"], &action["needs"]), (&json!("save_playbook"), &json!("apps/ios/** -> macos, xcode>=16")), "{action}");
        }
    }
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_moves_to_an_iphone_finds_it_kept_or_stays() {
    let Some(bench) = Bench::open().await else { return };
    let mut linux = bench.connect(RUNTIME).await;
    let (stays, moves) = (bench.run_on(&mut linux, "run_a").await, bench.run_on(&mut linux, "run_b").await);
    let mut mac = bench.connect(MAC).await;
    let iphone = json!({ "hardwareId": "UDID1", "platform": "ios", "physical": true, "name": "Test iPhone", "attention": null, "facts": [{ "key": "os.version", "value": "18.6" }] });
    let connected = json!({ "type": "phones.report", "phones": [iphone] });
    mac.send(connected.clone()).await;
    wait_for(&bench.db, "select exists (select 1 from attached_devices where state = 'ready')").await;
    execute(&bench.db, "update attached_devices set allowed = 'yes'").await;

    let far = run_tool(&bench.server, token(&stays), "attach_device", json!({ "needs": "ios" })).await.unwrap_err();
    assert!(far.contains("Test iPhone (iOS 18.6) is connected to rt_mac") && far.contains("env switch --needs ios"), "{far}");

    let request = bench.ready_for(&mut linux, &stays, "ios>=18").await;
    wait_for(&bench.db, "select exists (select 1 from device_holds where state = 'claimed' and run_id = 'run_a')").await;
    mac.send(json!({ "type": "phones.report", "phones": [] })).await;
    wait_for(&bench.db, "select exists (select 1 from attached_devices where state = 'absent')").await;
    let kept = bench.send(&request, token(&stays), &bench.sealed(&request)).await.1;
    assert_eq!(kept["moved"], false, "{kept}");
    assert_eq!(bench.leases("run_a").await, ["rt_parity:active"]);
    wait_for(&bench.db, "select not exists (select 1 from device_holds)").await;

    mac.send(connected).await;
    wait_for(&bench.db, "select exists (select 1 from attached_devices where state = 'ready')").await;
    let request = bench.ready_for(&mut linux, &moves, "ios>=18").await;
    mac.received.clear();
    assert_eq!(bench.send(&request, token(&moves), &bench.sealed(&request)).await.1["moved"], true);
    let new = mac.until(Some("lease")).await;
    wait_for(&bench.db, &format!("select exists (select 1 from device_holds where state = 'held' and lease_id = '{}')", new["leaseId"].as_str().unwrap())).await;
    bench.close().await;
}
