# TypeScript workbench removal: parity inventory

Status: record for the removal of the deprecated TypeScript workbench. The
native Rust app in `apps/native` is the only client after this change.

This inventory was taken from the workbench source and its tests before the
directory was deleted. It covers every screen, route and flow, the dev and
screenshot tooling, and the build/test paths. "Covered" means the native app
has the same user-facing capability. "Gap" means the native app does not have
it; the disposition records what happened to it.

The removal premise from the ticket is that the native app covers the
workflows the user needs. No live PM conversation was possible in this
unattended run, so every gap is listed here and in the pull request for the PM
to accept or reject before merge. Nothing is removed as an unmentioned side
effect.

## Screens and routes

The workbench had four top-level views, selected in `App` and persisted in the
client store. Deep links used `?screen=&project=&workstream=`.

| Workbench surface | What it did | Native equivalent | Disposition |
| --- | --- | --- | --- |
| Engineering (`view: workspace`) | Sidebar of status groups and attention, workstream detail, composer, approvals, diff, Plan, Terminal, Details | `Engineering` screen (`apps/native/plugins/engineering/src/view.rs`), `autopilot-chat` | Covered except the gaps below |
| Planning (`view: board`) | PM conversation, decisions, history, breakouts, notes, board, plan, all-projects board | `Planning` screen (`apps/native/plugins/planning/src/`) | Covered except the gaps below |
| Design (`view: design`) | Design ticket list, conversation, history, options, brief, current state, spec, previews, gallery | `Design` screen (`apps/native/plugins/design/src/`) | Covered except the gaps below |
| Projects (`view: projects`) | Portfolio, project page (eight tabs), new task, import, integrations, agents/tools | `Projects` screen (`apps/native/plugins/projects/src/`) | Covered except the gaps below |
| Browser sign-in (`/login`) | API token exchanged for a session cookie | Native app reads `AUTOPILOT_API_TOKEN` and sends a bearer token | Removed as web-only; bearer-token clients remain |
| Deep link entry | `?screen=…&workstream=…` opened a workbench route | `pnpm native -- --screen … --workstream …`, `--state` file, and the native control channel | Replaced by native launch/state arguments |
| Browser access from any device | Any browser could open the workbench over HTTP | Native desktop app only | Accepted loss: the ticket makes native the only client |

## Engineering / workstream detail

| Capability | Native equivalent | Disposition |
| --- | --- | --- |
| Sidebar status groups, archived, attention rows | `shell/sidebar.rs`, `present::sidebar_groups` | Covered |
| Runtimes and harness status, usage, attention badges | Settings › Computers / Accounts, the status bar's Harness & usage popover | Covered |
| Search box, command palette, `⌘K` | `palette.rs`, `view/search.rs` | Covered |
| New task dialog from the sidebar, `⌘N` | `projects/new_task.rs`, `view/search.rs` | Covered |
| Workstream header: status, branch, diffstat, tests, PR number, objective | `view.rs` | Covered |
| Activity/chat, approvals, retry, question answers, images, Markdown, forks | `autopilot-chat`, `view.rs`, `chat_source.rs` | Covered |
| Changes diff with line numbers and files | `view.rs` `render_changes` | Covered |
| Plan tab: step list and "N of M steps complete" | Progress is still folded into Activity; no dedicated Plan tab | Gap: accepted loss, port proposed as a follow-up |
| Terminal tab: shell in the workstream checkout, multiple terminals | None | Gap: accepted loss; use an external terminal and `git -C .data/repos/<repo>.git worktree list`. Port proposed as a follow-up |
| Details tab: worktree path, run metadata, configuration | Branch, tests, diffstat and PR are in the native header; full details are not | Gap: accepted loss, port proposed as a follow-up |
| Update chip and auto-update panel (`/api/updates`) | None for the stack; the app bundle updates itself (`updates.rs`, `docs/native-dev-builds.md`) | Gap for the stack updater: accepted loss; update the checkout and restart. The native app updates its own bundle from dev builds |
| Project filter menu: organisations, active only, search | Native tabs are explicit open membership; palette/project switcher searches | Gap: accepted loss; native's explicit tabs are the replacement |
| Harness detail panel: install, login command, settings, detailed usage | Settings › Accounts shows accounts and sign-in; the Harness & usage popover shows status, usage and login commands; the full panel is not ported | Gap: accepted loss, port proposed as a follow-up |
| OpenShell install from the harness panel | None; install it on the runtime host | Gap: accepted loss, included in the harness-panel follow-up |
| Browser notification / deep link to a workstream | Native notifications, Dock badge, menu-bar item, `--workstream` | Covered natively |
| Bug report from the current screen | `bug_report.rs`, `view/report.rs` | Covered; URLs now name the native route |
| Global note capture (`⌘⇧M`) | `capture.rs`, `shared/capture.rs` | Covered |
| Image attach, drop, paste, viewer and gallery | `autopilot-ui::attachments`, `images`, `image_viewer` | Covered |

