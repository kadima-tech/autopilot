fn main() {
    // The workbench is a remote (loopback) origin, and Tauri only lets remote
    // origins call app commands that are declared here and granted in
    // capabilities/default.json.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "renderer_ready",
            "open_external",
            "capture_webview",
            "capture_screenshot",
            "surface_config",
            "navigate_surface",
        ]),
    ))
    .expect("failed to run tauri-build");
}
