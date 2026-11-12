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
    keep_on_top(window);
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
    if let TestInput::Scroll { x, y, dy } = input {
        match content_view(window) {
            Ok(view) => cx
                .spawn(async move |_, _| {
                    let (x, y) = (x as f64, y as f64);
                    let outcome =
                        mouse(view, x, y, MousePhase::Move).and_then(|()| scroll(view, x, y, dy));
                    if let Err(error) = outcome {
                        eprintln!("[native] test scroll failed: {error}");
                    }
                })
                .detach(),
            Err(error) => eprintln!("[native] test scroll failed: {error}"),
        }
        return;
    }
    if let TestInput::Drag { x, y, to_x, to_y } = input {
        match content_view(window) {
            Ok(view) => cx
                .spawn(async move |_, cx| {
                    let timer = |cx: &mut gpui::AsyncApp| {
                        cx.background_executor().timer(Duration::from_millis(60))
                    };
                    let (x, y, to_x, to_y) = (x as f64, y as f64, to_x as f64, to_y as f64);
                    let mut outcome = mouse(view, x, y, MousePhase::Down);
                    for step in 1..=8 {
                        timer(cx).await;
                        let t = step as f64 / 8.;
                        let (px, py) = (x + (to_x - x) * t, y + (to_y - y) * t);
                        outcome = outcome.and_then(|()| mouse(view, px, py, MousePhase::Drag));
                    }
                    timer(cx).await;
                    if let Err(error) =
                        outcome.and_then(|()| mouse(view, to_x, to_y, MousePhase::Up))
                    {
                        eprintln!("[native] test drag failed: {error}");
                    }
                })
                .detach(),
            Err(error) => eprintln!("[native] test drag failed: {error}"),
        }
        return;
    }
    window.defer(cx, move |window, cx| type_keys(input, window, cx));
}

fn type_keys(input: TestInput, window: &mut Window, cx: &mut App) {
    match input {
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
        TestInput::Click { .. } | TestInput::Scroll { .. } | TestInput::Drag { .. } => {}
    }
}

#[cfg(target_os = "macos")]
pub fn capture_window(window: &gpui::Window, path: &Path) -> Result<(), String> {
    let image = window_image(window)?;
    image
        .save(path)
        .map_err(|error| format!("could not write {}: {error}", path.display()))
}

/// The window as PNG bytes, scaled down until it fits in `max_bytes` (a
/// Retina window can exceed an upload limit).
#[cfg(target_os = "macos")]
pub fn capture_window_png(window: &gpui::Window, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut image = window_image(window)?;
    let mut png = encode_png(&image)?;
    for _ in 0..4 {
        if png.len() <= max_bytes {
            break;
        }
        let (width, height) = image.dimensions();
        image = image::imageops::resize(
            &image,
            ((width as f32 * 0.7) as u32).max(1),
            ((height as f32 * 0.7) as u32).max(1),
            image::imageops::FilterType::Triangle,
        );
        png = encode_png(&image)?;
    }
    if png.len() > max_bytes {
        return Err("the screenshot is too large to attach".to_owned());
    }
    Ok(png)
}

#[cfg(not(target_os = "macos"))]
pub fn capture_window_png(_window: &gpui::Window, _max_bytes: usize) -> Result<Vec<u8>, String> {
    Err("window capture is only implemented on macOS".to_owned())
}

#[cfg(target_os = "macos")]
fn encode_png(image: &image::RgbaImage) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .map_err(|error| format!("could not encode the screenshot: {error}"))?;
    Ok(bytes)
}

#[cfg(target_os = "macos")]
fn window_image(window: &gpui::Window) -> Result<image::RgbaImage, String> {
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
    image::RgbaImage::from_raw(width as u32, height as u32, rgba)
        .ok_or_else(|| "the window image had the wrong size".to_owned())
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
    /// Move there only (hover), so a following scroll hits that element.
    Move,
    /// Move there with the left button held.
    Drag,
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
            MousePhase::Move => &[(5, sel!(mouseMoved:))],
            // NSEventTypeLeftMouseDragged.
            MousePhase::Drag => &[(6, sel!(mouseDragged:))],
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

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSetLocation(event: *mut std::ffi::c_void, location: core_graphics::geometry::CGPoint);
}

/// A pixel scroll-wheel event at window point (`x`, `y`); positive `dy`
/// moves the content up (scrolls down), as a trackpad swipe up does.
#[cfg(target_os = "macos")]
pub fn scroll(view: usize, x: f64, y: f64, dy: f32) -> Result<(), String> {
    use core_graphics::event::{CGEvent, CGEventField, ScrollEventUnit};
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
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
        let wanted = CGPoint::new(x, frame.size.height - y);
        let class = Class::get("NSEvent").ok_or("no NSEvent")?;
        // Screen coordinates differ between AppKit and CoreGraphics (and
        // across displays), so place the event once, read where AppKit puts
        // it in the window, and move it by the difference.
        let make = |global: CGPoint| -> Result<*mut Object, String> {
            let source = CGEventSource::new(CGEventSourceStateID::Private)
                .map_err(|_| "no event source".to_owned())?;
            let event = CGEvent::new_scroll_event(
                source,
                ScrollEventUnit::PIXEL,
                1,
                -dy.round() as i32,
                0,
                0,
            )
            .map_err(|_| "could not create a scroll event".to_owned())?;
            // CGEvent wraps one pointer; the crate has no location setter.
            let raw: *mut std::ffi::c_void = std::mem::transmute_copy(&event);
            CGEventSetLocation(raw, global);
            const WINDOW_UNDER_POINTER: CGEventField = 91;
            const WINDOW_THAT_CAN_HANDLE: CGEventField = 92;
            event.set_integer_value_field(WINDOW_UNDER_POINTER, number as i64);
            event.set_integer_value_field(WINDOW_THAT_CAN_HANDLE, number as i64);
            let ns_event: *mut Object = msg_send![class, eventWithCGEvent: raw];
            if ns_event.is_null() {
                return Err("could not create an NSEvent".to_owned());
            }
            let _: *mut Object = msg_send![ns_event, retain];
            Ok(ns_event)
        };
        let probe = make(CGPoint::new(0., 0.))?;
        let origin: CGPoint = msg_send![probe, locationInWindow];
        let ns_event = make(CGPoint::new(wanted.x - origin.x, origin.y - wanted.y))?;
        let _: () = msg_send![view, scrollWheel: ns_event];
    }
    Ok(())
}

/// A driven window floats above other apps' windows: macOS stops drawing an
/// occluded window, and an accessory app cannot always take focus, so a
/// check would otherwise act on (and capture) a stale frame.
#[cfg(target_os = "macos")]
fn keep_on_top(window: &Window) {
    use objc::runtime::Object;
    use objc::{msg_send, sel, sel_impl};
    const FLOATING_WINDOW_LEVEL: isize = 3;
    if let Ok(view) = content_view(window) {
        unsafe {
            let ns_window: *mut Object = msg_send![view as *mut Object, window];
            if !ns_window.is_null() {
                let _: () = msg_send![ns_window, setLevel: FLOATING_WINDOW_LEVEL];
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn keep_on_top(_window: &Window) {}

#[cfg(not(target_os = "macos"))]
pub fn scroll(_view: usize, _x: f64, _y: f64, _dy: f32) -> Result<(), String> {
    Err("test scrolling is only implemented on macOS".to_owned())
}

#[cfg(not(target_os = "macos"))]
pub fn mouse(_view: usize, _x: f64, _y: f64, _phase: MousePhase) -> Result<(), String> {
    Err("test clicks are only implemented on macOS".to_owned())
}
