//! The project read model and the registries it reads answer as recorded:
//! `GET /api/projects`, `GET /api/projects/:id`, a project's tracker
//! connections and `project.reorder`, held to the answers the TypeScript
//! handlers gave (see `tests/parity.rs` and `docs/server.md`).
//!
//! Connections are saved through the TypeScript command, so what their
//! tracker computes is published on the row the way it is in use.

mod support;

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use support::parity::{command, rows_json, Check};
use support::{start, Database, Server, TOKEN};

#[tokio::test(flavor = "multi_thread")]
async fn project_views_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;

    seed(&server, &db).await;
    let mut failures = Vec::new();
    failures.extend(projects(&server, &db).await);
    failures.extend(project_reorder(&server, &db).await);
    stream(&server).await;

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

async fn run(db: &sqlx::PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// A command the TypeScript API runs, for setup; it must succeed.
async fn setup(server: &Server, kind: &str, payload: Value) -> Value {
    let (status, answer) = server.call("POST", "/api/commands", Some(&command(kind, payload))).await;
    assert!(status == 200 && answer["ok"] == true, "{kind}: {answer}");
    answer
}

/// Projects with repositories on every kind of remote, checkouts, work in
/// flight, harness settings and applications, and tracker connections in
/// each auth state.
async fn seed(server: &Server, db: &sqlx::PgPool) {
    run(db, &[
        // The seeded project's repository lives in this run's temporary directory.
        "update repos set remote_url = '/srv/git/notes-api' where id = 'repo_notes'",
        "insert into profile_settings (owner_profile_id, key, value) values ('profile_default', 'harnessDefaults', '{\"defaultHarness\": \"codex\", \"allowedHarnesses\": [\"claude\", \"codex\"]}'::jsonb)",
        "insert into projects (id, name, slug, description, stage, organization, sort_order, configuration, external_source, workspace_count, open_workspace_count, last_active_at, created_at)
           values
           ('proj_web', 'Web', 'web', 'The site', 'planning', null, 2,
            '{\"defaultHarness\": \"claude\", \"applications\": [{\"id\": \"site\", \"name\": \"Site\", \"repoId\": \"repo_web\"}], \"autoRouteModels\": false}'::jsonb,
            'conductor', 3, 1, '2026-11-01T10:00:00Z', '2026-10-01T00:00:00Z'),
           ('proj_ops', 'Ops', 'ops', '', 'mystery', 'acme-ops', 1, '{}'::jsonb, null, 0, 0, null, '2026-10-02T00:00:00Z'),
           ('proj_bare', 'Bare', 'bare', '', 'archived', null, 1, '\"not an object\"'::jsonb, null, 0, 0, null, '2026-10-03T00:00:00Z')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, provider, default_branch, sort_order, created_at) values
           ('repo_web', 'proj_web', 'web', '/tmp/web.git', 'https://github.com/acme/web.git', null, 'trunk', 1, '2026-10-01T00:00:00Z'),
           ('repo_api', 'proj_web', 'api', '/tmp/api.git', 'git@gitlab.example.com:acme%20co/api.git', null, 'main', 0, '2026-10-01T00:01:00Z'),
           ('repo_odd', 'proj_web', 'odd', '/tmp/odd.git', 'https://code.example.org:8443/team/odd', null, 'main', 2, '2026-10-01T00:02:00Z'),
           ('repo_pinned', 'proj_ops', 'pinned', '/tmp/pinned.git', 'https://github.com/acme/pinned', 'gitlab', 'main', 0, '2026-10-02T00:00:00Z'),
           ('repo_local', 'proj_ops', 'local', '/tmp/local.git', null, 'nowhere', 'main', 1, '2026-10-02T00:01:00Z')",
        "insert into runtimes (id, name, host, machine_id, status, token) values ('rt_projects', 'Build box', 'build.local', 'mach_build', 'online', 'x')",
        "insert into repo_local_sources (repo_id, machine_id, path, created_at) values
           ('repo_web', 'mach_build', '/src/web', '2026-10-05T00:00:00Z'),
           ('repo_web', 'mach_laptop', '/Users/me/web', '2026-10-04T00:00:00Z')",
        "insert into workstreams (id, project_id, repo_id, title, branch, status, archived) values
           ('ws_p1', 'proj_web', 'repo_web', 'Running', 'p1', 'running', false),
           ('ws_p2', 'proj_web', 'repo_web', 'Done', 'p2', 'merged', false),
           ('ws_p3', 'proj_web', 'repo_api', 'Archived', 'p3', 'running', true)",
        "insert into project_tasks (id, project_id, title) values ('ptask_p1', 'proj_web', 'One'), ('ptask_p2', 'proj_web', 'Two')",
    ])
    .await;

    // A token that expires two seconds after it is saved, with no refresh token to renew it.
    let expiring = chrono::Utc::now() + chrono::Duration::seconds(62);
    let expiring = expiring.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    for (name, provider, enabled, config) in [
        ("Linear", "linear", true, json!({ "apiKey": "lin_secret", "teamId": "TEAM", "stateMap": { "done": "s1", "bogus": "s2" }, "statusMap": { "s9": "planned" } })),
        ("Linear (no team)", "linear", false, json!({ "apiKey": "lin_other", "conflictPolicy": "remote" })),
        ("Issues", "github", true, json!({ "token": "ghp_secrettoken123", "repository": "acme/web", "excludeLabels": ["wontfix", "WontFix", ""], "maxIssues": 99999 })),
        ("Expired", "github", true, json!({ "token": "ghp_expired", "owner": "acme", "repo": "api", "oauthConnectedAt": "2026-01-01T00:00:00.000Z", "oauthExpiresAt": "2026-01-02T00:00:00.000Z" })),
        ("Expiring", "github", true, json!({ "token": "ghp_expiring", "repository": "acme/web", "oauthConnectedAt": "2026-01-01T00:00:00.000Z", "oauthExpiresAt": expiring })),
        ("Renewable", "github", true, json!({ "token": "ghp_renew", "repository": "acme/web", "oauthExpiresAt": "2026-01-02T00:00:00.000Z", "oauthRefreshToken": "ghr_x" })),
    ] {
        setup(server, "project.integration.save", json!({ "projectId": "proj_web", "provider": provider, "name": name, "enabled": enabled, "config": config })).await;
    }
    setup(server, "project.integration.save", json!({ "projectId": "proj_ops", "provider": "linear", "config": { "apiKey": "k", "teamKey": "OPS" } })).await;
    setup(server, "project.routing.save", json!({ "projectId": "proj_ops", "jevApiKey": "jev-key" })).await;
    run(db, &[
        "update project_integrations set status = '{\"state\": \"error\", \"message\": \"boom\", \"stats\": {\"imported\": 3, \"updated\": 1}}'::jsonb,
                last_synced_at = '2026-11-02T00:00:00Z'
          where project_id = 'proj_web' and name = 'Linear'",
        "update project_integrations set status = '{\"state\": \"weird\", \"message\": \"\"}'::jsonb where project_id = 'proj_web' and name = 'Linear (no team)'",
        // A provider no plugin provides, with a name to fall back from.
        "insert into project_integrations (id, project_id, provider, name, config) values
           ('int_jira000001', 'proj_ops', 'jira', '', '{\"apiKey\": \"j\", \"site\": {\"token\": \"t\", \"url\": \"https://x\"}}'::jsonb)",
    ])
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
}

