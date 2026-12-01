//! Motion: the one place that decides whether and how fast things animate.
//!
//! Animations are short fades that start when an element first appears. They
//! change opacity only, so layout never moves under the pointer, and they are
//! drawn over live elements, so they never block a click or a key. When the
//! system asks for reduced motion nothing animates at all.

use gpui::{Animation, AnimationExt, ElementId, IntoElement, Styled};
use std::time::Duration;

/// How long an element takes to fade in.
pub const ENTER: Duration = Duration::from_millis(160);

/// Whether the person asked the system for reduced motion (macOS: System
/// Settings > Accessibility > Display > Reduce motion). `AUTOPILOT_REDUCE_MOTION`
/// set to `1` or `0` overrides the system, for tests and screenshots.
pub fn reduced_motion() -> bool {
    match std::env::var("AUTOPILOT_REDUCE_MOTION").as_deref() {
        Ok("1") => return true,
        Ok("0") => return false,
        _ => {}
    }
    system_reduced_motion()
}

#[cfg(target_os = "macos")]
fn system_reduced_motion() -> bool {
    use objc2_app_kit::NSWorkspace;
    NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(not(target_os = "macos"))]
fn system_reduced_motion() -> bool {
    false
}

/// `element` fading in from transparent when it first appears under `id`.
/// The same element keeps its final state on later frames; one that is not
/// drawn for a frame fades in again when it returns. Plain `element` under
/// reduced motion.
pub fn fade_in<E>(element: E, id: impl Into<ElementId>) -> gpui::AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if reduced_motion() {
        return element.into_any_element();
    }
    element
        .with_animation(
            id,
            Animation::new(ENTER).with_easing(gpui::ease_out_quint()),
            |el, delta| el.opacity(delta),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_overrides_the_system_setting() {
        std::env::set_var("AUTOPILOT_REDUCE_MOTION", "1");
        assert!(reduced_motion());
        std::env::set_var("AUTOPILOT_REDUCE_MOTION", "0");
        assert!(!reduced_motion());
        std::env::remove_var("AUTOPILOT_REDUCE_MOTION");
    }

    #[test]
    fn a_fade_is_fast() {
        assert!(ENTER <= Duration::from_millis(200));
    }
}
