//! Development-only capture of the native window to a PNG.
//!
//! The counterpart of the shell's WKWebView snapshot: macOS lets a process
//! read its own windows without the Screen Recording permission, so runs can
//! publish a screenshot of the native view. Used by `--capture <path>`.

use std::path::Path;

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
