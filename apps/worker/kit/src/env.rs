//! Child-process environments.
//!
//! A harness child gets a complete, declared environment: a fixed base taken
//! from the worker's (see [`BASE`]) plus what the run adds. The worker's
//! process environment is never changed, so a credential set for one run
//! cannot reach another child, and nothing the worker was started with
//! reaches a child unless it is named here.

use std::collections::BTreeMap;

/// A complete environment for a child process.
pub type Env = BTreeMap<String, String>;

/// Set in every agent run's environment. A worker started from inside a run
/// (an agent testing the worker) must not fall back to this computer's own
/// runtime and data directory.
pub const INSIDE_RUN_ENV: &str = "AUTOPILOT_INSIDE_RUN";

/// What a child takes from the worker's environment: the operating system's
/// basics, locale and terminal, proxy and certificate settings, and where
/// developer toolchains live. Nothing else passes. The worker's own
/// connection, tokens and storage, harness credentials set on the worker, and
/// anything a launcher happened to export stay with the worker; a run's
/// credentials, tool access and project secrets are added per run, after this.
///
/// Names compare case-insensitively (Windows spells `Path`, `SystemRoot`).
const BASE: &[&str] = &[
    // Process basics.
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "TMP", "TEMP",
    // Locale and terminal.
    "LANG", "LANGUAGE", "TZ", "TERM", "COLORTERM", "NO_COLOR",
    // XDG base directories.
    "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR",
    // Network: proxies and trusted certificates.
    "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "ALL_PROXY",
    "SSL_CERT_FILE", "SSL_CERT_DIR", "NODE_EXTRA_CA_CERTS", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE",
    // Where toolchains are installed.
    "CARGO_HOME", "RUSTUP_HOME", "GOPATH", "GOROOT", "JAVA_HOME", "ANDROID_HOME", "ANDROID_SDK_ROOT",
    "NVM_DIR", "N_PREFIX", "PNPM_HOME", "BUN_INSTALL", "DENO_INSTALL", "VOLTA_HOME",
    "PYENV_ROOT", "RBENV_ROOT", "ASDF_DIR", "ASDF_DATA_DIR",
    "HOMEBREW_PREFIX", "HOMEBREW_CELLAR", "HOMEBREW_REPOSITORY",
    // macOS.
    "__CF_USER_TEXT_ENCODING", "DEVELOPER_DIR",
    // Windows.
    "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "PATHEXT", "OS", "USERNAME", "USERDOMAIN", "COMPUTERNAME",
    "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "APPDATA", "LOCALAPPDATA", "PROGRAMDATA",
    "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "COMMONPROGRAMFILES", "COMMONPROGRAMFILES(X86)",
    "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE",
];

/// Whether a child takes this variable from the worker (see [`BASE`]); the
/// `LC_*` locale categories pass as a family.
pub fn inherited(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.starts_with("LC_") || BASE.contains(&upper.as_str())
}

/// The base of every child's environment: the worker's values for the
/// [`BASE`] variables, and nothing else.
pub fn process_env() -> Env {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(key, _)| inherited(key))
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
    fn a_child_gets_the_declared_base_and_nothing_else() {
        std::env::set_var("AUTOPILOT_API_TOKEN", "operator-secret");
        std::env::set_var("RUNTIME_ID", "rt_test");
        std::env::set_var("PORT", "3001");
        std::env::set_var("ANTHROPIC_API_KEY", "worker-wide-key");
        std::env::set_var("SOME_LAUNCHER_SECRET", "leaked");
        std::env::set_var("LC_TIME", "nl_NL.UTF-8");
        let env = process_env();
        for leaked in ["AUTOPILOT_API_TOKEN", "RUNTIME_ID", "PORT", "ANTHROPIC_API_KEY", "SOME_LAUNCHER_SECRET"] {
            assert!(!env.contains_key(leaked), "{leaked} reached the child");
        }
        assert!(env.contains_key("PATH"));
        assert_eq!(env.get("LC_TIME").map(String::as_str), Some("nl_NL.UTF-8"));
    }

    #[test]
    fn names_compare_like_windows_does() {
        assert!(inherited("Path"));
        assert!(inherited("SystemRoot"));
        assert!(inherited("ProgramFiles(x86)"));
        assert!(!inherited("AUTOPILOT_TOOL_TOKEN"), "a run adds its own tool access");
    }
}
