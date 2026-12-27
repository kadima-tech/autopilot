# The native app: GPUI

Status: Engineering, Planning, Design and Projects are implemented natively
in GPUI, in one window. The native app is its own process and command
(`pnpm native`) and is the only client. The TypeScript workbench has been
removed, and so have the Tauri and Electron shells that hosted it.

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

## Chosen model: one native app over the API

```
 Native app (pnpm native)
 apps/native: autopilot-engineering
 GPUI window, menus, Dock badge,
 menu-bar item, notifications
 scripts/native.mjs starts the stack
        │ HTTP + SSE /api
        ▼
 autopilot-server (apps/server)
```

- **Installed plugins.** `pnpm native` also builds in the installed plugins
  approved on this computer (`scripts/plugins.mjs`, `pnpm native:plugins`);
  see "Installing a plugin's client code on a computer" in
  `06-plugin-architecture.md`. `AUTOPILOT_NATIVE_SUPPORT_DIR` names another
  folder for the app's own files (state, approvals, fetched plugins).
- **`pnpm native`** (`scripts/native.mjs`) builds `autopilot-engineering`,
  attaches to a healthy local API on `PORT` (3001) or starts the stack with
  `scripts/dev.mjs` (and stops it when the window closes), then runs the
  binary with `--api`. On macOS it first wraps the binary in
  `target/<profile>/Autopilot.app` (bundle id `tech.kadima.autopilot.native`,
  ad-hoc signed), because macOS delivers notifications only to a process with
  a bundle identifier. `--release` builds the release binary; other arguments
  pass through (`pnpm native -- --screen projects`). `AUTOPILOT_API_URL`
  (plus `AUTOPILOT_API_TOKEN`) points it at a remote control plane instead and
  starts nothing.
- **A normal app.** The binary has a Dock icon, ⌘-Tab entry and its own menu
  bar (Autopilot → Quit, File → Capture a Note… (⌘⇧M, see Capture below) and
  Import Projects… (⌘I: the Projects screen's Conductor import, from any
  screen), View → Engineering / Planning / Projects / Design, Window → Close).
  Closing the last window quits.
- **Attention outside the window** (`engineering/src/desktop.rs`, rules in
  `autopilot_shared::attention`). The view recomputes what needs attention
  whenever the stream delivers a snapshot or a workstream; there is no extra
  polling. The Dock badge shows the count (99+ above 99). A menu-bar item shows
  the same count next to the template icon, and its menu lists up to 12 items
  (urgent first, marked ●; a row opens its workstream), then Capture a Note…
  (brings the window forward with the quick capture open, which is how a note
  is captured from anywhere on the Mac), Show Autopilot and Quit. A notification is posted only for items that are new since the last
  update and only while the app is in the background; the first update is a
  baseline, so launching never replays the backlog. Several new items become one
  notification, and clicking it opens the first item's workstream.
  `AUTOPILOT_NO_NOTIFICATIONS=1` keeps the badge and menu-bar item only. A bare
  binary (not in a bundle) skips notifications and logs why.
- **Control channel (tests only).** With `--control`, the binary reads
  newline-delimited JSON on stdin, each line prefixed `@autopilot `:
  `show {route}`, `hide`, `quit`, `capture {path}` and `test-input {input}`
  (see End-to-end checks). It writes `ready {screen}` to stdout once the
  window is up. A closed stdin quits, so a driver that dies leaves no
  window behind.

### Crate layout (`apps/native`, one Cargo workspace)

| Crate | Path | GPUI | Role |
|---|---|---|---|
| `autopilot-shared` | `shared/` | no | API client, SSE stream, routing, theme tokens, pure presentation |
| `autopilot-ui` | `ui/` | yes | The component library every native screen builds from |
| `autopilot-chat` | `chat/` | yes | The one chat module: timeline, composer, widget registry, over a pluggable source |
| `autopilot-voice` | `voice/` | no | Voice mode's engines, the only crate that links `sherpa-onnx` and `cpal`: the microphone (`audio.rs`), what every chunk of audio goes through behind the `WakeDetector` and `SpeechGate` traits (`pipeline.rs`), those traits on the downloaded models (`sherpa.rs`), the listening thread (`listener.rs`), `SpeechToText` and its engines (`stt.rs`) and `TextToSpeech` through `say` (`tts.rs`). Only the host crate depends on it |
| `autopilot-plugin` | `plugin/` | yes | The seam between the host and its plugins: `Plugin`, `Registry`, the `View` trait, `Intent`, the `Host` handle and the shared `Workspace` data. See [06-plugin-architecture.md](06-plugin-architecture.md) |
| `autopilot-kit` | `kit/` | yes | What the built-in views share, so no view depends on another: `screen.rs` (the layout pieces, `fetch` / `fetch_in`, the one way a view runs a request off the UI thread, and the events a built-in screen sends the host), `cards.rs`, `panel.rs`, the workstream sidebar (`sidebar.rs`, `nav.rs`), the workstream chat's own widgets (`widgets.rs`: pull request and attention), and the dialogs more than one view opens (`new_task.rs`, `harness_editor.rs`) |
| `autopilot-plugin-engineering` | `plugins/engineering/` | yes | The Engineering view (`view.rs`: the `EngineeringScreen` struct, constructor and `Render`; its sidebar in `view/chrome.rs`; the workstream detail, its header actions, the read-only Run context inspector and the Changes and Memory tabs with their writes in `view/detail.rs`; its workstream list, selection and what the stream says about them in `view/data.rs`), its chat backend (`backend.rs`) and the "Continue in a new workstream" dialog (`fork.rs`) |
| `autopilot-plugin-planning` | `plugins/planning/` | yes | The Planning view: the screen's state, loads and `Render` in `lib.rs`, the chat backend in `backend.rs`, conversation picking, breakouts and autonomy in `conversations.rs`, the header in `header.rs`, the Memory tab in `memory.rs`, the other tabs in `tabs.rs`, and the Board in `board.rs` with `board/{toolbar,column,card,drag}.rs` |
| `autopilot-plugin-design` | `plugins/design/` | yes | The Design view: the canvas tabs in `canvas.rs`, the live previews, gallery and full-screen viewer in `preview.rs`, and the inline answer form for a turn's questions in `questions.rs` (its wording and reply in `shared/src/design/questions.rs`) |
| `autopilot-plugin-canvas` | `plugins/canvas/` | yes | The Canvas view: the design canvas the user and the design agent edit with the same operations. The read model, link routing and operation payloads in `model.rs` (tested), the infinite canvas and its input in `board.rs`, frame sheets in `sheet.rs`, the inspector (Inspect, Patterns) in `inspector.rs`, the Agent tab and the composer docked at the bottom of both tabs in `agent.rs`, Full screen, Play, History and Compare in `overlays.rs`. Design tickets are picked up from the canvas (`ticket.rs`, wording and rules in `tickets.rs`, tested): open tickets are listed in the inspector, the app views they are about glow amber, and opening one shows its isolated canvas (rounds of proposals as columns, newest at the right) paired with the ticket's own design sub-agent, which is grounded in the application canvas (its canvas read returns whole the app screens the ticket affects: the view it was picked up for, then the screens its design context names, plus every other app screen to read on request); the application canvas is unchanged until a proposal is approved through the design gate. A proposal is chosen ("Use this"), then approved ("Approve this design"): approving checks that the project's workflow carries `design.approved` from the Canvas node to engineering, then pins the proposal as the design ticket's approved spec on its feature ticket (the G3 pin path the studio uses) and closes the ticket; when it cannot, the reason stays over the canvas with Try again and the choice is kept. A design frame's element tree (`design/`: the lenient model, tokens and node operations in `mod.rs`, Figma-style auto-layout in `layout.rs`, the interface rules in `rules.rs`, all tested) is drawn natively by `artboard.rs` and edited element by element in `elements.rs` (layers, properties, insert, order, rule issues). The artboard turns a layout into a list of marks once (cached with the layout) and paints each screen as one element at the zoom's scale; a click is found in the layout (`layout::hit`), text too small to read is drawn as bars, and the board builds only the frames, rooms and links on screen. `bench.rs` measures it: `AUTOPILOT_CANVAS_METER=1` prints each zoom's or pan's frame times, `AUTOPILOT_CANVAS_BENCH=1` runs a scripted zoom and pan sweep (`node scripts/canvas-bench.mjs <api> <project>`, after seeding with `scripts/canvas-seed.mjs`), and `AUTOPILOT_CANVAS_ZOOM=<factor>` opens the first Fit zoomed, for captures. Its server half is `plugins/canvas` (`design.ts` is the element schema and `DESIGN_TOKENS`) |
| `autopilot-plugin-projects` | `plugins/projects/` | yes | The Projects view: the Head of Product in `supervisor/`, the portfolio in `overview.rs`, a project's page (header, area strip, Overview) in `detail.rs` and its grouped Settings in `settings.rs`, laid out by `shared/src/projects/sections.rs`; the shared tools' editor and grant dialogs in `tools/{editor,grant}.rs`. Its Integrations tab shows the panels the tracker plugins contribute |
| `autopilot-plugin-requests` | `plugins/requests/` | yes | The page of a request that waits on the user, and the Handled history (`screen.rs`: what is open, drafts, reads and writes; `body.rs`: what each kind shows as proof; `handled.rs`). What each kind offers is in `shared/src/request_page.rs` |
| `autopilot-plugin-linear`, `autopilot-plugin-github` | `plugins/linear/`, `plugins/github/` | yes | The client halves of the Linear and GitHub plugins: each tracker's connection panel in a project's Integrations tab |
| `autopilot-plugin-settings` | `plugins/settings/` | yes | The Settings view, which the layout places in the Preferences window |
| `autopilot-plugin-workspace` | `plugins/workspace/` | yes | Settings → Layout and Settings → Plugins, contributed into the Settings view's section slot. The rules behind them are in `shared/src/layout_edit.rs` |
| `autopilot-engineering` | `engineering/` | yes | The app binary: entry point (`main.rs`), the test control channel (`control.rs`), the host window (`host.rs`, `host/`: the snapshot, live stream, control channel and state file in `host/data.rs`; views, intents, menus and shortcuts from the layout in `host/views.rs`, which also lists the plugins compiled into the build; the project tabs, top bar and status bar in `host/chrome.rs`; the palette and New task in `host/overlays.rs`) drawn with its chrome components (`shell/`), global note capture (`capture.rs`), the bug reporter, the harness/usage popover and the Preferences window |

Dependencies point one way: `engineering → plugins/* → kit → plugin → ui →
shared`, with `kit → chat → ui` and `engineering → voice → shared`. No plugin crate depends on another; what two
of them need lives in `kit`. A screen holds data and decides what to show; it
does not style primitives itself. Each built-in screen is a plugin: its
`plugin.rs` registers it as a view and adapts it to the host.

