//! The worker's process environment is never changed, so one run's credential cannot reach another child.

use std::collections::BTreeMap;

pub type Env = BTreeMap<String, String>;

/// A worker started from inside a run must not fall back to this computer's own runtime and data directory.
pub const INSIDE_RUN_ENV: &str = "AUTOPILOT_INSIDE_RUN";

/// Nothing else passes from the worker; names compare case-insensitively (Windows spells `Path`, `SystemRoot`).
const BASE: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "TMPDIR", "TMP", "TEMP",
    "LANG", "LANGUAGE", "TZ", "TERM", "COLORTERM", "NO_COLOR",
    "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR",
    "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "ALL_PROXY",
    "SSL_CERT_FILE", "SSL_CERT_DIR", "NODE_EXTRA_CA_CERTS", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE",
    "CARGO_HOME", "RUSTUP_HOME", "GOPATH", "GOROOT", "JAVA_HOME", "ANDROID_HOME", "ANDROID_SDK_ROOT",
    "NVM_DIR", "N_PREFIX", "PNPM_HOME", "BUN_INSTALL", "DENO_INSTALL", "VOLTA_HOME",
    "PYENV_ROOT", "RBENV_ROOT", "ASDF_DIR", "ASDF_DATA_DIR",
    "HOMEBREW_PREFIX", "HOMEBREW_CELLAR", "HOMEBREW_REPOSITORY",
    "__CF_USER_TEXT_ENCODING", "DEVELOPER_DIR",
    "SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "COMSPEC", "PATHEXT", "OS", "USERNAME", "USERDOMAIN", "COMPUTERNAME",
    "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "APPDATA", "LOCALAPPDATA", "PROGRAMDATA",
    "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "COMMONPROGRAMFILES", "COMMONPROGRAMFILES(X86)",
    "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE",
];

/// The `LC_*` locale categories pass as a family.
pub fn inherited(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.starts_with("LC_") || BASE.contains(&upper.as_str())
}

pub fn process_env() -> Env {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(key, _)| inherited(key))
        .collect()
}

pub fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
}

pub fn raw_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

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