## Planning

| Capability | Native equivalent | Disposition |
| --- | --- | --- |
| Project picker, all-projects board | Project picker and Board exist; there is no all-projects board | Gap: accepted loss, port proposed as a follow-up |
| PM conversation, composer, harness choice, stop | `planning/mod.rs`, `autopilot-chat` | Covered |
| Decisions, refinements, apply/dismiss | `planning/widgets.rs`, `planning/mod.rs` | Covered |
| History tab with earlier events | `planning/tabs.rs` `render_history` | Covered |
| PM conversation history popover with per-conversation titles | Breakouts/history exist; the popover is not ported | Gap: accepted loss, port proposed as a follow-up |
| Breakouts: list, create, switch, return findings | List/create/switch are covered; "Return findings" is not | Gap: accepted loss, port proposed as a follow-up |
| Notes tab: list open notes, capture routing | `planning/tabs.rs` `render_notes`, `capture.rs` | Covered for reading and capture |
| Notes editing, discuss, refine, archived/dismissed notes | None | Gap: accepted loss; quick capture still accepts notes. Port proposed as a follow-up |
| Autonomy policy (Review / Board / Delegate) | `planning/mod.rs` settings control | Covered |
| Other project planning settings | Only autonomy is editable | Gap: accepted loss, port proposed as a follow-up |
| Per-turn harness and model choice | The shared harness picker: an instance (harness · account) and a live model per turn (#202) | Ported |
| Refinement "Approve selected" | One-by-one approve/reject exists | Gap: accepted loss, port proposed as a follow-up |
| Follow PM and task focus panel | Hideable active-work context exists; no follow/focus panel | Gap: accepted loss, port proposed as a follow-up |
| Board columns, filters, scopes, drag/drop, assign, ignore | `planning/board.rs`, `shared/planning/board.rs` | Covered |
| New task from the board | Global `⌘N` / New task exists; the board button is not ported | Gap: accepted loss; use the sidebar's `+ New task` |
| Spawn a task from a proposal | None | Gap: accepted loss, port proposed as a follow-up |
| Task detail page and task editing | Rows open the Planning screen; the task page is not ported | Gap: accepted loss, port proposed as a follow-up |

## Design

| Capability | Native equivalent | Disposition |
| --- | --- | --- |
| Design ticket list, grouping, search, new design | `design/mod.rs`, `design/new_design.rs`, `shared/design.rs` | Covered |
| Conversation, pinned next step, harness choice, approvals | `design/mod.rs`, `design/session.rs` | Covered |
| Inline answers to the design agent's questions (options and free text) | `design/questions.rs` | Native only; new |
| History of versions and gate decisions | `design/canvas.rs` history | Covered |
| Options, live HTML preview, Reference, Choose, full screen, gallery | `design/canvas.rs`, `design/preview.rs`, `web_preview.rs` | Covered on macOS; unsupported platforms show a disabled preview |
| Brief, Spec, image artifacts, zoom | `design/canvas.rs`, `design/preview.rs` | Covered |
| Current-state grounding: commit, components, tokens, conventions, missing items | `shared/design.rs`, `design/canvas.rs` | Covered |
| Grounding screenshots | The grounding pack can carry them, but the native current-state view does not show them | Gap: accepted loss, port proposed as a follow-up |
| Start a design ticket with no review attached | New design creates the ticket; opening a ticket with no review is read-only | Gap: accepted loss, port proposed as a follow-up |
| Ticket status and editing | Read-only in the Design screen | Gap: accepted loss, port proposed as a follow-up |
| Earlier option sets beyond the newest | Earlier directions/versions are in History; the newest set drives the canvas | Covered by History; no separate gallery of older sets |

## Projects

| Capability | Native equivalent | Disposition |
| --- | --- | --- |
| Portfolio summary, stage filters, search, grouping, reorder | `projects/overview.rs`, `shared/projects` | Covered |
| Project page and eight tabs | `projects/detail.rs`, `shared/projects::DetailTab` (plus Routing) | Covered |
| Repositories, harness policy, integrations, MCP clients/tools, rules, skills | `projects/repositories.rs`, `harnesses.rs`, `integrations.rs`, `agents.rs`, `tools.rs` | Covered |
| New task from the project hero | `projects/new_task.rs` | Covered |
| Project create/update and repository dialogs | `projects/dialog.rs` | Covered |
| Import/sync from Conductor | `projects/import.rs`, `shared/projects/conductor.rs` | Covered |
| Planning task detail from a project row | Row switches to Planning; the task page is not ported | Gap: accepted loss, same follow-up as the Planning task page |
| Project filter menu (organisations, active only, search) | Explicit project tabs | Gap: accepted loss, same follow-up as Engineering |
| Project reordering | Drag and `⌥←`/`⌥→` | Covered |

## Global client capabilities

| Capability | Native equivalent | Disposition |
| --- | --- | --- |
| Global note capture, resolve prompt, filed toast | `capture.rs`, `shared/capture.rs` | Covered |
| Command palette, keyboard shortcuts, `⌘1`–`⌘3` | `palette.rs`, `main.rs` bindings | Covered; `⌘B` sidebar collapse and `⌘⇧N` project dialog are not ported |
| Bug report with screenshot and context | `bug_report.rs`, `view/report.rs` | Covered |
| Update notice, automatic update, restart request | None | Gap: accepted loss (see Engineering) |
| SSE reconnect, cursor, live board/chat hints | `shared/stream.rs`, native screens | Covered |
| Browser session sign-in and cookies | Bearer token in the native app | Accepted loss as a browser-only path |
| Responsive browser layout, mobile viewport | Fixed native window | Accepted loss; native is desktop-only |
| Offline/private-mode storage of filters | Native `--state` file | Covered |

## Dev, build and screenshot tooling

| Workbench path | What used it | Action |
| --- | --- | --- |
| `pnpm dev:web` and the Vite dev server | Local workbench | Deleted; `pnpm dev` now starts api + worker, `pnpm native` starts the client |
| The workbench test suite (40 files) | React component and flow tests | Deleted with the client; native has Rust tests in each crate |
| Workbench test fixtures | Chat/sidebar projection fixtures | Deleted; the equivalent contract fixture stays in `packages/contracts` |
| `pnpm shot` and `scripts/shot.mjs` | Headless screenshot of the workbench for the README | Deleted; stale workbench screenshot removed |
| Workbench stylesheet | Theme source and the native theme drift test | Deleted; the `:root` tokens moved to `apps/native/shared/src/theme.tokens.css` for the native test |
| Docker `web-build` stage and `AUTOPILOT_WEB_DIR` | API image served the built workbench | Deleted; the API image serves only the API |
| Workbench build-output ignore rule | Build output | Deleted |
| Vite/React/jsdom dependencies | Web only | Removed from the workspace; lockfile updated |

## Gaps and follow-ups

Every gap above is a candidate for one or more follow-up tickets. The
disposition used here is "accepted loss for this removal", on the ticket's
premise that the native app covers the workflows the user needs, with a port
proposed for the capabilities that are still useful:

1. Workstream terminal, Plan tab and Details tab.
2. Update chip / automatic update in the native app.
3. Planning notes editing/refinement, Return findings, planning settings, refinement bulk approval, Follow PM/task focus.
4. Board new-task, spawn and the task detail page.
5. Design grounding screenshots, starting a review-less design ticket, ticket
   status/editing.
6. Harness detail panel (including the OpenShell install action) and the project filter menu.
7. All-projects planning board.

The deprecated hosts (`apps/desktop`, `apps/tauri`) loaded a URL and could not
host anything once the workbench was gone. They have since been removed.
