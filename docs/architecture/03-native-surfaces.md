# Native surfaces: hosting GPUI views beside the Tauri webview

Status: first cut. The engineering view (workstream list + detail) has a
read-only native implementation in GPUI. It is off by default; web stays the
default for every screen.

## The constraint

GPUI (Zed's UI framework, `gpui = "=0.2.2"` from crates.io) and Tauri (via
tao) each need to own the platform application object and its run loop:

- GPUI's macOS `run()` registers a `GPUIApplication` NSApplication subclass,
  calls `[GPUIApplication sharedApplication]`, installs its own delegate,
  stores a pointer in an ivar on that subclass, and blocks in `[NSApp run]`
  (`gpui-0.2.2/src/platform/mac/platform.rs`, `MacPlatform::run`).
- tao registers `TaoApp` and does the same
  (`tao-0.37.2/src/platform_impl/macos/{app.rs,event_loop.rs}`).
- There is one NSApplication per process. `WindowOptions` has no parent or
  foreign-handle field, and `PlatformWindow` is crate-private, so GPUI cannot
  render into an NSView it does not own.

We built a probe (tao 0.37.2 + gpui 0.2.2 in one binary) to confirm it:

| Order | Result |
|---|---|
| tao event loop first, then `gpui::Application::run` (what embedding in the Tauri process means) | Panics at once: `Ivar platform not found on class NSKVONotifying_TaoApp` |
| GPUI first, then a tao loop inside GPUI's launch callback | tao replaces GPUI's app delegate and runs a nested `[NSApp run]`. Neither framework supports this, and GPUI's reopen/URL/menu callbacks stop arriving |

Embedding a GPUI view as a child NSView of a Tauri window (option b) would
need a GPUI fork that both drops ownership of NSApplication and accepts a
foreign view. That is a maintenance burden we should not take on for a first
migration step.

## Chosen model: a supervised surface process

```
┌──────────── Tauri shell (autopilot-desktop) ─────────────┐
│ menus · tray · notifications · backend supervisor         │
│ surfaces.rs: SurfaceConfig ─ navigate(route)              │
│     │ web                         │ native                │
│     ▼                             ▼                       │
│  WKWebView (apps/web)     child: autopilot-engineering    │
│  window.autopilotDesktop    stdin/stdout JSON lines       │
└─────────────┬───────────────────────┬─────────────────────┘
              │ HTTP + SSE /api       │ HTTP + SSE /api
              ▼                       ▼
                 Fastify API (apps/api)
```

