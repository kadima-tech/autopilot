//! Child-process environments.
//!
//! A harness child gets a complete environment built from the worker's own
//! plus what the run adds; the worker's process environment is never changed,
//! so a credential set for one run cannot reach another child.

use std::collections::BTreeMap;

/// A complete environment for a child process.
pub type Env = BTreeMap<String, String>;

/// Variables that configure the worker's own connection and storage. A child
/// never inherits them: with them an agent's shell could act as the operator
/// against the control plane, and a dev stack started inside a run would come
/// up as a second worker under this one's runtime id. A run's own tool access
/// is added per run (`AUTOPILOT_TOOL_*`), after this.
const WORKER_ONLY: &[&str] = &[
    "CONTROL_URL",
    "RUNTIME_ID",
    "RUNTIME_NAME",
    "RUNTIME_TOKEN",
    "RUNTIME_TOKEN_FILE",
    "DATA_DIR",
    "DATABASE_URL",
    "AUTOPILOT_API_URL",
    "AUTOPILOT_API_TOKEN",
    "AUTOPILOT_WORKER_TOKEN",
    "AUTOPILOT_REMOTE_URL",
    "AUTOPILOT_REMOTE_WORKER",
    "AUTOPILOT_BROKER_SECRET_KEY",
    "AUTOPILOT_DB_PASSWORD",
    "AUTOPILOT_RUNTIME_KEY_DIR",
    "AUTOPILOT_RUNTIME_KEY_STORE",
    "AUTOPILOT_WORKER_DATA_DIR",
    "AUTOPILOT_WORKER_TRANSPORT",
];

/// Whether a variable belongs to the worker alone (see [`WORKER_ONLY`]).
pub fn worker_only(key: &str) -> bool {
    WORKER_ONLY.contains(&key)
}

/// The worker's own environment, as a starting point for a child's, without
/// the variables that are the worker's alone.
pub fn process_env() -> Env {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(key, _)| !worker_only(key))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_does_not_inherit_the_workers_own_connection() {
        std::env::set_var("AUTOPILOT_API_TOKEN", "operator-secret");
        std::env::set_var("RUNTIME_ID", "rt_test");
        std::env::set_var("AUTOPILOT_ENV_TEST_KEEP", "kept");
        let env = process_env();
        assert!(!env.contains_key("AUTOPILOT_API_TOKEN"));
        assert!(!env.contains_key("RUNTIME_ID"));
        assert_eq!(env.get("AUTOPILOT_ENV_TEST_KEEP").map(String::as_str), Some("kept"));
        assert!(env.contains_key("PATH"));
        // A run's own tool access is added after, and is not scrubbed.
        assert!(!worker_only("AUTOPILOT_TOOL_TOKEN"));
    }
}
