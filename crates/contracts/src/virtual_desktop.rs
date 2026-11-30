//! A run's virtual desktop (`virtual-desktop.ts`): a throwaway virtual
//! machine on the run's computer where the agent drives the app under test
//! instead of the user's own screen. Opt-in per project, off by default.

use serde_json::Value;

/// The project configuration key that turns the virtual desktop on.
pub const VIRTUAL_DESKTOP_CONFIG_KEY: &str = "virtualDesktop";

/// The guest a desktop starts from when the project names none.
pub const VIRTUAL_DESKTOP_DEFAULT_IMAGE: &str = "ghcr.io/cirruslabs/macos-sequoia-vanilla:latest";

/// How many macOS guests one Mac may run at once (Apple's licence; Virtualization.framework refuses a third).
pub const MACOS_GUEST_LIMIT: usize = 2;

/// What `autopilot desktop` can do, as the `op` of a `desktop.exec` request.
pub const VIRTUAL_DESKTOP_OPS: &[&str] = &["start", "status", "screenshot", "click", "type", "key", "exec", "open", "stop"];

/// A project's virtual desktop setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDesktopSetting {
    pub enabled: bool,
    /// The guest image; the default image when the project names none.
    pub image: String,
}

/// The virtual desktop setting in a project's configuration: off unless the project turned it on.
pub fn project_virtual_desktop(configuration: &Value) -> VirtualDesktopSetting {
    let entry = configuration.get(VIRTUAL_DESKTOP_CONFIG_KEY).filter(|entry| entry.is_object());
    let enabled = entry.and_then(|entry| entry.get("enabled")).and_then(Value::as_bool) == Some(true);
    let image = entry
        .and_then(|entry| entry.get("image"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|image| !image.is_empty())
        .unwrap_or(VIRTUAL_DESKTOP_DEFAULT_IMAGE)
        .to_owned();
    VirtualDesktopSetting { enabled, image }
}

/// Whether a string names a desktop operation.
pub fn is_virtual_desktop_op(value: &str) -> bool {
    VIRTUAL_DESKTOP_OPS.contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn off_unless_the_project_turned_it_on() {
        let off = VirtualDesktopSetting { enabled: false, image: VIRTUAL_DESKTOP_DEFAULT_IMAGE.into() };
        assert_eq!(project_virtual_desktop(&Value::Null), off);
        assert_eq!(project_virtual_desktop(&json!({})), off);
        assert!(!project_virtual_desktop(&json!({ "virtualDesktop": { "enabled": "yes" } })).enabled);
        assert!(!project_virtual_desktop(&json!({ "virtualDesktop": true })).enabled);
        assert!(project_virtual_desktop(&json!({ "virtualDesktop": { "enabled": true } })).enabled);
    }

    #[test]
    fn a_project_may_name_its_own_image() {
        let named = project_virtual_desktop(&json!({ "virtualDesktop": { "enabled": true, "image": "  my/image:1 " } }));
        assert_eq!(named.image, "my/image:1");
        let blank = project_virtual_desktop(&json!({ "virtualDesktop": { "enabled": true, "image": " " } }));
        assert_eq!(blank.image, VIRTUAL_DESKTOP_DEFAULT_IMAGE);
    }

    #[test]
    fn operations_are_closed() {
        assert!(is_virtual_desktop_op("screenshot"));
        assert!(!is_virtual_desktop_op("format-disk"));
    }
}
