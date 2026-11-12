# Autopilot Tauri shell

The first Rust iteration of the desktop app. It replaces Electron as the default
desktop shell while reusing the existing React workbench. The control plane and
worker are still the Node processes in `apps/api` and `workers/runtime-agent`;
porting those is the next iteration.

## Why Tauri first

The original task is a full Rust port. Doing the shell first gives an immediate,
reviewable win without waiting for the 17k-line control plane and the harness
adapters to be rewritten:

- the app stops bundling Chromium and uses the operating system webview;
- the process supervision, attention polling, tray, menus, shortcuts and
  notifications are native Rust;
- the existing web workbench keeps working because the shell injects the same
  `window.autopilotDesktop` interface the Electron preload exposed.

That makes the port incremental: each later step can replace a Node process or a
web surface without stranding the desktop app.

## Boot sequence

1. Tauri creates a hidden-titlebar window on the bundled `ui/splash.html`.
2. `shell::boot` runs off the UI thread:
   - `AUTOPILOT_APP_URL` set: attach to that URL and do not start anything;
   - otherwise find the checkout with `scripts/dev.mjs`, then reuse
     `pnpm dev`/`scripts/dev.mjs` as the supervisor (it already handles Node
     selection, restarts and child cleanup);
   - if a complete stack is already healthy, attach instead of starting a
     second one.
3. The window navigates to the workbench. Only allow-listed origins may navigate
   in the main webview; ordinary `http(s)` links open in the system browser.
4. An attention poller reads `/api/snapshot` every `AUTOPILOT_ATTENTION_POLL_MS`
   (default 4000 ms) and updates the title, badge, tray menu, tray title and
   notifications.

The splash and window are created before the backend is ready, so startup is
visible even when `pnpm install` or the first API boot is slow.

## Layout

```
apps/tauri/
  ui/                         bundled splash page (Tauri frontendDist)
  src-tauri/
    src/attention.rs          pure attention collection/diff/copy + tests
    src/monitor.rs            snapshot polling + outage handling + tests
    src/backend.rs            dev-stack supervisor, node/root discovery + tests
    src/bridge.rs             injected window.autopilotDesktop + commands
    src/menu.rs               app menu, tray icon, tray menu
    src/shell.rs              window lifecycle, boot, attention surfaces
    src/state.rs              managed state (pending commands, backend, poller)
    src/lib.rs                Tauri builder and run loop
    tauri.conf.json           no static windows; shell creates the main window
    capabilities/default.json core permissions for the main window
```

## Native surfaces

- Window close hides instead of quitting; Quit lives in the app and tray menus.
- `CmdOrCtrl+Shift+A` shows/hides globally; the menu and tray expose the same
  shortcuts the Electron shell did.
- Attention items appear in the tray menu and as a macOS tray title/dock badge;
  Windows/Linux use the badge API and request user attention for urgent items.
- Notifications are grouped per poll, suppress the launch backlog by treating the
  first snapshot as a baseline, and reveal the workstream when the platform
  reports a notification action.
- External links are opened by the OS after validating `http`/`https`; the
  webview cannot navigate to arbitrary origins.
- A second launch focuses the first instance through the single-instance plugin.

## Environment

| Variable | Meaning |
|---|---|
| `AUTOPILOT_APP_URL` | Attach to an existing workbench, start no backend |
| `AUTOPILOT_API_PORT` / `PORT` | API port (default 3001) |
| `AUTOPILOT_WEB_PORT` / `WEB_PORT` | Workbench port (default 5180) |
| `AUTOPILOT_DATA_DIR` / `DATA_DIR` | Data directory passed to the stack |
| `AUTOPILOT_ATTENTION_POLL_MS` | Snapshot poll interval, minimum 250 ms |
| `AUTOPILOT_NO_NOTIFICATIONS` | `1` enables badge/tray only |
| `AUTOPILOT_ROOT` | Checkout root when it cannot be discovered |
| `AUTOPILOT_NODE` | Node binary used for `scripts/dev.mjs` |

With `AUTOPILOT_REMOTE_URL` the shell starts no backend and passes
`AUTOPILOT_API_TOKEN` (or `AUTOPILOT_API_TOKEN_FILE`) to the workbench.
`capabilities/default.json` grants the bridge commands to loopback origins
only; for any other workbench origin `remote::grant_bridge` adds a
`remote-workbench` capability at runtime with the same permission list (a test
keeps it in step with the JSON), scoped to exactly that origin on the `main`
window, before the first navigation.

The native GPUI app is a separate app (`pnpm native`) that this shell does not
launch; see
[`docs/architecture/03-native-surfaces.md`](../../docs/architecture/03-native-surfaces.md).

## Checks

```sh
cargo fmt --manifest-path apps/tauri/src-tauri/Cargo.toml -- --check
cargo test --manifest-path apps/tauri/src-tauri/Cargo.toml
cargo check --manifest-path apps/tauri/src-tauri/Cargo.toml
```

The tests cover the pure attention math (including malformed rows and duplicate
collapse), monitor baseline/outage/error-dedup behaviour, the bridge script and
URL validation, port accessors and checkout detection.

## Known gaps (next iterations)

- Control plane and worker are still Node. The next port should move domain,
  event store, worktrees and the worker protocol into Rust crates.
- There is no Tauri bundler/updater integration yet; `pnpm app:tauri:build` only
  produces the release binary. `pnpm app:bundle` remains the Electron bundle.
- Open-at-login, window-state restore and a native notification icon are not
  ported. Electron still has them until the Rust shell reaches parity.
- Linux tray behaviour depends on a status-notifier host; the global shortcut
  and window remain usable without one.
- The workbench is still React. Whether to keep it web-native or build a native
  Rust UI is a later decision; the shell does not depend on that answer.
