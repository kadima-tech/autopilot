//! A project's environments answer the same under both values of
//! `AUTOPILOT_PLUGIN_HOST`, held to the answers the TypeScript service gave
//! (`environments`, see `docs/server.md`, "The plugin host"): the ledger read
//! with the inventory it seeds, detection from each repository's forge, the
//! state read through each release flow (deployment records, a workflow's
//! runs, the newest tag, a branch head), the production candidate and its
//! blockers, `environment.declare`, `detect` and `release` with every refusal,
//! and the rows each leaves. The forge reads each step made are part of the
//! recording, so the per-repository read throttling is held too.
//!
//! The real GitHub plugin runs with its API pointed at a local stub
//! (`AUTOPILOT_GITHUB_API_URL`) that serves the workflow files of a temporary
//! repository; GitLab and the CLIs know no account, so nothing reaches a
//! real forge.

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use support::parity::{command, records_here, rows_json, Check};
use support::{failing_clis, start_with, Database, Server};

const GROUP: &str = "environments";

const DEPLOYED: &str = "deadbeef00000000000000000000000000000000";
const FAILED: &str = "c0ffee1111111111111111111111111111111111";
const NEXT: &str = "feed000000000000000000000000000000000000";

/// The workflow files of `acme/app`, written to a temporary repository the stub serves them from.
const WORKFLOWS: &[(&str, &str)] = &[
    (
        "deploy.yml",
        "name: Deploy\non:\n  push:\n    branches: [main]\n  workflow_dispatch:\njobs:\n  deploy:\n    runs-on: ubuntu-latest\n    environment:\n      name: production\n      url: https://app.example.test\n    steps:\n      - run: flyctl deploy\n",
    ),
    (
        "release.yml",
        "name: \"Release\"\non:\n  push:\n    tags:\n      - 'v*'\n  release:\n    types: [published]\njobs:\n  publish:\n    steps:\n      - run: npm publish\n",
    ),
    (
        "staging.yml",
        "name: Ship staging\non:\n  push:\n    branches:\n      - staging # the long-lived one\njobs:\n  ship:\n    environment: ${{ inputs.env }}\n    steps:\n      - run: wrangler deploy\n",
    ),
    ("ci.yml", "name: CI\non:\n  push:\n    branches: [main]\njobs:\n  test:\n    steps:\n      - run: npm test\n"),
];

fn workflow_repo(dir: &Path) -> std::path::PathBuf {
    let root = dir.join("app");
    let workflows = root.join(".github/workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    for (name, content) in WORKFLOWS {
        std::fs::write(workflows.join(name), content).unwrap();
    }
    std::fs::write(workflows.join("README.md"), "Not a workflow.\n").unwrap();
    std::fs::write(root.join("vercel.json"), "{}\n").unwrap();
    std::fs::write(root.join("Procfile"), "web: node server.js\n").unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    root
}

