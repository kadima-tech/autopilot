//! The one way a native window becomes an image. Every screenshot (the
//! `--capture` flag of the app and of each fixture example, the control
//! channel's `capture`, the bug reporter) calls [`capture`].
//!
//! The image is the frame the app itself rendered, read back from its Metal
//! layer (`layer`), never the window server's picture of the window: that
//! picture is empty whenever macOS is not compositing the window (a locked
//! session, a sleeping display, a window never shown). So the result is the
//! same on a developer's screen and on an unattended worker, it needs no
//! Screen Recording permission, and it shows the window's content without
//! the title bar. A web preview is a separate native view; its own WebKit
//! snapshot is drawn over its place, or the capture says it is missing.

use autopilot_shared::window_capture::{CaptureFlags, CaptureRequest};
use gpui::{App, Task, Window, WindowOptions};
use std::path::PathBuf;

/// A window's content as RGBA, with what a reader must know about it.
pub struct Capture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// What the image does not show as the window would: it was still
    /// animating, or a web preview is not in it.
    pub notes: Vec<String>,
    /// The measurement that showed it is not blank.
    pub summary: String,
}

/// `options` for a window that `flags` may keep off screen.
pub fn window_options(flags: &CaptureFlags, options: WindowOptions) -> WindowOptions {
    let shown = !flags.hide_window();
    WindowOptions {
        show: options.show && shown,
        focus: options.focus && shown,
        ..options
    }
}

/// Capture the window to the request's path after its delay, then exit if it
/// asks: status 0 with a PNG, 1 without.
pub fn capture_after(request: CaptureRequest, window: &mut Window, cx: &mut App) {
    let CaptureRequest { path, delay, exit } = request;
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(delay).await;
            let written = match cx.update(|window, cx| write(path, window, cx)) {
                Ok(task) => task.await,
                Err(_) => false,
            };
            if !exit {
                return;
            }
            if written {
                let _ = cx.update(|_, cx| cx.quit());
            } else {
                std::process::exit(1);
            }
        })
        .detach();
}

/// Capture the window to `path` now, reporting the outcome on stderr.
pub fn capture_to(path: PathBuf, window: &mut Window, cx: &mut App) {
    write(path, window, cx).detach();
}

/// Capture to `path`; whether a PNG was written. A failed capture writes
/// nothing, so a blank image never passes for a screenshot.
fn write(path: PathBuf, window: &mut Window, cx: &mut App) -> Task<bool> {
    let capture = capture(window, cx);
    cx.spawn(async move |_| {
        let outcome = capture.await.and_then(|capture| {
            let png = encode(&capture)?;
            std::fs::write(&path, png)
                .map_err(|error| format!("could not write {}: {error}", path.display()))?;
            Ok(capture)
        });
        match outcome {
            Ok(capture) => {
                eprintln!("[native] captured {} ({})", path.display(), capture.summary);
                for note in &capture.notes {
                    eprintln!("[native] capture note: {note}");
                }
                true
            }
            Err(error) => {
                eprintln!("[native] capture failed, no image written: {error}");
                false
            }
        }
    })
}

