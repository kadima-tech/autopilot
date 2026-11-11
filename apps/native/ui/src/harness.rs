//! Development harness for native windows: PNG capture and synthetic input.
//!
//! Capture is the counterpart of the shell's WKWebView snapshot: macOS lets a
//! process read its own windows without the Screen Recording permission, so
//! runs can publish a screenshot of a native view (`--capture <path>`).
//! [`dispatch`] replays the shell's `test-input` messages through the same
//! hit-testing, focus and IME paths a user's input takes.

use autopilot_shared::surface::TestInput;
use gpui::{App, Context, Window};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Capture the window to `path` after `delay`, then quit if `exit`.
pub fn capture_after<V: 'static>(
    path: PathBuf,
    delay: Duration,
    exit: bool,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    cx.spawn_in(window, async move |_, cx| {
        cx.background_executor().timer(delay).await;
        let _ = cx.update(|window, cx| {
            report_capture(window, &path);
            if exit {
                cx.quit();
            }
        });
    })
    .detach();
}

/// Capture now and log the outcome on stderr.
pub fn report_capture(window: &Window, path: &Path) {
    match capture_window(window, path) {
        Ok(()) => eprintln!("[native] captured {}", path.display()),
        Err(error) => eprintln!("[native] capture failed: {error}"),
    }
}

/// Replay one `test-input` message. Keystrokes go through GPUI's dispatch
/// (after this update); clicks are real NSEvents sent from a later
/// main-thread task.
pub fn dispatch<V: 'static>(input: TestInput, window: &mut Window, cx: &mut Context<V>) {
    if let TestInput::Click { x, y } = input {
        match content_view(window) {
            Ok(view) => cx
                .spawn(async move |_, cx| {
                    let (x, y) = (x as f64, y as f64);
                    let outcome = mouse(view, x, y, MousePhase::Down);
                    cx.background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                    if let Err(error) = outcome.and_then(|()| mouse(view, x, y, MousePhase::Up)) {
                        eprintln!("[native] test click failed: {error}");
                    }
                })
                .detach(),
            Err(error) => eprintln!("[native] test click failed: {error}"),
        }
        return;
    }
    window.defer(cx, move |window, cx| type_keys(input, window, cx));
}

