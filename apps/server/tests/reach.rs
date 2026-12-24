mod support;

use autopilot_contracts::reach::{ReachAnswer, ReachAsk, ReachCommand, TerminalSize};
use autopilot_reach::frames::{hear, receive, say, send, Frame};
use autopilot_reach::mux::{Mux, Stream};
use autopilot_reach::near::{exec, Exec};
use autopilot_reach::wire::{socket, End};
use autopilot_server::ws;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::sync::mpsc;

use support::parity::command;
use support::worker::{admit_with, complete, execute, lease_token, next_lease, queue_run_since, run_tool, wait_for, wake, Worker, KEY, OTHER_KEY, RUNTIME};
use support::{start, Database, Server};

const MAC: &str = "rt_mac";

fn able(reach: bool) -> Value {
    json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 4, "workspaces": ["shared"], "reach": reach })
}

/// Two computers of the user, and runs that work on the first.
struct Bench {
    database: Database,
    server: Server,
    db: PgPool,
    box_: Worker,
    mac: Worker,
}

impl Bench {
    async fn open(mac_reaches: bool) -> Option<Bench> {
        let database = Database::open().await?;
        let server = start(&database.data_dir(), &database.url).await;
        let db = database.pool().await;
        execute(&db, "insert into projects (id, name, slug) values ('proj_parity', 'Reach', 'reach')").await;
        let mut box_ = Worker::connect_as(&server, RUNTIME, KEY, able(true)).await;
        admit_with(&server, &mut box_, json!({ "name": "Linux box", "os": "linux", "machineId": "machine-box" })).await;
        let mut mac = Worker::connect_as(&server, MAC, OTHER_KEY, able(mac_reaches)).await;
        admit_with(&server, &mut mac, json!({ "name": "Mac Studio", "os": "darwin", "machineId": "machine-mac" })).await;
        Some(Bench { database, server, db, box_, mac })
    }

    async fn run(&mut self, id: &str) -> Value {
        queue_run_since(&self.db, id, 5, Some(RUNTIME)).await;
        wake(&self.db).await;
        next_lease(&mut self.box_).await
    }

    /// Asks for a link to the Mac, which connects to it; gives the answer and the Mac's end.
    async fn linked(&mut self, token: &str) -> (Value, Mux, mpsc::UnboundedReceiver<Stream>) {
        let (answer, (far, streams)) = tokio::join!(run_tool(&self.server, token, "link_device", json!({ "device": "mac studio" })), serve(&self.server, &mut self.mac));
        (answer.unwrap(), far, streams)
    }

    async fn decide(&self, approval: &str, decision: &str) {
        let body = command("approval.resolve", json!({ "approvalId": approval, "decision": decision }));
        let (status, answer) = self.server.call("POST", "/api/commands", Some(&body)).await;
        assert_eq!(status, 200, "{answer}");
    }

    async fn close(self) {
        drop(self.server);
        self.db.close().await;
        self.database.close().await;
    }
}

async fn connect(server: &Server, path: &str, token: &str) -> anyhow::Result<ws::Socket> {
    ws::connect(server.base.trim_start_matches("http://"), path, &[("authorization", &format!("Bearer {token}"))]).await
}

/// Connects as the worker that is told about a link.
async fn serve(server: &Server, worker: &mut Worker) -> (Mux, mpsc::UnboundedReceiver<Stream>) {
    worker.received.clear();
    let order = worker.until(Some("device.link")).await;
    let far = connect(server, order["url"].as_str().unwrap(), order["token"].as_str().unwrap()).await.unwrap();
    worker.send(json!({ "type": "workspace.exec.result", "requestId": order["requestId"], "ok": true, "detail": "" })).await;
    Mux::new(socket(far, End::default()), false)
}