async fn projects(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "projects");
    check.same("GET", "/api/projects", None).await;
    for id in ["proj_web", "proj_ops", "proj_bare", "proj_missing"] {
        check.same("GET", &format!("/api/projects/{id}"), None).await;
        check.same("GET", &format!("/api/projects/{id}/integrations"), None).await;
    }
    check.observe(
        "nothing secret is published",
        None,
        (200, rows_json(db, "select count(*) as leaks from project_integrations where published::text ~ 'secret|ghp_|lin_'").await),
    );
    check.finish()
}

async fn project_reorder(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "project-reorder");
    for ids in [
        json!(["proj_bare", "proj_web"]),
        json!(["proj_ghost", "proj_ops", "proj_ops"]),
        json!(["proj_web", "proj_ops", "proj_bare"]),
        json!([]),
        json!(["  "]),
    ] {
        check.same("POST", "/api/commands", Some(command("project.reorder", json!({ "projectIds": ids })))).await;
    }
    check.observe("the stored order", None, (200, rows_json(db, "select id, sort_order from projects order by id").await));
    check.finish()
}

/// The reorder reaches a client holding `/api/stream` as the `projects` hint.
async fn stream(server: &Server) {
    let mut response = server.http.get(format!("{}/api/stream", server.base)).bearer_auth(TOKEN).send().await.expect("opening the stream");
    assert_eq!(response.status(), 200);
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut buffer = String::new();
    let mut reordered = false;
    while Instant::now() < deadline {
        let Ok(Ok(Some(chunk))) = tokio::time::timeout(deadline - Instant::now(), response.chunk()).await else { break };
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(end) = buffer.find("\n\n") {
            let frame: String = buffer.drain(..end + 2).collect();
            let Some(message) = frame.lines().find_map(|line| line.strip_prefix("data: ")).and_then(|data| serde_json::from_str::<Value>(data).ok())
            else {
                continue;
            };
            if message["kind"] == "snapshot" && !reordered {
                reordered = true;
                let (status, answer) = server
                    .call("POST", "/api/commands", Some(&command("project.reorder", json!({ "projectIds": ["proj_ops"] }))))
                    .await;
                assert!(status == 200 && answer["ok"] == true, "{answer}");
            } else if reordered && message == json!({ "kind": "projects" }) {
                return;
            }
        }
    }
    panic!("the stream never delivered the projects hint after a reorder");
}
