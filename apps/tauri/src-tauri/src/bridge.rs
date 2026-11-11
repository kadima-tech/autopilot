//! The `window.autopilotDesktop` bridge injected before the web app boots.
//!
//! The React workbench already talks to an Electron preload through this
//! interface. Injecting the same object from the Rust shell keeps the web app
//! unchanged and leaves it a normal browser app when the object is absent.

use crate::attention::{AttentionRecord, Severity};
use crate::state::{lock, AppState};
use autopilot_shared::surface::{Implementation, Route};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

const BRIDGE_SCRIPT: &str = r#"(function () {
  var platform = "__PLATFORM__";
  var api = null;
  var commandSubscribers = [];
  var openSubscribers = [];
  var attentionSubscribers = [];
  var surfaceSubscribers = [];
  var navigateSubscribers = [];
  var readyQueue = [];
  var externalQueue = [];
  var lateCalls = [];

  function markDocument() {
    if (!document.documentElement) return;
    document.documentElement.dataset.desktop = "true";
    document.documentElement.dataset.desktopPlatform = platform;
  }
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", markDocument, { once: true });
  } else {
    markDocument();
  }

  function fire(subscribers, payload) {
    subscribers.slice().forEach(function (callback) {
      try { callback(payload); } catch (error) { console.error(error); }
    });
  }

  function invoke(name, args) {
    return window.__TAURI__.core.invoke(name, args);
  }

  function whenReady(call) {
    if (api) return call();
    return new Promise(function (resolve, reject) {
      lateCalls.push(function () { call().then(resolve, reject); });
    });
  }

  function subscribe(list, callback) {
    list.push(callback);
    return function () {
      var index = list.indexOf(callback);
      if (index >= 0) list.splice(index, 1);
    };
  }

  function install(T) {
    if (api) return;
    api = T;
    T.event.listen("autopilot:command", function (event) {
      fire(commandSubscribers, event.payload);
    });
    T.event.listen("autopilot:open-workstream", function (event) {
      fire(openSubscribers, event.payload);
    });
    T.event.listen("autopilot:attention-state", function (event) {
      fire(attentionSubscribers, event.payload);
    });
    T.event.listen("autopilot:surfaces", function (event) {
      fire(surfaceSubscribers, event.payload);
    });
    T.event.listen("autopilot:navigate", function (event) {
      fire(navigateSubscribers, event.payload);
    });

    readyQueue.splice(0).forEach(function (pending) {
      invoke("renderer_ready").then(pending.resolve, pending.reject);
    });
    externalQueue.splice(0).forEach(function (pending) {
      invoke("open_external", { url: pending.url }).then(pending.resolve, pending.reject);
    });
    lateCalls.splice(0).forEach(function (call) { call(); });
    window.dispatchEvent(new Event("autopilot:bridge-ready"));
  }

  function waitForTauri() {
    var T = window.__TAURI__;
    if (T && T.core && T.event) {
      install(T);
      return;
    }
    setTimeout(waitForTauri, 5);
  }

  // Install the bridge synchronously. React mounts before Tauri's global API
  // may be visible, so calls are queued until the first usable Tauri tick.
  // Without this, `desktopBridge()` is undefined during the first effect and
  // the workbench silently loses menu commands and notification routing.
  window.autopilotDesktop = {
    isDesktop: true,
    platform: platform,
    ready: function () {
      if (api) return invoke("renderer_ready");
      return new Promise(function (resolve, reject) {
        readyQueue.push({ resolve: resolve, reject: reject });
      });
    },
    onOpenWorkstream: function (callback) {
      openSubscribers.push(callback);
      return function () {
        var index = openSubscribers.indexOf(callback);
        if (index >= 0) openSubscribers.splice(index, 1);
      };
    },
    onCommand: function (callback) {
      commandSubscribers.push(callback);
      return function () {
        var index = commandSubscribers.indexOf(callback);
        if (index >= 0) commandSubscribers.splice(index, 1);
      };
    },
    onAttention: function (callback) {
      attentionSubscribers.push(callback);
      return function () {
        var index = attentionSubscribers.indexOf(callback);
        if (index >= 0) attentionSubscribers.splice(index, 1);
      };
    },
    surfaces: function () {
      return whenReady(function () { return invoke("surface_config"); });
    },
    navigate: function (route) {
      return whenReady(function () { return invoke("navigate_surface", { route: route }); });
    },
    onSurfaces: function (callback) { return subscribe(surfaceSubscribers, callback); },
    onNavigate: function (callback) { return subscribe(navigateSubscribers, callback); },
    openExternal: function (url) {
      if (api) return invoke("open_external", { url: url });
      return new Promise(function (resolve, reject) {
        externalQueue.push({ url: url, resolve: resolve, reject: reject });
      });
    },
    captureScreenshot: function () {
      if (api) return invoke("capture_screenshot");
      return Promise.reject(new Error("the desktop bridge is still starting"));
    }
  };

  // The workbench renders PR/repository links as ordinary anchors with
  // target=_blank. A native app must hand those to the system browser instead
  // of opening a second webview.
  document.addEventListener("click", function (event) {
    var target = event.target;
    var anchor = target && target.closest ? target.closest("a[href]") : null;
    if (!anchor || !anchor.href) return;
    var external = anchor.target === "_blank" || anchor.origin !== window.location.origin;
    if (!external) return;
    event.preventDefault();
    event.stopPropagation();
    window.autopilotDesktop.openExternal(anchor.href);
  }, true);

  waitForTauri();
})();"#;

