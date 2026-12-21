use std::collections::BTreeMap;

pub type Env = BTreeMap<String, String>;

pub const INSIDE_RUN_ENV: &str = "AUTOPILOT_INSIDE_RUN";

/// The worker's own configuration and secrets; everything else in its environment reaches the harness.
const WORKER_ONLY: &[&str] = &["RUNTIME_ID", "RUNTIME_NAME", "RUNTIME_TOKEN", "RUNTIME_TOKEN_FILE", "CONTROL_URL", "DATA_DIR", "PORT"];

const WORKER_PREFIX: &str = "AUTOPILOT_";

/// A harness's sign-in variable is chosen per run from its profile or billing, never inherited by another harness.
fn harness_credential(upper: &str) -> bool {
    autopilot_contracts::harnesses::harness_definitions()
        .iter()
        .flat_map(|definition| definition.credentials().iter().filter_map(|method| method.env_var.clone()).collect::<Vec<_>>())
        .any(|name| name.eq_ignore_ascii_case(upper))
}

pub fn inherited(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    !upper.starts_with(WORKER_PREFIX) && !WORKER_ONLY.contains(&upper.as_str()) && !harness_credential(&upper)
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
    fn a_child_gets_the_users_environment_without_the_workers_own() {
        std::env::set_var("AUTOPILOT_API_TOKEN", "operator-secret");
        std::env::set_var("RUNTIME_ID", "rt_test");
        std::env::set_var("PORT", "3001");
        std::env::set_var("AWS_PROFILE", "dev");
        std::env::set_var("KUBECONFIG", "/home/me/.kube/config");
        std::env::set_var("LC_TIME", "nl_NL.UTF-8");
        let env = process_env();
        for kept in ["AUTOPILOT_API_TOKEN", "RUNTIME_ID", "PORT"] {
            assert!(!env.contains_key(kept), "{kept} reached the child");
        }
        assert_eq!(env.get("AWS_PROFILE").map(String::as_str), Some("dev"));
        assert_eq!(env.get("KUBECONFIG").map(String::as_str), Some("/home/me/.kube/config"));
        assert!(env.contains_key("PATH"));
        assert_eq!(env.get("LC_TIME").map(String::as_str), Some("nl_NL.UTF-8"));
    }

    #[test]
    fn names_compare_like_windows_does() {
        assert!(inherited("Path"));
        assert!(inherited("SystemRoot"));
        assert!(!inherited("autopilot_tool_token"), "a run adds its own tool access");
        assert!(!inherited("Runtime_Token"));
    }
}
