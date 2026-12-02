//! A finished ticket's kept virtual desktop, streamed into the workstream's
//! Try tab: where it stands, how a pointer position on the picture maps to a
//! pixel of the desktop, and the input events the keyboard and mouse send it.
//!
//! The control plane relays everything (`/api/workstreams/:id/desktop…`); the
//! desktop's own address and password never reach this app. The rules for
//! which projects have one are `autopilot_contracts::virtual_desktop`.

use crate::terminal::KeyPress;
use crate::projects::virtual_desktop;
use autopilot_contracts::virtual_desktop::DesktopKind;
use serde::Deserialize;
use serde_json::{json, Map, Value};

pub const TITLE: &str = "Try it";

/// How often the screen is read while the desktop is open.
pub const FRAME_INTERVAL_MS: u64 = 120;

/// Where the workstream's kept desktop stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeptState {
    /// Not read yet.
    #[default]
    #[serde(skip)]
    Unknown,
    /// Nothing is kept for this workstream.
    None,
    /// Kept and ready to open.
    Suspended,
    /// Waking up.
    Starting,
    /// Open, its screen streams.
    Running,
    /// Its computer is offline or too old.
    Unavailable,
}

/// The control plane's answer for `GET /api/workstreams/:id/desktop`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct KeptView {
    #[serde(default)]
    pub state: KeptState,
    #[serde(default)]
    pub detail: String,
}

impl KeptState {
    /// The line above the picture, or what the empty state says.
    pub fn headline(self) -> &'static str {
        match self {
            KeptState::Unknown => "Looking for this ticket's desktop…",
            KeptState::None => "No desktop is kept for this ticket",
            KeptState::Suspended => "The desktop is suspended and ready",
            KeptState::Starting => "Starting the desktop…",
            KeptState::Running => "Live desktop",
            KeptState::Unavailable => "The desktop cannot be reached",
        }
    }

    /// Whether the open button is offered.
    pub fn can_open(self) -> bool {
        self == KeptState::Suspended
    }
}

/// What the empty state tells the user to do next.
pub fn empty_hint(state: KeptState) -> &'static str {
    match state {
        KeptState::None => {
            "When a run of this ticket ends, its desktop is suspended and kept here so you can try what it built. \
             It is deleted when the ticket is merged, archived or discarded."
        }
        KeptState::Suspended => "Open it to try what the ticket built, with your mouse and keyboard.",
        KeptState::Starting => "Waking the virtual machine. This takes a few seconds.",
        KeptState::Unavailable => "The computer that ran this ticket is offline or has no virtual desktop. Bring it online and try again.",
        KeptState::Running | KeptState::Unknown => "",
    }
}

/// Whether the project's runs keep a desktop this tab can open: a Linux
/// virtual desktop (the container and micro VM kinds) that the project turned on.
pub fn offered(configuration: &Map<String, Value>) -> bool {
    virtual_desktop::enabled(configuration) && virtual_desktop::kind(configuration) != DesktopKind::MacOs
}

pub fn state_path(workstream_id: &str) -> String {
    format!("/api/workstreams/{workstream_id}/desktop")
}

pub fn resume_path(workstream_id: &str) -> String {
    format!("{}/resume", state_path(workstream_id))
}

pub fn suspend_path(workstream_id: &str) -> String {
    format!("{}/suspend", state_path(workstream_id))
}

pub fn frame_path(workstream_id: &str) -> String {
    format!("{}/frame", state_path(workstream_id))
}

pub fn input_path(workstream_id: &str) -> String {
    format!("{}/input", state_path(workstream_id))
}

/// Where a picture of `frame` pixels sits when scaled to fit `area` (both in
/// the same units): its left, top, width and height.
pub fn fit(frame: (u32, u32), area: (f32, f32)) -> (f32, f32, f32, f32) {
    let (fw, fh) = (frame.0.max(1) as f32, frame.1.max(1) as f32);
    let scale = (area.0 / fw).min(area.1 / fh).max(0.0);
    let (w, h) = (fw * scale, fh * scale);
    ((area.0 - w) / 2.0, (area.1 - h) / 2.0, w, h)
}

/// The desktop pixel under `point` (in the area's own coordinates), nearest
/// edge pixel when the point is on the margin around the picture.
pub fn desktop_point(point: (f32, f32), frame: (u32, u32), area: (f32, f32)) -> (u32, u32) {
    let (left, top, w, h) = fit(frame, area);
    let unit = |offset: f32, extent: f32, pixels: u32| {
        if extent <= 0.0 {
            0
        } else {
            ((offset / extent).clamp(0.0, 1.0) * pixels as f32).min(pixels.saturating_sub(1) as f32) as u32
        }
    };
    (unit(point.0 - left, w, frame.0), unit(point.1 - top, h, frame.1))
}

/// The mouse buttons the desktop's pointer takes: 1 left, 2 middle, 4 right.
pub fn buttons(left: bool, middle: bool, right: bool) -> u8 {
    u8::from(left) | (u8::from(middle) << 1) | (u8::from(right) << 2)
}

pub fn pointer_event(point: (u32, u32), buttons: u8) -> Value {
    json!({ "type": "pointer", "x": point.0, "y": point.1, "buttons": buttons })
}