/// `process.platform` spelling, which is what the web CSS keys off.
pub fn platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(windows) {
        "win32"
    } else {
        "linux"
    }
}

pub fn bridge_script() -> String {
    BRIDGE_SCRIPT.replace("__PLATFORM__", platform_name())
}

#[tauri::command]
pub fn renderer_ready(app: AppHandle, state: State<'_, AppState>) -> Option<String> {
    let (command, workstream) = {
        let mut pending = lock(&state.pending);
        pending.renderer_ready = true;
        (pending.command.take(), pending.workstream.take())
    };
    eprintln!("[tauri] renderer ready");
    if let Some(command) = command {
        let _ = app.emit("autopilot:command", command);
    }
    workstream
}

/// `{ engineering: "native" | "web", … }`: which implementation serves each screen.
#[tauri::command]
pub fn surface_config(app: AppHandle) -> serde_json::Map<String, serde_json::Value> {
    crate::surfaces::config(&app).as_map()
}

/// Route a web navigation through the shell. Returns true when a native
/// surface took it, so the web app should not render the screen itself.
#[tauri::command]
pub fn navigate_surface(app: AppHandle, route: Route) -> bool {
    if !crate::surfaces::config(&app).is_native(route.screen) {
        return false;
    }
    crate::surfaces::navigate(&app, route, None) == Implementation::Native
}

#[tauri::command]
pub fn open_external(url: String) -> bool {
    open_external_url(&url)
}

/// Open an http(s) URL in the system browser. Non-web schemes are rejected so a
/// page cannot use this bridge to launch arbitrary local handlers.
pub fn open_external_url(raw: &str) -> bool {
    let Ok(url) = tauri::Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }

    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open")
        .arg(url.as_str())
        .status();
    #[cfg(target_os = "windows")]
    let status = std::process::Command::new("cmd")
        .args(["/C", "start", "", url.as_str()])
        .status();
    #[cfg(all(unix, not(target_os = "macos")))]
    let status = std::process::Command::new("xdg-open")
        .arg(url.as_str())
        .status();

    status.map(|status| status.success()).unwrap_or(false)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AttentionStateItem {
    key: String,
    workstream_id: String,
    workstream_title: String,
    title: String,
    severity: &'static str,
    kind: String,
}

#[derive(Debug, Clone, Serialize)]
struct AttentionStatePayload {
    total: usize,
    urgent: usize,
    items: Vec<AttentionStateItem>,
}

fn attention_payload(records: &[AttentionRecord]) -> AttentionStatePayload {
    AttentionStatePayload {
        total: records.len(),
        urgent: records
            .iter()
            .filter(|item| item.severity == Severity::Urgent)
            .count(),
        items: records
            .iter()
            .map(|item| AttentionStateItem {
                key: item.key.clone(),
                workstream_id: item.workstream_id.clone(),
                workstream_title: item.workstream_title.clone(),
                title: item.title.clone(),
                severity: item.severity.as_str(),
                kind: item.kind.clone(),
            })
            .collect(),
    }
}

pub fn emit_attention_state(app: &AppHandle, records: &[AttentionRecord]) {
    let _ = app.emit("autopilot:attention-state", attention_payload(records));
}

/// Queue a menu command until the renderer is ready, then deliver it.
pub fn send_command(app: &AppHandle, command: &str) {
    let state = app.state::<AppState>();
    let ready = {
        let mut pending = lock(&state.pending);
        if pending.renderer_ready {
            true
        } else {
            pending.command = Some(command.to_owned());
            false
        }
    };
    if ready {
        let _ = app.emit("autopilot:command", command);
    }
}

/// Ask the webview to select a workstream, remembering it if React is not up.
pub fn open_workstream(app: &AppHandle, workstream_id: &str) {
    let state = app.state::<AppState>();
    let ready = {
        let mut pending = lock(&state.pending);
        if pending.renderer_ready {
            true
        } else {
            pending.workstream = Some(workstream_id.to_owned());
            false
        }
    };
    if ready {
        let _ = app.emit("autopilot:open-workstream", workstream_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_script_installs_the_expected_interface() {
        let script = bridge_script();
        assert!(script.contains("window.autopilotDesktop"));
        assert!(script.contains("renderer_ready"));
        assert!(script.contains("autopilot:command"));
        assert!(script.contains("captureScreenshot"));
        assert!(!script.contains("__PLATFORM__"));
        if cfg!(target_os = "macos") {
            assert!(script.contains("var platform = \"darwin\""));
        }
    }

    #[test]
    fn external_urls_are_limited_to_http_and_https() {
        assert!(!open_external_url("file:///etc/passwd"));
        assert!(!open_external_url("javascript:alert(1)"));
        assert!(!open_external_url("not a url"));
    }

    #[test]
    fn attention_payload_is_camel_case_for_the_renderer() {
        let records = vec![AttentionRecord {
            key: "ws_1:approval:ap_1".to_owned(),
            id: "att_1".to_owned(),
            workstream_id: "ws_1".to_owned(),
            workstream_title: "Notes API".to_owned(),
            kind: "approval".to_owned(),
            severity: Severity::Urgent,
            title: "Approve execution".to_owned(),
            detail: "High risk".to_owned(),
            action: "approve".to_owned(),
            created_at: "2026-01-01T00:00:00Z".to_owned(),
        }];
        let payload = attention_payload(&records);
        let value = serde_json::to_value(payload).expect("payload");
        assert_eq!(value["total"], 1);
        assert_eq!(value["urgent"], 1);
        assert_eq!(value["items"][0]["workstreamId"], "ws_1");
    }
}