- **One router.** `apps/tauri/src-tauri/src/surfaces.rs` resolves every
  navigation (menu `Engineering ⌘1`, tray attention items, notification
  clicks, the web app through the bridge, the native view's "Open in web")
  with `navigate(route, force)`. A route is a `Screen` plus an optional
  workstream id (`autopilot_shared::surface::Route`).
- **Process, not thread.** The shell spawns `autopilot-engineering --ipc
  --api <origin>` on first use and keeps it running. The surface runs as an
  accessory app on macOS (no Dock icon or menu bar of its own), so the user
  still sees one Autopilot. Closing the native window ends the process; the
  next navigation starts a new one (about 0.6 s to `ready` in a debug build).
- **Protocol.** Newline-delimited JSON, each line prefixed `@autopilot ` so
  stray library output is ignored:
  - shell → surface: `show {route}`, `hide`, `quit`, `capture {path}`, and
    `test-input {input}` (see End-to-end checks);
  - surface → shell: `ready {screen}`, `navigate {route, implementation?}`,
    `open-external {url}` (the shell opens http(s) links in the browser, as
    it does for the webview), `closed`.
  When stdin closes the surface exits, so a crashed shell never leaves an
  orphan window.
- **Fallback is web.** If the binary is missing, the API base is not known
  yet, or the spawn fails, `navigate` logs the reason and opens the screen
  in the webview, forcing the web app to render it in place.

### Crate layout (`apps/native`, one Cargo workspace)

| Crate | Path | GPUI | Role |
|---|---|---|---|
| `autopilot-shared` | `shared/` | no | API client, SSE stream, routing, theme tokens, pure presentation. The Tauri shell depends on it too |
| `autopilot-ui` | `ui/` | yes | The component library every native screen builds from |
| `autopilot-engineering` | `engineering/` | yes | The surface binary: process/IPC (`main.rs`, `ipc.rs`) and the engineering screen (`view.rs`) |

Dependencies point one way: `engineering → ui → shared`. A screen holds data
and decides what to show; it does not style primitives itself.

### Shared pieces (`apps/native/shared`, crate `autopilot-shared`)

| Module | What it shares |
|---|---|
| `api` | Typed, lenient client for `/api/snapshot` (projects, workstreams, runtimes), `/api/workstreams[/:id]`, `/api/workstreams/:id/events`, `/api/workstreams/:id/diff`, `/api/runs/:id/diff`, `/api/runtimes`, `/api/harnesses` and `/api/providers`. Types mirror `packages/contracts`, but only the rendered fields. Malformed rows are dropped, not fatal |
| `stream` | The `/api/stream` SSE feed the web store uses: replay from cursor, `snapshot` / `workstream` / `event` messages and the `planning`, `design` and `chat` refetch hints, reconnect with backoff from the last seq |
| `surface` | `Screen`, `Implementation`, `Route`, `SurfaceConfig`, and the line protocol |
| `theme` | The `:root` tokens and `.pill.<status>` colours. A test parses `apps/web/src/styles.css` and fails on drift |
| `present` | Status labels, relative and local time, timeline rows (mirrors `renderEvent`), unified-diff parsing, the sidebar's status groups (`sidebar_groups`, a port of `Sidebar.tsx`) and the project-tab filter (`filter_projects`, `project_filter`, `ProjectScope`, ports of `store.ts`) |
| `markdown` | Agent Markdown as a block/span tree for native layout |
| `actions` | Which write action a workstream offers (`workspaceAction`) and the `/api/commands` payloads |

The Tauri shell depends on `autopilot-shared` by path. It does not depend on
GPUI, so shell build times are unchanged.

### Component library (`apps/native/ui`, crate `autopilot-ui`)

Every native screen builds from these so a control looks and behaves the same
everywhere. Components are GPUI builders (`Button::new(id, "Approve")
.primary().pending(busy).on_click(…)`), are controlled (they render the state
they are given and report intent through the handler types in `events`, so
`cx.listener(|this, ix: &usize, window, cx| …)` plugs into any of them), and
take every colour from `theme`. No colour literal lives outside `theme.rs`.

| Module | What it provides |
|---|---|
| `theme` | `theme()`: the shared tokens plus the state tints and component colours `styles.css` spells per rule (error, attention, button variants, code, diff); `text::*` type scale; `Theme::pill`, `Theme::tone` |
| `button` | `Button` (plain / primary / danger; disabled; pending with `label…` or a custom pending label; `explains_when_disabled`), `pending_label` |
| `badge` | `Pill` (status colours), `Tag`, `Count` (neutral / attention / warning), `Keycap`, `mono` |
| `status_dot` | `StatusDot` (live / idle / warning / error / accent) |
| `banner` | `Banner::error` / `Banner::neutral`, optional trailing action |
| `empty_note` | `EmptyNote` (pane) and `.compact()` (inside a group) |
| `panel` | `Panel`: a `Styled` + `ParentElement` flex column on `Surface::{Panel, Raised, Well}` |
| `choice` | `Tabs` (underlined strip) and `Segmented`, sharing the `ChoiceBuilder` trait (`item`, `items`, `selected`, `on_select`) |
| `collapsible` | `Collapsible`: group head with chevron, label, count and trailing slot; body while open; `on_toggle` |
| `list` | `SelectableList` (virtualised `uniform_list` with selection chrome, click and ↓/j ↑/k), the `SelectNext` / `SelectPrevious` actions, `bindings(context)` and the pure `step` |
| `text_input` | `TextInput`, the single-line field entity (IME, selection, clipboard; Enter / ⌘Enter emit `InputEvent::Submit`) |
| `markdown` | `markdown::render(text, id, &LinkHandler)`; the host decides what a link click does |
| `harness` | Window capture to PNG and replay of `test-input` messages, for any native window |

`autopilot_ui::init(cx)` registers the field and list key bindings. A screen
whose root keeps focus binds `list::bindings("<its context>")` and moves the
selection with `list::step`, as the engineering view does. `cargo run -p
autopilot-ui --example gallery [-- --capture out.png]` shows every component
in its states.

### Choosing the implementation

- `AUTOPILOT_NATIVE_SCREENS=engineering` (comma list; `none` forces web).
  The environment wins over the saved preference and locks the menu toggle.
- View → **Native Engineering View (Preview)** toggles and persists
  `surfaces.json` in the app config dir
  (`~/Library/Application Support/tech.kadima.autopilot/` on macOS).
- `AUTOPILOT_NATIVE_BIN` points at a specific binary. Otherwise the shell looks
  next to its own executable, then `apps/native/target/{release,debug}`.
- `pnpm app:native` builds the view and starts the app with it enabled.

The workbench is a remote origin to Tauri (`http://127.0.0.1:<port>`), and
Tauri v2 only lets a remote origin call app commands that are declared in
`build.rs`'s app manifest and granted in `capabilities/default.json`
(loopback origins only). Before this change no bridge command was declared,
so even `renderer_ready` was rejected (`renderer_ready not allowed`).

### Remote control planes

With `AUTOPILOT_REMOTE_URL` the shell starts no backend; both the webview
and the native surface talk to that origin.

- **Transport.** `autopilot-shared` uses `ureq` with rustls and the OS trust
  store (`tls` + `native-certs`), so `https://` works, including a private CA
  the keychain trusts.
- **Token.** The shell resolves `AUTOPILOT_API_TOKEN` (or
  `AUTOPILOT_API_TOKEN_FILE`) once (`src/remote.rs`) and passes it to the
  surface in the child's environment, never in argv, which `ps` shows to
  every user. The surface reads it and then removes it from its own
  environment, so helpers it spawns (the browser opener) do not inherit it.
  Every request, the `/api/stream` SSE feed included, sends
  `Authorization: Bearer <token>`. A 401 shows up as "the control plane
  requires a token" or "rejected the token" instead of a generic HTTP error.
- **Bridge permissions.** `capabilities/default.json` grants the bridge
  commands to `http://127.0.0.1:*` and `http://localhost:*` only. For any
  other workbench origin, `remote::grant_bridge` adds a `remote-workbench`
  capability at runtime (`Manager::add_capability`). It uses the same
  permission list, a test keeps that list in step with the JSON, and it is
  scoped to exactly that origin (scheme, host and port) on the `main` window.
  It does this before the first navigation.

The web app asks the bridge (`surfaces()`, `onSurfaces`). When engineering is
native, the workspace area shows a hand-off notice and forwards the current
selection with `navigate()`. When the shell forces web (`autopilot:navigate`,
from "Open in web" or a failed launch), or the user picks "Show here
instead", the web view renders engineering in place. That choice is kept in
`sessionStorage` for the window's session, across screen switches, so going
to Planning and back does not bounce the user to the native window. Changing
the View-menu preference clears it, and ⌘1 and the tray still open the
native window through the shell. The Electron preload has none of
these methods, so a browser or Electron session is unaffected.

## What the native engineering view does today

- Workstream list: status pill (same labels and colours), title, conductor
  tag, attention count, project · model · relative time · diffstat. Sorted by
  `updatedAt` like the web store. Click or ↑/↓ (j/k) to select.
- Detail: title, status, branch, harness/model, diffstat, tests, PR number,
  objective, attention items, and two tabs:
  - **Activity**: the event timeline (first `task.created` as the prompt,
    runs of tool calls/thinking/progress collapsed into one summary row).
    Follows the tail live. Older pages load on demand (500 per page, like
    the web). Prompts and agent messages render as Markdown
    (`autopilot_shared::markdown` on pulldown-cmark, laid out by
    `autopilot_ui::markdown`): headings, nested and ordered lists, quotes,
    fenced code, rules, task boxes, and bold, italic, strikethrough, inline
    code and links. Only http(s) links are clickable. Hosted, a click asks
    the shell (`open-external`) to open the link; standalone, the platform
    opens it. Times are local (`localtime_r`'s offset at each instant, so
    DST is right), like the web. The header shows the objective flattened
    to one plain line.
  - **Changes**: summary plus a virtualised unified diff (`uniform_list`)
    with line numbers per file. It reloads when a live `file.changed`,
    `git.commit` or `run.completed` arrives for the selected workstream.
- Live updates over SSE. The footer shows connection state and the API
  origin.

- **Write actions.** Each is a thin `POST /api/commands` with the web's command
  type and payload (`autopilot_shared::actions::Command`):
  - attention items: Approve / Deny (`approval.resolve`), Retry (`task.retry`),
    and Answer, which focuses the composer on the question;
  - the composer (`workstream.message`; ⌘Enter / **Send now** sets
    `interrupt`);
  - one primary next step, chosen by `actions::primary_action`, a port of
    `workspaceAction` in `apps/web/src/lib/change.ts`: Approve, Retry, Cancel
    (`run.cancel`), Merge to main / Merge PR / Sync merged
    (`workstream.integrate`), Open PR (`workstream.openChange`), Set ready
    (`workstream.markReady`) and Fix conflicts (`workstream.fixConflicts`).
    It reads `/api/providers` and `/api/workstreams/:id/change`, like the
    detail pane does;
  - Archive / Restore (`workstream.archive` / `unarchive`). An archived
    workstream stays selected, marked Archived, until you select another.

  One write runs at a time per workstream. Its button shows a pending label,
  a refusal shows the server's `error` inline, and success shows the web's
  confirmation sentence. Nothing changes optimistically: the new state
  arrives over `/api/stream`.

Still on the web side (reached with **Open in web**, ⌘O): fork ("Continue in
new workstream"), image attachments, the terminal, the Plan and Details tabs,
project filtering and archived lists.

### End-to-end checks

A hosted surface started with `AUTOPILOT_NATIVE_TEST_INPUT=1` accepts
`test-input` messages (`click {x, y}` in window points, `text`, `keys`) on
stdin, and `capture {path}` writes a PNG of the window. Clicks are real
NSEvents sent to the content view from a main-thread task, and keys go
through GPUI's keystroke dispatch, so a check exercises the same hit-testing,
focus and IME paths as a user. Events posted from outside the process
(`CGEventPostToPid`) did not reliably reach an accessory GPUI window. Without
the variable, the surface ignores `test-input`.

## Trade-offs

- **Two processes, one app.** We avoid forking GPUI or tao, and a crash in
  either UI is isolated. The cost: a second window that is not a tab of the
  main window, focus handoff between processes, and no shared in-memory
  store. Each surface reads the API itself, which is the same contract the
  web uses, so there is no new coupling.
- **Accessory activation policy.** There is one Dock icon. In exchange the
  native window has no menu bar of its own (its shortcuts are GPUI key
  bindings) and it does not appear in ⌘-Tab on its own. ⌘1 or the tray brings
  it back.
- **Build cost.** GPUI pulls about 700 crates. Cold debug build of
  `apps/native`: about 4.5 min on a 14-core M-series machine (207 s of
  dependencies on the first attempt, plus about 57 s), then about 10 s
  incremental. The native workspace is separate from `apps/tauri`, so shell
  builds do not pay for it.
- **Shaders.** `runtime_shaders` compiles the Metal shaders at launch, so a
  build does not need Xcode's separately-downloaded Metal toolchain. A
  bundled release could switch to precompiled shaders.
- **Linux/Windows.** GPUI 0.2.2 supports both (Wayland/X11, DirectX), and the
  process model and stdin/stdout protocol are portable. Not done yet: window
  capture (macOS only), the accessory policy equivalent, bundling the
  binary next to the shell, and testing.

## Migration path for other screens

1. Add the screen to `Screen::NATIVE_CAPABLE` and give it a GPUI view. The
   preferred shape is the same `autopilot-engineering` process growing into a
   general `autopilot-native` surface host with one window per screen, rather
   than one binary per screen.
2. Add any endpoints it reads to `autopilot_shared::api`, and pure
   formatting to `present`, with tests.
3. Hand off what is not implemented yet with
   `navigate { implementation: "web" }`. The web screen keeps working, so a
   screen can migrate one interaction at a time.
4. Promote write actions by POSTing the existing `/api/commands`. No new
   server API is needed for parity.

Suggested order: finish engineering write actions (approve/answer, retry,
merge, archive) because they are thin `/api/commands` calls. Then Planning
(board), which is a heavy list UI where native rendering helps most. Then
Projects. Design comes last, because its rendered HTML/image proposals suit
the webview.

## Development

```sh
pnpm native:build          # cargo build apps/native (debug)
pnpm native:test           # autopilot-shared unit tests
pnpm native:clippy
cargo run -p autopilot-ui --example gallery   # in apps/native: every UI component
pnpm native:run -- --api http://127.0.0.1:3001 [--workstream ws_…] [--tab changes]
pnpm app:native            # build + run the desktop app with native engineering

# Against a remote or token-protected control plane: the same commands, with
# the token in the environment (never as an argument).
AUTOPILOT_API_TOKEN=… pnpm native:run -- --api https://autopilot.example
AUTOPILOT_REMOTE_URL=https://autopilot.example AUTOPILOT_API_TOKEN=… pnpm app:native
```

`--capture <png> [--capture-delay-ms N] [--exit-after-capture]` writes a
screenshot of the native window. macOS lets a process read its own windows
without the Screen Recording permission. `--state <file>` is where the view
keeps its last workstream and tab. The shell passes
`<app config dir>/native-engineering.json`, so reopening with ⌘1 lands where
you left off. An explicit route (`--workstream`, a tray item) wins over it.

The shell uses `AUTOPILOT_NATIVE_BIN` if set. Otherwise it looks next to its
own executable, then picks the newer of `apps/native/target/release` and
`target/debug`, so a stale release build never shadows a fresh debug one. It
logs the path it started.

## Packaging (planned; not built yet)

When Tauri bundling is set up, the native surface ships as a Tauri
**sidecar**:

1. A pre-bundle step (`beforeBundleCommand`, or `scripts/bundle-app.mjs`)
   builds `cargo build --release -p autopilot-engineering` for each target
   and copies the binary to
   `apps/tauri/src-tauri/binaries/autopilot-engineering-<target-triple>`
   (for example `-aarch64-apple-darwin`). Tauri's `externalBin` needs that
   suffix.
2. `tauri.conf.json` → `bundle.externalBin: ["binaries/autopilot-engineering"]`.
   Tauri strips the triple and installs it next to the shell executable
   (`Autopilot.app/Contents/MacOS/autopilot-engineering`). `find_binary`
   already checks that location first, so the shell needs no change.
3. macOS: the sidecar is signed with the app's identity and the hardened
   runtime, and notarised with the bundle. A universal build `lipo`s the
   x86_64 and arm64 binaries into the one triple Tauri asks for
   (`universal-apple-darwin`).
4. Release builds should switch GPUI from `runtime_shaders` to precompiled
   Metal shaders (that needs Xcode's Metal toolchain on the build machine),
   so the first window does not pay for shader compilation.
5. The surface needs no entitlements of its own: it only makes outbound
   HTTPS to the control plane and reads its own window for `capture`.

Until then, `pnpm app:native` builds the debug surface and the shell finds it
in `apps/native/target`.
