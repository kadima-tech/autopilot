//! Creating projects and repositories and starting work answer the same
//! whichever side hosts the plugins (`AUTOPILOT_PLUGIN_HOST`, "The plugin
//! host" in `docs/server.md`): `project.create`, `project.addRepository` and
//! `forge.repository.create` (which forge owns a remote, its repository
//! catalog), and `task.create` and `task.retry` (routing over an online
//! fleet, accounts, a routing policy, Jev, attachments, a GitHub issue's work
//! link through its tracker), with the rows and events each leaves, held to
//! the answers the TypeScript commands gave.
//!
//! The built-in plugins run for real with no forge credential: GitHub has no
//! token and `gh`/`glab` on the `PATH` fail, so nothing reaches a forge. Jev
//! is a local stub (`JEV_API_URL`).

mod support;

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use support::parity::{command, id_of, mode, rows_json, Check, Mode};
use support::{start_with, Database, Server, Side};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

/// Answers every request as Jev does when it picks `opus` for a debugging task.
async fn jev_stub() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 65536];
                let _ = socket.read(&mut buffer).await;
                let body = r#"{"code":0,"data":{"result":{"answers":{"model":{"type":"choice","choice":"opus","confidence":0.82},"task_kind":{"type":"choice","choice":"debugging"}}}}}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    port
}

/// `gh` and `glab` that know no account, first on the `PATH`.
fn failing_clis(dir: &Path) -> String {
    for name in ["gh", "glab"] {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
    }
    format!("{}:{}", dir.display(), std::env::var("PATH").unwrap_or_default())
}

fn records_here(host: &str) -> bool {
    let wanted = |group: &str| match mode(group) {
        Mode::Verify => true,
        Mode::Record(Side::TypeScript) => host == "typescript",
        Mode::Record(Side::Rust) => host == "rust",
    };
    wanted("start_projects") || wanted("start_tasks")
}

#[tokio::test(flavor = "multi_thread")]
async fn starting_work_answers_as_recorded_with_the_typescript_plugin_runtime() {
    start_answers_as_recorded("typescript").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn starting_work_answers_as_recorded_with_the_rust_plugin_host() {
    start_answers_as_recorded("rust").await;
}

async fn start_answers_as_recorded(host: &str) {
    if !records_here(host) {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let jev = jev_stub().await;
    let bin = tempfile::tempdir().unwrap();
    let path = failing_clis(bin.path());
    let jev_url = format!("http://127.0.0.1:{jev}/v1/systemone");
    let server = start_with(
        &database.data_dir(),
        &database.url,
        &[
            ("AUTOPILOT_PLUGIN_HOST", host),
            ("PATH", &path),
            ("GITHUB_TOKEN", ""),
            ("GH_TOKEN", ""),
            ("GITLAB_TOKEN", ""),
            ("GL_TOKEN", ""),
            ("GITHUB_OAUTH_CLIENT_ID", ""),
            ("GITHUB_CLIENT_ID", ""),
            ("JEV_API_KEY", ""),
            ("JEV_API_URL", &jev_url),
        ],
    )
    .await;
    let db = database.pool().await;
    let sources = tempfile::tempdir().unwrap();
    let masks = Masks { data_dir: database.data_dir().display().to_string(), sources: sources.path().canonicalize().unwrap().display().to_string(),
        jev: jev_url.clone(),
    };

    seed(&db).await;
    let mut failures = Vec::new();
    failures.extend(projects(&server, &db, &masks, sources.path()).await);
    failures.extend(tasks(&server, &db, &masks).await);

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings ({host}):\n{}", failures.len(), failures.join("\n"));
}

/// What names this machine or run but is not under test: the data and source
/// directories, the Jev stub's port, a repository id inside its mirror's path, and the workstream
/// id a branch ends with.
struct Masks {
    data_dir: String,
    sources: String,
    jev: String,
}

impl Masks {
    fn apply(&self, value: &Value) -> Value {
        static REPO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"repo_[0-9a-f]{10}\.git").unwrap());
        static BRANCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(agent/.*)-[0-9a-f]{5}$").unwrap());
        static PARTIAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.partial-[0-9a-f-]{36}").unwrap());
        match value {
            Value::String(text) => {
                let text = text.replace(&self.data_dir, "<data>").replace(&self.sources, "<sources>").replace(&self.jev, "<jev stub>");
                let text = REPO.replace_all(&text, "<repo>.git");
                let text = PARTIAL.replace_all(&text, ".partial-<uuid>");
                json!(BRANCH.replace(&text, "$1-<ws>"))
            }
            Value::Array(items) => Value::Array(items.iter().map(|item| self.apply(item)).collect()),
            Value::Object(map) => Value::Object(map.iter().map(|(key, value)| (key.clone(), self.apply(value))).collect()),
            other => other.clone(),
        }
    }
}

