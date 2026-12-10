mod support;

use serde_json::{json, Value};

use support::parity::command;
use support::{start, Database, Server};

const REVIEW_TOKEN: &str = "tok-perm-review";
const WORK_TOKEN: &str = "tok-perm-work";

async fn call(server: &Server, token: &str, path: &str) -> (u16, Value) {
    server.call_with("POST", &format!("/api/agent/tools/{path}"), Some(&json!({})), &[("authorization", &format!("Bearer {token}"))]).await
}

async fn save(server: &Server, permissions: Value) {
    let (status, answer) = server.call("POST", "/api/commands", Some(&command("app.settings.update", json!({ "workstreamPermissions": permissions })))).await;
    assert_eq!(status, 200, "{answer}");
}

fn blocked(answer: &(u16, Value), permission: &str) -> bool {
    answer.0 == 403 && answer.1["error"].as_str().is_some_and(|error| error.contains(permission) && error.contains("Blocked by"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_workstream_is_held_to_its_types_permissions() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    for (ws, kind, token) in [("ws_review", "review", REVIEW_TOKEN), ("ws_work", "work", WORK_TOKEN)] {
        for statement in [
            format!("insert into workstreams (id, project_id, title, branch, kind) values ('{ws}', 'proj_perm', 'Check it', '{ws}', '{kind}')"),
            format!("insert into tasks (id, workstream_id, title) values ('task_{ws}', '{ws}', 'Task')"),
            format!("insert into runs (id, task_id, workstream_id, adapter, status) values ('run_{ws}', 'task_{ws}', '{ws}', 'scripted', 'running')"),
            format!("insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values ('lease_{ws}', 'run_{ws}', 'rt_local', 1, now() + interval '1 hour', 'active', '{token}')"),
        ] {
            if ws == "ws_review" && statement.starts_with("insert into workstreams") {
                sqlx::query("insert into projects (id, name, slug) values ('proj_perm', 'Payments', 'payments')").execute(&db).await.unwrap();
            }
            sqlx::query(&statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
        }
    }

    for token in [REVIEW_TOKEN, WORK_TOKEN] {
        for path in ["access/read", "memory-candidate", "open-change"] {
            let answer = call(&server, token, path).await;
            assert_ne!(answer.0, 403, "nothing is blocked until a setting says so: {path} {}", answer.1);
        }
    }

    save(&server, json!({ "review": { "areas": { "environments": { "read": false }, "memory": { "write": false } } } })).await;
    let read = call(&server, REVIEW_TOKEN, "access/read").await;
    assert!(blocked(&read, "environments.read"), "{read:?}");
    let write = call(&server, REVIEW_TOKEN, "memory-candidate").await;
    assert!(blocked(&write, "memory.write"), "{write:?}");
    assert_ne!(call(&server, REVIEW_TOKEN, "access/write").await.0, 403, "a denied read leaves the area's write alone");
    assert_ne!(call(&server, REVIEW_TOKEN, "open-change").await.0, 403, "other areas stay open");
    assert_ne!(call(&server, WORK_TOKEN, "access/read").await.0, 403, "another type keeps its permissions");
    assert_ne!(call(&server, WORK_TOKEN, "memory-candidate").await.0, 403);

    save(&server, json!({ "review": { "default": "deny", "areas": { "environments": { "read": true } } } })).await;
    assert_ne!(call(&server, REVIEW_TOKEN, "access/read").await.0, 403, "an allow-list permits what it names");
    let denied = call(&server, REVIEW_TOKEN, "open-change").await;
    assert!(blocked(&denied, "repositories.write"), "{denied:?}");
    let by_default = call(&server, REVIEW_TOKEN, "memory-candidate").await;
    assert!(blocked(&by_default, "memory.write"), "{by_default:?}");
    assert_ne!(call(&server, WORK_TOKEN, "open-change").await.0, 403);

    let (status, settings) = server.call("GET", "/api/settings", None).await;
    assert_eq!(status, 200);
    assert_eq!(settings["workstreamPermissions"]["review"]["default"], "deny", "{settings}");

    let (status, invalid) = server.call("POST", "/api/commands", Some(&command("app.settings.update", json!({ "workstreamPermissions": { "nope": {} } })))).await;
    assert_ne!(status, 200, "{invalid}");

    save(&server, json!({})).await;
    assert_ne!(call(&server, REVIEW_TOKEN, "open-change").await.0, 403, "an empty setting restores the default");
    let (_, settings) = server.call("GET", "/api/settings", None).await;
    assert!(settings.get("workstreamPermissions").is_none(), "{settings}");
}