/// What the stub answers for one request to GitHub's API.
fn github_answer(repo: &Path, target: &str) -> (u16, String) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let param = |name: &str| query.split('&').find_map(|pair| pair.strip_prefix(&format!("{name}="))).map(str::to_string);
    let json = |value: Value| (200, value.to_string());
    let missing = (404, json!({ "message": "Not Found" }).to_string());
    if path == "/user" {
        return json(json!({ "login": "stub-user" }));
    }
    if path.starts_with("/repos/acme/broken/") {
        return (500, json!({ "message": "Server Error" }).to_string());
    }
    let Some(rest) = path.strip_prefix("/repos/acme/app") else { return missing };
    let deployment = |id: u64, sha: &str, git_ref: &str, environment: &str, created: &str| {
        json!({ "id": id, "sha": sha, "ref": git_ref, "environment": environment, "created_at": created })
    };
    let all = [
        deployment(11, FAILED, "v1.3.0", "production", "2026-01-03T10:00:00Z"),
        deployment(10, DEPLOYED, "main", "production", "2026-01-02T10:00:00Z"),
        deployment(9, "abc1230000000000000000000000000000000000", "pr-12", "preview-pr-12", "2026-01-01T10:00:00Z"),
    ];
    let commit = |sha: &str, date: &str| json!({ "sha": sha, "commit": { "committer": { "date": date } } });
    match rest {
        "/branches" => json(json!([{ "name": "main" }, { "name": "staging" }, { "name": "production" }, { "name": "feature-x" }])),
        "/environments" => json(json!({ "environments": [{ "name": "production" }, { "name": "staging" }] })),
        "/deployments" => {
            let wanted = param("environment");
            json(Value::Array(all.iter().filter(|row| wanted.as_deref().is_none_or(|name| row["environment"] == name)).cloned().collect()))
        }
        "/deployments/11/statuses" => json(json!([{ "state": "failure", "environment_url": null }])),
        "/deployments/10/statuses" => json(json!([{ "state": "success", "environment_url": "https://app.example.test" }])),
        "/deployments/9/statuses" => json(json!([{ "state": "success", "environment_url": null, "target_url": "https://pr-12.example.test" }])),
        "/tags" => json(json!([
            { "name": "nightly", "commit": { "sha": "0123456789012345678901234567890123456789" } },
            { "name": "v1.2.0", "commit": { "sha": DEPLOYED } },
            { "name": "v1.3.0", "commit": { "sha": FAILED } },
        ])),
        "/commits/main" => json(commit(DEPLOYED, "2026-01-02T09:00:00Z")),
        "/commits/staging" => json(commit("5ta9000000000000000000000000000000000000", "2025-12-30T09:00:00Z")),
        _ if rest == format!("/commits/{DEPLOYED}") => json(commit(DEPLOYED, "2026-01-02T09:00:00Z")),
        _ if rest == format!("/commits/{FAILED}") => json(commit(FAILED, "2026-01-03T09:00:00Z")),
        "/commits/0123456789012345678901234567890123456789" => json(commit("0123456789012345678901234567890123456789", "2025-12-01T09:00:00Z")),
        "/releases" => json(json!([
            { "tag_name": "v1.4.0-rc", "draft": true, "published_at": null },
            { "tag_name": "v1.3.0", "draft": false, "published_at": "2026-01-03T09:30:00Z" },
        ])),
        "/contents" => {
            let mut entries: Vec<Value> = std::fs::read_dir(repo)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    let kind = if entry.file_type().unwrap().is_dir() { "dir" } else { "file" };
                    json!({ "name": entry.file_name().to_string_lossy(), "type": kind })
                })
                .collect();
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            json(Value::Array(entries))
        }
        "/contents/.github/workflows" => {
            let mut entries: Vec<Value> = std::fs::read_dir(repo.join(".github/workflows"))
                .unwrap()
                .map(|entry| {
                    let name = entry.unwrap().file_name().to_string_lossy().to_string();
                    json!({ "name": name, "path": format!(".github/workflows/{name}"), "type": "file" })
                })
                .collect();
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            json(Value::Array(entries))
        }
        _ if rest.starts_with("/contents/.github/workflows/") => match std::fs::read_to_string(repo.join(&rest["/contents/".len()..])) {
            Ok(text) => (200, text),
            Err(_) => missing,
        },
        "/actions/runs" => {
            let run = |id: u64, name: &str, sha: &str, conclusion: &str, started: &str| {
                json!({
                    "id": id, "name": name, "run_number": id, "head_sha": sha, "status": "completed", "conclusion": conclusion,
                    "event": "push", "run_started_at": started, "created_at": started, "updated_at": started,
                    "html_url": format!("https://github.com/acme/app/actions/runs/{id}"),
                })
            };
            let runs = match param("branch").as_deref() {
                Some("main") => json!([
                    run(3, "Deploy", NEXT, "failure", "2026-01-04T10:00:00Z"),
                    run(2, "CI", NEXT, "success", "2026-01-04T09:00:00Z"),
                    run(1, "Deploy", DEPLOYED, "success", "2026-01-02T10:00:00Z"),
                ]),
                _ => json!([]),
            };
            json(json!({ "total_count": 3, "workflow_runs": runs }))
        }
        _ => missing,
    }
}

