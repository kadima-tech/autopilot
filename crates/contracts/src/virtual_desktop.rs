//! A run's virtual desktop (`virtual-desktop.ts`): a throwaway sandbox on the
//! run's computer where the agent drives the app under test instead of the
//! user's own screen. Opt-in per project, off by default.
//!
//! Three kinds, lightest first: a Linux container (shared kernel), a Linux
//! microVM (its own kernel, one per run) and a full macOS virtual machine
//! (for macOS apps; Apple allows two per Mac). Both Linux kinds boot the same
//! desktop image; only the runtime differs.

use serde_json::Value;

/// The project configuration key that turns the virtual desktop on.
pub const VIRTUAL_DESKTOP_CONFIG_KEY: &str = "virtualDesktop";

/// The macOS guest a `macos` desktop starts from when the project names none.
pub const VIRTUAL_DESKTOP_MACOS_IMAGE: &str = "ghcr.io/cirruslabs/macos-sequoia-vanilla:latest";

/// The Linux desktop image both Linux kinds boot when the project names none:
/// the worker builds it on the computer from its own recipe.
pub const VIRTUAL_DESKTOP_LINUX_IMAGE: &str = "autopilot-desktop-linux";

/// How many macOS guests one Mac may run at once (Apple's licence; Virtualization.framework refuses a third).
pub const MACOS_GUEST_LIMIT: usize = 2;

/// The kinds of virtual desktop, lightest first.
pub const VIRTUAL_DESKTOP_KINDS: &[&str] = &["container", "microvm", "macos"];

/// The kind a project gets when it names none: the lightest.
pub const VIRTUAL_DESKTOP_DEFAULT_KIND: &str = "container";

/// What `autopilot desktop` can do, as the `op` of a `desktop.exec` request.
pub const VIRTUAL_DESKTOP_OPS: &[&str] = &["start", "status", "screenshot", "click", "type", "key", "exec", "open", "stop"];

/// What the user's viewer can do with a workstream's kept desktop, as the `op`
/// of a `desktop.exec` request: read its state, resume it, show its screen,
/// send input, suspend it, and delete it. The agent's tool never takes these.
pub const VIRTUAL_DESKTOP_VIEWER_OPS: &[&str] = &["state", "resume", "frame", "input", "suspend", "release"];

/// How many suspended desktops one computer keeps at once; the oldest is deleted for a new one.
pub const MAX_KEPT_DESKTOPS: usize = 3;

/// One kind of virtual desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesktopKind {
    /// A Linux desktop in a container (Docker): the lightest; shares the container engine's kernel.
    Container,
    /// The same Linux desktop in its own lightweight virtual machine (Apple's `container`), one per run.
    MicroVm,
    /// A full macOS virtual machine (Tart): for macOS apps; at most two per Mac.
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

    /// A kind by name; `None` for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// Whether the desktop runs Linux (both Linux kinds share one image and its handling).
    pub fn is_linux(self) -> bool {
        self != DesktopKind::MacOs
    }

    /// The image a desktop of this kind starts from when the project names none.
    pub fn default_image(self) -> &'static str {
        if self.is_linux() {
            VIRTUAL_DESKTOP_LINUX_IMAGE
        } else {
            VIRTUAL_DESKTOP_MACOS_IMAGE
        }
    }
}

/// A project's virtual desktop setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDesktopSetting {
    pub enabled: bool,
    pub kind: DesktopKind,
    /// The image the chosen kind boots: `image` for macOS, `linuxImage` for the Linux kinds, else the kind's default.
    pub image: String,
}

/// The virtual desktop setting in a project's configuration: off unless the project turned it on.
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

/// Whether a string names a desktop operation.
pub fn is_virtual_desktop_op(value: &str) -> bool {
    VIRTUAL_DESKTOP_OPS.contains(&value)
}

/// Whether a string names an operation of the user's viewer.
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
