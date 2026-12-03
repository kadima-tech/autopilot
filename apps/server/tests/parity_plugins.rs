//! The plugin host answers the same under both values of
//! `AUTOPILOT_PLUGIN_HOST`: what a reload publishes (`plugin_runtime`, the
//! tool library), the `plugin.*` commands with their refusals, and the
//! forge reads moved through it (`GET /api/providers`,
//! `GET /api/forges/repository-owners`), held to the answers the TypeScript
//! runtime gave (see `docs/server.md`, "The plugin host").
//!
//! The built-in plugins run for real. Their network is stubbed the way the
//! plugin tests stub it: GitLab is pointed at a local server
//! (`GITLAB_HOST`), GitHub has no credential, and `gh` and `glab` on the
//! `PATH` are scripts that fail, so nothing reaches a real forge.

mod support;

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use support::parity::{command, mode, rows_json, Check, Mode};
use support::{repo_root, start_with, Database, Server, Side};

const GROUP: &str = "plugins";

/// Answers every request as GitLab's `/api/v4/user` would for a valid token.
async fn gitlab_stub() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 8192];
                let _ = socket.read(&mut buffer).await;
                let body = r#"{"id":7,"username":"stub-user"}"#;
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

/// Whether this host value's run writes the recording: a recording is made
/// from the side it names, and only one of the two runs makes it.
fn records_here(host: &str) -> bool {
    match mode(GROUP) {
        Mode::Verify => true,
        Mode::Record(Side::TypeScript) => host == "typescript",
        Mode::Record(Side::Rust) => host == "rust",
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_typescript_plugin_runtime_answers_as_recorded() {
    plugins_answer_as_recorded("typescript").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rust_plugin_host_answers_as_recorded() {
    plugins_answer_as_recorded("rust").await;
}

async fn plugins_answer_as_recorded(host: &str) {
    if !records_here(host) {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let port = gitlab_stub().await;
    let bin = tempfile::tempdir().unwrap();
    let path = failing_clis(bin.path());
    let gitlab = format!("http://127.0.0.1:{port}");
    let server = start_with(
        &database.data_dir(),
        &database.url,
        &[
            ("AUTOPILOT_PLUGIN_HOST", host),
            ("PATH", &path),
            ("GITLAB_HOST", &gitlab),
            ("GITLAB_TOKEN", "stub-token"),
            ("GL_TOKEN", ""),
            ("GITHUB_TOKEN", ""),
            ("GH_TOKEN", ""),
            ("GITHUB_OAUTH_CLIENT_ID", ""),
            ("GITHUB_CLIENT_ID", ""),
        ],
    )
    .await;
    let db = database.pool().await;
    let masks = Masks { port, root: repo_root() };

    let failures = plugins(&server, &db, &masks).await;

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings ({host}):\n{}", failures.len(), failures.join("\n"));
}

/// What differs between machines and runs but is not under test: the stub's
/// port and where the checkout is.
struct Masks {
    port: u16,
    root: PathBuf,
}

impl Masks {
    fn apply(&self, value: &Value) -> Value {
        let text = value
            .to_string()
            .replace(&format!("127.0.0.1:{}", self.port), "<gitlab stub>")
            .replace(&self.root.display().to_string(), "<repo>");
        serde_json::from_str(&text).unwrap()
    }
}

async fn step(check: &mut Check<'_>, masks: &Masks, method: &str, path: &str, body: Option<Value>) -> Value {
    let side = check.side();
    step_on(check, side, masks, method, path, body).await
}

async fn step_on(check: &mut Check<'_>, side: Side, masks: &Masks, method: &str, path: &str, body: Option<Value>) -> Value {
    let (status, answer) = check.server.call(side, method, path, body.as_ref()).await;
    check.observe(&format!("{method} {path}"), body.map(|body| masks.apply(&body)), (status, masks.apply(&answer)));
    answer
}

/// `GET /api/workspace` is this server's under both values; it serves what the last reload published.
async fn workspace(check: &mut Check<'_>, masks: &Masks) {
    step_on(check, Side::Rust, masks, "GET", "/api/workspace", None).await;
}

async fn published(check: &mut Check<'_>, db: &sqlx::PgPool, masks: &Masks, after: &str) {
    let rows = rows_json(db, "select provides from plugin_runtime where id = 'current'").await;
    check.observe(&format!("plugin_runtime after {after}"), None, (200, masks.apply(&rows)));
}

async fn library(check: &mut Check<'_>, db: &sqlx::PgPool, after: &str) {
    let rows = rows_json(
        db,
        "select d.key, d.name, d.description, d.permission, d.parameters, d.handler, d.current_version, d.created_by,
                (select coalesce(json_agg(json_build_object('role', g.scope_id, 'by', g.granted_by) order by g.scope_id), '[]'::json)
                   from tool_grants g where g.tool_id = d.id) as grants
           from tool_definitions d where d.created_by like 'plugin:%' order by d.key",
    )
    .await;
    check.observe(&format!("plugin tools after {after}"), None, (200, rows));
}

async fn plugins(server: &Server, db: &sqlx::PgPool, masks: &Masks) -> Vec<String> {
    let mut check = Check::new(server, GROUP);
    let hello = repo_root().join("examples/plugins/hello").display().to_string();

    published(&mut check, db, masks, "start").await;
    library(&mut check, db, "start").await;
    step(&mut check, masks, "GET", "/api/providers", None).await;
    step(&mut check, masks, "GET", "/api/providers?refresh=1", None).await;
    step(&mut check, masks, "GET", "/api/forges/repository-owners", None).await;

    step(&mut check, masks, "POST", "/api/commands", Some(command("plugin.disable", json!({ "pluginId": "autopilot.gitlab" })))).await;
    published(&mut check, db, masks, "disabling GitLab").await;
    step(&mut check, masks, "GET", "/api/providers", None).await;
    workspace(&mut check, masks).await;
    step(&mut check, masks, "POST", "/api/commands", Some(command("plugin.enable", json!({ "pluginId": "autopilot.gitlab" })))).await;
    published(&mut check, db, masks, "enabling GitLab").await;
    step(&mut check, masks, "GET", "/api/providers", None).await;

    for (kind, payload) in [
        ("plugin.uninstall", json!({ "pluginId": "autopilot.github" })),
        ("plugin.enable", json!({ "pluginId": "acme.nothing" })),
        ("plugin.uninstall", json!({ "pluginId": "acme.nothing" })),
        ("plugin.disable", json!({ "pluginId": "  " })),
        ("plugin.install", json!({})),
        ("plugin.install", json!({ "source": { "kind": "path", "path": "/nonexistent-plugin-source" } })),
        ("plugin.install", json!({ "source": { "kind": "svn", "url": "x" } })),
        (
            "plugin.install",
            json!({ "manifest": { "id": "autopilot.github", "name": "Mine", "version": "1.0.0", "source": { "kind": "git", "url": "https://example.invalid/x.git", "rev": "v1" }, "contributes": [] } }),
        ),
        (
            "plugin.install",
            json!({ "manifest": { "id": "acme.local", "name": "Local", "version": "1.0.0", "source": { "kind": "builtin" }, "contributes": [] } }),
        ),
        (
            "plugin.install",
            json!({ "manifest": { "id": "acme.runner", "name": "Runner", "version": "1.0.0", "source": { "kind": "git", "url": "https://example.invalid/r.git", "rev": "v1" }, "permissions": ["worker:execute"], "worker": { "entry": "worker.mjs", "api": 1 }, "contributes": [] } }),
        ),
    ] {
        step(&mut check, masks, "POST", "/api/commands", Some(command(kind, payload))).await;
    }

    // A client-only plugin: nothing to fetch or run.
    step(
        &mut check,
        masks,
        "POST",
        "/api/commands",
        Some(command(
            "plugin.install",
            json!({ "manifest": { "id": "acme.board", "name": "Board", "version": "0.1.0", "source": { "kind": "git", "url": "https://example.invalid/board.git", "rev": "v0.1.0" }, "contributes": [{ "id": "view", "kind": "view", "title": "Board" }] } }),
        )),
    )
    .await;
    published(&mut check, db, masks, "installing a client-only plugin").await;

    // An installed plugin with server code runs in its own process.
    step(&mut check, masks, "POST", "/api/commands", Some(command("plugin.install", json!({ "source": { "kind": "path", "path": hello } })))).await;
    published(&mut check, db, masks, "installing Hello").await;
    library(&mut check, db, "installing Hello").await;
    workspace(&mut check, masks).await;
    step(&mut check, masks, "POST", "/api/commands", Some(command("plugin.disable", json!({ "pluginId": "example.hello" })))).await;
    published(&mut check, db, masks, "disabling Hello").await;
    sqlx::query("insert into plugin_storage (plugin_id, collection, key, value) values ('example.hello', 'notes', 'proj_1', '[]'::jsonb)")
        .execute(db)
        .await
        .unwrap();
    step(&mut check, masks, "POST", "/api/commands", Some(command("plugin.uninstall", json!({ "pluginId": "example.hello" })))).await;
    published(&mut check, db, masks, "uninstalling Hello").await;
    library(&mut check, db, "uninstalling Hello").await;
    let left = rows_json(db, "select plugin_id, collection, key from plugin_storage order by plugin_id, collection, key").await;
    check.observe("plugin storage after uninstalling Hello", None, (200, left));
    step(&mut check, masks, "POST", "/api/commands", Some(command("plugin.uninstall", json!({ "pluginId": "acme.board" })))).await;

    check.finish()
}