async fn run(db: &PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// An online computer driving Claude Code and Codex with accounts, and
/// OpenCode without one; projects with and without repositories; tickets of
/// every kind, one from a GitHub issue.
async fn seed(db: &PgPool) {
    run(db, &[
        "insert into runtimes (id, name, host, machine_id, status, token, last_seen, capabilities) values
           ('rt_start', 'Start box', 'start.local', 'mach_start', 'online', 'x', now(),
            '{\"adapters\": [\"claude\", \"codex\", \"opencode\", \"scripted\"],
              \"harnesses\": [
                {\"id\": \"claude\", \"adapter\": \"claude\", \"status\": \"ready\", \"models\": {\"status\": \"ok\", \"models\": [\"sonnet\", {\"id\": \"opus\", \"label\": \"Opus\", \"default\": true}]}},
                {\"id\": \"codex\", \"adapter\": \"codex\", \"status\": \"ready\", \"models\": {\"status\": \"ok\", \"models\": [\"gpt-5\"]}}]}'::jsonb)",
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
        "insert into harness_profiles (id, harness_id, name, created_at) values
           ('prof_claude', 'claude', 'Work', now() - interval '2 days'), ('prof_codex', 'codex', 'Codex', now() - interval '1 day')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_claude', 'prof_claude', 'claude', 'claude_code_oauth_token', 'vault_install', '{}'::jsonb),
           ('hcred_codex', 'prof_codex', 'codex', 'openai_api_key', 'vault_install', '{}'::jsonb)",
        "insert into projects (id, name, slug, configuration) values
           ('proj_start', 'Start', 'start', '{}'::jsonb),
           ('proj_empty', 'Empty', 'empty', '{}'::jsonb),
           ('proj_limited', 'Limited', 'limited', '{\"allowedHarnesses\": [\"codex\"]}'::jsonb),
           ('proj_policy', 'Policy', 'policy', '{}'::jsonb),
           ('proj_side', 'Side', 'side', '{}'::jsonb)",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_start', 'proj_start', 'web', '/mirrors/web.git', 'https://github.com/acme/web.git', 'trunk', 0),
           ('repo_start2', 'proj_start', 'api', '/mirrors/api.git', 'https://github.com/acme/api.git', 'main', 1),
           ('repo_limited', 'proj_limited', 'lim', '/mirrors/lim.git', 'https://github.com/acme/lim.git', 'main', 0),
           ('repo_policy', 'proj_policy', 'pol', '/mirrors/pol.git', 'https://github.com/acme/pol.git', 'main', 0),
           ('repo_side', 'proj_side', 'side', '/mirrors/side.git', 'https://github.com/acme/side.git', 'main', 0)",
        r#"insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, worker_adapter, worker_model,
                external_source, external_id, external_identifier, external_number, external_url, application_id) values
           ('ptask_plain', 'proj_start', 'Plain ticket', 'Do the plain thing.', 'backlog', 0, 'feature', null, null, null, null, null, null, null, null),
           ('ptask_choice', 'proj_start', 'Chosen ticket', 'Uses codex.', 'planned', 1, 'feature', ' codex ', 'gpt-5', null, null, null, null, null, null),
           ('ptask_design', 'proj_start', 'Design: thing', '', 'backlog', 2, 'design', null, null, null, null, null, null, null, null),
           ('ptask_gone', 'proj_start', 'Cancelled', '', 'cancelled', 3, 'feature', null, null, null, null, null, null, null, null),
           ('ptask_gh', 'proj_start', 'Crash on save', 'The editor crashes.', 'review', 4, 'feature', null, null,
            'github', '9001', 'acme/web#5', 5, 'https://github.com/acme/web/issues/5', null),
           ('ptask_app', 'proj_start', 'App ticket', '', 'backlog', 5, 'feature', null, null, null, null, null, null, null, 'api-app'),
           ('ptask_side', 'proj_side', 'Elsewhere', '', 'backlog', 0, 'feature', null, null, null, null, null, null, null, null)"#,
        r#"update projects set configuration = '{"applications": [{"id": "api-app", "name": "API", "repoId": "repo_start2"}]}'::jsonb where id = 'proj_start'"#,
    ])
    .await;
}

async fn step(check: &mut Check<'_>, masks: &Masks, kind: &str, payload: Value) -> Value {
    let body = command(kind, payload);
    let side = check.side();
    let (status, answer) = check.server.call(side, "POST", "/api/commands", Some(&body)).await;
    check.observe(&format!("POST /api/commands {kind}"), Some(masks.apply(&body)), (status, masks.apply(&answer)));
    answer
}

async fn observe(check: &mut Check<'_>, db: &PgPool, masks: &Masks, what: &str, sql: &str) {
    let rows = rows_json(db, sql).await;
    check.observe(what, None, (200, masks.apply(&rows)));
}

/// Everything a started workstream left: its row, task, runs, approvals, attachments and events.
async fn workstream_rows(check: &mut Check<'_>, db: &PgPool, masks: &Masks, workstream_id: &str) {
    let id = workstream_id.replace('\'', "");
    observe(
        check,
        db,
        masks,
        "the workstream",
        &format!(
            "select project_id, project_task_id, repo_id, title, objective, status, branch, base_branch, external_source, external_id, repo_ready
               from workstreams where id = '{id}'"
        ),
    )
    .await;
    observe(check, db, masks, "its tasks", &format!("select title, objective, risk, status, requires_approval, routing from tasks where workstream_id = '{id}' order by created_at")).await;
    observe(
        check,
        db,
        masks,
        "its runs",
        &format!("select attempt, status, adapter, model, profile_id, continues, paused_until is null as unpaused from runs where workstream_id = '{id}' order by attempt"),
    )
    .await;
    observe(check, db, masks, "its approvals", &format!("select action, scope, status, task_id is not null as has_task from approvals where workstream_id = '{id}' order by requested_at")).await;
    observe(
        check,
        db,
        masks,
        "its attachments",
        &format!("select name, mime_type, size, storage, sha256, task_id is not null as has_task, run_id is not null as has_run from attachments where workstream_id = '{id}' order by name"),
    )
    .await;
    observe(check, db, masks, "its events", &format!("select type, payload, actor_id from events where workstream_id = '{id}' order by seq")).await;
}

async fn projects(server: &Server, db: &PgPool, masks: &Masks, sources: &Path) -> Vec<String> {
    let mut check = Check::new(server, "start_projects");
    let checkout = sources.join("notes");
    std::fs::create_dir_all(&checkout).unwrap();
    support::git::git(&checkout, &["init", "-q", "-b", "main"]);
    support::git::commit(&checkout, "README.md", "notes\n", "first");
    let plain_dir = sources.join("plain");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let checkout = checkout.canonicalize().unwrap().display().to_string();
    let plain_dir = plain_dir.canonicalize().unwrap().display().to_string();

    for payload in [
        json!({ "name": "   " }),
        json!({ "name": "Start" }),
        json!({ "name": "Duplicates", "repositories": [{ "remoteUrl": "https://github.com/acme/dup.git" }, { "remoteUrl": "git@github.com:acme/dup" }] }),
        json!({ "name": "Nowhere", "sourcePath": "/nonexistent-autopilot-checkout" }),
        json!({ "name": "Unpushed", "repository": { "name": "local-only", "localCheckout": { "machineId": "mach_app", "path": "/Users/me/code/local" } } }),
        json!({ "name": "Broken", "repository": { "name": "plain", "sourcePath": plain_dir } }),
    ] {
        step(&mut check, masks, "project.create", payload).await;
    }
    let created = step(
        &mut check,
        masks,
        "project.create",
        json!({
            "name": "  Notes App  ",
            "description": "Notes",
            "stage": "planning",
            "configuration": { "planning": { "autonomy": "delegate" } },
            "repositories": [
                { "remoteUrl": "https://github.com/acme/notes.git", "defaultBranch": "develop" },
                { "name": "local", "sourcePath": checkout, "remoteUrl": "https://github.com/acme/notes-local.git",
                  "localCheckout": { "machineId": "mach_app", "path": "/Users/me/code/notes" } },
            ],
        }),
    )
    .await;
    let project_id = id_of(&created, "/result/projectId");
    step(&mut check, masks, "project.create", json!({ "name": "Bare", "stage": "weird" })).await;
    step(&mut check, masks, "project.create", json!({ "name": "Flat", "remoteUrl": "https://gitlab.com/acme/flat.git", "defaultBranch": "main" })).await;
    observe(&mut check, db, masks, "the projects", "select name, slug, description, stage, organization, sort_order, configuration from projects order by sort_order, name").await;
    observe(
        &mut check,
        db,
        masks,
        "the repositories",
        "select p.name as project, r.name, r.mirror_path, r.remote_url, r.source_path, r.default_branch, r.sort_order
           from repos r join projects p on p.id = r.project_id order by p.name, r.sort_order",
    )
    .await;
    observe(&mut check, db, masks, "the checkouts", "select r.name, s.machine_id, s.path from repo_local_sources s join repos r on r.id = s.repo_id order by r.name").await;
    let mirrored = Path::new(&masks.data_dir).join("repos");
    let mirrors = std::fs::read_dir(&mirrored).map(|entries| entries.count()).unwrap_or(0);
    check.observe("mirrors cloned", None, (200, json!(mirrors)));

    for payload in [
        json!({ "projectId": "proj_nope", "remoteUrl": "https://github.com/acme/x.git" }),
        json!({ "projectId": project_id, "defaultBranch": "main" }),
        json!({ "projectId": project_id, "remoteUrl": "git@github.com:acme/notes.git" }),
        json!({ "projectId": project_id, "repository": { "name": "docs", "remoteUrl": "https://github.com/acme/docs.git",
                 "localCheckout": { "machineId": "mach_app", "path": "/Users/me/code/docs" } } }),
        json!({ "projectId": project_id, "name": "named-only" }),
        json!({ "projectId": project_id, "sourcePath": checkout, "name": "seeded" }),
    ] {
        step(&mut check, masks, "project.addRepository", payload).await;
    }
    observe(
        &mut check,
        db,
        masks,
        "the repositories after adding",
        &format!("select name, mirror_path, remote_url, source_path, default_branch, sort_order from repos where project_id = '{project_id}' order by sort_order"),
    )
    .await;

    for payload in [
        json!({ "forge": "bitbucket", "name": "new-repo" }),
        json!({ "forge": "gitlab", "name": "new-repo" }),
        json!({ "forge": "github", "owner": "acme", "name": "new-repo", "deviceId": "dev_none" }),
    ] {
        step(&mut check, masks, "forge.repository.create", payload).await;
    }
    check.finish()
}

async fn tasks(server: &Server, db: &PgPool, masks: &Masks) -> Vec<String> {
    let mut check = Check::new(server, "start_tasks");

    for payload in [
        json!({ "projectId": "proj_nope", "title": "Nothing" }),
        json!({ "projectId": "proj_empty", "title": "No repository" }),
        json!({ "projectId": "proj_start", "title": "Wrong repo", "repoId": "repo_side" }),
        json!({ "projectId": "proj_start", "title": "No account", "adapter": "opencode" }),
        json!({ "projectId": "proj_start", "title": "Missing", "adapter": "grok" }),
        json!({ "projectId": "proj_start", "title": "Bad model", "adapter": "claude", "model": "gpt-9" }),
        json!({ "projectId": "proj_start", "title": "Mismatch", "adapter": "claude", "profileId": "prof_codex" }),
        json!({ "projectId": "proj_start", "title": "Unknown profile", "adapter": "claude", "profileId": "prof_nope" }),
        json!({ "projectId": "proj_start", "title": "Bad image", "attachments": [{ "name": "x.svg", "mimeType": "image/svg+xml", "data": PNG }] }),
        json!({ "projectId": "proj_start", "title": "From design", "projectTaskId": "ptask_design" }),
        json!({ "projectId": "proj_start", "title": "From cancelled", "projectTaskId": "ptask_gone" }),
        json!({ "projectId": "proj_start", "title": "From elsewhere", "projectTaskId": "ptask_side" }),
        json!({ "projectId": "proj_start", "title": "From nowhere", "projectTaskId": "ptask_nope" }),
    ] {
        step(&mut check, masks, "task.create", payload).await;
    }

    let basic = step(&mut check, masks, "task.create", json!({ "projectId": "proj_start", "title": "Fix the Login page!", "objective": "Users cannot log in." })).await;
    let basic_ws = id_of(&basic, "/result/workstreamId");
    workstream_rows(&mut check, db, masks, &basic_ws).await;

    let gated = step(
        &mut check,
        masks,
        "task.create",
        json!({ "projectId": "proj_start", "repoId": "repo_start2", "title": "Migrate the database", "risk": "high", "adapter": "codex", "model": "gpt-5" }),
    )
    .await;
    workstream_rows(&mut check, db, masks, &id_of(&gated, "/result/workstreamId")).await;

    let scripted = step(
        &mut check,
        masks,
        "task.create",
        json!({ "projectId": "proj_start", "title": "Scripted with a screenshot", "adapter": "scripted", "requiresApproval": false,
                "attachments": [{ "name": " shot.png ", "mimeType": "IMAGE/PNG", "data": format!("data:image/png;base64,{PNG}") }, { "name": "  ", "mimeType": "image/png", "data": PNG }] }),
    )
    .await;
    let scripted_ws = id_of(&scripted, "/result/workstreamId");
    workstream_rows(&mut check, db, masks, &scripted_ws).await;

    let chosen = step(&mut check, masks, "task.create", json!({ "projectId": "proj_start", "title": "Chosen run", "projectTaskId": "ptask_choice" })).await;
    let chosen_ws = id_of(&chosen, "/result/workstreamId");
    workstream_rows(&mut check, db, masks, &chosen_ws).await;
    let requested = step(
        &mut check,
        masks,
        "task.create",
        json!({ "projectId": "proj_start", "title": "  Plain again ", "objective": "", "projectTaskId": "ptask_plain", "adapter": "claude", "model": "sonnet", "profileId": "prof_claude" }),
    )
    .await;
    workstream_rows(&mut check, db, masks, &id_of(&requested, "/result/workstreamId")).await;
    let issue = step(&mut check, masks, "task.create", json!({ "projectId": "proj_start", "title": "Crash on save", "projectTaskId": "ptask_gh" })).await;
    workstream_rows(&mut check, db, masks, &id_of(&issue, "/result/workstreamId")).await;
    let app = step(&mut check, masks, "task.create", json!({ "projectId": "proj_start", "title": "App work", "projectTaskId": "ptask_app", "adapter": "scripted" })).await;
    workstream_rows(&mut check, db, masks, &id_of(&app, "/result/workstreamId")).await;
    observe(&mut check, db, masks, "the tickets", "select id, status, worker_adapter, worker_model, worker_profile_id from project_tasks order by id").await;

    let limited = step(&mut check, masks, "task.create", json!({ "projectId": "proj_limited", "title": "Limited work" })).await;
    let limited_ws = id_of(&limited, "/result/workstreamId");
    workstream_rows(&mut check, db, masks, &limited_ws).await;

    // Jev picks the model once a key is saved for the install.
    run(db, &["insert into app_settings (key, value) values ('jev:apiKey', '{\"apiKey\": \"jev-test-key\"}'::jsonb)"]).await;
    let routed = step(&mut check, masks, "task.create", json!({ "projectId": "proj_start", "title": "Debug the crash", "objective": "Find why it crashes." })).await;
    workstream_rows(&mut check, db, masks, &id_of(&routed, "/result/workstreamId")).await;
    run(db, &["delete from app_settings where key = 'jev:apiKey'"]).await;

    // A routing policy selected for the project routes new work.
    let (_, created) = server
        .call(Side::Rust, "POST", "/api/routing/policies", Some(&json!({ "projectId": "proj_policy", "policy": policy_graph() })))
        .await;
    let policy_id = id_of(&created, "/policy/id");
    let (_, selected) = server
        .call(Side::Rust, "PUT", "/api/routing/selection", Some(&json!({ "projectId": "proj_policy", "selection": { "mode": "policy", "policyId": policy_id } })))
        .await;
    assert_eq!(selected["selection"]["mode"], "policy", "{selected}");
    let policed = step(&mut check, masks, "task.create", json!({ "projectId": "proj_policy", "title": "Policy work", "risk": "medium" })).await;
    workstream_rows(&mut check, db, masks, &id_of(&policed, "/result/workstreamId")).await;
    step(&mut check, masks, "task.create", json!({ "projectId": "proj_policy", "title": "Risky policy work", "risk": "critical" })).await;
    run(db, &["delete from routing_policies where project_id = 'proj_policy'"]).await;
    step(&mut check, masks, "task.create", json!({ "projectId": "proj_policy", "title": "Policy gone" })).await;

    // Retries.
    step(&mut check, masks, "task.retry", json!({ "runId": "run_nope" })).await;
    let run_of = |answer: &Value| id_of(answer, "/result/runId");
    run(db, &[&format!("update runs set status = 'failed', finished_at = now() where id = '{}'", run_of(&basic))]).await;
    step(&mut check, masks, "task.retry", json!({ "runId": run_of(&basic) })).await;
    workstream_rows(&mut check, db, masks, &basic_ws).await;

    run(db, &[&format!("update runs set status = 'failed' where id = '{}'", run_of(&gated))]).await;
    step(&mut check, masks, "task.retry", json!({ "runId": run_of(&gated) })).await;
    workstream_rows(&mut check, db, masks, &id_of(&gated, "/result/workstreamId")).await;

    run(db, &[&format!("update runs set status = 'paused', paused_until = now() + interval '1 hour' where id = '{}'", run_of(&scripted))]).await;
    step(&mut check, masks, "task.retry", json!({ "runId": run_of(&scripted) })).await;
    step(&mut check, masks, "task.retry", json!({ "runId": run_of(&scripted) })).await;
    workstream_rows(&mut check, db, masks, &scripted_ws).await;

    run(db, &[
        &format!("update runs set status = 'stalled', runtime_id = 'rt_start', error = 'lost' where id = '{}'", run_of(&chosen)),
        &format!(
            "insert into run_checkpoints (run_id, workstream_id, recoveries, parked_reason) values ('{}', '{chosen_ws}', 3, 'Parked after 3 automatic recovery attempts')",
            run_of(&chosen)
        ),
    ])
    .await;
    step(&mut check, masks, "task.retry", json!({ "runId": run_of(&chosen) })).await;
    observe(&mut check, db, masks, "the checkpoint", &format!("select recoveries, parked_reason from run_checkpoints where run_id = '{}'", run_of(&chosen))).await;
    run(db, &[
        &format!("update runs set status = 'failed' where id = '{}'", run_of(&chosen)),
        "update project_tasks set worker_adapter = 'claude', worker_model = null where id = 'ptask_choice'",
    ])
    .await;
    step(&mut check, masks, "task.retry", json!({ "runId": run_of(&chosen) })).await;
    workstream_rows(&mut check, db, masks, &chosen_ws).await;

    run(db, &[
        &format!("update runs set status = 'failed' where id = '{}'", run_of(&limited)),
        "update projects set configuration = '{\"allowedHarnesses\": [\"claude\"]}'::jsonb where id = 'proj_limited'",
    ])
    .await;
    step(&mut check, masks, "task.retry", json!({ "runId": run_of(&limited) })).await;
    workstream_rows(&mut check, db, masks, &limited_ws).await;
    check.finish()
}

/// Low-risk work goes to Codex, high and critical risk to Claude Code.
fn policy_graph() -> Value {
    json!({
        "name": "By risk",
        "nodes": [
            { "id": "in", "kind": "input.context", "label": "Context", "config": {}, "position": { "x": 0, "y": 0 } },
            { "id": "risk", "kind": "condition.risk", "label": "Risky?", "config": { "risks": "high, critical" }, "position": { "x": 200, "y": 0 } },
            { "id": "big", "kind": "model.fallback", "label": "Big", "config": { "model": "claude/opus" }, "position": { "x": 400, "y": 0 } },
            { "id": "fb", "kind": "model.fallback", "label": "Everyday", "config": { "model": "codex/gpt-5" }, "position": { "x": 400, "y": 120 } },
        ],
        "edges": [
            { "id": "e1", "fromNode": "in", "fromPort": "next", "toNode": "risk", "toPort": "in" },
            { "id": "e2", "fromNode": "risk", "fromPort": "match", "toNode": "big", "toPort": "in" },
            { "id": "e3", "fromNode": "risk", "fromPort": "no-match", "toNode": "fb", "toPort": "in" },
        ],
    })
}