### Shared pieces (`apps/native/shared`, crate `autopilot-shared`)

| Module | What it shares |
|---|---|
| `chat` | The unified chat model, mirrored from `crates/contracts/src/chat.rs` with its field names: `ChatSpec`, `ComposerSpec`, `ChatEntry`, `ChatActivity`, `ChatView`, `WidgetKind` (unknown kinds kept as `Other`). There is no projector: the control plane projects every chat. Plus `workstream_composer` (the contracts' `WORKSTREAM_COMPOSER`), `turn_status` (the state of the latest turn, from its status and entries), and `transcript_items`, which folds consecutive PM reports that need a decision into one expandable stack |
| `planning` | `/api/projects/:id/planning` (conversations, breakouts, autonomy, plan), `/api/planning/conversations/:id` (events and actions for History), `/api/projects/:id/notes`, creating a PM conversation, and the web's planning writes (`messages` with a request key and optional harness, `stop`, `actions/:id`, `refinements/:id/decisions`, `breakouts`, `PUT …/planning/settings` via `autonomy_settings`); the web's planning/breakout composer specs; `PlanningTab`; the active-work filter (`active_work`); the card targets (`PlanningTarget`), `open_decisions`, card wording (`action_title`, `apply_label`, `outcome_title`) and `history_entry` (a port of `planningHistoryEntry`); `planning::board`, the board's filters and scopes (`filterProjectTasks`, `taskAssignedTo`, `isTaskReadyToPickUp`), counts and wording, `assignee_initials`, and its moves (`reorderProjectTaskIds`, drop position and trigger, the `projectTask.reorder` / `.assign` / `.ignore` payloads, and `move_error` for a move that did not save) |
| `design` | `/api/project-tasks` and `/api/design/reviews/:id` (versions with their artifacts, options, grounding, current state, gates, pinned spec); the design list's grouping and row wording (`design_tasks`, `design_groups`, `row_meta`, ports of `DesignWorkspace`); the planning board's columns and card wording (`board_columns`, `column_status`, `source_label`, `progress_label`, `stats_label`, ports of `ProjectTaskBoard`); `DesignTab`; `visual_options` (a port of the canvas's `visualOptions`), `pick_command` (`design.design.pick`), `reference_draft`, the grounding tag and warning; the review's `next_step` and its `/api/commands` call (`step_command`), `message_payload` and `design_composer`; `design::preview`: the viewer's `Proposal` (a port of `DesignProposal` with `from_option` / `from_version` and the format labels and hints), `preview_document` (the web's content security policy in front of the agent's HTML), the preview navigation policy, image artifact sources (`images::image_bytes` reads `/api/attachments/…` with the token) and gallery stepping |
| `api` | Typed, lenient client for `/api/chat/:surface/:id` (`chat_view`, entries already projected by the server), `/api/snapshot` (projects, workstreams, runtimes), `/api/workstreams[/:id]`, `/api/workstreams/:id/events`, `/api/workstreams/:id/diff`, `/api/runtimes`, `/api/harnesses` (with imported profiles) and `/api/providers`. `Project` carries the full `ProjectView` (stage, description, repositories with remote and default branch, counts, configuration, integrations, activity). Types mirror `crates/contracts`, but only the rendered fields. Malformed rows are dropped, not fatal. Every `/api/commands` call a screen shows the outcome of goes through `run_command` / `command_outcome` (the result, else the server's refusal, else the caller's fallback), and a settings panel words a failed request with `ApiError::panel_message` |
| `de` | The lenient field readers every type uses (`string`, `opt_string`, `number`, `float`, `flag`, `vec`, `opt`, `object`) and `text` / `text_at`, JavaScript's `String(value)` for a scalar JSON field |
| `stream` | The `/api/stream` SSE feed the web store uses: replay from cursor, `snapshot` / `workstream` / `event` messages, `note-capture` (one capture) and `note-captures` (re-read the list), and the `planning`, `design` and `chat` refetch hints, reconnect with backoff from the last seq |
| `projects` | The Projects screen's rules: `Stage` (order, labels, hints), the portfolio summary, search haystack, stage filter and grouping (`Portfolio`, `filter_portfolio`, `stage_groups`, `card_activity`, ports of `ProjectsOverview.tsx`); the project page's tabs, rows and integration pills (`DetailTab`, `project_tasks`, `project_workstreams`, `linear_status`, `github_status`); `harness`: the Harnesses tab's draft/toggle/save rules of `ProjectDetail.tsx` (instances, catalogs and labels come from the shared `harness` module); `form`: the dialog's validation and `project.create` / `project.update` / `project.addRepository` / `removeRepository` / `assignRepository` payloads and the `project.reorder` order (`step` for ⌥←/→, `drop_on` for a dragged card, a port of `ProjectTabs.dropOn`); `mcp`: the Agents tab's clients, grants and call rows, scope toggling, the web panel's sentences and the `/api/mcp/*` requests (`McpAccessPanel.tsx`); `conductor`: the Conductor catalog, default / Active only / Select all selections, search and organisation grouping, and the `project.importConductor` / `project.syncConductor` payloads and result sentences (`ImportProjectsDialog.tsx`); `integrations`: the Linear and GitHub Issues form drafts and their `project.integration.save` / `sync` / `delete` payloads, `projectTaskDelivery` (`task_delivery`), the sync and last-synced lines and the GitHub account wording; `github`: the OAuth device flow (`DeviceFlow`, `OAuthPoll`, the `Reconnect` state machine with the web's messages, `poll_delay` of at least 5 s), the repository list and its search, and the `/api/integrations/github/oauth/status` and `/api/projects/:id/integrations/github/{repositories,oauth/start,oauth/:flowId/poll}` calls; `new_task`: the New task dialog's project, repository, risk, validation and `task.create` payload (`NewTaskDialog.tsx`), with its `HarnessSelection`; `fork`: "Continue in new workstream" (`DetailPane.tsx`): when it is offered, the stopped banner, the wording, the "Same as this run" label, the selection (`ForkDraft`) and the `workstream.forkTranscript` payload; `new_design`: the New design dialog's wording, starting project, screens list, the `projectTask.create` payload with Needs design and finding the design ticket it made (`created_design`, `NewDesignDialog.tsx`) |
| `attention` | What needs attention across non-archived workstreams, without the failures that the project manager may still resolve (`withProjectManager`) (keyed by workstream and dedupe key, urgent first), the `Tracker` that treats the first update as a baseline and reports only additions, and the badge, summary and notification wording (a port of the Tauri shell's `attention.rs`) |
| `bug_report` | The bug report's context (a port of `buildBugReportContext` and `bugReportRoute`, shell `native`), `Environment::detect` and its testable parts (`os_name`, `user_agent`, `language`, `time_zone`, `viewport`), wording, `GET /api/version`, the `POST /api/bug-reports` body and result, `format_bytes`, and the recent-error log that `ApiClient` feeds |
| `capture` | A rough note from anywhere: `NoteCaptureView` (status, routing, candidates), `GET /api/note-captures`, the `note.capture` / `note.capture.resolve` / `note.capture.retry` / `note.capture.ack` payloads, `MAX_BODY`, `upsert` (newest 30), the filed `Toast` (shown for `NOTICE_SECS`, an older timer never hides a newer one), and the web's wording from `lib/noteCapture.ts` (`destination`, `notice`, `prompt`, `routing_label`, `unresolved`) |
| `attachments` | Image attachments before a command is sent: `MAX_ATTACHMENT*`, the accepted types, the web's refusal sentences (`useAttachments`), `formatSize` and the `{name, mimeType, data}` base64 payload |
| `images` | Images already on the control plane: `AttachmentRef` / `ImageOutput` read from entries (`attachment_refs`, `image_outputs`, a port of `parseImageOutputs`), `attachment_path` (`attachmentUrl`), `ApiClient::image_bytes` / `attachment` (with the token, 32 MB cap), `parse_mentions` / `attachment_for_mention` (the contracts' `@⟦name⟧(attachment:id)` helpers), `prompt_layout` (`UserMessage`: mention chips inline outside code fences, the rest in the thumbnail row), the viewer's wrap-around `next_index` / `previous_index` (`ImagePreview`), and `image_dimensions` / `fit_within` for thumbnail sizes |
| `surface` | `Screen`, `Route` and its web deep link, the `--state` file (`ViewState`), and the `--control` line protocol |
| `open_work` | The runs that have not ended (`GET /api/placements`): the ones that wait, the ones on a computer, and the line each row says, with the computer an agent moved a run from |
| `live_work` | How an agent's work stands now (`GET /api/workstreams/{id}/agents`): its word and tone, what it waits for, where it moved from, the step that is open, whom a message can go to; and the evidence tile and started card made of it |
| `device_templates` | What computers make devices from (`/api/device-templates`): each row's line, which can be deleted, and the dialog's fields checked with the server's own rule |
| `pending` | What waits for the user: `GET /api/pending` read leniently (`Request`), where each request opens (`Destination`), `next` (the oldest after the one last opened, wrapping, and still right when that one was handled) the count's wording, and `Handled`, one page of `GET /api/pending/handled` |
| `request_page` | What a request's page says and offers: `Request::offers` (the buttons of each kind, with the write each sends and why it is held back), `form_write` (feedback and answers), the badge, the lines about an approval that newer commits made stale, `condensed` (the diff preview) and `question` (the options behind an approval, for the workstream header) |
| `shell` | The new layout's rules: `ShellKind`, the top-bar tabs from the project's workflow (`tabs`: four fixed, one more per step with its own view), which tab a `Place` belongs to, and the breadcrumb. The sidebar's rows, their order, folding and keyboard steps are in `present::project_tree` |
| `terminal_drawer` | The terminal drawer's rules: where a shell can open (`spots`), and the open shells, the chosen spot and the shell on screen (`Shells`), which no view, project or layout change ends. |
| `theme` | The `:root` tokens, `.pill.<status>` and `.board-column-dot.<status>` colours. A test parses `theme.tokens.css` and fails on drift |
| `present` | Status labels and `workstream_tone` (the web's `statusTone`), `harness_tone` (a harness's dot from its install status), `short` (the one rule for a label cut to one line: whitespace collapsed, at most `max` characters ending in "…"), `plural` / `count_noun`, relative and local time, unified-diff parsing, the sidebar's status groups and row subtitles (`sidebar_groups`, `SidebarRow::sub`, ports of `Sidebar.tsx`), the project-tab filter (`filter_projects`, `project_filter`, `ProjectScope`, ports of `store.ts`), the explicit open-project set (`OpenProjects`, persisted tab order, switcher rows and search), the close guard (`close_guard`, `CloseGuard`) and overflow split (`tab_layout`), the harness login command and runtime status (`login_command`, `runtimes_online`) and `palette`: the command palette's items, filter (trimmed, case-insensitive substring, twelve rows) and active row (`palette_items`, `filter_palette`, `step_active`, a port of `CommandPalette.tsx`) |
| `markdown` | Agent Markdown as a block/span tree for native layout; a `ptask_…` id in prose is its own span carrying the id (never in code or an existing link) |
| `refs` | References in chat text: `find` (the id scanner for `ptask_`, `ws_`, `run_`, `paction_` and `pnote_` ids), `only_references` (a code span that is only ids resolves; a command line stays code), `RefDirectory` (tasks from the board read, rebuilt on every `board` / `projects` event; the other kinds looked up in batches through `GET /api/references` and re-read on those events) and `Resolved` (a name, `loading workstream…` or `unavailable note`; the id is never the label, only the tooltip) |
| `usage` | Recorded run usage and harness health: the status bar's compact allowance and the popover's wording, the workstream header's all-runs usage line, `HarnessHealth` and its `tone`, `ActiveHarness::allowance` (the active instance's plan/windows) and `account_tone` (an account's dot) |
| `actions` | Which write action a workstream offers (`workspaceAction`) and the `/api/commands` payloads |

Nothing outside `apps/native` depends on these crates.

### Harness and model choice (`shared/src/harness`, `ui/src/harness_picker.rs`)

One module decides what every native surface offers, labels, validates and
sends for a harness and a model; nothing else defines them.

| Module | What it holds |
|---|---|
| `harness::policy` | `HarnessPolicy` (`projectHarnessPolicy` with the legacy keys), `allows_harness`, `account`, `model` (`projectAllowsHarness`, `projectHarnessAccount`, `projectHarnessModel`) |
| `harness::instances` | `HarnessInstanceOption` (a ready harness × account) and `harness_instance_options` (the configured accounts, the project's assigned one first; harnesses that are not ready, not allowed or have no configured account are left out, and a computer's own sign-in is never an option), `found_candidates` (the sign-ins and folders computers have that are not accounts, for Settings → Accounts), `harness_instance_key`, the one label (`label()` "Harness · account", `label_with_usage()`), `harness_accounts` (every account of one harness, for the Harnesses tab), `find_instance` / `run_label` (what a run or turn used) and `usage_summary` |
| `harness::catalog` | The port of `apps/web/src/lib/models.ts`: `safe_catalog`, `catalog_for_adapter` (the harness row's catalog while it has models, else the best runtime report in `capabilities.harnesses`, else the legacy flat `capabilities.models`, else an explicit unavailable catalog), `CatalogState` (ready / stale / unavailable / unusable), `model_support`, `model_options` and `model_option_label` (`ModelPicker`'s options), `catalog_freshness`, `status_notes` (`ModelCatalogStatus`), `refresh_label` and the `harness.models.refresh` payload |
| `harness::selection` | `HarnessSelection` (an `InstanceChoice` — the surface default, an instance key or Scripted — and a model) with `PickerSpec` per surface (`chat`, `new_task`, `fork`, `project_harness`). Defaults resolve in one place: an explicit choice, else `project_default` (the project's default harness on its assigned account and saved model), else `from_run` (the last run or turn, its account defaulting to the project's assigned one). `choose` resets the model to the one last picked for that instance, else the project's saved model, else the surface's reset value. `support` / `blocking_error` / `advisory` validate against the live catalog (unsupported blocks, unavailable warns), `request` builds `{adapter, profileId, model}` (`ModelWire::Qualified` sends `{adapter}/default` where the API needs it), and `view` builds the `PickerView` the picker renders |

`autopilot_ui::harness_picker` holds the GPUI side. `HarnessCatalog` is one
app-wide entity (a GPUI global installed by the engineering view) with
`/api/harnesses`, `/api/runtimes`, each project's policy and which catalogs are
being refreshed; the view's machine poll and the `runtime` stream hint reload
it, and every picker and chat source observes it, so all pickers show the same
models and the same Refresh state. `refresh_models` posts
`harness.models.refresh` and then re-reads the catalog, as the web's
`refreshHarnessModels`. `HarnessPicker` renders a `PickerView` as two
**Select**s (instance, model) with the status lines and Refresh / Retry, either
as stacked fields or as the composer's inline row.

| Surface | Spec | Sends |
|---|---|---|
| Planning / breakout composer | `chat` (project default, the allowed instances) | `messages` `{adapter, profileId?, model}` once picked |
| Design composer | `chat` | `design.message.send` `{harness, profileId?, model}` once picked |
| Workstream composer | `chat`, fixed (the run's instance and model, disabled) | nothing: a follow-up keeps its harness |
| New task | `new_task` (Auto, instances, Scripted) | `task.create` `{adapter?, profileId?, model?}` |
| Continue in new workstream | `fork` (Same as this run, instances, Scripted) | `workstream.forkTranscript` `{adapter?, profileId, model ({adapter}/default)}` |
| Project Harnesses tab | `project_harness(adapter)` per assigned harness (its accounts, its model with "Not set") | the draft's `harnessAccounts` / `harnessModels` via `project.update` |
| Status bar | `run_label` of the active turn or run | — |

The New design dialog has no harness choice (as on the web). The routing
policy editor's model fields read the routing catalog (`/api/routing/*`), not
harness instances, and are unchanged.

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
| `button` | `Button` (plain / primary / danger; disabled; pending with `label…` or a custom pending label; `explains_when_disabled`; a `trailing` element such as a `Count`), `pending_label` |
| `badge` | `Pill` (status colours), `Tag`, `Count` (neutral / attention / warning), `Keycap`, `mono`, `role_label` (the speaker above a message) |
| `status_dot` | `StatusDot` (live / idle / warning / error / accent); `DotTone::from(present::Tone)`, the one mapping every dot goes through (rules return a `Tone`) |
| `banner` | `Banner::error` / `Banner::neutral` / `Banner::warning`, optional trailing action |
| `empty_note` | `EmptyNote` (pane) and `.compact()` (inside a group) |
| `panel` | `Panel`: a `Styled` + `ParentElement` flex column on `Surface::{Panel, Raised, Well}` |
| `choice` | `Tabs` (underlined strip) and `Segmented`, sharing the `ChoiceBuilder` trait (`item`, `items`, `count`, `selected`, `on_select`) |
| `collapsible` | `Collapsible`: group head with chevron, label, count and trailing slot; body while open; `on_toggle` |
| `disclosure` | `Disclosure`: a quiet summary line with a ▶/▼ marker that opens into its children (a tab stop; Enter or Space toggles; no marker without `on_toggle`), and `nested(child)`, one level of the tree behind a hairline rule. The transcript's activity tree |
| `code_block` | `code_block(text)`: a bordered `--panel` block of wrapping mono text, and `code_frame()`, the frame alone for rows such as a diff |
| `diff` | `diff_row(parsed, ix)` and `DIFF_ROW_HEIGHT`: one row of a `present::parse_patch` diff. The Changes tab and an edit in the transcript draw the same rows |
| `ring` | `Ring::new(running)`: the status line's 12px ring, round and accent while running, square and dim otherwise |
| `list` | `SelectableList` (virtualised `uniform_list` with selection chrome, click and ↓/j ↑/k), the `SelectNext` / `SelectPrevious` actions, `bindings(context)` and the pure `step` |
| `text_input` | `TextInput`, the field entity (IME, selection, clipboard; Enter / ⌘Enter emit `InputEvent::Submit`, never while an IME composition is open). `.multiline(rows)` wraps, grows to `rows`, then scrolls; Shift+Enter inserts a newline and ↑/↓ move between rows. `.min_rows(n)` starts it taller, `.max_len(n)` caps it at n UTF-16 units like `maxLength`. `.secret()` masks the content (one `*` per byte, so offsets stay aligned) and refuses copy and cut |
| `markdown` | `markdown::render(text, id, &LinkHandler)`; the host decides what a link click does. `LinkHandler::new(open_url).with_tasks(directory, open_task).with_references(wake, open)` resolves references as they are laid out; ids it cannot name yet are queued in the directory and `wake` tells the host to look them up |
| `chip` | `Chip` (stage filters, summary figures, repository chips; dot, figure, count, active, dashed) and `StageBadge` (a project stage in `Theme::stage` colours) |
| `select` | `Select`: a dropdown whose chosen value is controlled and whose open state lives in the element |
| `popover` | A floating panel by its trigger: `popover(id, window, on_dismiss, panel)` returns the click-away backdrop and the anchored panel (deferred above the screen), `popover_above` opens upward (`Select::upward`, the composer's harness picker), and `surface(id)` / `surface_above(id)` is the panel's bordered surface that covers web previews. `Select`, the top bar's overflow menu and the project switcher use it |
| `form` | `Field` (label, control, hint), `Checkbox`, `hint_text`, `section_title` |
| `path_field` | `PathField`: a `TextInput` with a "Choose…" folder picker and a folder drop target with a drag-over state; emits `FolderPicked`, and `input()` is the field to read and observe. What the text means (`~`, `file://`, a URL) is the caller's: `shared::projects::checkout` |
| `attachments` | `DraftImages` (a draft's images with their thumbnails, `add` / `add_read` / `remove` / `clear`, the chip `strip` and `error_line`), `read_files` (run off the UI thread), `clipboard_images` and the picker options; the chat composer and the New task dialog share it |
| `images` | `init(client)` installs one store for the app that reads `/api/attachments/:id` off the UI thread and keeps up to 120 finished images by id, so a re-render never fetches again; `attachment(id)` returns `Picture::{Loading, Ready, Failed}`; `decode(bytes)` turns bytes read elsewhere (the design viewer's images) into the same `Picture`; `picture_element` and `thumbnail` draw it scaled down, with a placeholder while loading or on failure |
| `image_viewer` | `ImageViewer`: the web's `ImagePreview` over the window (deferred, calls `web_preview::cover()`), ← / → wrap, Escape / ✕ / backdrop close; the owner keeps the index and a focus handle and restores focus on close |
| `dialog` | `Dialog`: a modal over the window (title and close, scrolling body, footer; `.wide()` or `.width(px)`). Not deferred, because GPUI cannot nest deferred draws and a `Select` inside defers its menu; render it last in the screen |
| `harness` | `capture`, the one way a native window becomes an image (see "How a window is captured"), with `capture_after` / `capture_to` / `capture_png` over it and `fixture_flags` for an example's command line; replay of `test-input` messages, for any native window |
| `harness_picker` | `HarnessCatalog` and `HarnessPicker` (see "Harness and model choice") |

`autopilot_ui::init(cx)` registers the field and list key bindings. A screen
whose root keeps focus binds `list::bindings("<its context>")` and moves the
selection with `list::step`, as the engineering view does. `cargo run -p
autopilot-ui --example gallery [-- --capture out.png]` shows every component
in its states, and `--example web_preview` a web preview inside a GPUI frame.

### The chat module (`apps/native/chat`, crate `autopilot-chat`)

Every native chat is one module, so a workstream, a planning conversation
and a design review look and behave the same. A feature plugs in three
things; the chat owns everything else:

- **A source.** `ChatSource` is implemented on an entity that owns the data
  and the writes: `view() -> &ChatViewModel` (entries, pinned entries, turn,
  locked, has_older, loading, error, open decisions), `composer() ->
  &ComposerSpec`, optional `spec() -> &ChatSpec`, `send(text, attachments,
  SendMode)` (attachments are empty unless the composer spec takes them),
  optional `stop()`, `decide(target, decision)` and `load_older()`. Writes
  return `Task<Outcome>` (`Result<Option<note>, error>`). The harnesses a chat
  may use, its tools and its system prompt are server-side; a source carries
  them in its `ChatSpec` for display only.
- **The transcript.** `timeline::render` walks the entries with `transcript_items`: a run of at least two consecutive `pm.report` decisions becomes one `Collapsible` "Decision logs" row with a warning count, opening into the full report cards. A lone decision or an informational report stays a card, and any other entry breaks the run, so the order is unchanged.
- **Widgets.** `ChatWidget { kind(), render(entry, &WidgetCx, …) }` registered
  in a `WidgetRegistry`, keyed by the entry's `WidgetKind`, or for non-widget
  entries by `prompt` / `answer` / `line` / `thinking` / `activity`. Anything
  without a widget gets the fallback (its event type, faint mono), so a new
  kind never vanishes. `widgets::builtins()` covers prompt, answer, line,
  thinking, the activity tree, approval (Approve / Deny through `decide`; a
  choice card with the options for a discovery's approaches and an agent's
  question, `shared/src/chat/choice.rs`),
  run status (with a completed run's screenshots), image, diff summary and
  the rest of the agent's stream (`widgets/agent_stream.rs`: progress,
  commit, test; plus the file-changed row), so an activity group expands the
  same way on every surface. A feature adds its own on top:
  `builtins().with(…)` (engineering: pull request and attention, in
  `autopilot_kit::widgets`).
- **The activity tree.** `widgets/activity.rs` draws a burst as a tray
  holding one `Disclosure` whose header is `chat::group_title` and whose
  children are the burst's entries, each `nested` one level down.
  `widgets/tool.rs` draws a `tool.call` entry from `chat::ToolCall`
  (`shared/src/chat/tool.rs`), a reader over the `ToolCallView` the server
  projects: `title`, `meta(running)` and `body(running)` decide the row, so
  the three `content` cases cannot be confused. `recorded` opens into the
  command and output, the numbered read excerpt (`excerpt`) or the edit's
  diff (`autopilot_ui::diff_row`); `missing` opens into the "not recorded"
  sentence; `withheld` never opens. `clip` bounds every block (`PREVIEW`,
  `FULL`, `DIFF_ROWS`), so a 64,000-character output lays out at most 20
  lines until its "Output" row is opened. A `started` call in a live burst
  (`chat::running_calls`) gets a clock and reads `running`. Open rows are
  keys in `ChatView`'s expanded set: the entry key, plus `<key>:output` and
  `<key>:context` for the rows inside a call; `ChatView::expand` opens rows
  from code.
- **Role labels.** `chat::RoleLabels::of(entries)` says which entries carry
  `YOU · CURRENT REQUEST`, `YOU` or `ASSISTANT`; the prompt and answer
  widgets read it from `WidgetCx::labels`.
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

Where `ComposerSpec.attachments` is set (the workstream chat), the composer
takes images as the web's `ChatComposer` does: "Attach image" opens
`prompt_for_paths`, files dropped on the composer (`ExternalPaths`) attach,
with the drop outline and "Drop images to attach" while they hover, and a ⌘V
whose clipboard holds images attaches them (a capture-phase `Paste` handler
on the composer, so the field never sees it). The chips, limits and refusal
sentences are `autopilot_ui::attachments`. Images alone are sendable; the
strip clears with the draft once the server accepts the message.

Images render through `autopilot_ui::images` and open `ImageViewer`, which
`ChatView` owns (`ChatActions::open_images`): the user message (the `prompt`
widget) lays out with `images::prompt_layout`, so `@⟦name⟧` mentions are
inline chips and the remaining attachments a thumbnail row; the `image`
widget (a built-in) shows the agent's published image and caption; and the
completed `run.status` adds "N screenshots" and the run's gallery
(`payload.images`).

Every chat's source is the generic `ApiChatSource` (`chat/src/api_source.rs`).
It reads `/api/chat/:surface/:id` (200 per page) and shows the entries as the
server projected them, so the app has no projector of its own. A
surface supplies a `ChatBackend`: its `ChatRef` and composer spec, `extras`
(locked, pinned entries, open decisions, a status line, a blocking error, read
beside each page), `send` / `stop` / `decide`, which stream messages mean the
chat `changed`, and which decisions are `local` (emitted as a `ChatIntent` for
the screen instead of sent). The source refetches the newest page when the
backend says a message concerns it (`kind:"chat"` rows `{seq, surface, id,
event}` and the `planning` / `design` hints), collapses bursts into one more
fetch, polls every 4 s while a turn runs (as the web does), keeps older pages
in front without repeats, reuses one request key per draft until the server
accepts it or the harness changes, and gives the composer its
`HarnessPicker` (`ChatSource::harness` / `pick_instance` / `pick_model`) from
the shared `HarnessCatalog` and the project's policy (`ChatBackend::project_id`).
Until the user picks, the picker shows the instance and model of the last turn
(`ChatTurnState.profileId`) and nothing is sent. A surface that keeps its
harness says why (`ChatBackend::fixed_harness`), and the picker then shows the
last turn's harness disabled. The source also derives `turn_status` (the
phase, the latest activity, the first entry's time, the newest evidence and
the retained duration) from the page's turn, for every surface. `ChatView`
turns it into `StatusFacts` with the read state (a cached page is Restoring;
a failed read during a live turn is Status unavailable) and keeps it in a
`Clock<StatusFace>`, the same self-ticking entity as an activity's elapsed
time, so the status line's clock and "last evidence Ns ago" advance without
rebuilding the transcript. `StatusFacts::line(now)` holds every state's
wording. An empty transcript shows the same line as Empty, Loading or
History error, the last with "Retry history" (`ChatSource::reload`).

Engineering's backend is `WorkstreamBackend` (`plugins/engineering/src/backend.rs`).
The screen hands it each newer copy of the workstream, and `extras` reads that
copy without a request: archived is locked, and the open attention items are
pinned (approval → approval widget, the rest → engineering's attention widget
with Retry or Answer). The chat `changed` on the workstream's own `event` and
`workstream` messages, its `kind:"chat"` hint and a reconnect's snapshot, so a
live event costs one refetch of the newest page instead of being applied in
place.

| Surface | Read | Send | Stop | Decide | Widgets |
|---|---|---|---|---|---|
| Workstream (`plugins/engineering/src/backend.rs`) | `/api/chat/workstream/:id` + the screen's workstream | `workstream.message` `{workstreamId, text, attachments, interrupt?}` | `chat.stop` `{ref}` | `approval.resolve` (approve, deny, `remember`, `autoApprove`), `task.retry` `{runId}` | `change`, the pinned `attention` |
| Planning / breakout (`plugins/planning/src`) | `/api/chat/{planning,breakout}/:id` | `POST /api/planning/conversations/:id/messages` `{text, requestId, adapter?, profileId?, model?}` | `POST …/:id/stop` | `…/actions/:id` `{decision}`, `…/refinements/:id/decisions` `{decision, actionIds?}`; breakout cards open the breakout locally | `planning.action` (proposal / outcome), `planning.refinement`, `planning.breakout`, `planning.focus`, `evidence` |
| Design (`plugins/design/src`) | `/api/chat/design/:reviewId` + the review record | `design.message.send` `{reviewId, text, harness?, profileId?, model?}` | none (as the web) | the pinned next step: `design.stage.run` (start discovery), `design.gate.decide` g1/g3 approve; g2 and the options card switch to the Options tab locally | `design.brief`, `design.stage`, `design.question`, `design.gate`, `design.options` (summary with "Open the options"), `error`, the pinned `design.next` |

Every registry is `widgets::builtins()` plus the surface's own widgets.

### Remote control planes

`AUTOPILOT_API_URL=https://… pnpm native` (or `--api`) starts no local stack.

- **Transport.** `autopilot-shared` uses `ureq` with rustls and the OS trust
  store (`tls` + `native-certs`), so `https://` works, including a private CA
  the keychain trusts.
- **Token.** The binary reads `AUTOPILOT_API_TOKEN` from its environment,
  never argv (which `ps` shows to every user), then removes it from its own
  environment so helpers it spawns (the browser opener) do not inherit it.
  Every request, the `/api/stream` SSE feed included, sends
  `Authorization: Bearer <token>`. A 401 shows up as "the control plane
  requires a token" or "rejected the token" instead of a generic HTTP error.

## What the native engineering view does today

- **Shell**, mirroring the former workbench (`shell/top_bar.rs`, `shell/sidebar.rs`,
  `shell/status_bar.rs`; their data and actions in `view/chrome.rs`):
  - Top bar: All Projects plus the projects the user explicitly opened, in the
    persisted open order. The strip is not the catalog: a project appears
    only after it is opened from the switcher (or another explicit project
    navigation), each tab has a close control, and the close only edits
    workspace state. Running or unknown work is guarded by a warning, and
    projects beyond the strip's width move behind a predictable `+N`
    overflow menu rather than being clipped. The anchored, searchable
    project switcher beside the tabs lists every catalog project and marks
    the open ones; with no open projects the strip shows a direct open
    action. The selected project still filters the sidebar through
    `project_filter` / `ProjectScope`. Navigation is flipped
    (`autopilot_shared::navigation`, `host/navigation.rs`): the views toggle
    lists the selected tab's views and marks the one on show. On a project
    tab they are the Project view's sub-views, read from that project's
    stored workflow (`GET /api/projects/:id/workflow`) in the workflow's
    order: Planning (the Project Lead, never missing) plus whatever else the
    workflow has, by default Engineering, Design and Canvas. Until the
    workflow is read, or when the read fails, the project has the default.
    A node whose plugin is switched off is left out, except the lead. A node's
    view is the layout's view for its contribution when there is one, else
    one keyed by the contribution (Canvas, off the default layout), shared by
    every project. Each project tab reopens on the sub-view it showed last
    (`projectViews` in the state file), Planning at first. On All Projects
    the toggle offers the portfolio and All Work (the views the layout
    routes `project.close` and `workstream.open` to). A view an intent
    shows that the tab does not list is added at the end of the toggle
    while it is on show. Every view switches inside this window (⌘1
    Engineering, ⌘2 Planning, ⌘3 Projects, and the View menu). A
    `--screen` argument or a control `show {route}` opens that screen, and
    the state file remembers the screen,
    each project's open conversation, the design ticket, the open project
    tabs and their order, and the open project page and its tab.
  - Sidebar head: the web's search box and "+ New task". The search box
    (and ⌘K, which toggles it, and File → Search…) opens the command
    palette (`palette.rs`): New task, Capture a note, All Work, Projects overview, every
    project and every workstream, filtered as the web filters them; a
    workstream switches to Engineering on its project tab and selects it, a
    project sets the project tab (and opens its page on Projects). The web's
    "Capture a note" action is left out until quick capture is native.
    "+ New task", ⌘N and File → New Task open the native New task dialog
    (`projects/new_task.rs`, hosted by `view/search.rs`) on the project tab's
    project; a created task re-reads the snapshot and selects the new
    workstream. ⌘N opens New design on Design, the board's ticket dialog on
    Planning's Board, and this dialog everywhere else.
  - Sidebar: the web's status groups from `sidebar_groups` (labels, counts,
    default open state, empty notes, one Needs Action row per attention item,
    Archived loaded the first time it opens). j/k (↓/↑) walk the rows of the
    open groups. Harness and runtime status and management live in
    Preferences (Accounts, Computers and Harness defaults) and the status
    bar's Harness & usage popover, not in this sidebar.
  - Status bar: connection word only while connecting/reconnecting/offline
    (with the control plane's origin in its tooltip), one combined harness and
    allowance control, and "N computers online", which opens Settings on
    Computers, **Terminal**, which opens the drawer (see The terminal below), plus **Report bug** (`bug_report.rs`, `view/report.rs`). The voice mode control follows the
    combined one (see Voice mode below). The combined control shows the active
    harness's dot and name (no "harness" label and no model name) and the
    5h/weekly windows as small visual meters, with no plan or percentages;
    pressing it opens the anchored "Harness & usage" popover with one row per
    harness × account/credential instance (named by the account title, not its
    email; shared accounts appear once, an instance that reports nothing says
    so; a harness with no account says "No account is connected.", and a
    stale reading says its age in amber). Percentage rows pair a labelled bar
    with the percentage; a credit-metered harness shows how much money is left.
    The window is captured before the dialog opens
    (`harness::capture_png`, scaled down until it fits the API's 8 MB
    limit), the dialog shows the screenshot and the context, and "File bug"
    posts `/api/bug-reports` with the PNG as a data URL. The context is the
    web's (`bugReportContextSchema`) with `app.shell: "native"`; its route
    comes from the window state, its URL is the web deep link for the screen,
    and its recent errors are the last 20 failed API calls (404s excluded).
    `AUTOPILOT_BUG_REPORT_DRY_RUN=1` on the API files
    nothing and returns the issue body.
  - The selected project tab, the open project tabs and their order, and the
    sections the user opened or closed are kept in the per-user `--state`
    file with the workstream and tab. Opening and closing tabs is navigation
    only: no project, sync, permission or worker state changes.
- Detail: title, status, branch, harness/model, usage recorded over its runs,
  diffstat, tests, PR number, objective, attention items, and tabs:
  - **Activity**: the workstream's chat (see the chat module above): the
    transcript (first `task.created` as the prompt, runs of tool calls,
    thinking and progress folded into one expandable activity row), pinned
    attention, and the composer.
    Follows the tail live. Older pages load on demand (500 per page, like
    the web). Prompts and agent messages render as Markdown
    (`autopilot_shared::markdown` on pulldown-cmark, laid out by
    `autopilot_ui::markdown`): headings, nested and ordered lists, quotes,
    fenced code, rules, task boxes, tables, and bold, italic, strikethrough,
    inline code and links. Only http(s) links are clickable, and the platform
    opens them in the browser. A task id in prose renders as the task's
    current title, linked: a design task opens on the Design screen, any
    other on its project's Planning board with the card outlined. The id is
    in the tooltip; a task that is gone or not visible reads "unavailable
    task" with no link. `EngineeringView` owns the one `TaskDirectory` every
    chat's `LinkHandler` resolves against, so every surface behaves the same.
    Message text is selectable: dragging paints the range and ⌘C/⌃C copies
    it (`autopilot_ui::selection`); selection only listens on text, so wheel
    scrolling, cards and the composer keep their drag behaviour. Planning
    focus links, workstream titles and pull-request numbers navigate through
    the same `LinkHandler` as prose links.
    Times are local (`localtime_r`'s offset at each instant, so
    DST is right), like the web. The header shows the objective flattened
    to one plain line.
  - **Run**: the read-only run-context inspector from
    `GET /api/workstreams/:id/task-snapshot`: the resolved prompt and project
    instructions, the ticket snapshot, the pinned design and its asset, the
    attachments (including references whose bytes could not be read), the
    harness/model/profile/computer, the advertised and withheld tool grants,
    what it could run without asking (the operator's playbook commands and the
    project's "always allow" rules, the built-in rules counted, or auto-approve),
    credential and broker presence (never a value), the retained external
    access grants with their scope and revocation, and repository/forge reach.
    Every absence is listed with its reason. The snapshot is captured once, on
    the run at lease time (`runs.context_snapshot`); a run that predates capture
    says so and never shows live settings or a live ticket as the snapshot.
    Links go to the owning ticket, design, project settings and Settings ›
    External access; the tab is read-only and adds no permission of its own.
  - **Changes**: summary plus a virtualised unified diff (`uniform_list`)
    with line numbers per file. It reloads when a live `file.changed`,
    `git.commit` or `run.completed` arrives for the selected workstream.
- Live updates over SSE. The footer shows connection state and the API
  origin.

- **Images.** The composer attaches images (Attach image, drop, paste) and
  `workstream.message` carries them as `attachments` (`ImageAttachmentInput`,
  bare base64). Prompts show their images (mention chips inline, the rest as
  thumbnails), agent images and completed runs' screenshots show in the
  transcript, and a click opens the in-app viewer. See the chat module above.
- **Write actions.** Each is a thin `POST /api/commands` with the web's command
  type and payload (`autopilot_shared::actions::Command`):
  - pinned attention items (through the chat's `decide`): Approve / Deny
    (`approval.resolve`), Retry (`task.retry`), and Answer, which focuses the
    composer on the question;
  - the composer (`workstream.message` with its `attachments`; ⌘Enter /
    **Send now** sets `interrupt`), multi-line with Shift+Enter;
  - one primary next step, chosen by `actions::primary_action`, a port of
    `workspaceAction` in the former workbench: Approve, Retry, Cancel
    (`run.cancel`), Merge to main / Merge PR / Sync merged
    (`workstream.integrate`), Open PR (`workstream.openChange`), Set ready
    (`workstream.markReady`) and Fix conflicts (`workstream.fixConflicts`).
    It reads `/api/providers` and `/api/workstreams/:id/change`, like the
    detail pane does;
  - Archive / Restore (`workstream.archive` / `unarchive`). An archived
    workstream stays selected, marked Archived, until you select another;
  - **Continue in new workstream** (`plugins/engineering/src/fork.rs`, glue in
    `view/fork.rs`; rules in `projects::fork`), the web's fork from
    `DetailPane.tsx`: a header button while the run is not active and the
    workstream is not archived, and the "This run stopped." banner when the
    latest run failed or stalled. The dialog is the shared harness picker
    (`PickerSpec::fork`): "Same as this run (…)", named by the run's adapter
    and `profileId` when the server sends it, then each account the project
    allows with its usage, then Scripted, and the model. It posts
    `workstream.forkTranscript` `{workstreamId, archiveSource: true, adapter?,
    model?, profileId?}`; "Same" sends neither adapter nor profile, an
    account sends its adapter and profile id,
    Scripted sends `scripted` and `""`. The model resets to the harness
    default when the choice changes, the default is sent as
    `{adapter}/default`, and Continue is blocked while the model is
    unsupported. On success the snapshot is re-read and the new workstream
    selected. The server writes the source's transcript into the new
    workstream's objective, naming the source workstream and its pull
    request, and carries the images the source was given. The new workstream
    keeps the ticket link, so its runs are briefed with the ticket's
    description like every ticket run (`ticketBriefPrompt`).

  One write runs at a time in the header and one in the chat. Its button shows a pending label,
  a refusal shows the server's `error` inline, and success shows the web's
  confirmation sentence. Nothing changes optimistically: the new state
  arrives over `/api/stream`.

- **Capture** (`engineering/src/capture.rs`, glue in `host/capture.rs`;
  ports of `CaptureWorkspace`, `CapturePrompt`, `CaptureResolve` and
  `CaptureNotice`). ⌘⇧M (toggle), File → Capture a Note…, the menu-bar
  item and the top bar's Capture button (with the count of notes awaiting a
  project) open the quick capture on any screen: one field, Return posts
  `note.capture` (Shift+Return adds a line, `#project` is the server's to
  route), Escape closes. The list is read from `/api/note-captures` when the
  stream connects and when a capture dialog opens, then kept current by the
  `note-capture` / `note-captures` messages. Captures that need a project or
  failed keep a persistent prompt that opens the resolve dialog (suggested
  projects, a project select, File note, Retry); a capture the stream reports
  filed shows a 12 s toast whose "Open note" switches to that project's
  Planning → Notes, and whose ✕ sends `note.capture.ack`.

Not yet in the native app: the Plan and Details tabs, the project filter menu,
and the harness detail panel.

### The terminal

The host owns the one terminal of the app (`host/terminal.rs`), a
`TerminalPanel` from `autopilot_kit` that it draws as a drawer above the
status bar in both layouts. ⌃`, View → Terminal and the status bar open and
hide it. Its rules are in `autopilot_shared::terminal_drawer`: `spots` lists
the agents and repositories a shell can open in, and `Shells` holds the open
shells, the chosen spot and the shell on screen.

- The panel closes its shells when it is dropped, so it lives as long as the
  window. Hiding the drawer only stops drawing it.
- A spot that leaves the list (an archived agent, a closed project) stays in
  the picker while it is chosen or a shell is open in it.
- Views have no terminal of their own. Their Terminal tabs send
  `terminal.open` (`Intent::terminal`) with a workstream or a repository, and
  the host answers it itself.
- The shells run on the server, in the checkout it keeps for a workstream or
  a repository (`/api/workstreams/{id}/terminals`,
  `/api/repositories/{id}/terminals`), not on the computer an agent runs on.

### The new layout

The default. It draws the same views as the classic layout in another frame.
"Use the Classic Layout" in the View menu and the ⌘K palette (or `--shell
classic`) opts out, and "Use the New Layout" in the same places goes back; the
classic one stays until the redesign is complete. The state file holds a
layout only when the user picked one (`shell.chosen`), so everyone else
follows the default.
`host/tree.rs` holds its data and actions, `shell/sidebar.rs` and
`shell/tree_bar.rs` draw it, and the rules are in `autopilot_shared::shell` and
`present::project_tree`.

- The sidebar is the host's, not a view's. It lists the open projects with
  their manager's activity, the requests that wait on the user, and their
  engineers and breakouts. It reads `/api/pending` again on every `pending`
  hint, and the project itself on `pending` and `activity`; hints that arrive
  during a read lead to one more read.
- A request opens on a page of its own (`host/requests.rs`), which covers the
  active view and leaves it open beneath. Showing any view closes the page.
  The host hands every view the feed (`Workspace.pending`); the page asks for
  the rest with the `request.*` intents. In the classic layout a request opens
  the place it came from instead.
- Next (⌘⇧N) opens the oldest request, then the one after it, across
  projects, and Handled when none is left. Requests of projects that are not open are counted and offered as
  one line that opens the oldest.
- `Workspace.shell` tells views which layout is on. In a project,
  Engineering hides its own list and Planning its header and tab strip. Under
  All Projects (⌘K → All Work) Engineering keeps its list and header, because
  the tree lists open projects only. Both still answer `View::place` (the page
  and agent on show), which the tabs, breadcrumb and selection are drawn from,
  and `View::actions` (what the breadcrumb row shows at its right).
- j and k step through the tree. Folds are saved in the state file.
- `shell::docked_sidebar` decides from the window's width whether the sidebar
  sits beside the page. When it does not, the top bar gets a button that opens
  it as a drawer (`TreeState.drawer`). The widths are in `DESIGN.md`, Narrow
  windows.
- Escape closes the layer opened last: `autopilot_ui::popover` keeps the open
  popovers, menus and the drawer in one list, and a layer joins it with
  `closes_on_escape` while it is rendered.

## What the native Planning and Design screens do today

- **Planning**: under All Work, the web's project picker. With a project,
  there is no list column: one main panel with a header and the five-tab row
  Conversation, Breakouts, Board, Notes and Memory, and a hideable right
  panel of active work. The row scrolls sideways and reveals the selected tab
  when the window is narrow. The newest PM thread opens first, or the one
  last open in that project.
  - Conversation is the chat (see the chat module); Breakouts lists the PM
    threads (+ New conversation) and the project's breakouts, and opens a new
    breakout from the PM thread (`POST …/:id/breakouts`, then opens it);
    Board is the web's `ProjectTaskBoard` for the project
    (`planning/board.rs` and `planning/board/`, rules in
    `autopilot_shared::planning::board`); Notes lists the project's open notes
    (writing and refining stay in web); Memory is the project-memory page
    (`planning/memory.rs`). Every tab but Notes and Memory keeps the composer
    and its draft, as the web's Chat body slot does.
  - Decisions, History and Plan are no longer in the primary row. Their
    records and view code stay: Decisions is the Conversation transcript
    filtered to pending proposals and refinement sessions, History reads
    `/api/planning/conversations/:id` and renders `history_entry` lines
    (Earlier history / Back to latest), and Plan renders the overview's plan
    body. Only Conversation is still reachable from the row, so a state file
    that selected one of the three restores Conversation instead of a blank
    pane. The current plan body and the History event lines have no other
    native surface; their records are untouched.
  - An open breakout is a subview of the Breakouts tab: its conversation and
    composer replace the list there, and its header has "← All breakouts".
    Every other tab, Conversation included, keeps the PM thread's header and
    composer. Breakout cards and "+ Breakout" open a breakout on that tab. With no
    conversation yet, "Start a PM conversation" creates one. An MCP
    conversation is locked with the web's sentence.
  - Board: the six columns from `/api/project-tasks`, filtered like the
    web's `filterProjectTasks` (search, the "Blocked by design" and "Ignored"
    reveals, the Everyone / My work / Ready to pick up scopes with counts and
    hidden-by-scope notes, and "who you are" for My work). Cards show the
    assignee's initials avatar, the design block and ignored markers. Cards
    drag between columns (to the end of the column, or before/after the card
    under the pointer by its top/bottom half) and within one, or move with
    their ← ↑ ↓ → buttons; every move posts `projectTask.reorder` with the
    whole destination status's order across projects (the server rejects
    anything less) and the web's trigger (`drag` across columns, `keyboard`
    for a same-column drop or a ←/→, `reorder` for ↑/↓), shows the move at
    once, and restores the board with the server's reason on refusal.
    "Ignore" / "Restore" post `projectTask.ignore`; the assignee opens the
    task page's owner editor (Assign to me, Unassign, Change owner) on the
    card, which posts `projectTask.assign`. The filters and identity are kept
    in the `--state` file (`planningBoard`), as the web keeps them in
    `localStorage`. New task and Spawn stay in web ("New task in web").
  - The composer's autonomy **Select** saves the policy with the settings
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
  pick a design, as the web's design sidebar is) under the web's search
  field (ticket and feature title, `design_tasks`; "No matching designs.")
  and "+ New design". New design (`design/new_design.rs`; ⌘N here, and the
  empty screen's "Create a design") posts `projectTask.create` with
  `needsDesign: true` and `designMode: "html-prototype"` (and
  `designContext` when a route or screens are given), re-reads the board,
  sets the project tab to its project and opens the new design ticket, as
  the web does. The selected ticket's
  review in one tab strip: Conversation (the chat with the pinned next
  step), History (versions and gate decisions; a row opens Options, Brief or
  Spec), and the web canvas rail's Options, Brief, Current state and Spec.
  The canvas tabs read the review record the chat's backend already loads
  on each refresh. Options shows the newest set's cards: the option's HTML
  rendered live (see "HTML previews" below), Reference (starts "About Name
  (id): " in the composer and switches to Conversation), Choose
  (`design.design.pick`, pending "Choosing…", refusals inline; the review is
  reread either way and a successful pick switches to Spec), and Full
  screen. "Open gallery" shows the set's cards at gallery size over the
  window (Full screen, Reference in chat, Choose this design); Full screen
  opens the web's proposal viewer (format tag, name, summary, Previous /
  Next across the set, image zoom, annotations, Escape or ✕ to close, view
  only). Brief and Spec render Markdown; an HTML spec renders live, with Full
  screen; an image spec shows its image (read through the API with the
  token) in the viewer with zoom. Current state renders the grounding
  evidence; the provisional-grounding banner sits over the four canvas tabs
  with "Review current state". A blocked review shows `lastError` where a
  failed turn's error goes.
- The selected tab of each screen and the hidden context panel are kept in
  the `--state` file (`planningTab`, `designTab`, `planningContextHidden`).
- Not yet in the native app: Return
  findings, the PM history popover's per-conversation titles, project planning
  settings beyond the autonomy policy, refinement "Approve selected", Follow
  PM and the task focus panel, the board's new task, spawn, task page and
  all-projects board, note editing and refinement; for design, earlier option
  sets (the native gallery and canvas show the newest set), grounding
  screenshots, starting a design ticket that has no review, and ticket status
  and editing. A conversation's draft is not kept when switching
  conversations.

## What the native Projects screen does today

**Folders and the vault.** The project dialog's repository field is a
`PathField`. A value that is a folder (`checkout::is_local_path`) is read off
the UI thread with git (`shared/src/projects/checkout.rs`: `inspect` with a
timeout and errors for a missing folder, missing git, a non-repository and a
bare one) and scanned for local configuration (`vault_scan.rs`, the one module
with the rules). The dialog shows the summary line, fills name and branch
unless the user typed them, and sends `remoteUrl` = the checkout's origin with
`localCheckout { path, machineId }` (`form.rs` refuses a folder as the remote).
A folder without a remote offers `forge.repository.create` and pushes from this
computer (`checkout::push_branches`). Ticked files are encrypted with the vault
key and sent as `project.vault.file.save` once the repository exists
(`shared/src/projects/vault.rs`, `plugins/projects/src/vault.rs`). The Vault
settings page (`VaultPage`, tab `vault`) lists the stored files and checkouts
from `GET /api/projects/:id/vault`. See `docs/project-vault.md`.

`plugins/projects/src` (`ProjectsScreen`, hosted like Planning and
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
    counts; Manage repositories opens the dialog. Below it, the project's
    **Playbook** (`playbook.rs`, rules in `shared::projects::playbook`): one
    field per entry (run, run with fake or real data, build, tests,
    screenshot, toolchains, rules), saved together with `project.update`.
    An entry an agent recorded with `autopilot playbook set` shows which run
    recorded it, when, and its note, until the user changes that entry. The
    commands are run from a workstream's Check tab, not from here.
  - Harnesses: the instance cards, Enable all / Clear, default harness, a
    harness picker per assigned harness (its accounts and its model: the
    live list, "Harness default", "Not set", and an unsupported saved model
    kept and flagged, never substituted; Refresh / Retry), stale-account and
    unsupported-model banners, and Save (`project.update {projectId,
    configuration}` with the canonical keys, legacy aliases removed, offline
    harnesses and their accounts kept).
  - Integrations (`projects/integrations.rs`): one connection panel per
    tracker the plugins in effect provide, each its own entity per open
    project, then forge providers and repository links. A tracker whose
    plugin contributes no panel gets the generic one (its settings as JSON,
    Connect / Save, Sync now, Remove). The Linear plugin's panel
    (`plugins/linear`): team UUID, claim-as user, a
    masked API key that keeps the saved one when blank, the three sync
    toggles, Connect / Save connection → `project.integration.save`, Sync
    now → `project.integration.sync` with the per-issue error count, Remove
    connection → `project.integration.delete` after an inline confirmation
    in place of `window.confirm`). The GitHub plugin's panel
    (`plugins/github`): the
    repository picker (`GET …/github/repositories`, searched locally, opened
    by itself once a token exists and no repository is linked; choosing one
    saves it at once), claim-as login, excluded labels, toggles, Save / Sync
    / Remove, the needs-reauthorization banner, and the device flow (`POST
    …/oauth/start` with the current settings, the verification page opened
    in the browser, the user code with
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
  and wording — Title, Objective with images, Risk, the harness picker (Auto,
  the instances the project allows, Scripted; then the model: live list,
  "Harness default", an unsupported choice kept and blocking Create, the
  catalogue line and Refresh / Retry), the allowed-harness hint, Project (when
  there are several) and Repository (a select, the one repository with remote
  and base, or the "no repository yet" banner that disables Create). It starts
  on the open project and its default harness, assigned account and saved
  model, and remembers the model picked per instance.
  Images come from "Attach image" (`prompt_for_paths`), files dropped on the
  objective (`ExternalPaths`, accent border while hovering) or a pasted image
  (⌘V with an image on the clipboard), with the web's limits and sentences and
  the chat composer's thumbnail strip with × (`autopilot_ui::attachments`). ⌘Enter creates; Enter in the objective is a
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

The removed workbench's project filter menu (organisations, active only,
search) has no native equivalent; native tabs are explicit open membership
instead. Opening a planning task's detail is also a recorded gap (rows open
the Planning screen).

### End-to-end checks

A binary started with `--control` and `AUTOPILOT_NATIVE_TEST_INPUT=1` accepts
`test-input` messages (`click {x, y}` in window points, `scroll {x, y, dy}`,
`drag {x, y, to_x, to_y}` (press, eight held moves, release), `text`, `keys`) on stdin, and `capture {path}` writes a PNG of the window.
Clicks and scrolls are real NSEvents sent to the content view from a
main-thread task (a scroll is a mouse move then a pixel scroll-wheel event;
sent inside a GPUI update it is dropped), and keys go
through GPUI's keystroke dispatch, so a check exercises the same hit-testing,
focus and IME paths as a user. Events posted from outside the process
(`CGEventPostToPid`) did not reliably reach the GPUI window. Without
the variable, the binary ignores `test-input`. A window that receives
test input floats above other apps' windows: macOS stops drawing an occluded
window, and a background app cannot always take focus, so a check would act
on, and capture, a stale frame.

## Trade-offs

- **Two apps.** We avoid forking GPUI or tao, and neither app's build pulls
  in the other's UI stack. The cost: two Dock icons (and two badges and
  menu-bar items) while both run. Each reads the API itself, the same
  contract the web uses. The native app has no global show/hide shortcut,
  and closing its window quits instead of parking it.
- **Build cost.** GPUI pulls about 700 crates. Cold debug build of
  `apps/native`: about 4.5 min on a 14-core M-series machine (207 s of
  dependencies on the first attempt, plus about 57 s), then about 10 s
  incremental.
- **Shaders.** `runtime_shaders` compiles the Metal shaders at launch, so a
  build does not need Xcode's separately-downloaded Metal toolchain. A
  bundled release could switch to precompiled shaders.
- **Linux/Windows.** GPUI 0.2.2 supports both (Wayland/X11, DirectX), and the
  control protocol is portable. Not done yet: window capture (macOS only),
  bundling, and testing.

## Adding a view

1. Write the view as a GPUI entity and give it a `plugin.rs` implementing
   `autopilot_plugin::Plugin`: register the view under the contribution id
   its manifest declares, and implement `View` for a thin adapter (stream
   messages in, saved state out, the intents it handles). `screen::mount`
   keeps a built-in screen in step with the shared `Workspace`.
2. Declare the plugin and its contributions in
   `crates/contracts/data/workspace.defaults.json`, and place the view in
   the default layout there if it ships switched on. Give it a crate under
   `apps/native/plugins/` and install it in `host::plugins()`. The host itself is not edited: it finds the view
   through the layout.
3. Reach other views with an `Intent`, never by their type.
4. Add any endpoints it reads to `autopilot_shared::api`, and pure
   formatting to `present`, with tests.
5. There is no browser fallback: every interaction a screen needs is
   ported.
6. Promote write actions by POSTing the existing `/api/commands`.

Next: the board's new task and spawn.

### HTML previews (Design)

GPUI cannot render HTML, so the Design screen hosts the system WebKit:
`autopilot_ui::web_preview` places a `WKWebView` (through the
`objc2-web-kit` bindings to macOS's own WebKit framework; not Tauri, wry or
tao, which `cargo tree -p autopilot-engineering` must not list) as a child
NSView of the window's content view, above GPUI's own view. The element
lays out like any GPUI element; each frame it records its painted bounds and
content mask, and at the start of the next frame the native view is moved
there (window points, flipped to AppKit's bottom-left origin) inside a
clipping container, so a preview scrolled half out of its tab is cut, not
squeezed. The native view lives in the element's state, which GPUI drops
the first frame the element is not drawn, so switching tab or screen,
closing an overlay or the window removes it.

- **Stills.** A live view trails its element by a frame and re-lays its page
  out, in its own web process, whenever its size changes. Where a page is
  drawn at a size that changes every frame (the Canvas while it zooms),
  `web_preview::still` is used instead: WebKit lays the page out once, off
  screen, at a fixed size (the Canvas uses the app's 1280×960 window), and
  its snapshot is an ordinary GPUI image, painted in the same frame as its
  frame and scaled by the GPU. Stills are cached by page, render three at a
  time, and a slot keeps its previous still while a changed page renders.
  The Canvas's full screen and Play still show the live page.
  New Canvas screens are not HTML: a design frame is an element tree drawn
  natively (see `autopilot-plugin-canvas` above), so stills only serve older
  HTML frames. A still is drawn to fill its frame exactly at every zoom,
  never capped at its own pixel size.
- **Overlays.** A native view always draws above GPUI. Overlays mark
  themselves with `web_preview::cover()` (the dialog, a select's menu, the
  design gallery and viewer); a preview painted before the last cover hides
  until it goes, while previews painted inside the overlay (the viewer's
  prototype) show.
- **Sandbox parity with the web's `<iframe sandbox="allow-scripts" srcdoc>`.**
  The HTML is loaded with `loadHTMLString:baseURL:nil` (an opaque
  `about:blank` document) behind the web's content security policy (inline
  scripts and styles, `data:` images and fonts, no network, no forms), in a
  non-persistent website data store, with windows blocked. The navigation
  delegate allows only `about:` loads; a link the reviewer clicks opens in
  the default browser, anything else is cancelled.
- **Keyboard.** Escape inside a prototype is handed back to GPUI (the web
  relays it with `postMessage`), so the viewer closes from either side;
  when a preview disappears with focus inside, focus returns to GPUI.
- **Capture.** The control channel's `capture` uses `CGWindowListCreateImage`
  on the window, which includes the WebKit views. When the window server
  returns a blank or transparent frame (a locked or asleep screen), it asks
  AppKit to render the view into a bitmap as the own-window fallback. A render
  that is still blank is refused with both real reasons and no file is written,
  so a run records missing visual evidence instead of attaching white pixels.
  `--capture` exits non-zero on that failure.
- **Off macOS** `web_preview::SUPPORTED` is false: cards show the well, and
  Full screen and Open gallery hand off to the web.

## Development

```sh
pnpm native                # build, start or attach to the local stack, run the app
pnpm native --release      # the same with a release build
pnpm native -- --screen projects --workstream ws_…
pnpm native:build          # cargo build apps/native (debug)
pnpm native:test           # every crate under apps/native
pnpm native:clippy
cargo run -p autopilot-ui --example gallery   # in apps/native: every UI component
# One turn with its activity tree open, no server; --state all|queued|completed|error|…
cargo run -p autopilot-chat --example transcript -- --capture /abs/shot.png
pnpm native:run -- --api http://127.0.0.1:3001 [--screen planning|design] [--workstream ws_…] [--tab changes]

# Against a remote or token-protected control plane, with the token in the
# environment (never as an argument).
AUTOPILOT_API_URL=https://autopilot.example AUTOPILOT_API_TOKEN=… pnpm native
```

CI (`.github/workflows/native.yml`) runs `pnpm native:test`'s tests on every pull
request and on `main`: `native-rust` runs every native crate on Linux, and
`native-macos` runs the crates with tests that only build on macOS (`shared`,
`ui` and `voice`) on a hosted Mac.

`--capture <png> [--capture-delay-ms N] [--exit-after-capture]
[--capture-hidden]` writes a screenshot of the window. To drive a session end
to end, start the binary with `--control` and `AUTOPILOT_NATIVE_TEST_INPUT=1`,
wait for its `ready` line, and write `test-input` and `capture` lines to its
stdin.

### How a window is captured

Every screenshot of a native window is one function,
`autopilot_ui::harness::capture`: the app's `--capture`, the control channel's
`capture`, the bug reporter and each fixture example (`transcript`, `pending`,
`gallery`, `web_preview`) call it, and they parse the same flags
(`autopilot_shared::window_capture::CaptureFlags`).

- **It reads the app's own frame, not the screen.** The image is the frame
  GPUI rendered, copied back from the window's Metal layer
  (`harness/layer.rs`). The window server is never asked, because its picture
  of a window is empty whenever macOS is not compositing it: a locked
  session, a sleeping display, a window that was never shown. So a capture
  works on an unattended worker exactly as on a developer's screen, needs no
  Screen Recording permission, and `--capture-hidden` takes it without the
  window ever appearing. Measured on a Mac with a locked session and a
  sleeping display, from its GUI session and from an SSH shell: the app
  against a control plane, the fixtures and a web preview all captured; the
  window server's image of the same windows was fully transparent.
- **It shows the window's content, without the title bar.** A hidden window
  is not fitted to the display, so it has exactly the size it was opened at.
- **It waits for the window to settle.** Frames are drawn 100 ms apart until
  two in a row are pixel-identical, so glyphs, images and loads that land
  after the first paint are in the result. After 20 frames (2 s) without a
  repeat (a spinner, a clock) it takes the last frame and prints a
  `capture note:` saying so; that is a capture, not a failure.
  `--capture-delay-ms` is still the time the view gets to load its data
  before any of this starts.
- **It never writes a blank image.** The result is measured
  (`autopilot_platform::screenshot`, the same test the worker applies to
  every image an agent publishes): fully transparent, one flat colour or
  nearly one is an error with the measurement in it, no file is written, and
  with `--exit-after-capture` the process exits 1.
- **Web previews are drawn in.** A design preview is a `WKWebView`, a
  separate native view that is not in GPUI's frame. The capture asks WebKit
  for each showing preview's own snapshot (`WKWebView.takeSnapshot`, which
  also works with the session locked) and draws it over the preview's place,
  cut to its clip. If WebKit gives none within 4 s, or a blank one, the
  capture is still written and a `capture note:` names the region that is
  NOT in the image; it is never left as a silent hole.

It depends on GPUI 0.2.2 internals; see MAINTENANCE.md before upgrading GPUI.

`--state <file>` is where the app keeps its last screen, workstream and tab,
the project tab, the open project page and the sidebar sections the user
opened or closed. It defaults to
`~/Library/Application Support/tech.kadima.autopilot.native/state.json` on
macOS (`$XDG_CONFIG_HOME/autopilot-native/state.json` elsewhere). An
explicit route (`--screen`, `--workstream`) wins over it.

## Voice mode

Voice mode is app-wide: a control in the status bar turns it on, the app
listens on-device for "Hey Autopilot", turns the command that follows into
text, sends the text to the control plane's voice agent, reads the reply
aloud and goes where the agent points. No chat composer has a voice control.

**Who owns what.**

- `shared/src/voice.rs` is the state machine (`Voice`), pure and driven by
  events that carry the time: `Off → Waiting → Listening → Thinking →
  Speaking → Listening → Waiting`, plus `Unavailable(reason)`. It returns
  `Action`s (start or stop listening for the wake phrase, start or stop a
  capture, transcribe, send, stop the turn, speak, stop speaking, navigate,
  fetch models). Its submodules hold the wire (`voice/target.rs`: the
  message body and `VoiceEvent`; `VoiceTarget`, `VoiceView` and `VoiceVia`
  are `autopilot-contracts` types, not copies), what the window is showing
  and how a reply's tier is worded (`voice/view.rs`), the settings and what
  Settings and the host exchange (`voice/settings.rs`), the model manifest
  and downloader (`voice/models.rs`, `voice/models.json`) and the choice of
  system voice (`voice/say.rs`). `speakable` keeps Markdown, code, links,
  ids and anything secret-looking out of speech.
- `apps/native/voice` (`autopilot-voice`) is everything that touches a
  device, a model or another process. It is its own crate so `sherpa-onnx`
  (a prebuilt static library its build script downloads; about 25 MB more
  in a debug binary) is linked by the app binary only, and stays out of the
  chat, the plugins and their tests.
- `engineering/src/voice.rs` is `VoiceService`, an entity the host creates
  beside the usage panel. It runs the machine, carries out its actions and
  renders the popover. `engineering/src/host/voice.rs` maps a `VoiceTarget`
  to navigation and keeps the views and the state file in step. It also
  gives the service the current view (`voice::view::current`: the view on
  show, the project tab and what that view has open) on every change of
  voice state, so each command is sent with it.
- Settings → Voice (`plugins/settings/src/voice.rs`) reads
  `Workspace::voice` (a `voice::settings::Snapshot`) and asks for changes
  with `HostRequest::Voice`. Settings do not depend on the voice crate.
  It says in one line whether fast answers have a Jev key and links to
  Harness defaults, where `plugins/settings/src/jev.rs` saves the
  install-wide key through `app.settings.update` and shows only whether
  one exists. The key field itself is `autopilot_kit::jev_key::JevKeyField`,
  shared with a project's routing panel; its wording is in
  `autopilot_shared::jev_key`.

**Timing.** After the wake phrase the machine is `Listening` with a
15-second deadline. Speech holds the deadline off; a 0.8 s pause (Silero
VAD) ends the utterance, a command is cut at 30 s, and 15 s with no speech
returns to `Waiting`. Noise with no words keeps the window that was open
rather than starting a new one. After a reply is spoken the machine listens
for another 15 seconds, so a follow-up needs no wake phrase. A command with
no reply in 120 s is given up on.

**Half-duplex.** While the app speaks, nothing is captured, so it does not
hear itself. The wake detector keeps listening: the wake phrase stops the
speech (and, while thinking, the agent's turn through
`POST /api/voice/stop`) and opens a new window. "Stop", "cancel" and "never
mind", said as the whole utterance, end a command without sending it; said
while the agent thinks, they stop the turn.

**Audio.** One `cpal` input stream stays open while the mode is on. Every
chunk is mixed to mono, resampled to 16 kHz and fed to the wake detectors;
during a capture it also goes to the speech gate and the command buffer,
which starts half a second before the wake phrase was recognised (the
phrase is recognised about half a second after it ends, and a command often
follows without a pause; `strip_wake_phrase` drops the phrase's tail from
the transcript). The clip handed to speech to text keeps 0.3 s of quiet on
each side of the speech and no more: the gate says how late it reports the
start (`onset`) and the end (`hangover`) of speech, and the pipeline cuts
by that. With the second of lead-in and the 0.8 s pause left on, the small
speech models heard nothing at all in a one-word answer. Speech counts
after 0.1 s of it, so that a clipped "stop" is still a command. Three
seconds of digital silence from the start is read as macOS refusing the
microphone.

**Models.** Nothing is bundled or committed. The first time the mode is
turned on, the models in `models.json` are downloaded from the sherpa-onnx
GitHub releases into `<app support>/voice/`, with the user agent
`autopilot-voice-models` and nothing else. Each download is checked against
a pinned size and SHA-256 before anything is kept, and only the needed
files are unpacked (26.3 MB on disk from 51 MB of downloads for the wake
phrase and the speech detector). A speech-to-text model names the `engine`
that runs it and is needed, and fetched, only while that engine is chosen:
108 MB (130.2 MB kept) for the default, 482 MB (630.7 MB kept) for the
larger one. Changing to an offline engine whose model is missing while the
mode is on downloads it the same way. At launch the mode is restored only
when the models the chosen engine needs are present; it never downloads at
launch, and says "Voice models are missing" with a Retry instead. The wake detector is two keyword-spotting models listening at once,
either of which may fire. The second (`kws-zh-en`) is not `required`: its
archive states no licence, so it can be deleted from `models.json` (or fail
to download) and voice mode runs on the first alone, less accurately.

**Speech to text** is chosen in Settings → Voice:

| Engine | What runs | Where audio goes |
|---|---|---|
| On this Mac (offline model), the default | NVIDIA Parakeet TDT 110M (int8), a NeMo transducer run by sherpa-onnx's offline recogniser on two threads, on the clip in memory | Nowhere |
| On this Mac (larger offline model) | Parakeet TDT 0.6B v2 (int8), the same way | Nowhere |
| macOS Dictation | Apple's `SFSpeechRecognizer` for `en-US` through `objc2-speech`, with `requiresOnDeviceRecognition`, on a temporary private WAV. macOS only runs it while Dictation is switched on | Nowhere |
| Whisper command | The command in Settings, else `AUTOPILOT_TRANSCRIBE_COMMAND`, given the path of a temporary private WAV | To that command |
| API key | Not implemented yet: answers "not set up yet". Settings stores the provider (OpenAI, xAI) and puts the key in the Keychain | To that provider, once built |

The offline model is loaded once, when listening starts, and kept until the
mode is turned off (`stt::OfflineStt`, `sherpa::SherpaStt`); a command then
takes about a tenth of a second with the default model and about half a second
with the larger one. It was chosen by measuring: `cargo run --release -p
autopilot-voice --example stt_eval` speaks this app's commands with eight
macOS voices into files, plays them through the real capture pipeline and
scores a model on word error rate, the one-word confirmations, names and
speed. Hotword biasing is not used: sherpa-onnx offers it only for
transducers decoded by beam search, and NeMo transducers are decoded
greedily. A saved engine of `on-device`, the earlier name for Apple's
recogniser when it was the default, reads as the offline model.

An engine is never changed for the user. When the Apple recogniser reports
that Dictation is disabled (`kLSRErrorDomain` 201, "Siri and Dictation are
disabled"), is refused or cannot run here, the failure carries a `Remedy`
and the popover offers "Use the offline model"; when an offline model is
missing or its download failed it offers "Retry". A failed transcription
always ends the exchange and returns the machine to `Waiting`.

The Apple recogniser needs `NSSpeechRecognitionUsageDescription`, which
`scripts/native.mjs` writes into the development bundle beside
`NSMicrophoneUsageDescription`. A binary started outside the bundle never
asks (macOS would kill it); it says to use `pnpm native` or the offline
model. The bundle is signed ad hoc, so macOS asks for the microphone, and
for speech recognition when that engine is chosen, again after every
rebuild.

**The server.** The voice conversation is chat
`{ surface: "supervisor", id: "voice" }`. A command goes to
`POST /api/voice/messages` (`{ text, requestKey, origin?, about? }`); a 409
means a voice turn is still running. The reply arrives on the stream as
`{kind:"chat", surface:"supervisor", id:"voice", event}`: an `agent.message`
with `final: true` is spoken (drafts are not), `ui.focus` navigates, and a
`turn.status` of failed or cancelled is spoken as "Sorry, I could not
finish that." Events outside an exchange are replays and are ignored, so a
reconnect never speaks or moves the app. The voice chat has no view; the
popover shows the last heard line and the last reply.

**Navigation.** Each target kind maps to an existing intent
(`host/voice.rs`, `step`):

| Kind | Goes to |
|---|---|
| `project` | `project.open` with the project |
| `board` | `board.open` in the project |
| `task` | The host's `open_task`: `design.task.open` for a design task, `task.open` otherwise; the board when no task is named |
| `workstream`, `approval` | `workstream.open` with the workstream |
| `decision` | `pm.open`, on the conversation when one is named |
| `design` | `design.task.open` with the task |
| `settings` | `project.settings.open` with a project, Preferences without |
| `needs-you` | `workstream.open` when a workstream is named, otherwise Engineering under All Work, whose sidebar leads with Needs Action |

Every intent carries the whole target as its `highlight` argument
(`intents::HIGHLIGHT`). No view reads it yet; highlighting the item is a
later step. `VoiceService::prompt(question, target)` is the entry point for
an exchange the system starts (navigate, ask one line, listen 15 s). It is
queued behind an exchange in progress and never interrupts one; nothing
calls it yet. The target and event types are the app's own lenient copies
until `autopilot_contracts::voice` is on this branch.

**Screenshots.** `--open-voice` starts with the popover open and
`--open-settings SECTION` opens Preferences on that section (`voice`,
`harness-defaults`, …), which `--capture` then captures instead of the main
window.

**Testing without a microphone.** `cargo test -p autopilot-shared voice`
covers the machine, the wire types, the settings and the manifest;
`cargo test -p autopilot-voice` covers the pipeline with fake detectors.
Three ignored tests use the real things without opening a device:
`the_published_downloads_match_their_pins` (downloads every model into
`AUTOPILOT_VOICE_TEST_DOWNLOAD`, 534 MB),
`the_real_models_hear_the_phrase_and_the_end_of_speech` (runs the real
detectors on WAV files made with `say -o`) and
`the_offline_engine_transcribes_what_the_pipeline_captures` (plays the WAV
files in `AUTOPILOT_VOICE_TEST_COMMANDS` through the real detectors and
transcribes each clip with the default engine). The last two read the
models from `AUTOPILOT_VOICE_TEST_DOWNLOAD` when it is set, else from the
app's own folder.

## Packaging and updates

Every main commit is built on a GitHub-hosted macOS runner and published as a
`dev-<build>` prerelease. The app checks for newer builds, installs them and
relaunches ("Check for Updates…" in the Autopilot menu). How it works and the
first-launch step are in
[`docs/native-dev-builds.md`](../native-dev-builds.md). `scripts/native-bundle.mjs`
builds the bundle (Info.plist with version, build number and commit, icon,
ad-hoc signature) for both `pnpm native` and `scripts/native-release.mjs`.

Still to do for a stable release: a Developer ID signature with the hardened
runtime, and notarisation. Release builds should also switch GPUI from
`runtime_shaders` to precompiled Metal shaders (that needs Xcode's Metal
toolchain on the build machine), so the first window does not pay for shader
compilation. The app needs no entitlements: it only makes outbound HTTPS to
the control plane and reads its own window for `capture`. A downloaded
bundle connects to `http://127.0.0.1:3001` unless `AUTOPILOT_API_URL` or
`--api` says otherwise; it does not start a stack itself.
