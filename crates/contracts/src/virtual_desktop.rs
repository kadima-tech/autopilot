use serde_json::Value;

use crate::made_devices::Driver;

pub const VIRTUAL_DESKTOP_CONFIG_KEY: &str = "virtualDesktop";

pub const VIRTUAL_DESKTOP_MACOS_IMAGE: &str = "ghcr.io/cirruslabs/macos-sequoia-vanilla:latest";

pub const VIRTUAL_DESKTOP_LINUX_IMAGE: &str = "autopilot-desktop-linux";

/// How many macOS guests one Mac may run at once (Apple's licence; Virtualization.framework refuses a third).
pub const MACOS_GUEST_LIMIT: usize = 2;

pub const VIRTUAL_DESKTOP_KINDS: &[&str] = &["container", "microvm", "macos"];

pub const VIRTUAL_DESKTOP_DEFAULT_KIND: &str = "container";

pub const VIRTUAL_DESKTOP_OPS: &[&str] = &["start", "status", "screenshot", "click", "type", "key", "exec", "open", "stop"];

pub const VIRTUAL_DESKTOP_VIEWER_OPS: &[&str] = &["state", "resume", "frame", "input", "suspend", "release"];

pub const MAX_KEPT_DESKTOPS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesktopKind {
    Container,
    MicroVm,
    MacOs,
}

impl DesktopKind {
    pub const ALL: [DesktopKind; 3] = [DesktopKind::Container, DesktopKind::MicroVm, DesktopKind::MacOs];

    pub fn as_str(self) -> &'static str {
        match self {
            DesktopKind::Container => "container",
            DesktopKind::MicroVm => "microvm",
            DesktopKind::MacOs => "macos",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The host driver that starts it.
    pub fn driver(self) -> Driver {
        match self {
            DesktopKind::Container => Driver::Docker,
            DesktopKind::MicroVm => Driver::AppleContainer,
            DesktopKind::MacOs => Driver::Tart,
        }
    }

    pub fn is_linux(self) -> bool {
        self != DesktopKind::MacOs
    }

    pub fn default_image(self) -> &'static str {
        if self.is_linux() {
            VIRTUAL_DESKTOP_LINUX_IMAGE
        } else {
            VIRTUAL_DESKTOP_MACOS_IMAGE
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDesktopSetting {
    pub enabled: bool,
    pub kind: DesktopKind,
    pub image: String,
}

pub fn project_virtual_desktop(configuration: &Value) -> VirtualDesktopSetting {
    let entry = configuration.get(VIRTUAL_DESKTOP_CONFIG_KEY).filter(|entry| entry.is_object());
    let enabled = entry.and_then(|entry| entry.get("enabled")).and_then(Value::as_bool) == Some(true);
    let kind = entry
        .and_then(|entry| entry.get("kind"))
        .and_then(Value::as_str)
        .and_then(DesktopKind::parse)
        .unwrap_or_else(|| DesktopKind::parse(VIRTUAL_DESKTOP_DEFAULT_KIND).expect("a known kind"));
    let image_key = if kind.is_linux() { "linuxImage" } else { "image" };
    let image = entry
        .and_then(|entry| entry.get(image_key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|image| !image.is_empty())
        .unwrap_or(kind.default_image())
        .to_owned();
    VirtualDesktopSetting { enabled, kind, image }
}

pub fn is_virtual_desktop_op(value: &str) -> bool {
    VIRTUAL_DESKTOP_OPS.contains(&value)
}

pub fn is_viewer_op(value: &str) -> bool {
    VIRTUAL_DESKTOP_VIEWER_OPS.contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn off_unless_the_project_turned_it_on() {
        let off = VirtualDesktopSetting { enabled: false, kind: DesktopKind::Container, image: VIRTUAL_DESKTOP_LINUX_IMAGE.into() };
        assert_eq!(project_virtual_desktop(&Value::Null), off);
        assert_eq!(project_virtual_desktop(&json!({})), off);
        assert!(!project_virtual_desktop(&json!({ "virtualDesktop": { "enabled": "yes" } })).enabled);
        assert!(!project_virtual_desktop(&json!({ "virtualDesktop": true })).enabled);
        assert!(project_virtual_desktop(&json!({ "virtualDesktop": { "enabled": true } })).enabled);
    }

    #[test]
    fn the_lightest_kind_unless_the_project_picks_another() {
        assert_eq!(project_virtual_desktop(&json!({ "virtualDesktop": { "enabled": true } })).kind, DesktopKind::Container);
        assert_eq!(project_virtual_desktop(&json!({ "virtualDesktop": { "kind": "microvm" } })).kind, DesktopKind::MicroVm);
        let mac = project_virtual_desktop(&json!({ "virtualDesktop": { "kind": "macos" } }));
        assert_eq!((mac.kind, mac.image.as_str()), (DesktopKind::MacOs, VIRTUAL_DESKTOP_MACOS_IMAGE));
        assert_eq!(project_virtual_desktop(&json!({ "virtualDesktop": { "kind": "vmware" } })).kind, DesktopKind::Container);
        assert_eq!(VIRTUAL_DESKTOP_KINDS, DesktopKind::ALL.map(DesktopKind::as_str));
    }

    #[test]
    fn each_family_reads_its_own_image() {
        let config = json!({ "virtualDesktop": { "enabled": true, "kind": "macos", "image": "  my/mac:1 ", "linuxImage": "my/linux:2" } });
        assert_eq!(project_virtual_desktop(&config).image, "my/mac:1");
        let linux = json!({ "virtualDesktop": { "kind": "microvm", "image": "my/mac:1", "linuxImage": "my/linux:2" } });
        assert_eq!(project_virtual_desktop(&linux).image, "my/linux:2");
        let blank = project_virtual_desktop(&json!({ "virtualDesktop": { "kind": "container", "image": "my/mac:1", "linuxImage": " " } }));
        assert_eq!(blank.image, VIRTUAL_DESKTOP_LINUX_IMAGE);
    }

    #[test]
    fn operations_are_closed() {
        assert!(is_virtual_desktop_op("screenshot"));
        assert!(!is_virtual_desktop_op("format-disk"));
        assert!(is_viewer_op("frame") && !is_viewer_op("exec"));
        assert!(!is_virtual_desktop_op("frame"));
    }
}
