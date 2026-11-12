# Native surfaces: hosting GPUI views beside the Tauri webview

Status: Engineering, Planning, Design and Projects have native
implementations in GPUI, in one window. They are off by default; web stays the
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
| `autopilot-chat` | `chat/` | yes | The one chat module: timeline, composer, widget registry, over a pluggable source |
| `autopilot-engineering` | `engineering/` | yes | The surface binary: process/IPC (`main.rs`, `ipc.rs`), the app shell (`shell/`, `view/chrome.rs`), the engineering screen (`view.rs`) and its chat source and widgets (`chat_source.rs`, `widgets.rs`), the Planning and Design screens (`planning/` with its tabs in `planning/tabs.rs`, `design/` with the canvas tabs in `design/canvas.rs`, sharing `screen.rs` and `cards.rs`), and the Projects screen (`projects/`) |

Dependencies point one way: `engineering → chat → ui → shared`. A screen holds
data and decides what to show; it does not style primitives itself.

### Shared pieces (`apps/native/shared`, crate `autopilot-shared`)

| Module | What it shares |
|---|---|
| `chat` | The unified chat model, mirrored from `packages/contracts/src/chat.ts` with its field names: `ChatSpec`, `ComposerSpec`, `ChatEntry`, `ChatActivity`, `ChatView`, `WidgetKind` (unknown kinds kept as `Other`). Plus the projection core and `workstream_entries`, a port of `chatEntriesFromWorkstreamEvents`, and `workstream_composer` (the web's `WORKSTREAM_COMPOSER`) |
| `planning` | `/api/projects/:id/planning` (conversations, breakouts, autonomy, plan), `/api/planning/conversations/:id` (events and actions for History), `/api/projects/:id/notes`, creating a PM conversation, and the web's planning writes (`messages` with a request key and optional harness, `stop`, `actions/:id`, `refinements/:id/decisions`, `breakouts`, `PUT …/planning/settings` via `autonomy_settings`); the web's planning/breakout composer specs; `PlanningTab`; the active-work filter (`active_work`); the card targets (`PlanningTarget`), `open_decisions`, card wording (`action_title`, `apply_label`, `outcome_title`) and `history_entry` (a port of `planningHistoryEntry`) |
| `design` | `/api/project-tasks` and `/api/design/reviews/:id` (versions with their artifacts, options, grounding, current state, gates, pinned spec); the design list's grouping and row wording (`design_tasks`, `design_groups`, `row_meta`, ports of `DesignWorkspace`); the planning board's columns and card wording (`board_columns`, `source_label`, `progress_label`, `stats_label`, ports of `ProjectTaskBoard`); `DesignTab`; `visual_options` (a port of the canvas's `visualOptions`), `pick_command` (`design.design.pick`), `reference_draft`, the grounding tag and warning; the review's `next_step` and its `/api/commands` call (`step_command`), `message_payload` and `design_composer` |
| `api` | Typed, lenient client for `/api/chat/:surface/:id` (`chat_view`, entries already projected by the server), `/api/snapshot` (projects, workstreams, runtimes), `/api/workstreams[/:id]`, `/api/workstreams/:id/events`, `/api/workstreams/:id/diff`, `/api/runs/:id/diff`, `/api/runtimes`, `/api/harnesses` (with imported profiles) and `/api/providers`. `Project` carries the full `ProjectView` (stage, description, repositories with remote and default branch, counts, configuration, integrations, activity). Types mirror `packages/contracts`, but only the rendered fields. Malformed rows are dropped, not fatal |
| `stream` | The `/api/stream` SSE feed the web store uses: replay from cursor, `snapshot` / `workstream` / `event` messages and the `planning`, `design` and `chat` refetch hints, reconnect with backoff from the last seq |
| `projects` | The Projects screen's rules: `Stage` (order, labels, hints), the portfolio summary, search haystack, stage filter and grouping (`Portfolio`, `filter_portfolio`, `stage_groups`, `card_activity`, ports of `ProjectsOverview.tsx`); the project page's tabs, rows and integration pills (`DetailTab`, `project_tasks`, `project_workstreams`, `linear_status`, `github_status`); `harness`: `projectHarnessPolicy`, `normalizeHarnessModel`, `modelSupport`, the instance cards and the draft/toggle/save rules of `ProjectDetail.tsx`; `form`: the dialog's validation and `project.create` / `project.update` / `project.addRepository` / `removeRepository` / `assignRepository` payloads and the `project.reorder` order (`step` for ⌥←/→, `drop_on` for a dragged card, a port of `ProjectTabs.dropOn`); `mcp`: the Agents tab's clients, grants and call rows, scope toggling, the web panel's sentences and the `/api/mcp/*` requests (`McpAccessPanel.tsx`); `conductor`: the Conductor catalog, default / Active only / Select all selections, search and organisation grouping, and the `project.importConductor` / `project.syncConductor` payloads and result sentences (`ImportProjectsDialog.tsx`); `integrations`: the Linear and GitHub Issues form drafts and their `project.integration.save` / `sync` / `delete` payloads, `projectTaskDelivery` (`task_delivery`), the sync and last-synced lines and the GitHub account wording; `github`: the OAuth device flow (`DeviceFlow`, `OAuthPoll`, the `Reconnect` state machine with the web's messages, `poll_delay` of at least 5 s), the repository list and its search, and the `/api/integrations/github/oauth/status` and `/api/projects/:id/integrations/github/{repositories,oauth/start,oauth/:flowId/poll}` calls; `new_task`: the New task dialog's defaults, per project+harness model and account memory, harness options, model picker options and status lines, `usageSummary` and the `task.create` payload (`NewTaskDialog.tsx`) |
| `attachments` | Image attachments before a command is sent: `MAX_ATTACHMENT*`, the accepted types, the web's refusal sentences (`useAttachments`), `formatSize` and the `{name, mimeType, data}` base64 payload |
| `surface` | `Screen`, `Implementation`, `Route`, `SurfaceConfig`, and the line protocol |
| `theme` | The `:root` tokens and `.pill.<status>` colours. A test parses `apps/web/src/styles.css` and fails on drift |
| `present` | Status labels, relative and local time, unified-diff parsing, the sidebar's status groups and row subtitles (`sidebar_groups`, `SidebarRow::sub`, ports of `Sidebar.tsx`), the project-tab filter (`filter_projects`, `project_filter`, `ProjectScope`, ports of `store.ts`) and the Runtimes / Harnesses rows (`harness_rows`, `login_command`, `runtime_detail`, `runtimes_online`) |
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
| `banner` | `Banner::error` / `Banner::neutral` / `Banner::warning`, optional trailing action |
| `empty_note` | `EmptyNote` (pane) and `.compact()` (inside a group) |
| `panel` | `Panel`: a `Styled` + `ParentElement` flex column on `Surface::{Panel, Raised, Well}` |
| `choice` | `Tabs` (underlined strip) and `Segmented`, sharing the `ChoiceBuilder` trait (`item`, `items`, `count`, `selected`, `on_select`) |
| `collapsible` | `Collapsible`: group head with chevron, label, count and trailing slot; body while open; `on_toggle` |
| `list` | `SelectableList` (virtualised `uniform_list` with selection chrome, click and ↓/j ↑/k), the `SelectNext` / `SelectPrevious` actions, `bindings(context)` and the pure `step` |
| `text_input` | `TextInput`, the field entity (IME, selection, clipboard; Enter / ⌘Enter emit `InputEvent::Submit`, never while an IME composition is open). `.multiline(rows)` wraps, grows to `rows`, then scrolls; Shift+Enter inserts a newline and ↑/↓ move between rows. `.secret()` masks the content (one `*` per byte, so offsets stay aligned) and refuses copy and cut |
| `markdown` | `markdown::render(text, id, &LinkHandler)`; the host decides what a link click does |
| `chip` | `Chip` (stage filters, summary figures, repository chips; dot, figure, count, active, dashed) and `StageBadge` (a project stage in `Theme::stage` colours) |
| `select` | `Select`: a dropdown whose chosen value is controlled and whose open state lives in the element |
| `form` | `Field` (label, control, hint), `Checkbox`, `hint_text`, `section_title` |
| `dialog` | `Dialog`: a modal over the window (title and close, scrolling body, footer). Not deferred, because GPUI cannot nest deferred draws and a `Select` inside defers its menu; render it last in the screen |
| `harness` | Window capture to PNG and replay of `test-input` messages, for any native window |

`autopilot_ui::init(cx)` registers the field and list key bindings. A screen
whose root keeps focus binds `list::bindings("<its context>")` and moves the
selection with `list::step`, as the engineering view does. `cargo run -p
autopilot-ui --example gallery [-- --capture out.png]` shows every component
in its states.

### The chat module (`apps/native/chat`, crate `autopilot-chat`)

Every native chat is one module, so a workstream, a planning conversation
and a design review look and behave the same. A feature plugs in three
things; the chat owns everything else:

- **A source.** `ChatSource` is implemented on an entity that owns the data
  and the writes: `view() -> &ChatViewModel` (entries, pinned entries, turn,
  locked, has_older, loading, error, open decisions), `composer() ->
  &ComposerSpec`, optional `spec() -> &ChatSpec`, `send(text, SendMode)`,
  optional `stop()`, `decide(target, decision)` and `load_older()`. Writes
  return `Task<Outcome>` (`Result<Option<note>, error>`). The harnesses a chat
  may use, its tools and its system prompt are server-side; a source carries
  them in its `ChatSpec` for display only.
- **Widgets.** `ChatWidget { kind(), render(entry, &WidgetCx, …) }` registered
  in a `WidgetRegistry`, keyed by the entry's `WidgetKind`, or for non-widget
  entries by `prompt` / `answer` / `line` / `thinking` / `activity`. Anything
  without a widget gets the fallback (its event type, faint mono), so a new
  kind never vanishes. `widgets::builtins()` covers prompt, answer, line,
  thinking, activity group (collapsible, nested entries rendered through the
  registry), approval (Approve / Deny through `decide`), run status and diff
  summary; a feature adds its own (engineering: tool call, progress, commit,
  test, image, pull request, attention).
- **A view.** `ChatView<S>` composes the timeline (local clocks, Load older,
  stick-to-bottom), the pinned items (attention cards, actionable only there)
  and the `Composer`, and tracks the one write in flight (`WriteState`).
  `set_transcript(Transcript::{Full, Only{keep, empty}, Hidden})` lets a
  surface tab filter the transcript (Planning's Decisions) or replace it
  with its own body (History, Board, the design canvas tabs) while the same
  composer, draft and pending write stay put; `set_draft` starts a reply
  (the design canvas's Reference).

The composer follows the web's `chat/keymap.ts` and `ChatComposer.tsx` (pure,
unit-tested in `keymap.rs`): Enter sends, or queues behind a running turn when
the spec allows; Shift+Enter is a newline; ⌘Enter sends now, interrupting
where `spec.interrupt` allows; Stop shows where `spec.stop` does. The hint is
the web's (`↵ send · ⇧↵ new line`, `↵ queue · ⇧↵ new line · ⌘↵ send now`).
One write runs at a time; the draft clears only after the server accepts it;
a refusal shows the server's wording, a success the server's confirmation.

Engineering's source is `WorkstreamChatSource` (`engineering/src/chat_source.rs`):
the transcript is `workstream_entries` over `/api/workstreams/:id/events` plus
live `event` messages, the workstream's open attention items are pinned
(approval → approval widget, the rest → engineering's attention widget with
Retry or Answer), and `send` / `decide` are `workstream.message`,
`approval.resolve` and `task.retry`.

Planning and design use the generic `ApiChatSource` (`chat/src/api_source.rs`).
It reads `/api/chat/:surface/:id` (200 per page) and shows the entries as the
server projected them, so there is no Rust projector for these surfaces. A
surface supplies a `ChatBackend`: its `ChatRef` and composer spec, `extras`
(locked, pinned entries, open decisions, a status line, a blocking error, read
beside each page), `send` / `stop` / `decide`, which stream messages mean the
chat `changed`, and which decisions are `local` (emitted as a `ChatIntent` for
the screen instead of sent). The source refetches the newest page when the
backend says a message concerns it (`kind:"chat"` rows `{seq, surface, id,
event}` and the `planning` / `design` hints), collapses bursts into one more
fetch, polls every 4 s while a turn runs (as the web does), keeps older pages
in front without repeats, reuses one request key per draft until the server
accepts it or the harness changes, and loads `/api/harnesses` for the
composer's harness picker (`ChatSource::harness` / `pick_harness`).

| Surface | Read | Send | Stop | Decide | Widgets |
|---|---|---|---|---|---|
| Planning / breakout (`engineering/src/planning`) | `/api/chat/{planning,breakout}/:id` | `POST /api/planning/conversations/:id/messages` `{text, requestId, adapter?, model:"default"?}` | `POST …/:id/stop` | `…/actions/:id` `{decision}`, `…/refinements/:id/decisions` `{decision, actionIds?}`; breakout cards open the breakout locally | `planning.action` (proposal / outcome), `planning.refinement`, `planning.breakout`, `planning.focus` |
| Design (`engineering/src/design`) | `/api/chat/design/:reviewId` + the review record | `design.message.send` `{reviewId, text, harness?, model?}` | none (as the web) | the pinned next step: `design.stage.run` (start discovery), `design.gate.decide` g1/g3 approve; g2 and the options card switch to the Options tab locally | `design.brief`, `design.stage`, `design.question`, `design.gate`, `design.options` (summary with "Open the options"), `error`, the pinned `design.next` |

Both registries start from engineering's agent-stream widgets (tool call,
progress, files, commits, tests), so an activity group in a design turn
expands the same way.

### Choosing the implementation

- `AUTOPILOT_NATIVE_SCREENS=engineering,planning,design,projects` (comma
  list; `none` forces web). The
  environment wins over the saved preference and locks the menu toggle.
- View → **Native Views (Preview)** toggles every native-capable screen
  together and persists `surfaces.json` in the app config dir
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

- **Shell**, mirroring the web workbench (`shell/top_bar.rs`, `shell/sidebar.rs`,
  `shell/status_bar.rs`; their data and actions in `view/chrome.rs`):
  - Top bar: project tabs (All Work, then projects in the web's order) that
    filter the sidebar through `project_filter` / `ProjectScope`; the views
    toggle (Engineering · Design · Planning · Projects), which marks the
    screen on show. Every view switches inside this window (⌘1
    Engineering, ⌘2 Planning, ⌘3 Projects, matching the shell's View menu,
    whose Projects item now goes through the surface router too). The
    shell's `show {route}` switches to the route's screen, the shell starts
    the surface with `--screen`, and the state file remembers the screen,
    each project's open conversation, the design ticket, and the open
    project page and its tab.
  - Sidebar: the web's status groups from `sidebar_groups` (labels, counts,
    default open state, empty notes, one Needs Action row per attention item,
    Archived loaded the first time it opens), then Runtimes and Harnesses.
    j/k (↓/↑) walk the rows of the open groups.
  - Status bar: connection, event cursor, runtimes online, visible
    workstreams, a keycap and the API origin.
  - The selected project tab and the sections the user opened or closed are
    kept in the `--state` file with the workstream and tab.
- Detail: title, status, branch, harness/model, diffstat, tests, PR number,
  objective, attention items, and two tabs:
  - **Activity**: the workstream's chat (see the chat module above): the
    transcript (first `task.created` as the prompt, runs of tool calls,
    thinking and progress folded into one expandable activity row), pinned
    attention, and the composer.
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
  - pinned attention items (through the chat's `decide`): Approve / Deny
    (`approval.resolve`), Retry (`task.retry`), and Answer, which focuses the
    composer on the question;
  - the composer (`workstream.message`; ⌘Enter / **Send now** sets
    `interrupt`), multi-line with Shift+Enter;
  - one primary next step, chosen by `actions::primary_action`, a port of
    `workspaceAction` in `apps/web/src/lib/change.ts`: Approve, Retry, Cancel
    (`run.cancel`), Merge to main / Merge PR / Sync merged
    (`workstream.integrate`), Open PR (`workstream.openChange`), Set ready
    (`workstream.markReady`) and Fix conflicts (`workstream.fixConflicts`).
    It reads `/api/providers` and `/api/workstreams/:id/change`, like the
    detail pane does;
  - Archive / Restore (`workstream.archive` / `unarchive`). An archived
    workstream stays selected, marked Archived, until you select another.

  One write runs at a time in the header and one in the chat. Its button shows a pending label,
  a refusal shows the server's `error` inline, and success shows the web's
  confirmation sentence. Nothing changes optimistically: the new state
  arrives over `/api/stream`.

Still on the web side (reached with **Open in web**, ⌘O): fork ("Continue in
new workstream"), image attachments, the terminal, the Plan and Details tabs,
the project filter menu (organisations, active only, search), project
reordering, new task, the command palette, and the harness detail panel.

## What the native Planning and Design screens do today

- **Planning**: under All Work, the web's project picker. With a project,
  there is no list column: one main panel with a header and the tabs
  Conversation, Decisions, History, Breakouts, Notes, Board and Plan, and a
  hideable right panel of active work. The newest PM thread opens first, or
  the one last open in that project.
  - Conversation is the chat (see the chat module); Decisions is the same
    chat filtered to pending proposals and refinement sessions, with the
    pending count on the tab; History reads `/api/planning/conversations/:id`
    and renders `history_entry` lines (Earlier history / Back to latest);
    Breakouts lists the PM threads (+ New conversation) and the project's
    breakouts, and opens a new breakout from the PM thread (`POST
    …/:id/breakouts`, then switches to it); Notes lists the project's open
    notes (writing and refining stay in web); Board is the full project board
    from `/api/project-tasks` in the web's six columns (moving cards, new
    tasks and spawning stay in web); Plan is the project plan from the
    overview. Every tab but Notes keeps the composer and its draft, as the
    web's Chat body slot does.
  - Breakout cards, the Breakouts tab and the header's "+ Breakout" switch
    conversations in place; a breakout's header has "← PM thread". With no
    conversation yet, "Start a PM conversation" creates one. An MCP
    conversation is locked with the web's sentence.
  - The header's autonomy **Segmented** saves the policy with the settings
    dialog's `PUT` (every other saved field sent back unchanged).
  - The right panel lists only the project's `running`, `in_progress`,
    `ready_for_review` and `ready_to_merge` workstreams (from the snapshot and
    live `workstream` messages), each with "Open Engineering", which switches
    this window to Engineering with that workstream selected. "Hide context"
    / "Show context" toggles it.
  - Writes: send (refusals, such as "No supported PM harness is available…",
    show under the composer and the draft stays), Stop, Apply / Dismiss a
    proposal, Approve / Reject one refinement proposal or all of them, open a
    breakout, set the autonomy policy. Screen-level writes show "…" while
    pending and the server's refusal in an error banner under the header.
- **Design**: the design tickets of the selected project tab, grouped and
  worded as the web's design studio (the list stays: it is the only way to
  pick a design, as the web's design sidebar is), and the selected ticket's
  review in one tab strip: Conversation (the chat with the pinned next
  step), History (versions and gate decisions; a row opens Options, Brief or
  Spec), and the web canvas rail's Options, Brief, Current state and Spec.
  The canvas tabs read the review record the chat's backend already loads
  on each refresh. Options shows the newest set's cards: a placeholder where
  the web renders the HTML preview, Reference (starts "About Name (id): " in
  the composer and switches to Conversation), Choose (`design.design.pick`,
  pending "Choosing…", refusals inline; the review is reread either way and
  a successful pick switches to Spec), and Full screen / Open gallery, which
  hand off to web. Brief and Spec render Markdown (an HTML spec is a
  placeholder with Full screen in web); Current state renders the grounding
  evidence; the provisional-grounding banner sits over the four canvas tabs
  with "Review current state". A blocked review shows `lastError` where a
  failed turn's error goes.
- The selected tab of each screen and the hidden context panel are kept in
  the `--state` file (`planningTab`, `designTab`, `planningContextHidden`).
- Still on the web side (**Open in web**): Return findings, the PM history
  popover's per-conversation titles, project planning settings beyond the
  autonomy policy, per-turn model choice (native picks a harness and sends its
  default model), refinement "Approve selected", Follow PM and the task focus
  panel, board edits (moves, new task, spawn, ignore), note editing and
  refinement; for design, rendered HTML previews, full screen, the gallery and
  earlier option sets, new design, start a design ticket that has no review,
  ticket status and editing. A conversation's draft is not kept when switching
  conversations.

## What the native Projects screen does today

`engineering/src/projects` (`ProjectsScreen`, hosted like Planning and
Design). The host passes the snapshot's projects and workstreams, the
harnesses and the providers (`set_data`), re-reads them after a write
(`ScreenEvent::Refresh`) and on the stream's `projects` / `runtime` hints; the
screen loads `/api/project-tasks` itself.

- **Portfolio** (`ProjectsOverview`): the title line and summary chips, search
  over name, slug, description, organisation and repository names, the stage
  filter chips with counts, the projects grouped by stage with the web's
  hints, and cards with stage badge, organisation, description, repository
  chips, metrics and activity. Empty and no-match states with New project /
  Clear filters. Cards reorder by drag (`on_drag` / `drag_over` /
  `can_drop` / `on_drop`): a card dropped on another card of the same stage
  takes its place in the global order, after it when dragged forward (the
  web's `dropOn`), and posts `project.reorder`. Cards only accept a drop from
  their own stage group, because the order inside a group is the global order
  filtered by stage; a cross-stage drop would move nothing visible. Nothing
  moves until the refreshed snapshot; a refusal shows under the filters.
  Like the web, the portfolio lists every project; the top bar's project tabs are not a filter here. "Import from Conductor" in the header opens the import
  dialog.
- **Project page** (`ProjectDetail`): the hero (stage, organisation, imported
  tag, description, metrics) and the web's eight tabs:
  - Overview: About (stage, source, workspaces, configuration keys, and the
    tab order with Earlier / Later, and ⌥← / ⌥→ anywhere on the page while
    no field is focused, which post `project.reorder` with the full order as
    the web's Alt+←/→ does; the screen keeps a focus handle in a
    `ProjectsScreen` key context, focused when a project opens or the page is
    clicked), planning tasks, recent
    workstreams. Rows open the Planning or Engineering screen on the project
    (a workstream row selects it).
  - Repositories: name, remote and base branch, provider and workstream
    counts; Manage repositories opens the dialog.
  - Harnesses: the instance cards, Enable all / Clear, default harness, a
    model per assigned harness (the live list, "Harness default", "Not
    set", and an unsupported saved model kept and flagged, never
    substituted), Refresh list (`harness.models.refresh`), stale-account and
    unsupported-model banners, and Save (`project.update {projectId,
    configuration}` with the canonical keys, legacy aliases removed, offline
    harnesses and their accounts kept).
  - Integrations (`projects/integrations.rs`, an `IntegrationsPanel` entity
    per open project): the web's Linear panel (team UUID, claim-as user, a
    masked API key that keeps the saved one when blank, the three sync
    toggles, Connect / Save connection → `project.integration.save`, Sync
    now → `project.integration.sync` with the per-issue error count, Remove
    connection → `project.integration.delete` after an inline confirmation
    in place of `window.confirm`), and the GitHub Issues panel: the
    repository picker (`GET …/github/repositories`, searched locally, opened
    by itself once a token exists and no repository is linked; choosing one
    saves it at once), claim-as login, excluded labels, toggles, Save / Sync
    / Remove, the needs-reauthorization banner, and the device flow (`POST
    …/oauth/start` with the current settings, the verification page opened
    through the shell's `open-external` or the platform, the user code with
    Copy code, Cancel, then `POST …/oauth/:flowId/poll` at once and every
    `max(5, intervalSeconds)` s until complete, denied, expired or
    unreachable). The poll is a task the panel holds, so leaving the tab or
    the project drops it. The connect button is disabled with the web's
    hint when `GET /api/integrations/github/oauth/status` says no client id
    is configured. Then forge providers and repository links.
  - Agents (`agents.rs`, `McpAccessPanel`): external MCP clients with the
    count granted to this project, a card per live client (granted / no
    access, token prefix and last use, the four scope checkboxes → `PUT
    /api/mcp/clients/:id/grants/:projectId`, Grant to this project / Revoke
    project access → `DELETE` of the grant, Rotate token, Revoke client),
    Create client (`POST /api/mcp/clients` granting every scope; Enter
    submits), the recent call log (`/api/mcp/calls?projectId=…&limit=12`)
    and revoked clients. A new or rotated token is shown once in a box with
    Copy (the system clipboard) and Done; it lives only in the panel's
    memory and is gone when the tab or project changes.
  - Rules and Skills: the web's static panels.
  - Design opens the native Design screen on the project.
- **New task** (`NewTaskDialog`, the hero's "+ New task"): the web's dialog
  and wording — Title, Objective with images, Risk, Harness (Auto, the ready
  harnesses the project allows, Scripted), the model picker for a concrete
  harness (live list, "Harness default", an unsupported choice kept and
  blocking Create, the catalogue line and Refresh / Retry), the allowed-harness
  hint, Harness config (ambient or an imported account with its usage and file
  count), Project (when there are several) and Repository (a select, the one
  repository with remote and base, or the "no repository yet" banner that
  disables Create). It starts on the open project and its default harness,
  model and account, and remembers a model or account per project+harness.
  Images come from "Attach image" (`prompt_for_paths`), files dropped on the
  objective (`ExternalPaths`, accent border while hovering) or a pasted image
  (⌘V with an image on the clipboard), with the web's limits and sentences and
  a thumbnail strip with ×. ⌘Enter creates; Enter in the objective is a
  newline. `task.create` is pending until the server answers; on success the
  dialog closes, the snapshot is re-read and Engineering opens on the new
  workstream (the web stays on Projects and only preselects it).
- **Project dialog** (`ProjectDialog`): create (name, description, stage,
  optional first repository → `project.create`, then the new project opens)
  and settings (`project.update`; repositories: Remove →
  `project.removeRepository`, disabled while it has workstreams; Assign an
  existing repository → `project.assignRepository` with the web's result
  sentence; Add repository → `project.addRepository`).
- **Import from Conductor** (`import.rs`, `ImportProjectsDialog`): reads
  `GET /api/import/conductor`, then either the unavailable detail with the
  `CONDUCTOR_DB_PATH` hint, or the repository and open/imported counts, the
  database path, search, Active only / Select all / None, and the
  repositories grouped by organisation (checkbox, hidden / imported tags,
  workspace line, the reason a row cannot be imported, last activity).
  New, available, visible repositories start ticked. Import N projects →
  `project.importConductor {externalIds, includeHidden: false}`, then the
  snapshot is re-read and the first imported project becomes the project
  tab; Re-sync N → `project.syncConductor` with the web's totals sentence;
  Refresh re-reads the catalog.
- Every write is pending until the server answers, shows the server's
  refusal inline, and changes nothing before the refreshed snapshot.

Still on the web side: the shell's ⌘I menu item (it still opens the web's
import dialog; the native one is the portfolio's button), the top bar's
project filter menu (organisations, active only, search), and opening a
planning task's detail (rows open the Planning screen).

### End-to-end checks

A hosted surface started with `AUTOPILOT_NATIVE_TEST_INPUT=1` accepts
`test-input` messages (`click {x, y}` in window points, `scroll {x, y, dy}`,
`drag {x, y, to_x, to_y}` (press, eight held moves, release), `text`, `keys`) on stdin, and `capture {path}` writes a PNG of the window.
Clicks and scrolls are real NSEvents sent to the content view from a
main-thread task (a scroll is a mouse move then a pixel scroll-wheel event;
sent inside a GPUI update it is dropped), and keys go
through GPUI's keystroke dispatch, so a check exercises the same hit-testing,
focus and IME paths as a user. Events posted from outside the process
(`CGEventPostToPid`) did not reliably reach an accessory GPUI window. Without
the variable, the surface ignores `test-input`. A window that receives
test input floats above other apps' windows: macOS stops drawing an occluded
window, and an accessory app cannot always take focus, so a check would act
on, and capture, a stale frame.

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

1. Add the screen to `Screen::NATIVE_CAPABLE` and give it a GPUI view. Planning
   and Design are entities hosted by the same window (`EngineeringView`
   switches on `screen`, keeps the shell, and forwards stream messages to
   them), which is the shape the next screen should take.
2. Add any endpoints it reads to `autopilot_shared::api`, and pure
   formatting to `present`, with tests.
3. Hand off what is not implemented yet with
   `navigate { implementation: "web" }`. The web screen keeps working, so a
   screen can migrate one interaction at a time.
4. Promote write actions by POSTing the existing `/api/commands`. No new
   server API is needed for parity.

Next: board edits. Design's rendered HTML/image previews stay
in the webview (full screen, gallery); the native Options tab picks a design
without them.

## Development

```sh
pnpm native:build          # cargo build apps/native (debug)
pnpm native:test           # autopilot-shared unit tests
pnpm native:clippy
cargo run -p autopilot-ui --example gallery   # in apps/native: every UI component
pnpm native:run -- --api http://127.0.0.1:3001 [--screen planning|design] [--workstream ws_…] [--tab changes]
pnpm app:native            # build + run the desktop app with native engineering

# Against a remote or token-protected control plane: the same commands, with
# the token in the environment (never as an argument).
AUTOPILOT_API_TOKEN=… pnpm native:run -- --api https://autopilot.example
AUTOPILOT_REMOTE_URL=https://autopilot.example AUTOPILOT_API_TOKEN=… pnpm app:native
```

`--capture <png> [--capture-delay-ms N] [--exit-after-capture]` writes a
screenshot of the native window. To drive a session end to end, play the
shell's side of the protocol: start the binary with `--ipc` and
`AUTOPILOT_NATIVE_TEST_INPUT=1`, write `test-input` and `capture` lines to
its stdin, and read its `navigate` / `open-external` lines from stdout. macOS lets a process read its own windows
without the Screen Recording permission. `--state <file>` is where the view
keeps its last workstream and tab, the project tab and the sidebar sections
the user opened or closed. The shell passes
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
