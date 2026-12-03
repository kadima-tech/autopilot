//! The database: a real Postgres when `DATABASE_URL` is set (the cluster),
//! otherwise PGlite embedded in the data directory.
//!
//! Embedded PGlite runs in multi-process mode, which serves real sessions on a
//! private unix socket. That is what lets the TypeScript API this server
//! supervises share the database during the port: it is handed the socket's
//! URL as its `DATABASE_URL`, exactly as it is handed the cluster's.
//!
//! The embedded engine is PostgreSQL 17 compiled natively. The WebAssembly
//! PGlite the TypeScript API used writes PostgreSQL 18 files, which 17 cannot
//! open, so the native files live beside them in `pgdata-native`. The first
//! start over a WASM install copies it in (see `import_wasm_data`); the old
//! `pgdata` is never written.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use pglite::{MultiProcessOptions, PGlite};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

use crate::config::Config;
use crate::lock::{is_process_alive, DataDirLock};

/// Connections this server keeps. The TypeScript API keeps its own pool of 10.
const POOL_SIZE: u32 = 10;

pub const NATIVE_DIR: &str = "pgdata-native";
pub const WASM_DIR: &str = "pgdata";

pub struct Database {
    pub pool: PgPool,
    /// What another process connects to, for the TypeScript API.
    pub url: String,
    embedded: Option<Embedded>,
}

struct Embedded {
    engine: PGlite,
    _lock: DataDirLock,
}

/// The embedded engine is started for this data directory, and stays there.
pub fn native_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(NATIVE_DIR)
}

/// A data directory the WebAssembly PGlite wrote and nothing has moved yet.
pub fn has_unmoved_wasm_data(data_dir: &Path) -> bool {
    data_dir.join(WASM_DIR).join("PG_VERSION").is_file() && !native_dir(data_dir).join("PG_VERSION").is_file()
}

/// A postmaster left running on our files by a server that was killed.
///
/// The data-directory lock is already ours, so no live Autopilot server owns
/// it. Its pid is checked to still be a postgres before it is stopped, since a
/// pid can be reused by an unrelated process.
async fn stop_orphan_postmaster(dir: &Path) {
    let Ok(contents) = std::fs::read_to_string(dir.join("postmaster.pid")) else { return };
    let Some(pid) = contents.lines().next().and_then(|line| line.trim().parse::<i32>().ok()) else { return };
    if pid <= 0 || !is_process_alive(pid) {
        return;
    }
    let command = std::process::Command::new("ps").args(["-p", &pid.to_string(), "-o", "comm="]).output();
    let is_postgres = command.is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains("postgres"));
    if !is_postgres {
        return;
    }
    eprintln!("[server] stopping the database process (pid {pid}) a previous server left running");
    // SIGINT is Postgres' fast shutdown: it rolls back open transactions and exits cleanly.
    // SAFETY: plain signal delivery to a pid we just checked.
    unsafe { libc::kill(pid, libc::SIGINT) };
    for _ in 0..100 {
        if !is_process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    eprintln!("[server] the old database process (pid {pid}) did not stop; starting may fail");
}

/// Run one of the TypeScript API's offline tools against the WASM install.
async fn run_tool(config: &Config, file: &str, args: &[&str]) -> Result<()> {
    let mut command = crate::legacy::typescript_command(config, file).context("the import needs the checkout")?;
    let status = command
        .args(args)
        .env("DATA_DIR", &config.data_dir)
        // These tools open the WASM database only when no URL is set.
        .env_remove("DATABASE_URL")
        .stdin(std::process::Stdio::null())
        .status()
        .await
        .with_context(|| format!("running {file}"))?;
    anyhow::ensure!(status.success(), "{file} failed ({status}); see its output above");
    Ok(())
}

/// Start the engine on the native files; the caller holds the lock.
async fn start_engine(dir: &Path) -> Result<(PGlite, String)> {
    stop_orphan_postmaster(dir).await;
    crate::pglite_runtime::repair();
    let mut options = MultiProcessOptions {
        // Its own pool serves only the crate's direct API, which nothing here uses.
        max_connections: 1,
        // Room for this server's pool, the TypeScript API's pool of 10 and its
        // 3 mirror locks (`MIRROR_LOCK_CONNECTIONS`), and a few tools at once.
        extra_connections: POOL_SIZE as usize + 10 + 3 + 6,
        ..MultiProcessOptions::default()
    };
    // Recovery knobs for a database that will not start after an unclean
    // shutdown: skip damaged pages instead of refusing every query.
    if std::env::var("AUTOPILOT_DB_RECOVERY").as_deref() == Ok("1") {
        eprintln!("[db] recovery mode: damaged pages will be zeroed");
        options.start_params =
            ["zero_damaged_pages=on", "ignore_checksum_failure=on", "ignore_invalid_pages=on", "full_page_writes=off"]
                .map(String::from)
                .to_vec();
    }
    let engine = PGlite::open_multi_process(dir, options)
        .await
        .with_context(|| format!("starting the embedded database in {}", dir.display()))?;
    let url = engine.unix_uri().await.context("reading the embedded database's socket")?;
    Ok((engine, url))
}