fn type_keys(input: TestInput, window: &mut Window, cx: &mut App) {
    match input {
        TestInput::Click { .. } => {}
        TestInput::Text { text } => {
            for ch in text.chars() {
                let key = if ch == ' ' {
                    "space".to_owned()
                } else {
                    ch.to_string()
                };
                if let Ok(mut keystroke) = gpui::Keystroke::parse(&key) {
                    keystroke.key_char = Some(ch.to_string());
                    window.dispatch_keystroke(keystroke, cx);
                }
            }
        }
        TestInput::Keys { keys } => {
            for key in keys.split_whitespace() {
                if let Ok(keystroke) = gpui::Keystroke::parse(key) {
                    window.dispatch_keystroke(keystroke, cx);
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub fn capture_window(window: &gpui::Window, path: &Path) -> Result<(), String> {
    use core_graphics::geometry::{CGPoint, CGRect, CGSize};
    use core_graphics::window::{
        create_image, kCGWindowImageBestResolution, kCGWindowImageBoundsIgnoreFraming,
        kCGWindowListOptionIncludingWindow,
    };
    use objc::runtime::Object;
    use objc::{msg_send, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| format!("no window handle: {error}"))?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return Err("not an AppKit window".to_owned());
    };
    let view = appkit.ns_view.as_ptr() as *mut Object;
    let window_number: isize = unsafe {
        let ns_window: *mut Object = msg_send![view, window];
        if ns_window.is_null() {
            return Err("the view has no window".to_owned());
        }
        msg_send![ns_window, windowNumber]
    };

    // CGRectNull: capture exactly the window's bounds.
    let null_rect = CGRect::new(
        &CGPoint::new(f64::INFINITY, f64::INFINITY),
        &CGSize::new(0.0, 0.0),
    );
    let image = create_image(
        null_rect,
        kCGWindowListOptionIncludingWindow,
        window_number as u32,
        kCGWindowImageBoundsIgnoreFraming | kCGWindowImageBestResolution,
    )
    .ok_or_else(|| "CGWindowListCreateImage returned nothing".to_owned())?;

    let (width, height) = (image.width(), image.height());
    if image.bits_per_pixel() != 32 || width == 0 || height == 0 {
        return Err(format!(
            "unexpected image format: {width}x{height} @ {} bpp",
            image.bits_per_pixel()
        ));
    }
    let stride = image.bytes_per_row();
    let data = image.data();
    let bytes = data.bytes();
    // Window images are BGRA (premultiplied, little-endian 32-bit).
    let mut rgba = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        let start = row * stride;
        for pixel in bytes[start..start + width * 4].chunks_exact(4) {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
    }
    image::save_buffer(
        path,
        &rgba,
        width as u32,
        height as u32,
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|error| format!("could not write {}: {error}", path.display()))
}

#[cfg(not(target_os = "macos"))]
pub fn capture_window(_window: &gpui::Window, _path: &Path) -> Result<(), String> {
    Err("window capture is only implemented on macOS".to_owned())
}

/// The window's NSView, as an address that can cross into a later main-thread
/// task.
#[cfg(target_os = "macos")]
pub fn content_view(window: &gpui::Window) -> Result<usize, String> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| format!("no window handle: {error}"))?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return Err("not an AppKit window".to_owned());
    };
    Ok(appkit.ns_view.as_ptr() as usize)
}

#[cfg(not(target_os = "macos"))]
pub fn content_view(_window: &gpui::Window) -> Result<usize, String> {
    Err("test clicks are only implemented on macOS".to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MousePhase {
    /// Move there and press.
    Down,
    Up,
}

/// Half of a left click at window coordinates (points, top-left origin),
/// delivered as real NSEvents to the content view so it takes AppKit's and
/// GPUI's normal path. Send the halves on separate frames: some GPUI elements
/// (links in text) only listen for the release after a repaint. Must run on
/// the main thread outside any GPUI update, because the view re-enters the
/// window.
#[cfg(target_os = "macos")]
pub fn mouse(view: usize, x: f64, y: f64, phase: MousePhase) -> Result<(), String> {
    use core_graphics::geometry::CGPoint;
    use objc::runtime::{Class, Object};
    use objc::{msg_send, sel, sel_impl};

    let view = view as *mut Object;
    unsafe {
        let ns_window: *mut Object = msg_send![view, window];
        if ns_window.is_null() {
            return Err("the view has no window".to_owned());
        }
        let number: isize = msg_send![ns_window, windowNumber];
        let content: *mut Object = msg_send![ns_window, contentView];
        let frame: core_graphics::geometry::CGRect = msg_send![content, frame];
        let location = CGPoint::new(x, frame.size.height - y);
        let class = Class::get("NSEvent").ok_or("no NSEvent")?;
        // NSEventTypeMouseMoved = 5, LeftMouseDown = 1, LeftMouseUp = 2.
        let events: &[(u64, objc::runtime::Sel)] = match phase {
            MousePhase::Down => &[(5, sel!(mouseMoved:)), (1, sel!(mouseDown:))],
            MousePhase::Up => &[(2, sel!(mouseUp:))],
        };
        for &(kind, selector) in events {
            let event: *mut Object = msg_send![class,
                mouseEventWithType: kind
                location: location
                modifierFlags: 0u64
                timestamp: 0.0f64
                windowNumber: number
                context: std::ptr::null_mut::<Object>()
                eventNumber: 0isize
                clickCount: if kind == 5 { 0isize } else { 1isize }
                pressure: if kind == 1 { 1.0f32 } else { 0.0f32 }];
            if event.is_null() {
                return Err("could not create an NSEvent".to_owned());
            }
            let _: () = objc::__send_message(view, selector, (event,))
                .map_err(|error| format!("{error:?}"))?;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn mouse(_view: usize, _x: f64, _y: f64, _phase: MousePhase) -> Result<(), String> {
    Err("test clicks are only implemented on macOS".to_owned())
}
