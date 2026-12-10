//! Embedded PGlite is native PostgreSQL 17 in `pgdata-native`; the WebAssembly install's PostgreSQL 18 `pgdata` is never written.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use pglite::{MultiProcessOptions, PGlite};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

use crate::config::Config;
use crate::lock::{is_process_alive, DataDirLock};

const POOL_SIZE: u32 = 10;

pub const NATIVE_DIR: &str = "pgdata-native";
pub const WASM_DIR: &str = "pgdata";

pub struct Database {
    pub pool: PgPool,
    pub url: String,
    embedded: Option<Embedded>,
}

struct Embedded {
    engine: PGlite,
    _lock: DataDirLock,
}

pub fn native_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(NATIVE_DIR)
}

pub fn has_unmoved_wasm_data(data_dir: &Path) -> bool {
    data_dir.join(WASM_DIR).join("PG_VERSION").is_file() && !native_dir(data_dir).join("PG_VERSION").is_file()
}

/// The pid is checked to still be a postgres before it is stopped, since pids get reused.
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

/// The caller holds the data-directory lock.
async fn start_engine(dir: &Path) -> Result<(PGlite, String)> {
    stop_orphan_postmaster(dir).await;
    crate::pglite_runtime::repair();
    let mut options = MultiProcessOptions {
        // Its own pool serves only the crate's direct API, which nothing here uses.
        max_connections: 1,
        // Room for this server's pool, the plugin host's connections and a few tools at once.
        extra_connections: POOL_SIZE as usize + 10 + 3 + 6,
        ..MultiProcessOptions::default()
    };
    // Skip damaged pages after an unclean shutdown instead of refusing every query.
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

async fn open_embedded(config: &Config) -> Result<Database> {
    let data_dir = config.data_dir.as_path();
    let dir = native_dir(data_dir);
    anyhow::ensure!(
        !has_unmoved_wasm_data(data_dir),
        "{} holds a database the WebAssembly PGlite wrote, which only the TypeScript tools copied; start it once with a build from before the TypeScript API was removed",
        data_dir.join(WASM_DIR).display()
    );
    let lock = DataDirLock::acquire(data_dir)?;
    let (engine, url) = start_engine(&dir).await?;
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

/// Indexes go last: one may name a column only a migration adds.
pub async fn apply_schema(pool: &PgPool) -> Result<()> {
    use autopilot_contracts::database::{migrations, split_schema, SCHEMA};
    let (tables, indexes) = split_schema(SCHEMA);
    sqlx::raw_sql(&tables).execute(pool).await.context("applying the tables")?;
    for (index, migration) in migrations().into_iter().enumerate() {
        sqlx::raw_sql(migration).execute(pool).await.with_context(|| format!("applying migration {}", index + 1))?;
    }
    if !indexes.is_empty() {
        sqlx::raw_sql(&indexes).execute(pool).await.context("applying the indexes")?;
    }
    Ok(())
}

const CHAT_STORE_BACKFILL_MARKER: &str = "chat_store.workstream_backfill";
const BACKFILL_RANGE: i64 = 5000;
const LEGACY_CHAT_TABLES: [&str; 3] = ["planning_events", "planning_turns", "design_executions"];

async fn backfill_workstream_chat(pool: &PgPool) -> Result<()> {
    let done: Option<i32> = sqlx::query_scalar("select 1 from schema_markers where id = $1").bind(CHAT_STORE_BACKFILL_MARKER).fetch_optional(pool).await?;
    if done.is_some() {
        return Ok(());
    }
    let (lo, hi): (Option<i64>, Option<i64>) = sqlx::query_as(
        "select min(seq)::bigint, max(seq)::bigint from events where chat_surface is null and workstream_id is not null",
    )
    .fetch_one(pool)
    .await?;
    let mut total: i64 = 0;
    if let (Some(lo), Some(hi)) = (lo, hi) {
        let mut from = lo;
        while from <= hi {
            let updated = sqlx::query(
                "update events set chat_surface = 'workstream', chat_id = workstream_id, turn_id = run_id
                  where seq >= $1 and seq < $2 and chat_surface is null and workstream_id is not null",
            )
            .bind(from)
            .bind(from + BACKFILL_RANGE)
            .execute(pool)
            .await?;
            total += updated.rows_affected() as i64;
            from += BACKFILL_RANGE;
        }
    }
    sqlx::query("insert into schema_markers (id, detail) values ($1, $2::jsonb) on conflict (id) do nothing")
        .bind(CHAT_STORE_BACKFILL_MARKER)
        .bind(serde_json::json!({ "rows": total }))
        .execute(pool)
        .await?;
    if total > 0 {
        println!("[db] chat store: backfilled {total} workstream event(s)");
    }
    Ok(())
}

pub async fn unmoved_chat_tables(pool: &PgPool) -> Result<Vec<&'static str>> {
    let mut found = Vec::new();
    for table in LEGACY_CHAT_TABLES {
        let exists: Option<String> = sqlx::query_scalar("select to_regclass($1)::text").bind(table).fetch_one(pool).await?;
        if exists.is_some() {
            found.push(table);
        }
    }
    Ok(found)
}

pub async fn boot_database(pool: &PgPool) -> Result<()> {
    apply_schema(pool).await?;
    backfill_workstream_chat(pool).await.context("backfilling the workstream chat columns")?;
    crate::domain::tools::seed_tool_catalog(pool).await.context("seeding the tool catalog")?;
    Ok(())
}

pub fn iso(value: chrono::DateTime<chrono::Utc>) -> String {
    value.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

pub fn iso_opt(value: Option<chrono::DateTime<chrono::Utc>>) -> Option<String> {
    value.map(iso)
}

pub fn stored_json(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => serde_json::from_str(text).unwrap_or(serde_json::Value::Null),
        other => other.clone(),
    }
}

pub fn stored_object(value: Option<serde_json::Value>) -> serde_json::Map<String, serde_json::Value> {
    match value.as_ref().map(stored_json) {
        Some(serde_json::Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    }
}

/// Postgres' text form of a binary `numeric`.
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

/// `bigint` and `numeric` as strings, `json` parsed, timestamps as ISO strings.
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
