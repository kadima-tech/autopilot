//! Capture of the WKWebView content.
//!
//! The OS screen recorder needs a TCC permission this build does not have, so
//! the app can ask its own WKWebView for a snapshot instead. This is used by
//! `AUTOPILOT_CAPTURE_PATH` to publish a visual artifact for a run, and by the
//! in-app bug reporter through `capture_screenshot`.

use std::path::PathBuf;
use tauri::{AppHandle, Manager};

#[tauri::command]
pub fn capture_webview(app: AppHandle, path: String) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "the main window is not open".to_owned())?;
    capture(&window, PathBuf::from(path))
}

/// PNG bytes of the main window for the in-app bug reporter, returned raw so the
/// webview receives an ArrayBuffer instead of a JSON number array.
#[tauri::command]
pub async fn capture_screenshot(app: AppHandle) -> Result<tauri::ipc::Response, String> {
    // `capture` blocks until the main thread delivers the snapshot, so it must not
    // run on the main thread itself.
    tauri::async_runtime::spawn_blocking(move || {
        let window = app
            .get_webview_window("main")
            .ok_or_else(|| "the main window is not open".to_owned())?;
        let path = std::env::temp_dir().join(format!(
            "autopilot-bug-report-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        let outcome = capture(&window, path.clone()).and_then(|()| {
            std::fs::read(&path).map_err(|error| format!("could not read the snapshot: {error}"))
        });
        let _ = std::fs::remove_file(&path);
        outcome.map(tauri::ipc::Response::new)
    })
    .await
    .map_err(|error| format!("the screenshot task failed: {error}"))?
}

#[cfg(target_os = "macos")]
pub fn capture(window: &tauri::WebviewWindow, path: PathBuf) -> Result<(), String> {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSString;
    use std::sync::mpsc;
    use std::time::Duration;

    let (tx, rx) = mpsc::channel();
    window
        .with_webview(move |webview| {
            let view = webview.inner() as *mut AnyObject;
            let path_string = NSString::from_str(&path.to_string_lossy());
            let block = RcBlock::new(move |image: *mut AnyObject, error: *mut AnyObject| {
                let outcome = unsafe { save_snapshot(image, error, &path_string) };
                let _ = tx.send(outcome);
            });
            unsafe {
                let configuration: *mut AnyObject = std::ptr::null_mut();
                let _: () = msg_send![
                    view,
                    takeSnapshotWithConfiguration: configuration,
                    completionHandler: &*block
                ];
            }
        })
        .map_err(|error| format!("could not reach the webview: {error}"))?;

    rx.recv_timeout(Duration::from_secs(15))
        .map_err(|_| "timed out waiting for the webview snapshot".to_owned())?
}

#[cfg(target_os = "macos")]
unsafe fn save_snapshot(
    image: *mut objc2::runtime::AnyObject,
    error: *mut objc2::runtime::AnyObject,
    path: &objc2_foundation::NSString,
) -> Result<(), String> {
    use objc2::msg_send;

    if !error.is_null() {
        let description: *mut objc2::runtime::AnyObject = msg_send![error, localizedDescription];
        return Err(format!(
            "webview snapshot failed: {}",
            ns_string(description)
        ));
    }
    if image.is_null() {
        return Err("webview snapshot returned no image".to_owned());
    }

    let tiff: *mut objc2::runtime::AnyObject = msg_send![image, TIFFRepresentation];
    if tiff.is_null() {
        return Err("webview snapshot had no TIFF representation".to_owned());
    }
    let bitmap_class = objc2::class!(NSBitmapImageRep);
    let representation: *mut objc2::runtime::AnyObject =
        msg_send![bitmap_class, imageRepWithData: tiff];
    if representation.is_null() {
        return Err("could not decode the webview snapshot".to_owned());
    }

    // NSBitmapImageFileTypePNG == 4; an empty property dictionary is fine.
    let properties: *mut objc2::runtime::AnyObject = std::ptr::null_mut();
    let png: *mut objc2::runtime::AnyObject =
        msg_send![representation, representationUsingType: 4usize, properties: properties];
    if png.is_null() {
        return Err("could not encode the webview snapshot as PNG".to_owned());
    }

    let length: usize = msg_send![png, length];
    let written: bool = msg_send![png, writeToFile: path, atomically: false];
    if written {
        Ok(())
    } else {
        Err(format!(
            "could not write the webview snapshot ({length} bytes) to {}",
            path
        ))
    }
}

#[cfg(target_os = "macos")]
unsafe fn ns_string(value: *mut objc2::runtime::AnyObject) -> String {
    use objc2::msg_send;
    use std::ffi::CStr;
    if value.is_null() {
        return String::new();
    }
    let utf8: *const std::os::raw::c_char = msg_send![value, UTF8String];
    if utf8.is_null() {
        String::new()
    } else {
        CStr::from_ptr(utf8).to_string_lossy().into_owned()
    }
}

#[cfg(not(target_os = "macos"))]
pub fn capture(window: &tauri::WebviewWindow, path: PathBuf) -> Result<(), String> {
    let _ = (window, path);
    Err("webview capture is only implemented on macOS".to_owned())
}
