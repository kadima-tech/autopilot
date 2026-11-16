//! Plugins whose client code this computer has agreed to build into its app.
//!
//! The control plane says which plugins are installed; a plugin's client half
//! is Rust code compiled into the app, so each computer decides for itself
//! whether to build it. The decision is a line in a file beside the app's
//! state, which the launcher (`scripts/plugins.mjs`) reads before it fetches
//! and builds anything.

use crate::layout::PluginSource;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

/// The exit code that asks the launcher to rebuild with the approved plugins
/// and start the app again.
pub const RELAUNCH_EXIT_CODE: i32 = 75;
/// Set by the launcher, so the app knows a relaunch will be acted on.
pub const LAUNCHER_ENV: &str = "AUTOPILOT_NATIVE_LAUNCHER";
/// How to start the app through the launcher.
pub const LAUNCH_COMMAND: &str = "pnpm native";

/// Names another folder for the app's own files, for a second setup on one computer.
pub const SUPPORT_DIR_ENV: &str = "AUTOPILOT_NATIVE_SUPPORT_DIR";

/// Where this computer keeps the app's own files.
pub fn support_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(SUPPORT_DIR_ENV).filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    Some(if cfg!(target_os = "macos") {
        home.join("Library/Application Support/tech.kadima.autopilot.native")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("autopilot-native")
    })
}

pub fn launched_by_script() -> bool {
    std::env::var_os(LAUNCHER_ENV).is_some()
}

/// What an approval is for: one plugin from one source at one revision, so a
/// plugin that moves to other code is asked about again. `None` for a source
/// there is nothing to fetch from.
pub fn approval_key(id: &str, source: &PluginSource) -> Option<String> {
    match source {
        PluginSource::Git { url, rev } => Some(format!("{id}|git|{url}|{rev}")),
        PluginSource::Path { path } => Some(format!("{id}|path|{path}")),
        PluginSource::Builtin | PluginSource::Other => None,
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Approvals {
    #[serde(default)]
    approved: Vec<String>,
}

fn file(dir: &Path) -> PathBuf {
    dir.join("plugins").join("approved.json")
}

fn read(dir: &Path) -> Approvals {
    std::fs::read(file(dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn approved(dir: &Path, key: &str) -> bool {
    read(dir).approved.iter().any(|entry| entry == key)
}

/// Record that this computer may build the plugin `key` names.
pub fn approve(dir: &Path, key: &str) -> io::Result<()> {
    let mut approvals = read(dir);
    if approvals.approved.iter().any(|entry| entry == key) {
        return Ok(());
    }
    approvals.approved.push(key.to_owned());
    let path = file(dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_vec_pretty(&approvals)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_approval_is_for_one_source_at_one_revision() {
        let git = |rev: &str| PluginSource::Git {
            url: "https://example.com/acme/kanban.git".to_owned(),
            rev: rev.to_owned(),
        };
        assert_eq!(
            approval_key("acme.kanban", &git("v1")).as_deref(),
            Some("acme.kanban|git|https://example.com/acme/kanban.git|v1")
        );
        assert_ne!(
            approval_key("acme.kanban", &git("v1")),
            approval_key("acme.kanban", &git("v2"))
        );
        let path = PluginSource::Path {
            path: "/src/kanban".to_owned(),
        };
        assert_eq!(
            approval_key("acme.kanban", &path).as_deref(),
            Some("acme.kanban|path|/src/kanban")
        );
        assert_eq!(
            approval_key("autopilot.planning", &PluginSource::Builtin),
            None
        );
    }

    #[test]
    fn approvals_are_kept_and_not_repeated() {
        let dir = std::env::temp_dir().join(format!("autopilot-approvals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!approved(&dir, "a|path|/x"));
        approve(&dir, "a|path|/x").expect("first approval");
        approve(&dir, "a|path|/x").expect("same approval again");
        approve(&dir, "b|path|/y").expect("second approval");
        assert!(approved(&dir, "a|path|/x"));
        assert!(approved(&dir, "b|path|/y"));
        assert!(!approved(&dir, "c|path|/z"));
        let stored: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file(&dir)).expect("file")).expect("json");
        assert_eq!(stored["approved"].as_array().map(Vec::len), Some(2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