/// Copy a WASM install into the fresh native database, once: bring its
/// schema up to this build (`maintenance.ts`), then copy every row
/// (`export-to-postgres.ts`, the tool that moves an install to a cluster).
/// The files beside the database stay where they are, so paths are unchanged.
async fn import_wasm_data(config: &Config, lock: DataDirLock, url: &str) -> Result<DataDirLock> {
    let data_dir = config.data_dir.display().to_string();
    // Both tools take the data-directory lock themselves.
    drop(lock);
    run_tool(
        config,
        "export-to-postgres.ts",
        &["--from", &data_dir, "--to", url, "--target-data-dir", &data_dir, "--skip-files", "--skip-worktree-check"],
    )
    .await?;
    DataDirLock::acquire(&config.data_dir)
}

async fn open_embedded(config: &Config) -> Result<Database> {
    let data_dir = config.data_dir.as_path();
    let dir = native_dir(data_dir);
    let importing = has_unmoved_wasm_data(data_dir);
    if importing {
        println!(
            "[server] moving the database in {} to the native engine (once); the original is kept",
            data_dir.join(WASM_DIR).display()
        );
        run_tool(config, "maintenance.ts", &[]).await?;
    }
    let mut lock = DataDirLock::acquire(data_dir)?;
    let (engine, url) = start_engine(&dir).await?;
    if importing {
        match import_wasm_data(config, lock, &url).await {
            Ok(held) => lock = held,
            Err(err) => {
                // Without its files the next start sees the WASM data as not
                // moved yet and tries again, instead of opening an empty database.
                let _ = engine.close().await;
                let _ = std::fs::remove_dir_all(&dir);
                return Err(err.context("moving the WASM database failed; nothing was changed, and the next start retries"));
            }
        }
        println!("[server] database moved to {}", dir.display());
    }
    let pool = PgPoolOptions::new()
        .max_connections(POOL_SIZE)
        .connect(&url)
        .await
        .context("connecting to the embedded database")?;
    Ok(Database { pool, url, embedded: Some(Embedded { engine, _lock: lock }) })
}

async fn open_url(url: &str) -> Result<Database> {
    let pool = PgPoolOptions::new()
        .max_connections(POOL_SIZE)
        .acquire_timeout(Duration::from_secs(30))
        .connect(url)
        .await
        .context("connecting to DATABASE_URL")?;
    Ok(Database { pool, url: url.to_string(), embedded: None })
}

impl Database {
    pub async fn open(config: &Config) -> Result<Database> {
        match &config.database_url {
            Some(url) => open_url(url).await,
            None => open_embedded(config).await,
        }
    }

    pub fn is_embedded(&self) -> bool {
        self.embedded.is_some()
    }

    pub async fn close(self) {
        self.pool.close().await;
        if let Some(embedded) = self.embedded {
            if let Err(err) = embedded.engine.close().await {
                eprintln!("[server] closing the embedded database failed: {err}");
            }
        }
    }
}

/// Timestamps as JavaScript's `Date#toISOString` writes them: milliseconds,
/// truncated, always `Z`. Every view the TypeScript API served used it.
pub fn iso(value: chrono::DateTime<chrono::Utc>) -> String {
    value.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

pub fn iso_opt(value: Option<chrono::DateTime<chrono::Utc>>) -> Option<String> {
    value.map(iso)
}

/// A JSON column as the TypeScript API read it: JSON text is parsed (`null` when it is not JSON).
pub fn stored_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => serde_json::from_str(text).unwrap_or(serde_json::Value::Null),
        other => other.clone(),
    }
}

/// A JSON column read as an object; anything else is empty.
pub fn stored_object(value: Option<serde_json::Value>) -> serde_json::Map<String, serde_json::Value> {
    match value.as_ref().map(stored_json) {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    }
}

