#![allow(dead_code, reason = "each test binary uses a different subset of the shared support")]

pub mod cleanup;
pub mod delegation;
pub mod forge;
pub mod git;
pub mod http_stub;
pub mod parity;
pub mod review;
pub mod worker;

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

pub const TOKEN: &str = "parity-test-operator-token-0123456789";

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

pub fn failing_clis(dir: &Path) -> String {
    for name in ["gh", "glab"] {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
    }
    format!("{}:{}", dir.display(), std::env::var("PATH").unwrap_or_default())
}

pub struct Server {
    child: Child,
    watchdog: Option<cleanup::Watchdog>,
    pub base: String,
    pub http: reqwest::Client,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
        if let Some(watchdog) = self.watchdog.take() {
            watchdog.dismiss();
        }
    }
}

impl Server {
    fn stop(&mut self) {
        // SAFETY: plain signal delivery to the child we started.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub async fn start(data_dir: &Path, database_url: &str) -> Server {
    start_with(data_dir, database_url, &[]).await
}

pub async fn start_with(data_dir: &Path, database_url: &str, envs: &[(&str, &str)]) -> Server {
    start_in(&repo_root(), data_dir, database_url, envs).await
}

pub async fn start_in(cwd: &Path, data_dir: &Path, database_url: &str, envs: &[(&str, &str)]) -> Server {
    for _ in 0..5 {
        let (server, listening) = spawn_server(cwd, data_dir, database_url, envs);
        if let Some(server) = healthy(server, &listening).await {
            return server;
        }
    }
    panic!("autopilot-server exited before it became healthy, five times");
}

fn spawn_server(cwd: &Path, data_dir: &Path, database_url: &str, envs: &[(&str, &str)]) -> (Server, Arc<AtomicBool>) {
    let port = free_port();
    let binary = std::env::var("AUTOPILOT_SERVER_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_autopilot-server").to_string());
    let mut child = Command::new(binary)
        .current_dir(cwd)
        .env("DATA_DIR", data_dir)
        .env("PORT", port.to_string())
        .env("DATABASE_URL", database_url)
        .env("AUTOPILOT_API_TOKEN", TOKEN)
        .env("AUTOPILOT_WORKER_TOKEN", TOKEN)
        .env("AUTOPILOT_TRACKER_SYNC_MS", "0")
        .env("AUTOPILOT_BROKER_SECRET_KEY", "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8")
        .env_remove("AUTOPILOT_BROKER_SECRET_KEY_FILE")
        .env_remove("AUTOPILOT_API_TOKEN_FILE")
        .env_remove("AUTOPILOT_API_URL")
        .env_remove("AUTOPILOT_REMOTE_URL")
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .expect("starting autopilot-server");
    let listening = listens_on(child.stdout.take().unwrap(), port);
    let watchdog = Some(cleanup::Watchdog::over_server(child.id()));
    (Server { child, watchdog, base: format!("http://127.0.0.1:{port}"), http: reqwest::Client::new() }, listening)
}

/// Turns true once this server says that it holds the port, so that another one's answer there does not count.
fn listens_on(output: ChildStdout, port: u16) -> Arc<AtomicBool> {
    let listening = Arc::new(AtomicBool::new(false));
    let (told, end) = (listening.clone(), format!(":{port}"));
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if line.starts_with("[server] listening on ") && line.ends_with(&end) {
                told.store(true, Ordering::Release);
            }
            println!("{line}");
        }
    });
    listening
}

