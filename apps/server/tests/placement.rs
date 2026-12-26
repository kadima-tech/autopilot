mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::git::{git, write};
use support::worker::{
    admit, admit_with, complete, execute, fence, gets_no_lease, next_lease, queue_run_since, scripted_slots, wait_for, wake, with, Worker, KEY, OTHER_KEY, RUNTIME,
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
async fn work_that_ran_inside_openshell_asks_for_an_isolated_computer() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    for (project, configuration) in [
        ("proj_named", r#"{"harnessAccounts": {"scripted": "hprof_box"}, "playbook": {"needs": "docker\napps/ios -> macos, isolated", "test": "make test"}}"#),
        ("proj_asks", r#"{"harnessAccounts": {"scripted": "hprof_box"}, "playbook": {"needs": "linux, isolated"}}"#),
        ("proj_other", r#"{"harnessAccounts": {"scripted": "hprof_open"}}"#),
    ] {
        execute(&db, &format!("insert into projects (id, name, slug, configuration) values ('{project}', '{project}', '{project}', '{configuration}')")).await;
    }
    for (id, settings) in [("hprof_box", r#"{"openshell": true, "openshellImage": "agent:1", "model": "m"}"#), ("hprof_open", r#"{"openshell": false}"#)] {
        execute(&db, &format!("insert into harness_profiles (id, harness_id, name, settings) values ('{id}', 'scripted', '{id}', '{settings}')")).await;
    }
    queue_run_since(&db, "boxed", 10, None).await;
    execute(&db, "update runs set profile_id = 'hprof_box' where id = 'boxed'").await;
    drop(server);

    let server = start(&database.data_dir(), &database.url).await;
    let mut computer = connect_box(&server, 2).await;
    queue_run_since(&db, "open", 5, None).await;
    wake(&db).await;
    assert_eq!(next_lease(&mut computer).await["runId"], "open");
    let why = placement(&server, "boxed").await;
    assert_eq!(verdict(&why, RUNTIME).0, "unfit", "{why}");
    drop(server);

    let server = start(&database.data_dir(), &database.url).await;
    let needs: Vec<(String, Option<String>)> =
        sqlx::query_as("select id, configuration#>>'{playbook,needs}' from projects where id like 'proj\\_%' and id <> 'proj_notes' order by id").fetch_all(&db).await.unwrap();
    let needs: Vec<(&str, Option<&str>)> = needs.iter().map(|(id, needs)| (id.as_str(), needs.as_deref())).collect();
    assert_eq!(
        needs,
        [("proj_asks", Some("linux, isolated")), ("proj_named", Some("docker\napps/ios -> macos, isolated\nisolated")), ("proj_other", None), ("proj_parity", Some("isolated"))]
    );
    let kept: Value = sqlx::query_scalar("select configuration from projects where id = 'proj_named'").fetch_one(&db).await.unwrap();
    assert_eq!((&kept["playbook"]["test"], &kept["harnessAccounts"]), (&json!("make test"), &json!({ "scripted": "hprof_box" })));
    let settings: Vec<Value> = sqlx::query_scalar("select settings from harness_profiles where id in ('hprof_box', 'hprof_open') order by id").fetch_all(&db).await.unwrap();
    assert_eq!(settings, [json!({ "model": "m" }), json!({})]);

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

async fn command(server: &Server, kind: &str, payload: Value) -> Value {
    let (status, answer) = server.call("POST", "/api/commands", Some(&json!({ "type": kind, "payload": payload }))).await;
    assert_eq!(status, 200, "{answer}");
    answer["result"].clone()
}

async fn ticket_needs(server: &Server, ticket: &str) -> (bool, Vec<String>) {
    let (status, answer) = server.call("GET", &format!("/api/project-tasks/{ticket}/needs"), None).await;
    assert_eq!(status, 200, "{answer}");
    (answer["needs"]["edited"] == true, sources(&answer["needs"]["needs"]))
}

fn sources(needs: &Value) -> Vec<String> {
    let line = |need: &Value| format!("{} {}: {}", need["strength"].as_str().unwrap(), need["need"].as_str().unwrap(), need["because"].as_str().or(need["origin"].as_str()).unwrap());
    needs.as_array().unwrap().iter().map(line).collect()
}

/// A repository with an iPhone app beside a server, mirrored where the server keeps its mirrors.
async fn seed_repository(data_dir: &std::path::Path, db: &PgPool) {
    let source = data_dir.join("source");
    for file in ["apps/ios/Shop.xcodeproj/project.pbxproj", "apps/ios/Shop/Cart.swift", "server/main.txt", "server/orders.txt", "server/billing.txt", "server/mail.txt"] {
        std::fs::create_dir_all(source.join(file).parent().unwrap()).unwrap();
        write(&source.join(file), "x\n");
    }
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "Initial commit"]);
    std::fs::create_dir_all(data_dir.join("repos")).unwrap();
    let mirror = data_dir.join("repos/repo_shop.git");
    git(data_dir, &["clone", "-q", "--bare", source.to_str().unwrap(), mirror.to_str().unwrap()]);
    execute(db, &format!("insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_shop', 'proj_parity', 'shop', '{}', '{}')", mirror.display(), source.display())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ticket_works_out_its_needs_and_a_person_can_correct_them() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    seed_repository(&database.data_dir(), &db).await;
    let mut linux = connect_box(&server, 1).await;
    let create = |title: &str| json!({ "projectId": "proj_parity", "title": title, "objective": title });
    let begin = |ticket: &str| json!({ "projectId": "proj_parity", "projectTaskId": ticket, "title": "Fix it", "objective": "Fix it", "adapter": "scripted" });
    let id = |created: Value| created["task"]["id"].as_str().unwrap_or_else(|| panic!("{created}")).to_string();
    let found = "found apps/ios/Shop.xcodeproj";

    let ios = id(command(&server, "projectTask.create", create("The iPhone cart is empty")).await);
    let guessed = [format!("guess os=macos: {found}"), format!("guess toolchain.xcode: {found}")];
    assert_eq!(ticket_needs(&server, &ios).await, (false, guessed.to_vec()));
    let mail = id(command(&server, "projectTask.create", create("Send the receipt twice")).await);
    assert_eq!(ticket_needs(&server, &mail).await, (false, Vec::new()), "the iPhone app says nothing about work on the server");
    assert_eq!(server.call("GET", "/api/project-tasks/ptask_nope/needs", None).await.0, 404);

    let run = command(&server, "task.create", begin(&ios)).await["runId"].as_str().unwrap().to_string();
    let lease = next_lease(&mut linux).await;
    assert_eq!(lease["runId"], json!(run), "no free computer has Xcode, so the guess does not hold the work back");
    let why = placement(&server, &run).await;
    assert_eq!((sources(&why["needs"]), &why["dropped"]), (guessed.to_vec(), &json!(["os=macos", "toolchain.xcode"])), "{why}");
    complete(&mut linux, &lease).await;

    let update = |needs: Value| json!({ "taskId": mail, "needs": needs });
    let (status, refused) = server.call("POST", "/api/commands", Some(&json!({ "type": "projectTask.update", "payload": update(json!(["a fast Mac"])) }))).await;
    assert_eq!(status, 400, "{refused}");
    command(&server, "projectTask.update", update(json!(["macos", "xcode>=16"]))).await;
    assert_eq!(ticket_needs(&server, &mail).await, (true, vec!["must os=macos: ticket".into(), "must toolchain.xcode>=16: ticket".into()]));
    command(&server, "projectTask.update", json!({ "taskId": mail, "title": "Send one receipt" })).await;
    assert!(ticket_needs(&server, &mail).await.0, "another edit leaves the list alone");
    let run = command(&server, "task.create", begin(&mail)).await["runId"].as_str().unwrap().to_string();
    let said = waiting(&db, &run, "Waiting for a computer%").await;
    assert!(said.contains("macOS and Xcode 16 or later"), "what a person states is waited for: {said}");

    command(&server, "projectTask.update", json!({ "taskId": ios, "needs": [] })).await;
    assert_eq!(ticket_needs(&server, &ios).await, (true, Vec::new()), "a person can remove every guess");
    command(&server, "projectTask.update", json!({ "taskId": ios, "needs": null })).await;
    assert_eq!(ticket_needs(&server, &ios).await, (false, guessed.to_vec()), "and ask for them again");

    let rules = |text: &str| json!({ "projectId": "proj_parity", "configuration": { "playbook": { "needs": text } } });
    let (status, refused) = server.call("POST", "/api/commands", Some(&json!({ "type": "project.update", "payload": rules("Use a Mac") }))).await;
    assert_eq!(status, 400, "{refused}");
    command(&server, "project.update", rules("apps/ios/** -> macos, gui")).await;
    let written = id(command(&server, "projectTask.create", create("Fix apps/ios/Shop/Cart.swift")).await);
    let rule = "playbook rule for apps/ios";
    assert_eq!(
        ticket_needs(&server, &written).await,
        (false, vec![format!("must os=macos: {rule}"), format!("must gui: {rule}"), format!("guess toolchain.xcode: {found}")])
    );

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn finished_work_says_what_the_next_work_in_that_folder_needs() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    seed_repository(&database.data_dir(), &db).await;
    let mut mac = connect_mac(&server, 1).await;

    for title in ["Correct an order", "Correct a bill"] {
        let start = json!({ "projectId": "proj_parity", "title": title, "objective": title, "adapter": "scripted", "needs": ["gui"] });
        let run = command(&server, "task.create", start).await["runId"].as_str().unwrap().to_string();
        let lease = next_lease(&mut mac).await;
        assert_eq!(lease["runId"], json!(run));
        execute(&db, &format!("update workstreams set workspace_mode = 'forge' where id = (select workstream_id from runs where id = '{run}')")).await;
        let report = json!({ "type": "complete", "status": "completed", "summary": "Done.", "headSha": "abc", "changedPaths": ["server/orders.txt", "server/mail.txt", "README.md"] });
        mac.send(with(&fence(&lease), report)).await;
        wait_for(&db, &format!("select exists (select 1 from runs where id = '{run}' and status = 'completed' and touched = '[\"server\"]')")).await;
    }

    let create = json!({ "projectId": "proj_parity", "title": "Fix server/billing.txt", "objective": "Fix server/billing.txt" });
    let ticket = command(&server, "projectTask.create", create).await["task"]["id"].as_str().unwrap().to_string();
    assert_eq!(ticket_needs(&server, &ticket).await, (false, vec!["guess gui: 2 of the last 2 workstreams there needed it".into()]));

    drop(server);
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_computer_does_not_hold_back_work_that_only_might_need_it() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    let mut mac = connect_mac(&server, 1).await;
    queue_run_since(&db, "first", 5, Some(MAC)).await;
    wake(&db).await;
    assert_eq!(next_lease(&mut mac).await["runId"], "first");
    let mut linux = connect_box(&server, 1).await;

    let start = json!({ "projectId": "proj_parity", "title": "Look at the iOS build", "objective": "Why is it slow?", "investigation": true, "adapter": "scripted" });
    let run = command(&server, "task.create", start).await["runId"].as_str().unwrap().to_string();
    assert_eq!(next_lease(&mut linux).await["runId"], json!(run));
    let why = placement(&server, &run).await;
    assert_eq!(sources(&why["needs"]), ["guess os=macos: the ticket mentions iOS", "guess toolchain.xcode: the ticket mentions iOS"], "{why}");
    assert_eq!(why["dropped"], json!(["os=macos", "toolchain.xcode"]), "{why}");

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

#[tokio::test(flavor = "multi_thread")]
async fn open_work_says_where_it_runs_what_it_waits_for_and_where_it_came_from() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    execute(&db, PROJECT).await;
    let mut linux = connect_box(&server, 1).await;
    queue_run_since(&db, "first", 5, None).await;
    wake(&db).await;
    assert_eq!(next_lease(&mut linux).await["runId"], "first");
    queue_run_since(&db, "second", 1, Some(MAC)).await;
    wake(&db).await;
    waiting(&db, "second", "%").await;

    let open = async || {
        let (status, answer) = server.call("GET", "/api/placements", None).await;
        assert_eq!(status, 200, "{answer}");
        answer["work"].as_array().unwrap().clone()
    };
    let work = open().await;
    assert_eq!(work.iter().map(|work| (&work["title"], &work["waits"])).collect::<Vec<_>>(), [(&json!("first"), &json!(false)), (&json!("second"), &json!(true))]);
    assert_eq!((&work[0]["placement"]["deviceId"], &work[0]["moved"]), (&json!(RUNTIME), &Value::Null));
    assert_eq!(work[1]["placement"], placement(&server, "second").await);
    assert_eq!(work[1]["placement"]["deviceId"], Value::Null);

    execute(
        &db,
        &format!(
            "insert into env_switches (id, run_id, workstream_id, lease_id, from_runtime_id, to_runtime_id, needs, why, status, committed_at)
             values ('switch_first', 'first', 'ws_first', 'lease', '{MAC}', '{RUNTIME}', '[]', 'build the image', 'committed', '2026-12-26T09:00:00Z')"
        ),
    )
    .await;
    assert_eq!(open().await[0]["moved"], json!({ "fromDeviceId": MAC, "fromDeviceName": MAC, "why": "build the image", "at": "2026-12-26T09:00:00.000Z" }));
    execute(&db, "update runs set status = 'completed' where id = 'first'").await;
    assert_eq!(open().await.len(), 1, "ended work is not open");

    drop(server);
    db.close().await;
    database.close().await;
}