/// Postgres' text form of a binary `numeric`, which is what node-postgres returns.
fn numeric_text(bytes: &[u8]) -> Option<String> {
    let word = |at: usize| bytes.get(at..at + 2).map(|pair| i16::from_be_bytes([pair[0], pair[1]]));
    let (count, weight, sign, scale) = (word(0)? as usize, word(2)? as i64, word(4)? as u16, word(6)? as usize);
    match sign {
        0xC000 => return Some("NaN".into()),
        0xD000 => return Some("Infinity".into()),
        0xF000 => return Some("-Infinity".into()),
        _ => {}
    }
    let digits = (0..count).map(|index| word(8 + index * 2)).collect::<Option<Vec<i16>>>()?;
    let digit = |index: i64| if index < 0 { 0 } else { digits.get(index as usize).copied().unwrap_or(0) };
    let mut text = String::new();
    if sign == 0x4000 {
        text.push('-');
    }
    if weight < 0 {
        text.push('0');
    } else {
        text.push_str(&digit(0).to_string());
        (1..=weight).for_each(|index| text.push_str(&format!("{:04}", digit(index))));
    }
    if scale > 0 {
        let fraction: String = (1..=scale.div_ceil(4) as i64).map(|place| format!("{:04}", digit(weight + place))).collect();
        text.push('.');
        text.push_str(&fraction[..scale]);
    }
    Some(text)
}

/// A row as node-postgres returns it to `select *`: `bigint` and `numeric`
/// as strings, `json` parsed, timestamps as `Date` (serialised ISO).
pub fn node_row(row: &sqlx::postgres::PgRow) -> serde_json::Map<String, serde_json::Value> {
    use serde_json::{json, Value};
    use sqlx::{Column, Row, TypeInfo, ValueRef};
    row.columns()
        .iter()
        .map(|column| {
            let index = column.ordinal();
            let null = row.try_get_raw(index).map_or(true, |raw| raw.is_null());
            let value = if null {
                Value::Null
            } else {
                match column.type_info().name() {
                    "BOOL" => json!(row.try_get::<bool, _>(index).ok()),
                    "INT2" => json!(row.try_get::<i16, _>(index).ok()),
                    "INT4" => json!(row.try_get::<i32, _>(index).ok()),
                    "INT8" => json!(row.try_get::<i64, _>(index).ok().map(|n| n.to_string())),
                    "FLOAT4" => json!(row.try_get::<f32, _>(index).ok()),
                    "FLOAT8" => json!(row.try_get::<f64, _>(index).ok()),
                    "NUMERIC" => json!(row.try_get_raw(index).ok().and_then(|raw| raw.as_bytes().ok().and_then(numeric_text))),
                    "JSON" | "JSONB" => row.try_get::<Value, _>(index).unwrap_or(Value::Null),
                    "TIMESTAMPTZ" => json!(row.try_get::<chrono::DateTime<chrono::Utc>, _>(index).ok().map(iso)),
                    "TEXT[]" | "VARCHAR[]" => json!(row.try_get::<Vec<String>, _>(index).ok()),
                    _ => json!(row.try_get::<String, _>(index).ok()),
                }
            };
            (column.name().to_string(), value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn numeric_reads_as_postgres_writes_it() {
        let numeric = |weight: i16, sign: u16, scale: u16, digits: &[i16]| {
            let mut bytes = Vec::new();
            for word in [digits.len() as i16, weight, sign as i16, scale as i16].into_iter().chain(digits.iter().copied()) {
                bytes.extend_from_slice(&word.to_be_bytes());
            }
            numeric_text(&bytes).unwrap()
        };
        assert_eq!(numeric(0, 0, 6, &[1, 5000]), "1.500000");
        assert_eq!(numeric(1, 0x4000, 2, &[12, 3456, 7800]), "-123456.78");
        assert_eq!(numeric(-2, 0, 6, &[1200]), "0.000012");
        assert_eq!(numeric(0, 0, 0, &[]), "0");
        assert_eq!(numeric(0, 0xC000, 0, &[]), "NaN");
    }

    #[test]
    fn timestamps_match_to_iso_string() {
        let at = chrono::Utc.timestamp_opt(1_763_487_601, 644_999_999).unwrap();
        assert_eq!(iso(at), "2025-11-18T17:40:01.644Z");
    }

    #[test]
    fn wasm_data_is_detected_until_native_data_exists() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_unmoved_wasm_data(dir.path()));
        std::fs::create_dir_all(dir.path().join(WASM_DIR)).unwrap();
        std::fs::write(dir.path().join(WASM_DIR).join("PG_VERSION"), "18\n").unwrap();
        assert!(has_unmoved_wasm_data(dir.path()));
        std::fs::create_dir_all(native_dir(dir.path())).unwrap();
        std::fs::write(native_dir(dir.path()).join("PG_VERSION"), "17\n").unwrap();
        assert!(!has_unmoved_wasm_data(dir.path()));
    }
}