/// The window as PNG bytes, scaled down until it fits in `max_bytes` (a
/// Retina window can exceed an upload limit).
pub fn capture_png(
    max_bytes: usize,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<Vec<u8>, String>> {
    let capture = capture(window, cx);
    cx.spawn(async move |_| fit(capture.await?, max_bytes))
}

#[cfg(not(target_os = "macos"))]
pub fn capture(_window: &mut Window, _cx: &mut App) -> Task<Result<Capture, String>> {
    Task::ready(Err("window capture is only implemented on macOS".to_owned()))
}

#[cfg(not(target_os = "macos"))]
fn encode(_capture: &Capture) -> Result<Vec<u8>, String> {
    Err("window capture is only implemented on macOS".to_owned())
}

#[cfg(not(target_os = "macos"))]
fn fit(capture: Capture, _max_bytes: usize) -> Result<Vec<u8>, String> {
    encode(&capture)
}

#[cfg(target_os = "macos")]
pub use macos::capture;
#[cfg(target_os = "macos")]
use macos::{encode, fit};

#[cfg(target_os = "macos")]
mod macos {
    use super::super::{content_view, layer};
    use super::Capture;
    use crate::web_preview::{self, ShownPreview};
    use autopilot_shared::window_capture::{
        digest, moving_note, overlay, preview_missing_note, PixelRect, Settle, Settled, Stats,
        SETTLE_INTERVAL,
    };
    use gpui::{App, AsyncWindowContext, Bounds, Pixels, Task, Window};
    use image::RgbaImage;
    use std::time::Duration;

    /// How long a web preview gets to finish loading, and then to answer.
    const PREVIEW_WAIT: Duration = Duration::from_secs(4);

    /// The window's content as it is once it stops changing.
    ///
    /// Frames are drawn [`SETTLE_INTERVAL`] apart until two in a row are
    /// pixel-identical, so glyphs, images and loads that land after the first
    /// paint are in the result. A window that never repeats within
    /// `MAX_SETTLE_FRAMES` (a spinner, a clock) is captured at its last frame
    /// with a note. A blank result is an error.
    pub fn capture(window: &mut Window, cx: &mut App) -> Task<Result<Capture, String>> {
        let view = content_view(window).and_then(|view| layer::arm(view).map(|()| view));
        let scale = window.scale_factor();
        window.spawn(cx, async move |cx| {
            let view = view?;
            let mut notes = Vec::new();
            let mut settle = Settle::default();
            let mut image = loop {
                cx.update(|window, _| window.refresh())
                    .map_err(|_| "the window closed before it was captured".to_owned())?;
                layer::draw_frame(view)?;
                cx.background_executor().timer(SETTLE_INTERVAL).await;
                let image = layer::read(view)?;
                match settle.frame(digest(image.as_raw())) {
                    Settled::Wait => {}
                    Settled::Still => break image,
                    Settled::Moving => {
                        notes.push(moving_note(settle.frames()));
                        break image;
                    }
                }
            };
            for preview in web_preview::shown() {
                let place = |bounds: Bounds<Pixels>| {
                    PixelRect::from_points(
                        bounds.origin.x.into(),
                        bounds.origin.y.into(),
                        bounds.size.width.into(),
                        bounds.size.height.into(),
                        scale,
                    )
                };
                let (bounds, clip) = (place(preview.bounds), place(preview.clip));
                let drawn = preview_image(&preview, cx).await.and_then(|shot| {
                    let width = image.width();
                    match overlay(&mut image, width, shot.as_raw(), shot.width(), bounds, clip) {
                        0 => Err("it is outside the captured frame".to_owned()),
                        _ => Ok(()),
                    }
                });
                if let Err(reason) = drawn {
                    notes.push(preview_missing_note(bounds, &reason));
                }
            }
            let stats = Stats::measure(image.width(), image.height(), image.as_raw());
            if let Some(blank) = stats.blank() {
                return Err(format!("the frame is blank: {blank} ({stats})"));
            }
            Ok(Capture {
                width: image.width(),
                height: image.height(),
                rgba: image.into_raw(),
                notes,
                summary: stats.to_string(),
            })
        })
    }

    /// WebKit's own image of a preview, once its document has loaded.
    async fn preview_image(
        preview: &ShownPreview,
        cx: &mut AsyncWindowContext,
    ) -> Result<RgbaImage, String> {
        let tick = Duration::from_millis(100);
        let mut waited = Duration::ZERO;
        while preview.loading() && waited < PREVIEW_WAIT {
            cx.background_executor().timer(tick).await;
            waited += tick;
        }
        if preview.loading() {
            return Err(format!(
                "its document was still loading after {} s",
                PREVIEW_WAIT.as_secs()
            ));
        }
        let snapshot = preview.snapshot();
        let mut waited = Duration::ZERO;
        let png = loop {
            if let Some(answer) = snapshot.borrow_mut().take() {
                break answer?;
            }
            if waited >= PREVIEW_WAIT {
                return Err(format!(
                    "WebKit did not answer the snapshot within {} s",
                    PREVIEW_WAIT.as_secs()
                ));
            }
            cx.background_executor().timer(tick).await;
            waited += tick;
        };
        let shot = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .map_err(|error| format!("WebKit's snapshot could not be decoded: {error}"))?
            .into_rgba8();
        let stats = Stats::measure(shot.width(), shot.height(), shot.as_raw());
        match stats.blank() {
            Some(blank) => Err(format!("WebKit's snapshot is blank: {blank}")),
            None => Ok(shot),
        }
    }

    fn png(image: &RgbaImage) -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .map_err(|error| format!("could not encode the screenshot: {error}"))?;
        Ok(bytes)
    }

    fn image_of(capture: &Capture) -> Result<RgbaImage, String> {
        RgbaImage::from_raw(capture.width, capture.height, capture.rgba.clone())
            .ok_or_else(|| "the capture had the wrong size".to_owned())
    }

    pub fn encode(capture: &Capture) -> Result<Vec<u8>, String> {
        png(&image_of(capture)?)
    }

    pub fn fit(capture: Capture, max_bytes: usize) -> Result<Vec<u8>, String> {
        let mut image = image_of(&capture)?;
        let mut bytes = png(&image)?;
        for _ in 0..4 {
            if bytes.len() <= max_bytes {
                break;
            }
            let (width, height) = image.dimensions();
            image = image::imageops::resize(
                &image,
                ((width as f32 * 0.7) as u32).max(1),
                ((height as f32 * 0.7) as u32).max(1),
                image::imageops::FilterType::Triangle,
            );
            bytes = png(&image)?;
        }
        if bytes.len() > max_bytes {
            return Err("the screenshot is too large to attach".to_owned());
        }
        Ok(bytes)
    }
}
