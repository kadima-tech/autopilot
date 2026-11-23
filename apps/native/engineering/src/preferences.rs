//! The Preferences window: every app-wide setting, in a window of its own.
//!
//! Opened from the app menu (Settings…, ⌘,) or File → Preferences…, the way
//! desktop applications do it. One window is reused: opening it again brings
//! the existing one forward. It hosts the view the layout places in
//! Preferences, which the main window keeps up to date.

use autopilot_shared::window_capture::CaptureFlags;
use autopilot_ui::harness;
use autopilot_ui::theme::{color, theme};
use gpui::{
    div, point, prelude::*, px, size, AnyView, App, Bounds, Context, Render, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions,
};

pub struct PreferencesWindow {
    screen: AnyView,
}

impl Render for PreferencesWindow {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(color(base.bg))
            .text_color(color(base.text))
            // Room for the traffic lights over the transparent titlebar.
            .pt(px(30.))
            .child(self.screen.clone())
    }
}

/// Bring the open Preferences window forward, or open one on `screen`.
/// `capture` is the development harness's screenshot of the new window,
/// taken at `size` when the harness asks for one.
pub fn open(
    existing: Option<WindowHandle<PreferencesWindow>>,
    screen: AnyView,
    capture: Option<CaptureFlags>,
    size_override: Option<(f32, f32)>,
    cx: &mut App,
) -> Option<WindowHandle<PreferencesWindow>> {
    if let Some(handle) = existing {
        if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
            return Some(handle);
        }
    }
    let (width, height) = size_override.unwrap_or((980., 720.));
    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Settings".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px(14.))),
        }),
        window_min_size: Some(size(px(760.), px(520.))),
        app_id: Some("tech.kadima.autopilot.native".to_owned()),
        ..Default::default()
    };
    let options = match &capture {
        Some(flags) => harness::window_options(flags, options),
        None => options,
    };
    cx.open_window(
        options,
        |window, cx| {
            cx.new(|cx| {
                if let Some(request) = capture.and_then(|flags| flags.request()) {
                    harness::capture_after(request, window, cx);
                }
                PreferencesWindow { screen }
            })
        },
    )
    .inspect_err(|error| eprintln!("[native] could not open Preferences: {error}"))
    .ok()
}
