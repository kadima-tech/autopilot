//! Preparing a `mirror` workstream's repository before its first lease
//! (`prepareWorkstream`): a fresh clone of the remote, the branch at the
//! latest base and its fork point recorded, then the lease; and a remote that
//! cannot be cloned failing the queued run with the clone's words. The same
//! whether the TypeScript API prepares it, this server does with the Rust run
//! lifecycle, or there is no TypeScript API at all.

mod support;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::git::{commit, git};
use support::worker::{admit, wait_for, Transcript, Worker, SETTLE};
use support::{start_with, Database};

/// A failed clone's partial directory is named for a random id.
static PARTIAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.partial-[0-9a-f-]{36}").unwrap());

fn scrub(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(PARTIAL.replace_all(&text, ".partial-<id>").into_owned()),
        Value::Array(items) => Value::Array(items.into_iter().map(scrub).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(key, value)| (key, scrub(value))).collect()),
        other => other,
    }
}

async fn rows(db: &PgPool, workstream: &str) -> Value {
    let one = |sql: String| async move {
        let rows: Vec<Value> = sqlx::query_scalar(&format!("select coalesce(json_agg(to_jsonb(t)), '[]'::json)::jsonb from ({sql}) t"))
            .fetch_one(db)
            .await
            .map(|value: Value| value.as_array().cloned().unwrap_or_default())
            .unwrap();
        Value::Array(rows)
    };
    scrub(json!({
        "workstream": one(format!("select repo_ready, workspace_mode, branch_base_sha from workstreams where id = '{workstream}'")).await,
        "runs": one(format!("select id, status, error from runs where workstream_id = '{workstream}' order by id")).await,
        "events": one(format!("select type, payload from events where workstream_id = '{workstream}' and (type like 'workstream.workspace.%' or type = 'run.failed') order by seq")).await,
    }))
}

async fn transcript(envs: &[(&str, &str)]) -> Vec<Value> {
    let database = Database::open().await.expect("pnpm install first");
    let data_dir = database.data_dir();
    let source = data_dir.join("source");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    commit(&source, "README.md", "hello\n", "Initial commit");
    let server = start_with(&data_dir, &database.url, envs).await;
    let db = database.pool().await;
    let mirror = |id: &str| data_dir.join(format!("repos/{id}.git")).display().to_string();
    let missing = data_dir.join("nowhere").display().to_string();
    for statement in [
        "insert into projects (id, name, slug) values ('proj_prep', 'Prepare', 'prepare')".to_string(),
        format!(
            "insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_prep', 'proj_prep', 'prep', '{}', '{}'), ('repo_gone', 'proj_prep', 'gone', '{}', '{missing}')",
            mirror("repo_prep"),
            source.display(),
            mirror("repo_gone"),
        ),
        "insert into workstreams (id, project_id, repo_id, title, branch, base_branch, repo_ready) values
           ('ws_prep', 'proj_prep', 'repo_prep', 'Prepare', 'feature/prep', 'main', false),
           ('ws_gone', 'proj_prep', 'repo_gone', 'Gone', 'feature/gone', 'main', false)"
            .into(),
        "insert into tasks (id, workstream_id, title, objective) values ('task_prep', 'ws_prep', 'T', 'O'), ('task_gone', 'ws_gone', 'T', 'O')".into(),
    ] {
        sqlx::query(&statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
    let mut t = Transcript { base: server.base.clone(), data_dir: data_dir.display().to_string(), steps: Vec::new() };
    let mut worker = Worker::connect(&server).await;
    admit(&server, &mut worker).await;

    sqlx::query("insert into runs (id, task_id, workstream_id, adapter, status) values ('run_prep', 'task_prep', 'ws_prep', 'scripted', 'queued')")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(&db).await.unwrap();
    worker.until(Some("lease")).await;
    let mut prepared = rows(&db, "ws_prep").await;
    prepared["mirror branch"] = json!(git(&data_dir, &["--git-dir", &mirror("repo_prep"), "rev-parse", "refs/heads/feature/prep"]));
    t.step("cloned, branched from the latest main, then leased", &mut worker, prepared);

    sqlx::query("insert into runs (id, task_id, workstream_id, adapter, status) values ('run_gone', 'task_gone', 'ws_gone', 'scripted', 'queued')")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("select pg_notify('autopilot_stream', '{\"kind\":\"board\"}')").execute(&db).await.unwrap();
    wait_for(&db, "select exists (select 1 from events where workstream_id = 'ws_gone' and type = 'workstream.workspace.failed')").await;
    worker.listen(SETTLE).await;
    t.step("a remote that cannot be cloned fails the queued run", &mut worker, rows(&db, "ws_gone").await);

    drop(server);
    database.close().await;
    t.steps
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mirror_workstream_is_prepared_the_same_whichever_side_prepares_it() {
    if Database::open().await.is_none() {
        return;
    }
    let typescript = transcript(&[("AUTOPILOT_WORKER_HUB", "typescript")]).await;
    assert_eq!(typescript.len(), 2);
    assert_eq!(typescript[0]["rows"]["workstream"][0]["repo_ready"], json!(true), "{:#}", typescript[0]);
    assert_eq!(typescript[1]["rows"]["runs"][0]["status"], json!("failed"), "{:#}", typescript[1]);
    let sides = [
        ("rust lifecycle", vec![("AUTOPILOT_WORKER_HUB", "rust"), ("AUTOPILOT_PLUGIN_HOST", "rust"), ("AUTOPILOT_STREAM", "rust")]),
        ("no TypeScript API", vec![("AUTOPILOT_LEGACY", "off")]),
    ];
    for (name, envs) in sides {
        let steps = transcript(&envs).await;
        for (expected, actual) in typescript.iter().zip(&steps) {
            assert_eq!(
                expected,
                actual,
                "{name}: step {} differs\n typescript: {}\n {name}: {}",
                expected["step"],
                serde_json::to_string_pretty(expected).unwrap(),
                serde_json::to_string_pretty(actual).unwrap()
            );
        }
        assert_eq!(typescript.len(), steps.len(), "{name}");
    }
}
