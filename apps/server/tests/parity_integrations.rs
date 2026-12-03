//! Project integrations, the built-in plugins' routes and the OAuth sign-ins,
//! held to the answers the TypeScript API gave (see `docs/server.md`, "The
//! plugin host").
//!
//! `integrations` runs under both values of `AUTOPILOT_PLUGIN_HOST`: saving,
//! syncing and deleting tracker connections (the real GitHub Issues tracker,
//! pointed at a local stub by its `apiBaseUrl`), the rows and published views
//! they leave, the sync route, a built-in plugin's routes on and off, and a
//! worker renewing its forge credential. `mcp-oauth` is a project MCP server's
//! browser sign-in against a stub authorization server: discovery,
//! registration, the authorization URL, the callback and what it stores.
//! Every request the stub receives is part of the recording.

mod support;

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use support::parity::{command, id_of, records_here, rows_json, Check};
use support::{failing_clis, start_with, Database, Server, Side};

/// Every request a stub received, in order.
type Seen = Arc<Mutex<Vec<Value>>>;

struct Stub {
    port: u16,
    seen: Seen,
}

impl Stub {
    fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn drain(&self) -> Vec<Value> {
        std::mem::take(&mut *self.seen.lock().unwrap())
    }
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<Request> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(at) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break at;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_lowercase(), value.trim().to_string()))
        .collect();
    let length: usize = headers.iter().find(|(name, _)| name == "content-length").and_then(|(_, value)| value.parse().ok()).unwrap_or(0);
    let mut body = buffer[head_end + 4..].to_vec();
    while body.len() < length {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Some(Request { method, path, headers, body: String::from_utf8_lossy(&body).to_string() })
}

fn issue(number: u64, title: &str, state: &str) -> Value {
    json!({
        "id": 9000 + number,
        "number": number,
        "title": title,
        "body": format!("Body of {title}"),
        "state": state,
        "html_url": format!("https://github.example/acme/web/issues/{number}"),
        "updated_at": "2026-11-01T10:00:00Z",
        "labels": [{ "name": "bug" }],
        "assignees": [],
    })
}

