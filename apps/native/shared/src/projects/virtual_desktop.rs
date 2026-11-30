//! The project's virtual desktop setting on the General page: whether its
//! engineering runs launch and test apps in a throwaway sandbox instead of
//! the user's own screen, and which kind of sandbox. Off by default; the rule
//! that reads it is `autopilot_contracts::virtual_desktop`.

use autopilot_contracts::virtual_desktop::{project_virtual_desktop, DesktopKind, MACOS_GUEST_LIMIT, VIRTUAL_DESKTOP_CONFIG_KEY};
use serde_json::{json, Map, Value};

pub const TITLE: &str = "Virtual desktop";

pub const TOGGLE_LABEL: &str = "Run and test apps in a virtual desktop";

/// What the setting does, under the panel's title.
pub const EXPLAIN: &str = "When this is on, agents launch, see and click through the app they are testing \
    inside a throwaway sandbox on the computer the run is on, instead of taking over your screen. \
    The sandbox is deleted when the run ends. When it is off, runs work as before.";

/// The label above the kind picker.
pub const KIND_LABEL: &str = "Sandbox";

/// The kinds in the order the picker shows them: lightest first.
pub const KINDS: [DesktopKind; 3] = DesktopKind::ALL;

/// A kind's short name in the picker.
pub fn kind_name(kind: DesktopKind) -> &'static str {
    match kind {
        DesktopKind::Container => "Linux container",
        DesktopKind::MicroVm => "Linux micro VM",
        DesktopKind::MacOs => "macOS VM",
    }
}

/// What the chosen kind is good for, what it needs, and its limit, so a run
/// that cannot start one says why instead of surprising the user.
pub fn kind_detail(kind: DesktopKind) -> String {
    match kind {
        DesktopKind::Container => "Lightest: a Linux desktop in a Docker container, up in seconds. Good for web, Electron, \
            cross-platform and Linux apps. Shares the container engine's kernel. Needs Docker (Docker Desktop, OrbStack or Colima); \
            the first run builds the desktop image (about 1 GB). No fixed limit on how many run at once."
            .to_owned(),
        DesktopKind::MicroVm => "The same Linux desktop in its own lightweight virtual machine, one kernel per run. Stronger \
            isolation for a little more start-up time. Needs Apple's container tool (macOS 26 on Apple Silicon, \
            `container system start` once). No fixed limit on how many run at once."
            .to_owned(),
        DesktopKind::MacOs => format!(
            "A full macOS virtual machine, for macOS apps such as Autopilot's own. Heaviest. Needs an Apple Silicon Mac with \
             Tart installed (brew install cirruslabs/cli/tart); the first run downloads the macOS guest image (about 25 GB). \
             A Mac runs at most {MACOS_GUEST_LIMIT} macOS virtual machines at once; a run that finds none free says so \
             and does not fall back to your screen."
        ),
    }
}

/// Whether the project turned the virtual desktop on.
pub fn enabled(configuration: &Map<String, Value>) -> bool {
    project_virtual_desktop(&Value::Object(configuration.clone())).enabled
}

/// The kind of desktop the project's runs get.
pub fn kind(configuration: &Map<String, Value>) -> DesktopKind {
    project_virtual_desktop(&Value::Object(configuration.clone())).kind
}

/// The configuration with one field of the virtual desktop entry set and
/// everything else kept, including images the project named.
fn with_field(configuration: &Map<String, Value>, field: &str, value: Value) -> Map<String, Value> {
    let mut next = configuration.clone();
    let mut entry = next.get(VIRTUAL_DESKTOP_CONFIG_KEY).and_then(Value::as_object).cloned().unwrap_or_default();
    entry.insert(field.into(), value);
    next.insert(VIRTUAL_DESKTOP_CONFIG_KEY.into(), Value::Object(entry));
    next
}

/// The configuration with the virtual desktop switched on or off.
pub fn with_virtual_desktop(configuration: &Map<String, Value>, on: bool) -> Map<String, Value> {
    with_field(configuration, "enabled", json!(on))
}

/// The configuration with the kind of desktop changed.
pub fn with_kind(configuration: &Map<String, Value>, kind: DesktopKind) -> Map<String, Value> {
    with_field(configuration, "kind", json!(kind.as_str()))
}

/// What a save changed, for the note after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    Switched(bool),
    Kind(DesktopKind),
}

/// The note after a save.
pub fn saved_note(saved: Saved) -> String {
    match saved {
        Saved::Switched(true) => "Turned on. Runs that start from now on can test apps in a virtual desktop.".to_owned(),
        Saved::Switched(false) => "Turned off. New runs test as before; a desktop already running ends with its run.".to_owned(),
        Saved::Kind(kind) => format!("Runs now start a {} desktop; a desktop already running keeps its kind until its run ends.", kind_name(kind)),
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
    fn picks_a_kind_and_keeps_the_rest() {
        let configuration = json!({ "virtualDesktop": { "enabled": true, "image": "my/guest:1" } });
        let configuration = configuration.as_object().unwrap();
        assert_eq!(kind(configuration), DesktopKind::Container, "the lightest unless picked");
        let next = with_kind(configuration, DesktopKind::MacOs);
        assert_eq!(kind(&next), DesktopKind::MacOs);
        assert_eq!(next["virtualDesktop"], json!({ "enabled": true, "image": "my/guest:1", "kind": "macos" }));
    }

    #[test]
    fn each_kind_says_what_it_needs_and_its_limit() {
        assert!(kind_detail(DesktopKind::MacOs).contains("at most 2 macOS virtual machines"));
        assert!(kind_detail(DesktopKind::Container).contains("Needs Docker"));
        assert!(kind_detail(DesktopKind::MicroVm).contains("Apple's container"));
        assert!(saved_note(Saved::Kind(DesktopKind::MicroVm)).contains("Linux micro VM"));
    }
}