/// Answers one command with what it was, and exit code 3.
async fn echo(streams: &mut mpsc::UnboundedReceiver<Stream>) {
    let mut stream = streams.recv().await.unwrap();
    let ReachAsk::Exec { command, .. } = hear(&mut stream).await.unwrap() else { panic!("a command") };
    say(&mut stream, &ReachAnswer::default()).await.unwrap();
    send(&mut stream, &Frame::Data(format!("{command:?}\n").into())).await.unwrap();
    send(&mut stream, &Frame::Errors("careful\n".into())).await.unwrap();
    send(&mut stream, &Frame::Exit(3)).await.unwrap();
    let _ = receive(&mut stream).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_carries_a_command_to_another_computer_and_ends_with_the_runs_turn() {
    let Some(mut bench) = Bench::open(true).await else { return };
    let lease = bench.run("first").await;
    let token = lease_token(&lease).to_owned();
    let (answer, _far, mut streams) = bench.linked(&token).await;
    let (url, link_token) = (answer["url"].as_str().unwrap(), answer["linkToken"].as_str().unwrap());
    assert!(connect(&bench.server, url, &token).await.is_err(), "the run's own token opens no link");
    let near = connect(&bench.server, url, link_token).await.unwrap();
    assert!(connect(&bench.server, url, link_token).await.is_err(), "it works once");
    let (near, _back) = Mux::new(socket(near, End::default()), true);

    let (mut out, mut errors, (_sizes, sizes)) = (Vec::new(), Vec::new(), mpsc::channel::<TerminalSize>(1));
    let what = Exec { command: ReachCommand::Line("ls".into()), cwd: None, terminal: None };
    let (code, ()) = tokio::join!(exec(&near, what, None::<tokio::io::Empty>, sizes, &mut out, &mut errors), echo(&mut streams));
    assert_eq!((code, String::from_utf8(out).unwrap(), String::from_utf8(errors).unwrap()), (Ok(3), "Line(\"ls\")\n".into(), "careful\n".into()));

    assert!(!near.end.is_over());
    complete(&mut bench.box_, &lease).await;
    tokio::time::timeout(std::time::Duration::from_secs(15), near.end.wait()).await.expect("the link outlived the run's turn");
    assert_eq!(near.end.why(), "the run's turn ended");
    assert!(streams.recv().await.is_none(), "the other computer hears it too");
    let late = run_tool(&bench.server, &token, "link_device", json!({ "device": MAC })).await;
    assert!(late.is_ok_and(|answer| answer.is_null()), "the token is refused altogether");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_without_a_shell_runs_a_command_there_and_the_timeline_says_so_once() {
    let Some(mut bench) = Bench::open(true).await else { return };
    let lease = bench.run("first").await;
    let token = lease_token(&lease).to_owned();
    for _ in 0..2 {
        let far = async {
            let (_far, mut streams) = serve(&bench.server, &mut bench.mac).await;
            echo(&mut streams).await;
        };
        let (answer, ()) = tokio::join!(run_tool(&bench.server, &token, "run_on_device", json!({ "device": MAC, "command": "uname" })), far);
        let answer = answer.unwrap();
        assert_eq!((&answer["exitCode"], answer["output"].as_str().unwrap()), (&json!(3), "Line(\"uname\")\ncareful\n"), "{answer}");
    }
    let told: i64 = sqlx::query_scalar("select count(*) from events where run_id = 'first' and payload->>'message' = 'Uses Mac Studio from here'").fetch_one(&bench.db).await.unwrap();
    assert_eq!(told, 1);

    let hangs = async {
        let (far, mut streams) = serve(&bench.server, &mut bench.mac).await;
        let mut stream = streams.recv().await.unwrap();
        let _: ReachAsk = hear(&mut stream).await.unwrap();
        say(&mut stream, &ReachAnswer::default()).await.unwrap();
        far.end.wait().await;
    };
    let (answer, ()) = tokio::join!(run_tool(&bench.server, &token, "run_on_device", json!({ "device": MAC, "command": "sleep 99", "timeoutSeconds": 1 })), hangs);
    assert_eq!(answer.unwrap()["status"], "timed_out");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_production_computer_is_asked_for_once_per_run() {
    let Some(mut bench) = Bench::open(true).await else { return };
    let (first, second) = (bench.run("first").await, bench.run("second").await);
    let (first, second) = (lease_token(&first).to_owned(), lease_token(&second).to_owned());
    assert_eq!(bench.server.call("POST", &format!("/api/devices/{MAC}/facts"), Some(&json!({ "key": "production" }))).await.0, 200);
    let ask = |token: String| {
        let server = &bench.server;
        async move { run_tool(server, &token, "link_device", json!({ "device": MAC })).await }
    };
    for _ in 0..2 {
        let waits = ask(first.clone()).await.unwrap();
        assert_eq!((&waits["status"], waits["message"].as_str().unwrap()), (&json!("waiting"), "Mac Studio is marked production, so the user is asked first."));
    }
    let pending: Vec<(String, String)> = sqlx::query_as("select id, run_id from approvals where action = 'device_reach'").fetch_all(&bench.db).await.unwrap();
    assert_eq!(pending.len(), 1, "{pending:?}");
    bench.decide(&pending[0].0, "approved").await;
    let (ready, ..) = bench.linked(&first).await;
    assert_eq!(ready["status"], "ready");

    let waits = run_tool(&bench.server, &second, "run_on_device", json!({ "device": MAC, "command": "id" })).await.unwrap();
    assert_eq!(waits["status"], "waiting", "another run asks for itself");
    let other: String = sqlx::query_scalar("select id from approvals where action = 'device_reach' and run_id = 'second'").fetch_one(&bench.db).await.unwrap();
    bench.decide(&other, "denied").await;
    let refused = run_tool(&bench.server, &second, "link_device", json!({ "device": MAC })).await.unwrap_err();
    assert!(refused.contains("does not want this run to use Mac Studio"), "{refused}");
    bench.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_cannot_be_reached_is_named_with_the_reason() {
    let Some(mut bench) = Bench::open(false).await else { return };
    let lease = bench.run("first").await;
    let token = lease_token(&lease).to_owned();
    let phone = |platform: &str, name: &str| json!({ "hardwareId": name, "platform": platform, "physical": true, "name": name, "attention": null, "facts": [], "access": null });
    bench.mac.send(json!({ "type": "phones.report", "phones": [phone("android", "Pixel"), phone("ios", "iPhone")] })).await;
    wait_for(&bench.db, "select count(*) = 2 from attached_devices").await;
    let mut why = Vec::new();
    for (device, phones) in [("Mac Studio", false), ("gpu", false), ("Pixel", false), ("iPhone", false), ("iPhone", true), ("Pixel", true)] {
        why.push(run_tool(&bench.server, &token, "link_device", json!({ "device": device, "phones": phones })).await.unwrap_err());
    }
    for (said, expected) in why.iter().zip(["too old", "There is", "adb push", "env switch --needs ios", "can only be used from the Mac it is on", "Attach one first"]) {
        assert!(said.contains(expected), "{said}");
    }
    bench.close().await;
}