/// A wheel turn at `point`: negative `lines` scroll up.
pub fn scroll_event(point: (u32, u32), lines: i32) -> Value {
    json!({ "type": "scroll", "x": point.0, "y": point.1, "lines": lines })
}

/// The input a key press sends: the characters it types, or a named key or
/// chord (`return`, `ctrl+a`). Command (macOS) shortcuts are the app's own.
pub fn key_event(press: &KeyPress<'_>) -> Option<Value> {
    if press.platform {
        return None;
    }
    let typed = press.text.filter(|text| !text.is_empty() && !text.chars().any(char::is_control));
    if let (Some(text), false, false) = (typed, press.control, press.alt) {
        return Some(json!({ "type": "text", "text": text }));
    }
    let named = match press.key {
        "enter" | "tab" | "escape" | "backspace" | "delete" | "up" | "down" | "left" | "right" | "home" | "end"
        | "pageup" | "pagedown" | "space" => true,
        key if key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=12).contains(&n)) => true,
        key => key.chars().count() == 1,
    };
    if !named {
        return None;
    }
    let mut spec = String::new();
    for (held, name) in [(press.control, "ctrl"), (press.alt, "alt"), (press.shift && press.key.chars().count() > 1, "shift")] {
        if held {
            spec.push_str(name);
            spec.push('+');
        }
    }
    spec.push_str(press.key);
    Some(json!({ "type": "key", "key": spec }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press<'a>(key: &'a str, text: Option<&'a str>) -> KeyPress<'a> {
        KeyPress { key, text, ..Default::default() }
    }

    #[test]
    fn reads_the_control_plane_state() {
        let view: KeptView = serde_json::from_value(json!({ "state": "suspended", "detail": "ready" })).unwrap();
        assert_eq!(view.state, KeptState::Suspended);
        assert!(view.state.can_open());
        let gone: KeptView = serde_json::from_value(json!({ "state": "unavailable" })).unwrap();
        assert_eq!((gone.state, gone.detail.as_str()), (KeptState::Unavailable, ""));
        assert!(!KeptState::Running.can_open());
    }

    #[test]
    fn only_a_project_with_a_linux_desktop_offers_the_tab() {
        let config = |value: Value| value.as_object().cloned().unwrap_or_default();
        assert!(!offered(&config(json!({}))));
        assert!(offered(&config(json!({ "virtualDesktop": { "enabled": true } }))));
        assert!(offered(&config(json!({ "virtualDesktop": { "enabled": true, "kind": "microvm" } }))));
        assert!(!offered(&config(json!({ "virtualDesktop": { "enabled": true, "kind": "macos" } }))));
        assert!(!offered(&config(json!({ "virtualDesktop": { "enabled": false, "kind": "microvm" } }))));
    }

    #[test]
    fn fits_the_picture_in_the_area_and_maps_the_pointer_back() {
        // A 1440×900 desktop in a 720×720 area: half size, centred vertically.
        let (left, top, w, h) = fit((1440, 900), (720.0, 720.0));
        assert_eq!((left, top, w, h), (0.0, 135.0, 720.0, 450.0));
        assert_eq!(desktop_point((360.0, 360.0), (1440, 900), (720.0, 720.0)), (720, 450));
        assert_eq!(desktop_point((0.0, 135.0), (1440, 900), (720.0, 720.0)), (0, 0));
        // On the margin the nearest edge pixel; never outside the screen.
        assert_eq!(desktop_point((900.0, 10.0), (1440, 900), (720.0, 720.0)), (1439, 0));
        assert_eq!(desktop_point((5.0, 719.0), (1440, 900), (720.0, 720.0)), (10, 899));
    }

    #[test]
    fn combines_mouse_buttons_like_the_desktop_expects() {
        assert_eq!(buttons(true, false, false), 1);
        assert_eq!(buttons(false, true, true), 6);
        assert_eq!(pointer_event((3, 4), 1), json!({ "type": "pointer", "x": 3, "y": 4, "buttons": 1 }));
        assert_eq!(scroll_event((1, 2), -3)["lines"], -3);
    }

    #[test]
    fn typed_characters_are_text_and_everything_else_a_key() {
        assert_eq!(key_event(&press("a", Some("a"))), Some(json!({ "type": "text", "text": "a" })));
        assert_eq!(key_event(&press("a", Some("A"))), Some(json!({ "type": "text", "text": "A" })));
        assert_eq!(key_event(&press("enter", None)), Some(json!({ "type": "key", "key": "enter" })));
        assert_eq!(key_event(&press("space", Some(" "))), Some(json!({ "type": "text", "text": " " })));
        let ctrl = KeyPress { key: "a", text: Some("a"), control: true, ..Default::default() };
        assert_eq!(key_event(&ctrl), Some(json!({ "type": "key", "key": "ctrl+a" })));
        let shift_tab = KeyPress { key: "tab", shift: true, ..Default::default() };
        assert_eq!(key_event(&shift_tab), Some(json!({ "type": "key", "key": "shift+tab" })));
        let f5 = press("f5", None);
        assert_eq!(key_event(&f5), Some(json!({ "type": "key", "key": "f5" })));
        // The app's own shortcuts and keys nothing names are not sent.
        let command = KeyPress { key: "v", text: Some("v"), platform: true, ..Default::default() };
        assert_eq!(key_event(&command), None);
        assert_eq!(key_event(&press("shift", None)), None);
    }
}
