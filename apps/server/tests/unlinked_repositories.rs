//! A run reads any GitHub repository its sign-in reaches but changes only the
//! project's own (`github_repository_writes`, `docs/github-access.md`): a
//! write to a repository outside the project is refused whatever auto-approve
//! says, and the project's own repository keeps its usual rules.

mod support;

use serde_json::{json, Value};

use support::{start, Database, Server};

async fn ask(server: &Server, command: &str) -> Value {
    let body = json!({ "tool": "Bash", "input": { "command": command, "description": "Check" } });
    let (status, answer) = server.call_with("POST", "/api/agent/tools/approval", Some(&body), &[("authorization", "Bearer tok-sibling")]).await;
    assert_eq!(status, 200, "{command}: {answer}");
    answer["result"].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_reads_a_repository_outside_the_project_but_cannot_change_it() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    for statement in [
        "insert into projects (id, name, slug, configuration) values ('proj_sibling', 'App', 'app', '{\"autoApproveTools\": true}'::jsonb)",
        "insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_app', 'proj_sibling', 'app', '/tmp/app.git', 'git@github.com:acme/app.git')",
        "insert into workstreams (id, project_id, title, branch) values ('ws_sibling', 'proj_sibling', 'Sibling', 'feature')",
        "insert into tasks (id, workstream_id, title) values ('task_sibling', 'ws_sibling', 'Task')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values ('run_sibling', 'task_sibling', 'ws_sibling', 'scripted', 'running')",
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values
           ('rt_sibling', 'Builder', 'tok', 'online', 'rtfp-sibling', 'approved', '{}'::jsonb)",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values
           ('lease_sibling', 'run_sibling', 'rt_sibling', 1, now() + interval '1 hour', 'active', 'tok-sibling')",
    ] {
        sqlx::query(statement).execute(&db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }

    for command in ["gh repo clone acme/sibling /tmp/sibling", "gh api repos/acme/sibling/contents/AGENTS.md", "gh pr view 3 -R acme/sibling"] {
        assert_eq!(ask(&server, command).await, json!({ "decision": "allow" }), "{command}");
    }
    for command in [
        "gh api -X PUT repos/acme/sibling/contents/a.md -f message=x -f content=eA==",
        "gh api repos/acme/sibling/git/commits -f message=x -f tree=abc",
        "gh release create v9 -R acme/sibling",
        "gh pr create -R acme/sibling --fill",
        "git push https://github.com/acme/sibling.git HEAD:feature",
        "gh api graphql -f query='mutation { createCommitOnBranch(input: {branch: {repositoryNameWithOwner: \"acme/sibling\"}}) { clientMutationId } }'",
    ] {
        let refused = ask(&server, command).await;
        assert_eq!(refused["decision"], "deny", "{command}");
        let message = refused["message"].as_str().unwrap_or_default();
        assert!(message.contains("`acme/sibling`: it is not one of this project's repositories"), "{command}: {message}");
    }
    let asked: i64 = sqlx::query_scalar("select count(*) from approvals").fetch_one(&db).await.unwrap();
    assert_eq!(asked, 0, "nothing is asked");

    // The project's own repository keeps its rules: an API write runs, a force push to a branch asks.
    assert_eq!(ask(&server, "gh api -X PUT repos/acme/app/contents/a.md -f message=x -f content=eA==").await, json!({ "decision": "allow" }));
    assert_eq!(ask(&server, "git push --force https://github.com/acme/app.git HEAD:feature").await["decision"], "pending");

    drop(server);
    db.close().await;
    database.close().await;
}
