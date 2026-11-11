//! What a control plane on another machine needs from the shell: the operator
//! token, and IPC access for the workbench it serves.
//!
//! `capabilities/default.json` grants the bridge commands to loopback origins
//! only. A remote workbench (`AUTOPILOT_REMOTE_URL`) gets the same permissions
//! at runtime, scoped to exactly its origin.

use tauri::ipc::CapabilityBuilder;
use tauri::{AppHandle, Manager, Url};

pub const API_TOKEN_ENV: &str = autopilot_shared::api::API_TOKEN_ENV;

/// Must match `capabilities/default.json`; a test keeps them in step.
pub const BRIDGE_PERMISSIONS: [&str; 7] = [
    "core:default",
    "allow-renderer-ready",
    "allow-open-external",
    "allow-capture-webview",
    "allow-capture-screenshot",
    "allow-surface-config",
    "allow-navigate-surface",
];

/// `AUTOPILOT_API_TOKEN`, or the contents of `AUTOPILOT_API_TOKEN_FILE`.
pub fn api_token() -> Option<String> {
    read_token(
        |name| std::env::var(name).ok(),
        |path| std::fs::read_to_string(path).ok(),
    )
}

fn read_token(
    env: impl Fn(&str) -> Option<String>,
    file: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let from_file = env(&format!("{API_TOKEN_ENV}_FILE"))
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty())
        .and_then(|path| file(&path));
    from_file
        .or_else(|| env(API_TOKEN_ENV))
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty())
}

/// The `remote.urls` of `capabilities/default.json`.
fn covered_statically(url: &Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
}

/// The origin to grant, or None when the static capability already covers it
/// or the URL is not a web origin.
pub fn remote_origin(workbench: &str) -> Option<String> {
    let url = Url::parse(workbench).ok()?;
    if !matches!(url.scheme(), "http" | "https") || covered_statically(&url) {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    (origin != "null").then_some(origin)
}

pub fn grant_bridge(app: &AppHandle, workbench: &str) {
    let Some(origin) = remote_origin(workbench) else {
        return;
    };
    let capability = BRIDGE_PERMISSIONS.iter().fold(
        CapabilityBuilder::new("remote-workbench")
            .remote(origin.clone())
            .window("main"),
        |capability, permission| capability.permission(*permission),
    );
    match app.add_capability(capability) {
        Ok(()) => eprintln!("[tauri] granted the desktop bridge to {origin}"),
        Err(error) => eprintln!("[tauri] could not grant the desktop bridge to {origin}: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_http_is_left_to_the_static_capability() {
        assert_eq!(remote_origin("http://127.0.0.1:5180"), None);
        assert_eq!(remote_origin("http://localhost:3001/"), None);
        assert_eq!(
            remote_origin("http://[::1]:3001"),
            Some("http://[::1]:3001".to_owned())
        );
    }

    #[test]
    fn a_remote_origin_is_granted_exactly() {
        assert_eq!(
            remote_origin("https://autopilot.example/some/path?q=1"),
            Some("https://autopilot.example".to_owned())
        );
        assert_eq!(
            remote_origin("http://192.168.2.10:3095"),
            Some("http://192.168.2.10:3095".to_owned())
        );
        assert_eq!(
            remote_origin("https://127.0.0.1:8443"),
            Some("https://127.0.0.1:8443".to_owned())
        );
        assert_eq!(remote_origin("file:///tmp/x"), None);
        assert_eq!(remote_origin("not a url"), None);
    }

    #[test]
    fn the_runtime_grant_matches_the_static_capability() {
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).expect("json");
        let declared: Vec<&str> = file["permissions"]
            .as_array()
            .expect("permissions")
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert_eq!(declared, BRIDGE_PERMISSIONS);
    }

    #[test]
    fn the_token_file_wins_and_blank_values_are_ignored() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            }
        };
        let file = |path: &str| (path == "/run/secret").then(|| "from-file\n".to_owned());
        assert_eq!(
            read_token(
                env(&[
                    ("AUTOPILOT_API_TOKEN", "from-env"),
                    ("AUTOPILOT_API_TOKEN_FILE", "/run/secret")
                ]),
                file
            ),
            Some("from-file".to_owned())
        );
        assert_eq!(
            read_token(env(&[("AUTOPILOT_API_TOKEN", " from-env ")]), file),
            Some("from-env".to_owned())
        );
        assert_eq!(
            read_token(env(&[("AUTOPILOT_API_TOKEN", "  ")]), file),
            None
        );
    }
}
