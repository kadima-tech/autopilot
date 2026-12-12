//! A computer without working Docker is not leased the workstreams of a project whose compose file declares services.

mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::worker::{admit, wait_for, Worker, KEY, RUNTIME, SETTLE};
use support::{start, Database};

const COMPOSE: &str = "services:\n  db:\n    image: postgres:17-alpine\n    ports: ['5432:5432']\n    x-autopilot: true\n";

fn capabilities(docker: Value) -> Value {
    json!({ "protocol": 2, "adapters": ["scripted"], "maxConcurrent": 2, "workspaces": ["shared"], "docker": docker })
}

fn docker(running: bool) -> Value {
    json!({
        "installed": true, "running": running, "loopback": running.then_some(true), "version": running.then_some("27.3.1"),
        "problem": (!running).then_some("Docker is installed but not running (Cannot connect to the Docker daemon). Start Docker Desktop"),
        "checkedAt": "2026-12-12T00:00:00Z",
    })
}

async fn queue(db: &PgPool, run: &str, workstream: &str) {
    sqlx::query("insert into runs (id, task_id, workstream_id, adapter, status) values ($1, $2, $3, 'scripted', 'queued')")
        .bind(run)
        .bind(format!("task_{workstream}"))
        .bind(workstream)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(db).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_without_docker_waits_for_projects_with_services_and_takes_the_rest() {
    use support::git::{commit, git};
    let Some(database) = Database::open().await else { return };
    let data_dir = database.data_dir();
    std::fs::create_dir_all(data_dir.join("repos")).unwrap();
    for (name, file, text) in [("svc", "compose.yaml", COMPOSE), ("plain", "README.md", "hello\n")] {
        let source = data_dir.join(format!("source-{name}"));
        std::fs::create_dir_all(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        commit(&source, file, text, "Initial commit");
        let mirror = data_dir.join(format!("repos/repo_{name}.git"));
        git(&data_dir, &["clone", "-q", "--bare", source.to_str().unwrap(), mirror.to_str().unwrap()]);
    }
    let server = start(&data_dir, &database.url).await;
    let db = database.pool().await;
    for name in ["svc", "plain"] {
        let mirror = data_dir.join(format!("repos/repo_{name}.git"));
        for statement in [
            format!("insert into projects (id, name, slug) values ('proj_{name}', '{name}', '{name}')"),
            format!("insert into repos (id, project_id, name, mirror_path, default_branch) values ('repo_{name}', 'proj_{name}', '{name}', '{}', 'main')", mirror.display()),
            format!("insert into workstreams (id, project_id, repo_id, title, branch, base_branch, repo_ready) values ('ws_{name}', 'proj_{name}', 'repo_{name}', 'Work', 'feature/{name}', 'main', true)"),
            format!("insert into tasks (id, workstream_id, title, objective) values ('task_ws_{name}', 'ws_{name}', 'Work', 'Do the work')"),
        ] {
            sqlx::query(&statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
        }
    }

    let mut worker = Worker::connect_as(&server, RUNTIME, KEY, capabilities(docker(false))).await;
    admit(&server, &mut worker).await;

    queue(&db, "run_svc", "ws_svc").await;
    wait_for(&db, "select exists (select 1 from runs where id = 'run_svc' and waiting like 'Waiting for a computer with working Docker%')").await;
    let waiting: String = sqlx::query_scalar("select waiting from runs where id = 'run_svc'").fetch_one(&db).await.unwrap();
    assert!(waiting.contains("Parity worker: Docker is installed but not running"), "{waiting}");
    worker.listen(SETTLE).await;
    assert!(worker.received.iter().all(|frame| frame["type"] != "lease"), "a computer without Docker takes no run of a project with services");

    queue(&db, "run_plain", "ws_plain").await;
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], "run_plain", "a project without services runs anywhere: {lease}");

    let (status, view) = server.call("GET", "/api/projects/proj_svc/services", None).await;
    assert_eq!(status, 200, "{view}");
    assert_eq!(view["computers"][0]["name"], "Parity worker", "{view}");
    assert_eq!(view["computers"][0]["ready"], false, "{view}");
    assert!(view["computers"][0]["problem"].as_str().unwrap().contains("Start Docker Desktop"), "{view}");

    worker.capabilities = capabilities(docker(true));
    worker.hello("inc_dispatch").await;
    let lease = worker.until(Some("lease")).await;
    assert_eq!(lease["runId"], "run_svc", "once Docker works it takes the waiting run: {lease}");
    let (_, view) = server.call("GET", "/api/projects/proj_svc/services", None).await;
    assert_eq!(view["computers"][0]["ready"], true, "{view}");

    drop(server);
    db.close().await;
    database.close().await;
}