/// The stub, and every request it was sent since the last look (but the credential probe).
async fn github_stub(repo: std::path::PathBuf) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (repo, log) = (repo.clone(), log.clone());
            tokio::spawn(async move {
                loop {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                        }
                    }
                    let request = String::from_utf8_lossy(&buffer);
                    let target = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    if target != "/user" {
                        log.lock().unwrap().push(target.clone());
                    }
                    let (status, body) = github_answer(&repo, &target);
                    let kind = if body.starts_with('{') || body.starts_with('[') { "application/json" } else { "text/plain" };
                    let reply = format!("HTTP/1.1 {status} Stub\r\ncontent-type: {kind}\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                    if socket.write_all(reply.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_typescript_environments_answer_as_recorded() {
    environments_answer_as_recorded("typescript").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rust_environments_answer_as_recorded() {
    environments_answer_as_recorded("rust").await;
}

async fn environments_answer_as_recorded(host: &str) {
    if !records_here(GROUP, host) {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let scratch = tempfile::tempdir().unwrap();
    let repo = workflow_repo(scratch.path());
    let (port, seen) = github_stub(repo).await;
    let path = failing_clis(scratch.path());
    let github = format!("http://127.0.0.1:{port}");
    let server = start_with(
        &database.data_dir(),
        &database.url,
        &[
            ("AUTOPILOT_PLUGIN_HOST", host),
            ("PATH", &path),
            ("AUTOPILOT_GITHUB_API_URL", &github),
            ("GITHUB_TOKEN", "stub-token"),
            ("GH_TOKEN", ""),
            ("GITLAB_TOKEN", ""),
            ("GL_TOKEN", ""),
            ("GITHUB_OAUTH_CLIENT_ID", ""),
            ("GITHUB_CLIENT_ID", ""),
            ("AUTOPILOT_CHANGE_SYNC_MS", "0"),
            ("CI_RESPONDER_POLL_MS", "0"),
        ],
    )
    .await;
    let db = database.pool().await;
    seed(&db).await;
    let failures = environments(&server, &db, &seen).await;
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings ({host}):\n{}", failures.len(), failures.join("\n"));
}

async fn seed(db: &sqlx::PgPool) {
    for statement in [
        "insert into projects (id, name, slug) values
           ('proj_env', 'Env', 'env'), ('proj_multi', 'Multi', 'multi'), ('proj_broken', 'Broken', 'broken'), ('proj_empty', 'Empty', 'empty')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order, created_at) values
           ('repo_app', 'proj_env', 'app', '/tmp/app', 'https://github.com/acme/app.git', 'main', 0, now() - interval '9 minutes'),
           ('repo_m_app', 'proj_multi', 'app', '/tmp/m-app', 'git@github.com:acme/app.git', 'main', 0, now() - interval '8 minutes'),
           ('repo_m_broken', 'proj_multi', 'broken', '/tmp/m-broken', 'https://github.com/acme/broken', 'main', 1, now() - interval '7 minutes'),
           ('repo_m_lab', 'proj_multi', 'lab', '/tmp/m-lab', 'https://gitlab.com/acme/lab.git', 'main', 2, now() - interval '6 minutes'),
           ('repo_m_local', 'proj_multi', 'local', '/tmp/m-local', null, 'trunk', 3, now() - interval '5 minutes'),
           ('repo_b', 'proj_broken', 'broken', '/tmp/b', 'https://github.com/acme/broken.git', 'main', 0, now() - interval '4 minutes')",
        "insert into project_tasks (id, project_id, title, status) values
           ('ptask_feature', 'proj_env', 'Faster checkout', 'in_progress'),
           ('ptask_shipped', 'proj_env', 'Old thing', 'done')",
        // `backlog`: the CI watch and the change poller read no workstream between the steps.
        "insert into workstreams (id, project_id, project_task_id, repo_id, title, branch, status, pr_status, updated_at) values
           ('ws_old', 'proj_env', 'ptask_shipped', 'repo_app', 'Old', 'old', 'backlog',
             '{\"merged\": true, \"mergeCommitSha\": \"deadbeef00000000000000000000000000000000\"}'::jsonb, '2026-01-02T08:00:00Z'),
           ('ws_new', 'proj_env', 'ptask_feature', 'repo_app', 'New', 'new', 'backlog',
             '{\"merged\": true, \"mergeCommitSha\": \"feed000000000000000000000000000000000000\"}'::jsonb, '2026-01-04T08:00:00Z'),
           ('ws_open', 'proj_env', null, 'repo_app', 'Open', 'open', 'backlog', '{\"merged\": false}'::jsonb, '2026-01-05T08:00:00Z'),
           ('ws_nosha', 'proj_env', null, null, 'No sha', 'nosha', 'backlog', '{\"merged\": true}'::jsonb, '2026-01-06T08:00:00Z')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// Generated ids beside the ones the harness masks already.
fn masked(value: &Value) -> Value {
    match value {
        Value::String(text) => {
            let generated = ["env_", "obs_", "rel_"].iter().any(|prefix| {
                text.strip_prefix(prefix).is_some_and(|rest| rest.len() == 10 && rest.chars().all(|c| c.is_ascii_hexdigit()))
            });
            if generated { json!("<generated>") } else { value.clone() }
        }
        Value::Array(items) => Value::Array(items.iter().map(masked).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), masked(value))).collect()),
        other => other.clone(),
    }
}

async fn step(check: &mut Check<'_>, method: &str, path: &str, body: Option<Value>) -> Value {
    let side = check.side();
    let (status, answer) = check.server.call(side, method, path, body.as_ref()).await;
    check.observe(&format!("{method} {path}"), body.map(|body| masked(&body)), (status, masked(&answer)));
    answer
}

async fn run(check: &mut Check<'_>, kind: &str, payload: Value) -> Value {
    step(check, "POST", "/api/commands", Some(command(kind, payload))).await
}

/// The forge reads since the last look, counted and sorted: the plugin reads in parallel.
fn reads(check: &mut Check<'_>, seen: &Arc<Mutex<Vec<String>>>, label: &str) {
    let mut reads: Vec<String> = std::mem::take(&mut *seen.lock().unwrap());
    reads.sort();
    let mut counted: Vec<(String, usize)> = Vec::new();
    for read in reads {
        match counted.last_mut() {
            Some((last, count)) if *last == read => *count += 1,
            _ => counted.push((read, 1)),
        }
    }
    check.observe(label, None, (200, json!(counted)));
}

async fn rows(check: &mut Check<'_>, db: &sqlx::PgPool, label: &str, sql: &str) {
    let rows = rows_json(db, sql).await;
    check.observe(label, None, (200, masked(&rows)));
}

const ENVIRONMENTS: &str = "select project_id, name, kind, url, provider, protected, derived, repository_id, release_flow,
       detection - 'detectedAt' as detection, detection ? 'detectedAt' as detected, required_checks, required_flags, sort_order
  from project_environments order by project_id, sort_order, name";
const OBSERVATIONS: &str = "select e.project_id, e.name, o.health, o.version, o.commit_sha, o.deployed_at, o.checks, o.flags, o.detail,
       count(*) as readings
  from environment_observations o join project_environments e on e.id = o.environment_id
 group by e.project_id, e.name, o.health, o.version, o.commit_sha, o.deployed_at, o.checks, o.flags, o.detail
 order by e.project_id, e.name, o.health, o.detail";
const RELEASES: &str = "select r.project_id, e.name as environment, r.version, r.commit_sha, r.status, r.triggered_by, r.confirmation,
       r.message, r.blockers, r.started_at is not null as started, r.finished_at is not null as finished
  from environment_releases r join project_environments e on e.id = r.environment_id
 order by r.created_at, r.id";

async fn environments(server: &Server, db: &sqlx::PgPool, seen: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    let mut check = Check::new(server, GROUP);
    let ledger = "/api/projects/proj_env/environments";

    step(&mut check, "GET", "/api/projects/proj_none/environments", None).await;
    // The first read seeds the inventory, detects from the forge and reads each detected flow.
    step(&mut check, "GET", ledger, None).await;
    reads(&mut check, seen, "forge reads of the first ledger read");
    // Within the detection interval the forge is not asked again; readings are reused for a minute.
    step(&mut check, "GET", ledger, None).await;
    reads(&mut check, seen, "forge reads of the second ledger read");
    rows(&mut check, db, "environments", ENVIRONMENTS).await;
    rows(&mut check, db, "observations", OBSERVATIONS).await;

    // Several repositories: each detected environment is named after its own; one forge fails.
    let multi = "/api/projects/proj_multi/environments";
    step(&mut check, "GET", multi, None).await;
    reads(&mut check, seen, "forge reads of several repositories");
    // A repository whose forge failed is read again at once; the others wait out the interval.
    step(&mut check, "GET", multi, None).await;
    reads(&mut check, seen, "forge reads after a failure");
    step(&mut check, "GET", "/api/projects/proj_empty/environments", None).await;

    // Detection, forced.
    run(&mut check, "environment.detect", json!({ "projectId": "proj_broken" })).await;
    run(&mut check, "environment.detect", json!({ "projectId": "proj_multi" })).await;
    reads(&mut check, seen, "forge reads of a forced detection");
    run(&mut check, "environment.detect", json!({ "projectId": "proj_empty" })).await;
    run(&mut check, "environment.detect", json!({ "projectId": "proj_none" })).await;

    // Declaring: refusals first.
    run(&mut check, "environment.declare", json!({ "projectId": "proj_none", "name": "Nowhere" })).await;
    run(&mut check, "environment.declare", json!({ "projectId": "proj_env", "environmentId": "env_missing", "name": "Gone" })).await;
    run(&mut check, "environment.declare", json!({ "projectId": "proj_env", "name": "Elsewhere", "repositoryId": "repo_m_app" })).await;
    run(
        &mut check,
        "environment.declare",
        json!({ "projectId": "proj_env", "name": "No app", "releaseFlow": { "readFrom": "branch", "branch": "main" } }),
    )
    .await;
    run(
        &mut check,
        "environment.declare",
        json!({ "projectId": "proj_env", "name": "No workflow", "repositoryId": "repo_app", "releaseFlow": { "readFrom": "workflow", "workflow": "  " } }),
    )
    .await;
    run(&mut check, "environment.declare", json!({ "projectId": "proj_env", "name": "Preview", "kind": "preview" })).await;
    run(&mut check, "environment.declare", json!({ "projectId": "proj_env", "name": "Bad", "kind": "moon" })).await;

    // Each release flow, read through the repository provider.
    run(
        &mut check,
        "environment.declare",
        json!({ "projectId": "proj_env", "name": "Deployed by CI", "kind": "staging", "url": " https://ci.example.test ", "repositoryId": "repo_app",
                "releaseFlow": { "readFrom": "workflow", "workflow": "deploy.yml", "branch": "main" } }),
    )
    .await;
    run(
        &mut check,
        "environment.declare",
        json!({ "projectId": "proj_env", "name": "Tagged", "kind": "custom", "repositoryId": "repo_app", "provider": "none",
                "releaseFlow": { "readFrom": "tag", "tag": "v*" } }),
    )
    .await;
    run(
        &mut check,
        "environment.declare",
        json!({ "projectId": "proj_env", "name": "Branch head", "kind": "development", "repositoryId": "repo_app", "provider": "custom-provider",
                "releaseFlow": { "readFrom": "branch", "branch": "staging" }, "protected": true }),
    )
    .await;
    run(
        &mut check,
        "environment.declare",
        json!({ "projectId": "proj_multi", "name": "Unreachable", "kind": "staging", "repositoryId": "repo_m_broken",
                "releaseFlow": { "readFrom": "branch", "branch": "main" } }),
    )
    .await;
    reads(&mut check, seen, "forge reads of the declared flows");

    // Production with required checks and flags its provider does not report.
    let answer = server.call(check.side(), "GET", ledger, None).await.1;
    let production = answer["ledger"]["production"]["id"].as_str().expect("a production environment").to_string();
    let preview = answer["ledger"]["environments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|env| env["kind"] == "preview")
        .and_then(|env| env["id"].as_str())
        .expect("a preview environment")
        .to_string();
    reads(&mut check, seen, "forge reads of an unrecorded read");
    run(
        &mut check,
        "environment.declare",
        json!({ "projectId": "proj_env", "environmentId": production, "name": "Production", "kind": "production",
                "requiredChecks": [{ "key": "smoke", "label": "Smoke tests" }, { "key": "smoke", "label": "Again" }],
                "requiredFlags": [{ "key": "new-checkout", "label": "New checkout" }] }),
    )
    .await;
    rows(&mut check, db, "environments after declaring", ENVIRONMENTS).await;

    // Releasing: refusals, a blocked attempt, then the executor's refusal.
    let release = |environment: &str, version: &str, confirm_environment: &str, confirm_version: &str| {
        json!({ "projectId": "proj_env", "environmentId": environment, "version": version, "confirm": true,
                "confirmEnvironment": confirm_environment, "confirmVersion": confirm_version })
    };
    run(&mut check, "environment.release", release("env_missing", "feed000", "Production", "feed000")).await;
    run(&mut check, "environment.release", release(&preview, "feed000", "Preview", "feed000")).await;
    run(&mut check, "environment.release", release(&production, "v9", "Production", "v9")).await;
    let mut wrong_commit = release(&production, "feed000", "Production", "feed000");
    wrong_commit["commit"] = json!("0000000");
    run(&mut check, "environment.release", wrong_commit).await;
    run(&mut check, "environment.release", release(&production, "feed000", "production", "feed000")).await;
    run(&mut check, "environment.release", release(&production, "feed000", "Production", "feed00")).await;
    run(&mut check, "environment.release", release(&production, "feed000", " Production ", "feed000")).await;
    // Only the required check and flag are left in the way once the feature is done.
    sqlx::query("update project_tasks set status = 'done' where id = 'ptask_feature'").execute(db).await.unwrap();
    run(
        &mut check,
        "environment.declare",
        json!({ "projectId": "proj_env", "environmentId": production, "name": "Production", "kind": "production" }),
    )
    .await;
    let mut confirmed = release(&production, "feed000", "Production", "feed000");
    confirmed["commit"] = json!(NEXT);
    run(&mut check, "environment.release", confirmed).await;
    rows(&mut check, db, "releases", RELEASES).await;
    step(&mut check, "GET", ledger, None).await;
    rows(&mut check, db, "observations at the end", OBSERVATIONS).await;
    reads(&mut check, seen, "forge reads of the releases");
    check.finish()
}
