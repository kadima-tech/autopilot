//! The one read cache every view and chat reads through: the last-known
//! answer of a GET, kept in memory and on disk, so a view paints what the app
//! already holds and revalidates in the background.
//!
//! - Bounded: at most [`MAX_ENTRIES`] entries and [`MAX_BYTES`] of body text,
//!   least recently used first out, in memory and in the file alike.
//! - Safe: only [`cacheable`] paths are kept, a body that has a secret-looking
//!   key is never kept, and the token is never written (the scope is a hash
//!   of origin and token). A different scope, a rejected token or
//!   [`ReadCache::clear`] drops everything.
//! - Honest: an entry knows its age, so callers can tell cached from fresh.

use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MAX_ENTRIES: usize = 256;
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// How often the file is rewritten at most.
const PERSIST_EVERY: Duration = Duration::from_secs(2);
const FILE: &str = "read-cache.json";

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Where caches created from now on persist. Set once by the host; without it
/// the cache is memory only.
pub fn set_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// Prefixes of the read-mostly paths worth keeping. Credentials, vaults,
/// brokers, accounts and integration reads are not among them.
pub fn cacheable(path: &str) -> bool {
    let route = path.split('?').next().unwrap_or(path);
    const PREFIXES: [&str; 6] = [
        "/api/chat/",
        "/api/workstreams",
        "/api/project-tasks",
        "/api/design/reviews/",
        "/api/planning/conversations/",
        "/api/snapshot",
    ];
    if route == "/api/projects" || route == "/api/workspace" {
        return true;
    }
    if PREFIXES.iter().any(|prefix| route.starts_with(prefix)) {
        return true;
    }
    // A project's own pages, but not what holds access: integrations,
    // environments, tools and MCP clients stay live.
    const LIVE: [&str; 6] = [
        "integrations",
        "environments",
        "tools",
        "mcp",
        "credentials",
        "routing",
    ];
    let parts: Vec<&str> = route.trim_matches('/').split('/').collect();
    matches!(parts.as_slice(), ["api", "projects", _, section, ..] if !LIVE.contains(section))
}

/// Whether a body names something that looks like a secret.
pub fn has_secret(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, value)| {
            let key = key.to_ascii_lowercase();
            [
                "token",
                "secret",
                "password",
                "credential",
                "apikey",
                "api_key",
                "privatekey",
            ]
            .iter()
            .any(|word| key.contains(word))
                || has_secret(value)
        }),
        Value::Array(items) => items.iter().any(has_secret),
        _ => false,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
struct Entry {
    body: String,
    fetched_ms: u64,
    used: u64,
}

/// A cached read: the value and how old it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Cached {
    pub value: Value,
    pub age: Duration,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, Entry>,
    tick: u64,
    bytes: usize,
    dirty: bool,
    last_persist: Option<std::time::Instant>,
}

pub struct ReadCache {
    scope: String,
    file: Option<PathBuf>,
    inner: Mutex<Inner>,
}

impl ReadCache {
    /// A cache for `scope` (a digest, never a credential), persisted under the
    /// directory from [`set_dir`] when there is one.
    pub fn new(scope: String) -> Self {
        Self::at(scope, DIR.get().map(|dir| dir.join(FILE)))
    }