async fn healthy(mut server: Server, listening: &AtomicBool) -> Option<Server> {
    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        if listening.load(Ordering::Acquire) {
            if let Ok(response) = server.http.get(format!("{}/api/health", server.base)).send().await {
                if response.status().is_success() {
                    return Some(server);
                }
            }
        }
        if let Ok(Some(_)) = server.child.try_wait() {
            return None;
        }
        assert!(Instant::now() < deadline, "autopilot-server did not become healthy");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

impl Server {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        self.call_with(method, path, body, &[]).await
    }

    pub async fn call_with(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> (u16, Value) {
        let mut request = self.http.request(method.parse().unwrap(), format!("{}{path}", self.base));
        if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("authorization")) {
            request = request.bearer_auth(TOKEN);
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.expect("request");
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}


/// The variable a workstream finds its own database in; when set, each test gets a schema there instead of an embedded Postgres.
pub const DATABASE_URL_ENV: &str = "DATABASE_URL";

const SCHEMA_PREFIX: &str = "aptest_";

pub struct Database {
    backend: Backend,
    dir: tempfile::TempDir,
    pub url: String,
}

enum Backend {
    Embedded { engine: pglite::PGlite, watchdog: cleanup::Watchdog },
    Schema { server: String, schema: String },
}

impl Database {
    pub async fn open() -> Option<Database> {
        let parent = cleanup::database_parent();
        cleanup::sweep_once(&parent);
        let dir = tempfile::tempdir_in(parent).unwrap();
        match std::env::var(DATABASE_URL_ENV).ok().filter(|url| !url.is_empty()) {
            Some(server) => Some(Database::in_schema(dir, server).await),
            None => Some(Database::embedded(dir).await),
        }
    }

    async fn embedded(dir: tempfile::TempDir) -> Database {
        static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one = OPENING.lock().await;
        autopilot_server::pglite_runtime::repair();
        let watchdog = cleanup::Watchdog::over_database(dir.path());
        let engine = pglite::PGlite::open_multi_process(dir.path().join("pg"), pglite::MultiProcessOptions {
            extra_connections: 30,
            ..Default::default()
        })
        .await
        .unwrap();
        let url = engine.unix_uri().await.unwrap();
        Database { backend: Backend::Embedded { engine, watchdog }, dir, url }
    }

    /// A workstream's login may not create databases, so each test gets its own schema and every connection's `search_path` points at it.
    async fn in_schema(dir: tempfile::TempDir, server: String) -> Database {
        static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        static SWEPT: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
        let admin = sqlx::PgPool::connect(&server).await.unwrap_or_else(|err| panic!("connecting to ${DATABASE_URL_ENV}: {err}"));
        SWEPT.get_or_init(|| drop_abandoned_schemas(&admin)).await;
        let mut random = [0u8; 4];
        getrandom::getrandom(&mut random).unwrap();
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let schema = format!("{SCHEMA_PREFIX}{}_{count}_{:08x}", std::process::id(), u32::from_le_bytes(random));
        sqlx::query(&format!("create schema {schema}")).execute(&admin).await.unwrap();
        admin.close().await;
        let mut url = url::Url::parse(&server).unwrap();
        url.query_pairs_mut().append_pair("options", &format!("-c search_path={schema}"));
        Database { backend: Backend::Schema { server, schema }, dir, url: url.to_string() }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    pub async fn pool(&self) -> sqlx::PgPool {
        sqlx::PgPool::connect(&self.url).await.unwrap()
    }

    pub async fn close(self) {
        match self.backend {
            Backend::Embedded { engine, watchdog } => {
                let log = engine.socket_path().and_then(Path::parent).map(|socket| socket.with_extension("log"));
                engine.close().await.unwrap();
                let _ = log.map(std::fs::remove_file);
                watchdog.dismiss();
            }
            Backend::Schema { server, schema } => {
                let admin = sqlx::PgPool::connect(&server).await.unwrap();
                sqlx::query(&format!("drop schema if exists {schema} cascade")).execute(&admin).await.unwrap();
                admin.close().await;
            }
        }
    }
}

/// A test that never closed its database leaves its schema behind; once its process is gone the schema is dropped.
async fn drop_abandoned_schemas(admin: &sqlx::PgPool) {
    let schemas: Vec<String> = sqlx::query_scalar("select nspname::text from pg_namespace where starts_with(nspname, $1)").bind(SCHEMA_PREFIX).fetch_all(admin).await.unwrap();
    for schema in schemas {
        let pid = schema.trim_start_matches(SCHEMA_PREFIX).split('_').next().and_then(|pid| pid.parse::<i32>().ok());
        if pid.is_some_and(|pid| pid != std::process::id() as i32 && !autopilot_server::lock::is_process_alive(pid)) {
            sqlx::query(&format!("drop schema if exists {schema} cascade")).execute(admin).await.unwrap();
        }
    }
}

pub async fn seed(db: &sqlx::PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}
