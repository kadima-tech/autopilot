mod support;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use support::{start_with, Database, Server};

fn repository(full_name: &str, description: &str) -> Value {
    let (owner, name) = full_name.split_once('/').unwrap();
    json!({
        "full_name": full_name,
        "name": name,
        "owner": { "login": owner },
        "private": true,
        "default_branch": "main",
        "description": description,
        "html_url": format!("https://github.com/{full_name}"),
        "pushed_at": "2026-12-01T00:00:00Z",
    })
}

fn veed_repositories() -> Value {
    json!([
        repository("veedstudio/veed-api", "The VEED API"),
        repository("veedstudio/veed-public-sdk-generation", "Go-based OpenAPI generators that build and publish VEED public API SDKs in multiple languages"),
        repository("veedstudio/veed-sdk-go", "Official Go SDK for the VEED API - generated from openapi.yaml"),
        repository("veedstudio/veed-sdk-typescript", "Official TypeScript/Node SDK for the VEED API - generated from openapi.yaml"),
    ])
}

async fn github_stub() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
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
                    let (status, body) = if target.starts_with("/user/repos") && target.contains("page=1&") {
                        (200, veed_repositories())
                    } else if target.starts_with("/user/repos") {
                        (200, json!([]))
                    } else if target == "/user" {
                        (200, json!({ "login": "octocat" }))
                    } else {
                        (404, json!({ "message": "Not Found" }))
                    };
                    let body = body.to_string();
                    let reply = format!("HTTP/1.1 {status} Stub\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                    if socket.write_all(reply.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

async fn tool(server: &Server, path: &str, body: Value) -> (u16, Value) {
    server.call_with("POST", path, Some(&body), &[("authorization", "Bearer tok-veed")]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_finds_an_unlinked_repository_by_a_name_it_only_partly_matches_and_asks_to_link_the_exact_one() {
    let Some(database) = Database::open().await else { return };
    let github = format!("http://127.0.0.1:{}", github_stub().await);
    let server = start_with(
        &database.data_dir(),
        &database.url,
        &[("GITHUB_TOKEN", "stub-token"), ("GH_TOKEN", ""), ("GITHUB_OAUTH_CLIENT_ID", ""), ("GITHUB_CLIENT_ID", ""), ("AUTOPILOT_CHANGE_SYNC_MS", "0"), ("CI_RESPONDER_POLL_MS", "0")],
    )
    .await;
    let db = database.pool().await;
    let integration = json!({ "repository": "veedstudio/veed-api", "apiBaseUrl": github }).to_string();
    for statement in [
        "insert into projects (id, name, slug) values ('proj_veed', 'VEED', 'veed')".to_string(),
        "insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_api', 'proj_veed', 'veed-api', '/tmp/veed-api.git', 'https://github.com/veedstudio/veed-api.git')".to_string(),
        format!("insert into project_integrations (id, project_id, provider, name, config) values ('int_veed', 'proj_veed', 'github', 'GitHub Issues', '{integration}'::jsonb)"),
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_veed', 'proj_veed', 'VEED', 'pm')".to_string(),
        "insert into project_tasks (id, project_id, title, kind, status, discovery) values
           ('ptask_sdk', 'proj_veed', 'Document the SDK release process', 'feature', 'in_progress', '{\"status\":\"discovering\",\"asked\":[]}'::jsonb)"
            .to_string(),
        "insert into workstreams (id, project_id, title, branch, project_task_id, repo_id) values ('ws_veed', 'proj_veed', 'SDK release', 'feature', 'ptask_sdk', 'repo_api')".to_string(),
        "insert into tasks (id, workstream_id, title) values ('task_veed', 'ws_veed', 'Task')".to_string(),
        "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_veed', 'task_veed', 'ws_veed', 'scripted', 'running')".to_string(),
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values ('rt_veed', 'Builder', 'tok', 'online', 'rtfp-veed', 'approved', '{}'::jsonb)".to_string(),
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values ('lease_veed', 'run_veed', 'rt_veed', 1, now() + interval '1 hour', 'active', 'tok-veed')".to_string(),
    ] {
        sqlx::query(&statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }

    let (status, found) = tool(&server, "/api/agent/tools/repo-find", json!({ "query": "veed-sdk" })).await;
    assert_eq!(status, 200, "{found}");
    let result = &found["result"];
    let names: Vec<&str> = result["repositories"].as_array().unwrap().iter().map(|repo| repo["fullName"].as_str().unwrap()).collect();
    assert_eq!(names, ["veedstudio/veed-public-sdk-generation", "veedstudio/veed-sdk-go", "veedstudio/veed-sdk-typescript"]);
    assert_eq!(result["tried"], json!(["GitHub search for \"veed-sdk\": 3 found"]));
    let message = result["message"].as_str().unwrap();
    assert!(message.contains("veedstudio/veed-public-sdk-generation (github, private)") && message.contains("autopilot repo link"), "{message}");

    let (_, linked) = tool(&server, "/api/agent/tools/repo-find", json!({ "query": "veedstudio/veed-api" })).await;
    assert_eq!(linked["result"]["repositories"][0]["linkedAs"], "veed-api", "{linked}");
    let (status, refused) = tool(&server, "/api/agent/tools/repo-link", json!({ "repo": "veedstudio/veed-api" })).await;
    assert_eq!(status, 400);
    assert!(refused["error"].as_str().unwrap().contains("already linked to this project as veed-api"), "{refused}");
    let (status, refused) = tool(&server, "/api/agent/tools/repo-link", json!({ "repo": "veedstudio/veed-sdk" })).await;
    assert_eq!(status, 400);
    assert!(refused["error"].as_str().unwrap().contains("not among the repositories"), "{refused}");

    let blocked_by_name = json!({ "recommendation": "blocked", "missingAccess": "The veed-sdk repo isn't linked to this project, so discovery couldn't see its release process." });
    let (status, refused) = tool(&server, "/api/agent/tools/discovery", blocked_by_name).await;
    assert_eq!(status, 400);
    assert!(refused["error"].as_str().unwrap().contains("never missing or unreachable from its name alone"), "{refused}");

    let (status, asked) =
        tool(&server, "/api/agent/tools/repo-link", json!({ "repo": "veedstudio/veed-public-sdk-generation", "reason": "its publish-sdks workflow is the SDK release process" })).await;
    assert_eq!(status, 200, "{asked}");
    assert_eq!(asked["result"]["asked"], "Link repository veedstudio/veed-public-sdk-generation");
    assert!(asked["result"]["message"].as_str().unwrap().contains("Nothing is linked until they approve it"));
    let (action, reason, state): (Value, String, String) =
        sqlx::query_as("select action, reason, status from planning_actions where project_task_id = 'ptask_sdk'").fetch_one(&db).await.unwrap();
    assert_eq!((action["kind"].as_str(), action["fullName"].as_str(), state.as_str()), (Some("add_repository"), Some("veedstudio/veed-public-sdk-generation"), "pending"));
    assert!(reason.contains("its publish-sdks workflow is the SDK release process"), "{reason}");
    let repos: i64 = sqlx::query_scalar("select count(*) from repos where project_id = 'proj_veed'").fetch_one(&db).await.unwrap();
    assert_eq!(repos, 1, "nothing is linked before the user approves");
    let (_, again) = tool(&server, "/api/agent/tools/repo-link", json!({ "repo": "veedstudio/veed-public-sdk-generation" })).await;
    assert_eq!(again["result"]["asked"], "Link repository veedstudio/veed-public-sdk-generation");
    let actions: i64 = sqlx::query_scalar("select count(*) from planning_actions where project_task_id = 'ptask_sdk'").fetch_one(&db).await.unwrap();
    assert_eq!(actions, 1, "asking twice keeps one request");

    let blocked = json!({
        "recommendation": "blocked",
        "summary": "The SDK release process lives in veedstudio/veed-public-sdk-generation, which the project has not linked.",
        "missingAccess": "Link veedstudio/veed-public-sdk-generation",
        "tried": ["autopilot repo find veed-sdk: 3 found, none named exactly veed-sdk", "read .github/workflows/publish-sdks.yml in veedstudio/veed-public-sdk-generation"],
    });
    let (status, recorded) = tool(&server, "/api/agent/tools/discovery", blocked).await;
    assert_eq!(status, 200, "{recorded}");
    let discovery: Value = sqlx::query_scalar("select discovery from project_tasks where id = 'ptask_sdk'").fetch_one(&db).await.unwrap();
    assert_eq!(discovery["asked"], json!(["Link repository veedstudio/veed-public-sdk-generation"]));
    assert_eq!(discovery["tried"][0], "autopilot repo find veed-sdk: 3 found, none named exactly veed-sdk");

    drop(server);
    db.close().await;
    database.close().await;
}
