//! The project's virtual desktop setting on the General page: whether its
//! engineering runs launch and test apps in a throwaway virtual machine
//! instead of the user's own screen. Off by default; the rule that reads it
//! is `autopilot_contracts::virtual_desktop`.

use autopilot_contracts::virtual_desktop::{project_virtual_desktop, MACOS_GUEST_LIMIT, VIRTUAL_DESKTOP_CONFIG_KEY};
use serde_json::{json, Map, Value};

pub const TITLE: &str = "Virtual desktop";

pub const TOGGLE_LABEL: &str = "Run and test apps in a virtual desktop";

/// What the setting does, under the panel's title.
pub const EXPLAIN: &str = "When this is on, agents launch, see and click through the app they are testing \
    (including macOS apps) inside a throwaway macOS virtual machine on the computer the run is on, \
    instead of taking over your screen. The virtual machine is deleted when the run ends. \
    When it is off, runs work as before.";

/// What a computer needs, so a run that cannot start one says why instead of surprising the user.
pub fn requirements() -> String {
    format!(
        "Needs an Apple Silicon Mac with Tart installed (brew install cirruslabs/cli/tart). The first run downloads \
         the macOS guest image (about 25 GB). A Mac runs at most {MACOS_GUEST_LIMIT} macOS virtual machines at once; \
         a run that finds none free says so and does not fall back to your screen."
    )
}

/// Whether the project turned the virtual desktop on.
pub fn enabled(configuration: &Map<String, Value>) -> bool {
    project_virtual_desktop(&Value::Object(configuration.clone())).enabled
}

/// The configuration with the virtual desktop switched on or off and
/// everything else kept, including a guest image the project named.
pub fn with_virtual_desktop(configuration: &Map<String, Value>, on: bool) -> Map<String, Value> {
    let mut next = configuration.clone();
    let mut entry = next.get(VIRTUAL_DESKTOP_CONFIG_KEY).and_then(Value::as_object).cloned().unwrap_or_default();
    entry.insert("enabled".into(), json!(on));
    next.insert(VIRTUAL_DESKTOP_CONFIG_KEY.into(), Value::Object(entry));
    next
}

/// The note after a save.
pub fn saved_note(on: bool) -> &'static str {
    if on {
        "Turned on. Runs that start from now on can test apps in a virtual desktop."
    } else {
        "Turned off. New runs test as before; a desktop already running ends with its run."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_until_turned_on() {
        assert!(!enabled(&Map::new()));
        let on = with_virtual_desktop(&Map::new(), true);
        assert!(enabled(&on));
        assert!(!enabled(&with_virtual_desktop(&on, false)));
    }

    #[test]
    fn switching_keeps_everything_else() {
        let configuration = json!({ "playbook": { "test": "pnpm test" }, "virtualDesktop": { "image": "my/guest:1" } });
        let next = with_virtual_desktop(configuration.as_object().unwrap(), true);
        assert_eq!(next["playbook"], json!({ "test": "pnpm test" }));
        assert_eq!(next["virtualDesktop"], json!({ "image": "my/guest:1", "enabled": true }));
    }

    #[test]
    fn names_the_guest_limit() {
        assert!(requirements().contains("at most 2 macOS virtual machines"));
    }
}