/// GitHub's issues endpoint, and an MCP server with its authorization server.
fn answer(base: &str, request: &Request) -> (u16, Vec<(&'static str, String)>, String) {
    let path = request.path.split('?').next().unwrap_or_default();
    let json = |status: u16, body: Value| (status, vec![("content-type", "application/json".to_string())], body.to_string());
    match (request.method.as_str(), path) {
        ("GET", "/repos/acme/web/issues") if request.header("authorization") == Some("Bearer ghs-revoked") => {
            json(401, json!({ "message": "Bad credentials" }))
        }
        ("GET", "/repos/acme/web/issues") => json(200, json!([issue(1, "Crash on save", "open"), issue(2, "Old report", "closed")])),
        ("POST", "/mcp") => (
            401,
            vec![("www-authenticate", format!(r#"Bearer realm="mcp", resource_metadata="{base}/.well-known/oauth-protected-resource/mcp""#))],
            String::new(),
        ),
        ("GET", "/.well-known/oauth-protected-resource/mcp") => {
            json(200, json!({ "resource": format!("{base}/mcp"), "authorization_servers": [format!("{base}/auth")], "scopes_supported": ["read", "write"] }))
        }
        ("GET", "/.well-known/oauth-authorization-server/auth") => json(
            200,
            json!({
                "issuer": format!("{base}/auth"),
                "authorization_endpoint": format!("{base}/auth/authorize"),
                "token_endpoint": format!("{base}/auth/token"),
                "registration_endpoint": format!("{base}/auth/register"),
                "code_challenge_methods_supported": ["S256"],
            }),
        ),
        ("POST", "/auth/register") => json(201, json!({ "client_id": "dyn-client" })),
        ("POST", "/auth/token") if request.body.contains("code=good-code") => {
            json(200, json!({ "access_token": "at-1", "refresh_token": "rt-1", "expires_in": 3600, "token_type": "Bearer" }))
        }
        ("POST", "/auth/token") => json(400, json!({ "error": "invalid_grant", "error_description": "The code expired" })),
        ("POST", "/legacy") => json(200, json!({})),
        _ => json(404, json!({ "message": "Not Found" })),
    }
}

/// The parts of a request that must stay the same; a PKCE verifier is random by design.
fn seen_entry(request: &Request) -> Value {
    let body = if request.header("content-type") == Some("application/x-www-form-urlencoded") {
        let pairs: Vec<(String, String)> = url::form_urlencoded::parse(request.body.as_bytes())
            .map(|(key, value)| (key.to_string(), if key == "code_verifier" { "<random>".to_string() } else { value.to_string() }))
            .collect();
        json!(pairs)
    } else {
        serde_json::from_str(&request.body).unwrap_or(Value::String(request.body.clone()))
    };
    json!({
        "method": request.method,
        "path": request.path,
        "authorization": request.header("authorization"),
        "contentType": request.header("content-type"),
        "accept": request.header("accept"),
        "body": body,
    })
}

async fn stub() -> Stub {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        let base = format!("http://127.0.0.1:{port}");
        while let Ok((mut socket, _)) = listener.accept().await {
            let (log, base) = (log.clone(), base.clone());
            tokio::spawn(async move {
                let Some(request) = read_request(&mut socket).await else { return };
                log.lock().unwrap().push(seen_entry(&request));
                let (status, headers, body) = answer(&base, &request);
                let mut reply = format!("HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
                for (name, value) in headers {
                    reply.push_str(&format!("{name}: {value}\r\n"));
                }
                reply.push_str("\r\n");
                reply.push_str(&body);
                let _ = socket.write_all(reply.as_bytes()).await;
            });
        }
    });
    Stub { port, seen }
}

/// What differs between runs but is not under test: the stub's port and the
/// random state and PKCE challenge in an authorization URL.
fn masked_text(text: &str, stub: &Stub) -> String {
    let random = regex::Regex::new(r"(state|code_challenge)=[A-Za-z0-9_-]{20,}").unwrap();
    let text = text.replace(&format!("127.0.0.1:{}", stub.port), "<stub>").replace(&format!("127.0.0.1%3A{}", stub.port), "<stub>");
    random.replace_all(&text, "$1=<random>").to_string()
}

fn masked(value: &Value, stub: &Stub) -> Value {
    serde_json::from_str(&masked_text(&value.to_string(), stub)).unwrap()
}

async fn step(check: &mut Check<'_>, stub: &Stub, method: &str, path: &str, body: Option<Value>) -> Value {
    let side = check.side();
    step_on(check, side, stub, method, path, body).await
}

async fn step_on(check: &mut Check<'_>, side: Side, stub: &Stub, method: &str, path: &str, body: Option<Value>) -> Value {
    let (status, answer) = check.server.call(side, method, path, body.as_ref()).await;
    let label = format!("{method} {}", masked_text(&support::parity::masked_path(path), stub));
    check.observe(&label, body.map(|body| masked(&body, stub)), (status, masked(&answer, stub)));
    observe_seen(check, stub, path);
    answer
}

fn observe_seen(check: &mut Check<'_>, stub: &Stub, after: &str) {
    let seen = Value::Array(stub.drain());
    let label = format!("stub requests after {}", masked_text(&support::parity::masked_path(after), stub));
    check.observe(&label, None, (200, masked(&seen, stub)));
}

async fn rows(check: &mut Check<'_>, db: &sqlx::PgPool, stub: &Stub, label: &str, sql: &str) {
    let found = rows_json(db, sql).await;
    check.observe(label, None, (200, masked(&found, stub)));
}

async fn start(database: &Database, host: &str) -> Server {
    let bin = database.data_dir().with_file_name("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = failing_clis(&bin);
    start_with(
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
            ("LINEAR_API_KEY", ""),
        ],
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn integrations_answer_as_recorded_with_the_typescript_plugin_runtime() {
    integrations_answer_as_recorded("typescript").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn integrations_answer_as_recorded_with_the_rust_plugin_host() {
    integrations_answer_as_recorded("rust").await;
}

async fn integrations_answer_as_recorded(host: &str) {
    if !records_here("integrations", host) {
        return;
    }
    let Some(database) = Database::open().await else { return };
    let stub = stub().await;
    let server = start(&database, host).await;
    let db = database.pool().await;
    seed(&db).await;

    let failures = integrations(&server, &db, &stub, host).await;

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings ({host}):\n{}", failures.len(), failures.join("\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_oauth_answers_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let stub = stub().await;
    let server = start(&database, "typescript").await;
    let db = database.pool().await;
    seed(&db).await;

    let failures = mcp_oauth(&server, &db, &stub).await;

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

async fn seed(db: &sqlx::PgPool) {
    for statement in [
        "insert into projects (id, name, slug) values ('proj_int', 'Integrations', 'integrations'), ('proj_none', 'Nothing', 'nothing')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, sort_order) values
           ('repo_lab', 'proj_int', 'lab', '/tmp/lab', 'https://gitlab.example.com/acme/lab.git', 0),
           ('repo_hub', 'proj_int', 'hub', '/tmp/hub', 'https://github.com/acme/hub.git', 1),
           ('repo_mine', 'proj_int', 'mine', '/tmp/mine', 'https://example.test/mine.git', 2),
           ('repo_bare', 'proj_int', 'bare', '/tmp/bare', null, 3)",
        "insert into workstreams (id, project_id, title, branch, repo_id) values
           ('ws_lab', 'proj_int', 'Lab', 'lab', 'repo_lab'),
           ('ws_hub', 'proj_int', 'Hub', 'hub', 'repo_hub'),
           ('ws_mine', 'proj_int', 'Mine', 'mine', 'repo_mine'),
           ('ws_bare', 'proj_int', 'Bare', 'bare', 'repo_bare')",
        "insert into tasks (id, workstream_id, title) values ('task_lab', 'ws_lab', 'T'), ('task_hub', 'ws_hub', 'T'), ('task_mine', 'ws_mine', 'T'), ('task_bare', 'ws_bare', 'T')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_lab', 'task_lab', 'ws_lab', 'scripted', 'running'),
           ('run_hub', 'task_hub', 'ws_hub', 'scripted', 'running'),
           ('run_mine', 'task_mine', 'ws_mine', 'scripted', 'running'),
           ('run_bare', 'task_bare', 'ws_bare', 'scripted', 'running'),
           ('run_done', 'task_lab', 'ws_lab', 'scripted', 'completed')",
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities, public_key) values
           ('rt_int', 'Builder', 'tok', 'online', 'rtfp-int', 'approved', '{}'::jsonb, 'w6TSXCOuKGVmSkh2bHPSy0Lfp8pA0XP8cdyk3xb9Tko')",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values
           ('lease_lab', 'run_lab', 'rt_int', 1, now() + interval '1 hour', 'active', 'tok-lab'),
           ('lease_hub', 'run_hub', 'rt_int', 1, now() + interval '1 hour', 'active', 'tok-hub'),
           ('lease_mine', 'run_mine', 'rt_int', 1, now() + interval '1 hour', 'active', 'tok-mine'),
           ('lease_bare', 'run_bare', 'rt_int', 1, now() + interval '1 hour', 'active', 'tok-bare'),
           ('lease_done', 'run_done', 'rt_int', 1, now() + interval '1 hour', 'active', 'tok-done')",
        "insert into project_mcp_servers (id, project_id, name, transport, url, auth, oauth_client_id) values
           ('pmcp_docs', 'proj_int', 'Docs', 'http', '__STUB__/mcp', 'oauth', null),
           ('pmcp_mine', 'proj_int', 'Mine', 'http', '__STUB__/mcp', 'oauth', 'my-client'),
           ('pmcp_legacy', 'proj_int', 'Legacy', 'http', '__STUB__/legacy', 'oauth', null),
           ('pmcp_keys', 'proj_int', 'Keys', 'http', '__STUB__/mcp', 'credentials', null)",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

const INTEGRATION_ROWS: &str = "select name, provider, enabled, config, published, status, last_synced_at is not null as synced
                                  from project_integrations where provider not in ('jev', 'config') order by created_at";

async fn integrations(server: &Server, db: &sqlx::PgPool, stub: &Stub, host: &str) -> Vec<String> {
    let mut check = Check::new(server, "integrations");
    let api = stub.base();
    let save = |payload: Value| Some(command("project.integration.save", payload));

    for payload in [
        json!({ "projectId": "proj_int", "provider": "jira", "config": {} }),
        json!({ "projectId": "proj_int", "provider": "github", "config": { "repository": "nope" } }),
        json!({ "projectId": "proj_gone", "provider": "github", "config": { "repository": "acme/web" } }),
        json!({ "projectId": "proj_int", "integrationId": "int_missing", "provider": "github", "config": {} }),
    ] {
        step(&mut check, stub, "POST", "/api/commands", save(payload)).await;
    }
    let created = step(
        &mut check,
        stub,
        "POST",
        "/api/commands",
        save(json!({ "projectId": "proj_int", "provider": "github", "config": { "repository": "acme/web", "token": "ghs-good", "apiBaseUrl": api } })),
    )
    .await;
    let integration = id_of(&created, "/result/integration/id");
    step(
        &mut check,
        stub,
        "POST",
        "/api/commands",
        save(json!({ "projectId": "proj_int", "integrationId": integration, "provider": "github", "name": "  Web issues  ", "config": { "token": "", "maxIssues": 50 } })),
    )
    .await;
    step(
        &mut check,
        stub,
        "POST",
        "/api/commands",
        save(json!({ "projectId": "proj_int", "provider": "github", "name": "Web issues", "config": { "repository": "acme/other" } })),
    )
    .await;
    rows(&mut check, db, stub, "connections after saving", INTEGRATION_ROWS).await;

    step(&mut check, stub, "POST", "/api/commands", Some(command("project.integration.sync", json!({ "projectId": "proj_int" })))).await;
    rows(&mut check, db, stub, "connections after syncing", INTEGRATION_ROWS).await;
    rows(
        &mut check,
        db,
        stub,
        "tickets after syncing",
        "select title, objective, status, external_source, external_id, external_identifier, external_url from project_tasks order by external_identifier",
    )
    .await;
    step(&mut check, stub, "POST", &format!("/api/projects/proj_int/integrations/{integration}/sync"), None).await;
    step(&mut check, stub, "POST", "/api/projects/proj_int/integrations/int_missing/sync", None).await;
    step(&mut check, stub, "POST", "/api/commands", Some(command("project.integration.sync", json!({ "projectId": "proj_none" })))).await;

    let revoked = step(
        &mut check,
        stub,
        "POST",
        "/api/commands",
        save(json!({ "projectId": "proj_int", "provider": "github", "name": "Revoked", "config": { "repository": "acme/web", "token": "ghs-revoked", "apiBaseUrl": api } })),
    )
    .await;
    let revoked = id_of(&revoked, "/result/integration/id");
    step(&mut check, stub, "POST", "/api/commands", Some(command("project.integration.sync", json!({ "projectId": "proj_int", "integrationId": revoked })))).await;
    rows(&mut check, db, stub, "connections after a refused credential", INTEGRATION_ROWS).await;
    // This server's under both values: it serves what the writes published.
    step_on(&mut check, Side::Rust, stub, "GET", "/api/projects/proj_int/integrations", None).await;

    step(&mut check, stub, "POST", "/api/commands", Some(command("project.integration.delete", json!({ "projectId": "proj_int", "integrationId": "int_missing" })))).await;
    step(&mut check, stub, "POST", "/api/commands", Some(command("project.integration.delete", json!({ "projectId": "proj_none", "integrationId": revoked })))).await;
    step(&mut check, stub, "POST", "/api/commands", Some(command("project.integration.delete", json!({ "projectId": "proj_int", "integrationId": revoked })))).await;
    rows(&mut check, db, stub, "connections after deleting", INTEGRATION_ROWS).await;

    plugin_routes(&mut check, stub, host).await;
    forge_access(&mut check, stub).await;
    check.finish()
}

/// A built-in plugin's routes, and the 404 they answer while it is off.
async fn plugin_routes(check: &mut Check<'_>, stub: &Stub, host: &str) {
    step(check, stub, "GET", "/api/integrations/github/oauth/status", None).await;
    step(check, stub, "GET", "/api/canvas/proj_gone", None).await;
    step(check, stub, "POST", "/api/hooks/ci", Some(json!({ "event": "unsigned" }))).await;
    step(check, stub, "POST", "/api/commands", Some(command("plugin.disable", json!({ "pluginId": "autopilot.github" })))).await;
    step(check, stub, "GET", "/api/integrations/github/oauth/status", None).await;
    step(check, stub, "POST", "/api/commands", Some(command("plugin.enable", json!({ "pluginId": "autopilot.github" })))).await;
    step(check, stub, "GET", "/api/integrations/github/oauth/status", None).await;
    if host == "rust" && check.side() == Side::Rust {
        let response = check.server.http.get(format!("{}/api/integrations/github/oauth/status", check.server.base)).bearer_auth(support::TOKEN).send().await.unwrap();
        assert_eq!(response.headers()["x-autopilot-served-by"], "plugins", "the plugin host answers the plugins' routes");
        let refused = check.server.http.get(format!("{}/api/integrations/github/oauth/status", check.server.base)).send().await.unwrap();
        assert_eq!(refused.status().as_u16(), 401, "a plugin route is checked like the server's own");
    }
}

/// A worker renewing its lease's forge credential.
async fn forge_access(check: &mut Check<'_>, stub: &Stub) {
    let path = "/api/agent/tools/forge-access";
    for (token, body) in [
        (None, json!({})),
        (Some("tok-unknown"), json!({})),
        (Some("tok-done"), json!({})),
        (Some("tok-bare"), json!({})),
        (Some("tok-mine"), json!({})),
        (Some("tok-lab"), json!({})),
        (None, json!({ "token": " tok-hub " })),
    ] {
        let mut request = check.server.http.post(format!("{}{path}", check.server.base)).json(&body);
        if check.side() == Side::TypeScript {
            request = request.header("x-autopilot-legacy", "1");
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let answer: Value = response.json().await.unwrap();
        check.observe(&format!("POST {path} as {}", token.unwrap_or("body token")), Some(body), (status, masked(&answer, stub)));
    }
}

async fn mcp_oauth(server: &Server, db: &sqlx::PgPool, stub: &Stub) -> Vec<String> {
    let mut check = Check::new(server, "mcp-oauth");
    sqlx::query("update project_mcp_servers set url = replace(url, '__STUB__', $1)").bind(stub.base()).execute(db).await.unwrap();
    let start = |mcp: &str, api_url: &str, redirect: Option<&str>| {
        let mut payload = json!({ "projectId": "proj_int", "mcpId": mcp, "apiUrl": api_url });
        if let Some(redirect) = redirect {
            payload["redirectUri"] = json!(redirect);
        }
        Some(command("project.mcp.oauth.start", payload))
    };
    let servers = "select id, oauth_connected, oauth_error, oauth_expires_at is not null as expires, last_error from project_mcp_servers order by id";
    let flows = "select project_id, mcp_id, redirect_uri, client, expires_at > now() as open from project_mcp_oauth_flows order by mcp_id";
    let stored = "select name, config->>'setBy' as set_by, (config->>'value')::jsonb - 'expiresAt' as record,
                         (config->>'value')::jsonb ? 'expiresAt' as expires
                    from project_integrations where provider = 'config' order by name";

    step(&mut check, stub, "POST", "/api/commands", start("pmcp_gone", "http://127.0.0.1:3001", None)).await;
    step(&mut check, stub, "POST", "/api/commands", start("pmcp_keys", "http://127.0.0.1:3001", None)).await;
    step(&mut check, stub, "POST", "/api/commands", start("pmcp_docs", "http://autopilot.lan:3001", None)).await;
    step(&mut check, stub, "POST", "/api/commands", start("pmcp_docs", "http://autopilot.lan:3001", Some("http://autopilot.lan/cb"))).await;
    step(&mut check, stub, "POST", "/api/commands", start("pmcp_legacy", "http://127.0.0.1:3001", None)).await;
    rows(&mut check, db, stub, "servers after refused sign-ins", servers).await;

    step(&mut check, stub, "POST", "/api/commands", start("pmcp_docs", "http://127.0.0.1:3001/", None)).await;
    step(&mut check, stub, "POST", "/api/commands", start("pmcp_mine", "http://autopilot.lan:3001", Some("http://localhost:4567/callback"))).await;
    rows(&mut check, db, stub, "sign-ins waiting", flows).await;

    let state_of = |mcp: &'static str| async move {
        sqlx::query_scalar::<_, String>("select state from project_mcp_oauth_flows where mcp_id = $1").bind(mcp).fetch_one(db).await.unwrap()
    };
    let docs = state_of("pmcp_docs").await;
    let mine = state_of("pmcp_mine").await;
    let callback = "/api/mcp-oauth/callback";
    step(&mut check, stub, "GET", callback, None).await;
    step(&mut check, stub, "GET", &format!("{callback}?state=unknown&code=good-code"), None).await;
    step(&mut check, stub, "GET", &format!("{callback}?state={mine}&code=bad-code"), None).await;
    step(&mut check, stub, "GET", &format!("{callback}?state={docs}&code=good-code"), None).await;
    step(&mut check, stub, "GET", &format!("{callback}?state={docs}&code=good-code"), None).await;
    rows(&mut check, db, stub, "servers after the callbacks", servers).await;
    rows(&mut check, db, stub, "credentials after the callbacks", stored).await;

    step(&mut check, stub, "POST", "/api/commands", start("pmcp_docs", "http://127.0.0.1:3001", None)).await;
    let again = state_of("pmcp_docs").await;
    step(&mut check, stub, "GET", &format!("{callback}?state={again}&error=access_denied"), None).await;
    step(&mut check, stub, "POST", "/api/commands", start("pmcp_mine", "http://127.0.0.1:3001", None)).await;
    let other = state_of("pmcp_mine").await;
    step(&mut check, stub, "GET", &format!("{callback}?state={other}&error=server_error&error_description=It%20broke"), None).await;
    rows(&mut check, db, stub, "servers at the end", servers).await;
    rows(&mut check, db, stub, "sign-ins left", flows).await;
    check.finish()
}