    pub fn at(scope: String, file: Option<PathBuf>) -> Self {
        let cache = Self {
            scope,
            file,
            inner: Mutex::new(Inner::default()),
        };
        cache.restore();
        cache
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn restore(&self) {
        let Some(file) = &self.file else { return };
        let Ok(text) = std::fs::read_to_string(file) else {
            return;
        };
        let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        if root.get("scope").and_then(Value::as_str) != Some(self.scope.as_str()) {
            // Another account or origin wrote it: it is not ours to show.
            let _ = std::fs::remove_file(file);
            return;
        }
        let mut inner = self.lock();
        if let Some(Value::Object(entries)) = root.get("entries") {
            for (path, entry) in entries {
                let (Some(body), Some(at)) = (
                    entry.get("body").and_then(Value::as_str),
                    entry.get("at").and_then(Value::as_u64),
                ) else {
                    continue;
                };
                if !cacheable(path) {
                    continue;
                }
                inner.tick += 1;
                let used = inner.tick;
                inner.bytes += body.len();
                inner.entries.insert(
                    path.clone(),
                    Entry {
                        body: body.to_owned(),
                        fetched_ms: at,
                        used,
                    },
                );
            }
        }
        evict(&mut inner);
    }

    /// The last-known answer for `path`, however old.
    pub fn peek(&self, path: &str) -> Option<Cached> {
        let mut inner = self.lock();
        inner.tick += 1;
        let tick = inner.tick;
        let entry = inner.entries.get_mut(path)?;
        entry.used = tick;
        let value = serde_json::from_str(&entry.body).ok()?;
        let age = Duration::from_millis(now_ms().saturating_sub(entry.fetched_ms));
        Some(Cached { value, age })
    }

    /// Keep a fresh answer. Not cacheable paths and bodies with secrets are
    /// refused (and drop an older entry for the path).
    pub fn put(&self, path: &str, value: &Value) {
        if !cacheable(path) || has_secret(value) {
            self.forget(path);
            return;
        }
        let Ok(body) = serde_json::to_string(value) else {
            return;
        };
        if body.len() > MAX_BYTES / 4 {
            self.forget(path);
            return;
        }
        {
            let mut inner = self.lock();
            inner.tick += 1;
            let used = inner.tick;
            let added = body.len();
            let old = inner.entries.insert(
                path.to_owned(),
                Entry {
                    body,
                    fetched_ms: now_ms(),
                    used,
                },
            );
            inner.bytes = inner.bytes + added - old.map_or(0, |e| e.body.len());
            evict(&mut inner);
            inner.dirty = true;
        }
        self.persist(false);
    }

    /// Drop one path (a 404 or 403: the access is gone).
    pub fn forget(&self, path: &str) {
        let mut inner = self.lock();
        if let Some(old) = inner.entries.remove(path) {
            inner.bytes -= old.body.len();
            inner.dirty = true;
        }
    }

    /// After a write: what is held may be out of date, so none of it counts
    /// as fresh any more. It still paints while the refresh runs.
    pub fn mark_stale(&self) {
        let mut inner = self.lock();
        for entry in inner.entries.values_mut() {
            entry.fetched_ms = 0;
        }
        inner.dirty = true;
    }

    /// Sign-out, account switch or rejected token: nothing stays.
    pub fn clear(&self) {
        {
            let mut inner = self.lock();
            inner.entries.clear();
            inner.bytes = 0;
            inner.dirty = false;
        }
        if let Some(file) = &self.file {
            let _ = std::fs::remove_file(file);
        }
    }

    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn bytes(&self) -> usize {
        self.lock().bytes
    }

    /// Write the file now (`force`) or when the last write is old enough.
    pub fn persist(&self, force: bool) {
        let Some(file) = &self.file else { return };
        let text = {
            let mut inner = self.lock();
            if !inner.dirty {
                return;
            }
            if !force
                && inner
                    .last_persist
                    .is_some_and(|at| at.elapsed() < PERSIST_EVERY)
            {
                return;
            }
            inner.dirty = false;
            inner.last_persist = Some(std::time::Instant::now());
            let entries: serde_json::Map<String, Value> = inner
                .entries
                .iter()
                .map(|(path, e)| {
                    (
                        path.clone(),
                        serde_json::json!({ "body": e.body, "at": e.fetched_ms }),
                    )
                })
                .collect();
            serde_json::json!({ "scope": self.scope, "entries": entries }).to_string()
        };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = file.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(tmp, file);
        }
    }
}

