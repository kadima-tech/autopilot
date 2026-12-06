//! What the server's integration tests share: a fresh embedded database and
//! the server started over it, the way `pnpm dev` starts it.
//!
//! Needs the checkout's `node_modules` (`pnpm install`) because the server
//! starts the TypeScript API; without them `Database::open` answers `None`
//! with a notice, so `cargo test` works in a Rust-only checkout.

#![allow(dead_code)]

pub mod git;
pub mod http_stub;
pub mod parity;
pub mod worker;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

pub const TOKEN: &str = "parity-test-operator-token-0123456789";

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// `gh` and `glab` that know no account, first on the `PATH`, so a forge
/// plugin finds no credential on the machine running the tests.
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
    pub base: String,
    pub http: reqwest::Client,
}

impl Drop for Server {
    fn drop(&mut self) {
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

/// Whether the control plane under test runs a TypeScript API to compare
/// with: not with `AUTOPILOT_LEGACY=off`, where a check of the TypeScript
/// side itself has nothing to check and is skipped.
pub fn typescript_runs() -> bool {
    std::env::var("AUTOPILOT_LEGACY").as_deref() != Ok("off")
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

pub async fn start(data_dir: &Path, database_url: &str) -> Server {
    start_with(data_dir, database_url, &[]).await
}

/// As [`start`], with extra environment for the server.
pub async fn start_with(data_dir: &Path, database_url: &str, envs: &[(&str, &str)]) -> Server {
    start_in(&repo_root(), data_dir, database_url, envs).await
}

/// As [`start_with`], in another working directory: the checkout the updater reads and pulls.
pub async fn start_in(cwd: &Path, data_dir: &Path, database_url: &str, envs: &[(&str, &str)]) -> Server {
    // A port found free can be taken before the server binds it (another test's TypeScript child,
    // say); a server that exits before it is healthy is started again on another.
    for _ in 0..5 {
        if let Some(server) = healthy(spawn_server(cwd, data_dir, database_url, envs)).await {
            return server;
        }
    }
    panic!("autopilot-server exited before it became healthy, five times");
}

fn spawn_server(cwd: &Path, data_dir: &Path, database_url: &str, envs: &[(&str, &str)]) -> Server {
    let port = free_port();
    // `AUTOPILOT_SERVER_BIN` runs a copied build, as the contract tests allow, when several checkouts share one target directory.
    let binary = std::env::var("AUTOPILOT_SERVER_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_autopilot-server").to_string());
    let child = Command::new(binary)
        .current_dir(cwd)
        .env("DATA_DIR", data_dir)
        .env("PORT", port.to_string())
        .env("DATABASE_URL", database_url)
        .env("AUTOPILOT_PARITY", "1")
        .env("AUTOPILOT_API_TOKEN", TOKEN)
        .env("AUTOPILOT_WORKER_TOKEN", TOKEN)
        .env("AUTOPILOT_REPO_ROOT", repo_root())
        // Nothing here should reach a tracker or a forge.
        .env("AUTOPILOT_TRACKER_SYNC_MS", "0")
        // A fixed broker key, so the broker's public key is the same in every recording.
        .env("AUTOPILOT_BROKER_SECRET_KEY", "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8")
        .env_remove("AUTOPILOT_BROKER_SECRET_KEY_FILE")
        .env_remove("AUTOPILOT_API_TOKEN_FILE")
        // The URLs agents are given are this server's own (masked as
        // `<server>`), never the developer's own control plane.
        .env_remove("AUTOPILOT_API_URL")
        .env_remove("AUTOPILOT_REMOTE_URL")
        .env_remove("AUTOPILOT_LEGACY_API_URL")
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .spawn()
        .expect("starting autopilot-server");
    Server { child, base: format!("http://127.0.0.1:{port}"), http: reqwest::Client::new() }
}

/// The server once `/api/health` answers, or `None` when it exited first.
async fn healthy(mut server: Server) -> Option<Server> {
    // Booting with the plugin host compiles its process; parallel tests on a loaded machine need the room.
    let deadline = Instant::now() + Duration::from_secs(600);
    loop {
        if let Ok(response) = server.http.get(format!("{}/api/health", server.base)).send().await {
            if response.status().is_success() {
                return Some(server);
            }
        }
        if let Ok(Some(_)) = server.child.try_wait() {
            return None;
        }
        assert!(Instant::now() < deadline, "autopilot-server did not become healthy");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    Rust,
    TypeScript,
}

impl Server {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub async fn call(&self, side: Side, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        self.call_with(side, method, path, body, &[]).await
    }

    /// As [`Server::call`], with extra request headers.
    pub async fn call_with(
        &self,
        side: Side,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> (u16, Value) {
        let mut request = self.http.request(method.parse().unwrap(), format!("{}{path}", self.base));
        // A caller's own `authorization` (a run token) replaces the operator's:
        // a second header would be appended, and Node would read both joined.
        if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("authorization")) {
            request = request.bearer_auth(TOKEN);
        }
        if side == Side::TypeScript {
            request = request.header("x-autopilot-legacy", "1");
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


/// A fresh embedded Postgres in a temporary directory, with the data
/// directory the server is given beside it.
pub struct Database {
    dir: tempfile::TempDir,
    engine: pglite::PGlite,
    pub url: String,
}

impl Database {
    /// `None` (with a notice) when the TypeScript API cannot start here.
    pub async fn open() -> Option<Database> {
        if !repo_root().join("node_modules/tsx/dist/cli.mjs").is_file() {
            eprintln!("skipped: run `pnpm install` so the TypeScript API can start");
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        autopilot_server::pglite_runtime::repair();
        let engine = pglite::PGlite::open_multi_process(dir.path().join("pg"), pglite::MultiProcessOptions {
            extra_connections: 30,
            ..Default::default()
        })
        .await
        .unwrap();
        let url = engine.unix_uri().await.unwrap();
        Some(Database { dir, engine, url })
    }

    pub fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    pub async fn pool(&self) -> sqlx::PgPool {
        sqlx::PgPool::connect(&self.url).await.unwrap()
    }

    pub async fn close(self) {
        self.engine.close().await.unwrap();
    }
}
