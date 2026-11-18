//! Child-process environments.
//!
//! A harness child gets a complete environment built from the worker's own
//! plus what the run adds; the worker's process environment is never changed,
//! so a credential set for one run cannot reach another child.

use std::collections::BTreeMap;

/// A complete environment for a child process.
pub type Env = BTreeMap<String, String>;

/// The worker's own environment, as a starting point for a child's.
pub fn process_env() -> Env {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

/// A variable from the worker's environment, trimmed; `None` when unset or blank.
pub fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
}

/// A variable from the worker's environment as set, `None` when unset or empty.
pub fn raw_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Merge `extra` over `base`.
pub fn merged<I, K, V>(mut base: Env, extra: I) -> Env
where
    I: IntoIterator<Item = (K, V)>,
    K: Into<String>,
    V: Into<String>,
{
    for (key, value) in extra {
        base.insert(key.into(), value.into());
    }
    base
}