fn evict(inner: &mut Inner) {
    while inner.entries.len() > MAX_ENTRIES || inner.bytes > MAX_BYTES {
        let Some(oldest) = inner
            .entries
            .iter()
            .min_by_key(|(_, e)| e.used)
            .map(|(path, _)| path.clone())
        else {
            break;
        };
        if let Some(old) = inner.entries.remove(&oldest) {
            inner.bytes -= old.body.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cache() -> ReadCache {
        ReadCache::at("s".into(), None)
    }

    #[test]
    fn a_miss_then_a_hit() {
        let c = cache();
        assert!(c.peek("/api/snapshot").is_none());
        c.put("/api/snapshot", &json!({"a": 1}));
        let hit = c.peek("/api/snapshot").unwrap();
        assert_eq!(hit.value, json!({"a": 1}));
        assert!(hit.age < Duration::from_secs(5));
    }

    #[test]
    fn a_write_makes_entries_stale_but_keeps_them() {
        let c = cache();
        c.put("/api/snapshot", &json!({}));
        c.mark_stale();
        assert!(c.peek("/api/snapshot").unwrap().age > Duration::from_secs(3600));
    }

    #[test]
    fn secrets_and_uncacheable_paths_are_refused() {
        let c = cache();
        c.put("/api/snapshot", &json!({"x": [{"apiToken": "t"}]}));
        c.put("/api/vault", &json!({}));
        c.put("/api/projects/p/environments", &json!({}));
        assert!(c.is_empty());
        assert!(cacheable("/api/projects/p1/planning"));
        assert!(cacheable("/api/projects/p1/notes"));
        assert!(!cacheable("/api/projects/p1/integrations/github"));
        assert!(cacheable("/api/chat/workstream/w?limit=5"));
    }

    #[test]
    fn a_secret_replacing_an_entry_drops_it() {
        let c = cache();
        c.put("/api/snapshot", &json!({}));
        c.put("/api/snapshot", &json!({"password": "x"}));
        assert!(c.peek("/api/snapshot").is_none());
    }

    #[test]
    fn entries_are_bounded_and_least_recently_used_goes_first() {
        let c = cache();
        for i in 0..MAX_ENTRIES + 10 {
            c.put(&format!("/api/workstreams/{i}"), &json!({"i": i}));
            c.peek("/api/workstreams/0");
        }
        assert_eq!(c.len(), MAX_ENTRIES);
        assert!(c.peek("/api/workstreams/0").is_some());
        assert!(c.peek("/api/workstreams/1").is_none());
    }

    #[test]
    fn bytes_are_bounded() {
        let c = cache();
        let big = "x".repeat(MAX_BYTES / 5);
        for i in 0..10 {
            c.put(&format!("/api/workstreams/{i}"), &json!({ "t": big }));
        }
        assert!(c.bytes() <= MAX_BYTES);
        assert!(c.peek("/api/workstreams/9").is_some());
    }

    #[test]
    fn it_survives_a_restart_for_the_same_scope_only() {
        let dir = std::env::temp_dir().join(format!("rc-{}", now_ms()));
        let file = dir.join(FILE);
        let c = ReadCache::at("a".into(), Some(file.clone()));
        c.put("/api/snapshot", &json!({"k": "v"}));
        c.persist(true);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("token"));
        let again = ReadCache::at("a".into(), Some(file.clone()));
        assert_eq!(
            again.peek("/api/snapshot").unwrap().value,
            json!({"k": "v"})
        );
        let other = ReadCache::at("b".into(), Some(file.clone()));
        assert!(other.peek("/api/snapshot").is_none());
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clear_removes_memory_and_file() {
        let dir = std::env::temp_dir().join(format!("rc-clear-{}", now_ms()));
        let file = dir.join(FILE);
        let c = ReadCache::at("a".into(), Some(file.clone()));
        c.put("/api/snapshot", &json!({}));
        c.persist(true);
        c.clear();
        assert!(c.is_empty() && !file.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
