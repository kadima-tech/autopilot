# Refactor candidates — 2026-11-24

An investigation of what is worth refactoring, written against `main` at
`d255cc58` (even with `origin/main` after `git fetch origin main`). No
application code was changed. Sizes: **S** is one module or a document,
**M** is one subsystem across a few packages, **L** crosses the contracts,
the control plane and the native app, or is a sequence of those slices.

## Where the workflow model lives

It is on **main**, not on an unmerged branch. Two commits:

| Commit | PR | Date | What landed |
|---|---|---|---|
| `2c55efd3` | #586 | 2026-11-23 | A project stores a workflow document with exactly one Project Lead |
| `6ca26a16` | #609 | 2026-11-24 | The native app builds each project's sub-views from that document |

The document is `projects.configuration.workflow`, version 1, defined once
in `packages/contracts/src/project-workflow.ts` and
`crates/contracts/src/project_workflow.rs`, with the default in
`packages/contracts/src/project-workflow.defaults.json`. The only HTTP
API is Rust: `GET`/`PUT /api/projects/:id/workflow` in
`apps/server/src/routes/project_workflow.rs` and
`apps/server/src/domain/project_workflow.rs`. There is no TypeScript
handler. `project.update` in `apps/api/src/domain/commands.ts` calls
`keepProjectWorkflow` so a configuration save cannot wipe it. Navigation
is `project_views` in `apps/native/shared/src/navigation.rs`.

What that document owns today is the ordered list of sub-views and a
single lead flag. The comment on the schema still defines the lead as
"the project's Planning view". The links in the default document
("Engineering tickets", "Design tickets", "Product directions",
"Approved designs") are stored and copied into
`packages/contracts/src/fixtures/constants.json`. A search of the tree
finds those labels nowhere else. Nothing routes work along a link.

Sjaak's other in-flight branch is the Rust control plane, not a second
workflow design:

- `origin/sjaakiejj/rust-api-events` (`7bd91e9e`, 2026-11-24) is **one
  commit ahead of main**. It announces Rust writes to open clients with
  `NOTIFY autopilot_stream`, moves memory corrections onto the Rust
  server, and makes `save_project_workflow` publish a `projects` hint
  inside the same transaction. On main that save is a bare `UPDATE`.
- `origin/sjaakiejj/rust-api-memory` is the previous slice. Memory reads
  and `GET /api/settings` are already on main (`fd49dfe5`); the branch
  itself is not an ancestor of main.
- Older branches `sjaakiejj/rust-api-tools`, `rust-api-port`,
  `rust-worker`, `rust-worker-port` are the history of the same port.
  `docs/server.md` is the status table.

## Out of scope

Other agents are building these. This report does not propose editing
them, and it does not rank their unfinished UI as debt.

| Work | On main today | Do not treat as a refactor target |
|---|---|---|
| Review node | No `autopilot.review` plugin. Design review still lives in `packages/contracts/src/design-review.ts` and `apps/native/plugins/design`. Open issues #574 and #575. | The review node and the design-review UI |
| CI auto-responder node | CI is an observation (`ci.observed`, `CiWatch`), not a workflow node. Open issue #354. | A new responder node, `plugins/github/ci.ts`, `plugins/gitlab/ci.ts` |
| Workflow canvas | No editor for `ProjectWorkflow`. Open issues #502 and #503. | The canvas editor |

A different canvas already exists and is easy to confuse with that
work: `apps/native/plugins/projects/src/routing/` draws the **model
routing policy**, and `apps/native/plugins/canvas` is the design
canvas. Neither is the workflow editor. The routing graph should not
be merged into `configuration.workflow`.

## Repo facts this investigation had to establish

Layout, as checked out:

- `apps/api` — TypeScript control plane. Still owns commands, the event
  log, `/api/stream`, the worker socket, chat, planning and design.
- `apps/server` — Rust `autopilot-server`. Owns the public port and
  forwards everything else to the TypeScript process. See
  `docs/server.md`.
- `apps/worker` — Rust worker. Harness plugins under
  `apps/worker/plugins/harness-*`.
- `apps/native` — the only client (GPUI). Host crate
  `autopilot-engineering`; view plugins under `apps/native/plugins/`
  (planning, engineering, design, canvas, projects, settings,
  workspace, github, linear).
- `packages/contracts` — TypeScript contracts, the source of the
  fixtures. `crates/contracts` — the Rust port, held to those fixtures.
- `plugins/` — built-in server plugins (GitHub, GitLab, Linear,
  harnesses). The API reaches them through registries
  (`apps/api/src/domain/trackers.ts`, `providers`), not by name.

Commands recorded from the root `package.json` and `AGENTS.md`. None of
them were run; this change is a single markdown file.

| Command | What it runs |
|---|---|
| `pnpm install` | Install |
| `pnpm dev` | API and worker (`node scripts/dev.mjs`). `pnpm native` is the client |
| `pnpm typecheck` | `pnpm -r typecheck` |
| `pnpm test` | Contracts, API, and the Linear, GitHub, GitLab and canvas plugins |
| `pnpm native:test` | `cargo test -p autopilot-shared` only |
| `pnpm native:build` / `pnpm native:clippy` | `autopilot-engineering` build; workspace clippy excluding the contracts crates |
| `pnpm server:test` / `pnpm server:clippy` | `autopilot-server` |
| `pnpm worker:test` / `pnpm worker:clippy` | Worker crates and `autopilot-platform` |
| `pnpm contracts:test` | `autopilot-contracts`, after `pnpm --filter @autopilot/contracts fixtures` when contracts change |
| `pnpm harnesses` | What the worker detects on this machine |

`pnpm native:test` does not compile the view plugins. A native change
outside `autopilot-shared` needs the plugin's own tests or
`pnpm native:clippy`.

Local data lives in `.data/`, `.data-preview/`, `.data-native/`. The
Rust server's embedded database is `DATA_DIR/pgdata-native` (Postgres
17). A TypeScript-only process (`AUTOPILOT_API=typescript`) still uses
`DATA_DIR/pgdata` (Postgres 18 files from the old WASM engine). Docker
(`deploy/docker/Dockerfile`) starts the TypeScript API directly and
does not ship `autopilot-server`.

GitHub had **62 open issues** at search time (`is:open` on
`kadima-tech/autopilot`). The clusters that match the candidates below
are listed with them. Many issues have a paired "Design:" ticket; both
numbers are given once.

## What is already paid down

`docs/proposals/single-source-of-truth.md` records phases 0–5 as done
(2026-11-22 through 2026-11-24), except lease transitions as events,
which was dropped on purpose (phase 2c). Workstream columns and
`runs.status` are written by the projector. `projection-guard.test.ts`
fails if other code writes them. `projection-rebuild.test.ts` wipes
those columns and rebuilds them from the log. Presentation (sidebar
group, header state, stopped banner, active, needs-action) is decided
in `packages/contracts/src/workstream-presentation.ts` and rendered by
the app. A follow-up run reads that projection through
`apps/api/src/domain/workstream-brief.ts`.

`docs/architecture/05-current-architecture.md` was written before the
Rust server and before those phases. Its component diagram still shows
the client talking to a single Fastify process, and its dual-write
section still describes `completeRun` updating `runs.status` itself.
That status write is no longer true (`apps/api/src/domain/state-baseline.ts`
says the projector is the only writer). Using that document as a
backlog would redo finished work. Candidate 8 is to correct it.

Tracker and forge calls go through registries. Worker harnesses are
plugins listed in `apps/worker/src/registry.rs`. Native plugin crates
do not depend on each other. Those boundaries are holding; the debt
below is where a second copy or an older shape is still the one that
runs.

## Candidates

### 1. A workflow node is a navigation entry, not an agent

**Size:** L. **Depends on:** nothing, to introduce the profile. The
stream bridge (candidate 3) before a Rust writer needs other windows to
see it. Do not wait for the review node, the CI node or the canvas.

**Evidence.** `ChatSurface` is a closed enum of six strings
(`packages/contracts/src/chat.ts`). `CHAT_SPECS` in
`apps/api/src/domain/chat/specs.ts` is a `Record<ChatSurface, ChatSpec>`
that fixes, per surface, the prompt parts, tools, composer, workspace
kind and session policy. `SURFACE_LEASES` in
`packages/contracts/src/worker-protocol.ts` is a second table of the
same six surfaces. They have already drifted: the workstream lease
grants `memory.propose`, and the chat spec's tool list does not.

Planning conversations are a third taxonomy. `PlanningConversation.kind`
is `"pm" | "mcp" | "breakout" | "canvas"`, and
`apps/native/shared/src/planning.rs` maps that string onto a
`ChatSurface`. Canvas is both a workflow node and a planning-conversation
kind. Breakout and the Head of Product (`supervisor`) are surfaces with
no workflow node. `docs/planning.md` still says planning "does not
introduce a configurable workflow state machine", which is accurate and
now misleading: a workflow document exists, and this sentence is why
people will keep adding behavior to the planning plugin.

`PUT /api/projects/:id/workflow` accepts any plugin id and contribution
ref that parse (`apps/server/src/routes/project_workflow.rs` calls
`autopilot_contracts::parse` and nothing else). A node whose plugin is
not installed becomes a notice at render time. New projects do not
persist the default: `createProject` stores `payload.configuration ?? {}`
(`commands.ts`, the insert around the `configuration` column) and the
client treats "never saved" as the default (`ProjectWorkflows` in
`navigation.rs`).

**Why it matters now.** The product direction is that a project is a
graph of plugin nodes. The review node and the CI auto-responder cannot
join that graph without a new enum variant, a new `CHAT_SPECS` entry, a
new `SURFACE_LEASES` entry, a database `chat_surface` value, and a
native match. Each of those is a place the two tables can drift, as
`memory.propose` already has. Issue #368 (a community store for
plugins) has the same root: an installed plugin cannot bring its own
agent.

**Risk of leaving it.** The parallel node work will extend the enum,
because that is the only seam that runs a turn. The workflow document
will keep describing agents the runtime does not have, and the next
plugin will fork planning or canvas to get a chat.

**Approach.** Add a chat profile to the plugin contribution (prompt
parts, tool grants, workspace kind, composer policy), and resolve
`CHAT_SPECS` / `SURFACE_LEASES` by plugin id with the six current
surfaces as built-in data. Keep the enum as the identifier of those
built-ins until the call sites have moved. Do not add `review` or
`ci` variants here, and do not build either node. Validate a saved
workflow against the plugins actually in effect, in the same place the
server already parses it. Materialise the default document on
`project.create` so "saved" and "never configured" are different rows.

### 2. The workflow's links and the layout's intents describe flows nobody runs

**Size:** M. **Depends on:** candidate 1 for a link that selects an
agent profile. The four default labels can be interpreted without it.
**Do not** build the editor (issues #502 / #503) and do not add fields
the canvas agent will want; unknown keys are already kept by
`z.looseObject`.

**Evidence.** Default links, `project-workflow.defaults.json`:

- planning → engineering, "Engineering tickets"
- planning → design, "Design tickets"
- planning → canvas, "Product directions"
- design → engineering, "Approved designs"

Those strings occur in that file and in the generated
`fixtures/constants.json` only. Issue **#504**, still open, is "Workflow
links decide how information flows between a project's agents."

Intents are a second, global map in
`packages/contracts/src/workspace.defaults.json`: `task.open`,
`notes.open`, `pm.open` and `board.open` all go to the layout id
`planning`; `workstream.open` goes to `engineering`. The host resolves
an intent through the layout, not through the project's workflow. When
the workflow omitted the target, `toggle` in `navigation.rs` appends
the view anyway, "so the toggle always says where the window is." That
is a deliberate workaround for intents that ignore the workflow.

Identity is split the same way. The default-workflow test in
`navigation.rs` (`the_default_workflow_reaches_planning_engineering_design_and_canvas`)
asserts the route ids
`["planning", "engineering", "design", "autopilot.canvas/view"]` and
comments that Canvas is off the default layout, so it opens by
contribution ref. `find` accepts either a layout id or a workflow node
id. `workspace.defaults.json` has no `canvas` entry at all, while the
default workflow includes `autopilot.canvas`.

**Why it matters now.** The default workflow's description is "Planning
leads the project and hands work to Engineering, Design and Canvas."
Handing off is still prompt text (`design.handoff` on the workstream
surface) and planning tools. A canvas that draws the four links will
look like it configured the product. It will not have.

**Risk of leaving it.** The editor ships against a document with no
interpreter. Later, changing a label's meaning means finding every
hardcoded handoff. Intent injection keeps showing views the project's
workflow removed, which hides the bug.

**Approach.** One pure function in the contracts: given a workflow and
a flow kind the product already has (an engineering ticket, a design
ticket, an approved design), which node receives it. Implement it for
the four default labels and call it from the planning and design paths
that create those today. Leave positions, notes and the drawing to the
canvas branch; the schema already preserves unknown fields. After that
function exists, point `task.open` / `workstream.open` at a contribution
and then at the project's node, and delete the `toggle` injection once
those intents resolve inside the workflow.

### 3. Rust owns the port, TypeScript still owns the spine, and Rust writes are silent

**Size:** L as a programme. The next slice is M and is already written
on `sjaakiejj/rust-api-events`. **Depends on:** that branch. Do not
start a second stream design, and do not port `commands.ts` before the
bridge is on main.

**Evidence.** `docs/server.md` is accurate about the split. Rust serves
health, auth session, routing, tools, MCP settings, memory reads,
`GET /api/settings`, references, and project workflow. TypeScript still
serves commands, `/api/stream`, `/api/worker`, chat, planning, design,
projects, workstreams, git and the plugin host. Every ported group also
keeps its TypeScript handlers, as the reference `tests/parity.rs` holds
the Rust to.

`apps/api/src/domain/commands.ts` is 7,609 lines and the `execute`
dispatch is on the order of 85 `case "..."` arms (task, run, project,
settings, memory, forge, and the rest). There is no `commands.test.ts`.
Coverage is whatever the other domain tests happen to call. The file
also still carries routing context, vault push, sandbox install and
workspace exec on the `RuntimeSink` interface, so it is the scheduler's
facade as well as the command router.

`save_project_workflow` on main updates `projects.configuration` and
returns. It does not publish on the event bus, because the bus lives in
the TypeScript process (`apps/api/src/domain/store.ts` emits on
`this.bus`). The events branch wraps that update in a transaction and
calls `stream::publish_hint(..., Projects)`. Until that lands, a
workflow save is invisible to every client that did not make it.
Memory corrections are in the same position on main: `docs/server.md`
leaves them in TypeScript because they append a chat event and
broadcast. The events branch moves them and compares the stream
messages in the parity test.

Two further leaks sit on the same boundary:

- Plugins still execute in the TypeScript process.
  `plugin_tools_in_effect` (`apps/server/src/plugins.rs`) reads the
  `plugin_runtime` row that process writes. Harnesses from an
  **installed** plugin are put in effect only there; the Rust registry
  knows built-ins.
- `deploy/docker/Dockerfile` runs
  `tsx apps/api/src/server.ts`. The cluster does not run
  `autopilot-server`. `GET /api/references` is kept in TypeScript
  specifically so chat references still resolve in that image
  (`apps/api/src/domain/references.ts`).
- The schema is applied by the TypeScript child at startup. The Rust
  server listens only after that (`docs/server.md`). Deleting `apps/api`
  is blocked on the schema, the stream, the worker hub and this command
  module together.

`PUT /api/routing/selection` writes the **effective** project
configuration, global harness defaults included. Both sides do it on
purpose for parity (`apps/server/src/domain/routing.rs`, the comment
above `with_project_routing_selection`; `docs/server.md` calls it out
as a known gap). That bloats `projects.configuration` and will fight a
later workflow save.

**Why it matters now.** The workflow API is the first route that exists
only in Rust, and it is the first Rust write a new editor will call.
Shipping the canvas against main means one window saves a graph the
others never hear about. Every new workflow behavior that is also a
command has to be added to the 7,609-line module and, once ported,
kept in two languages until the TypeScript handler is deleted.

**Risk of leaving it.** Silent workflow saves. A second, incompatible
notification path invented beside the events branch. `commands.ts`
keeps absorbing features until it cannot be ported in slices.
Production (Docker) and development (Rust in front) disagree about
which code ran, which is how a parity bug becomes a production-only bug.

**Approach.** Review and land `sjaakiejj/rust-api-events` as the
notification seam. Do not reimplement it. Then, one command family at
a time: a characterization test that records today's status codes and
error strings, move the family behind a function the TypeScript
dispatcher calls, and only then port it. Settings and `project.update`
are the natural first families, because workflow preservation already
special-cases the latter. Fix the effective-configuration write on
both sides in that slice, not before, so the parity test moves with
the fix. Switch the Docker image to `autopilot-server` only after the
stream bridge is what the image runs. Leave the worker hub, the event
store and `/api/stream` last, as `docs/server.md` already orders them.

The outer `catch` in `WorkerHub`'s tick (`apps/api/src/domain/worker-hub.ts`)
retries a failed pass and does not log the error. That is a small
observability hole in the same process. Fold a log line into whatever
touch next edits the hub; it is not its own project.

### 4. Three copies of the live model catalog

**Size:** M. **Depends on:** nothing. Independent of the workflow work,
which is why it can proceed beside candidates 1–3.

**Evidence.**

- `apps/api/src/domain/model-selection.ts` — `safeModelCatalog`,
  `catalogForAdapter`, `catalogsFromRuntimes`.
- `apps/server/src/domain/model_selection.rs` — header: a port of the
  catalog half of that module. Routing is already served by Rust, so
  this copy is on the request path.
- `apps/native/shared/src/harness/catalog.rs` — about 700 lines, header
  still saying it was ported from `apps/web/src/lib/models.ts` and
  `ModelPicker.tsx`. The web app is gone.

`crates/contracts` exposes an empty catalog, not `catalog_for_adapter`.
The only tests found are `apps/api/src/domain/model-selection.test.ts`.
Nothing fails when the three copies disagree.

Open issues on the same surface: **#148** (multi-harness live model
sets fail), **#202** (harness / model selector doesn't work), **#615**
(the wrong model is used when committing a proposal). The same week,
#622 ("codex always routes to Astra, ignoring the selected model") was
merged as `a9e09a0b`. That fix does not collapse the three
implementations.

**Why it matters now.** Model choice is on the critical path of every
turn, and the routing API has already moved to Rust while the native
picker still carries a web-era port. The next selector bug will be
fixed in whichever copy the reporter happened to hit.

**Risk of leaving it.** Recurring, user-visible "wrong model" bugs.
A change to staleness or to the unavailable state lands in one of
three places.

**Approach.** Move catalog coercion, freshness and the unavailable
state into `packages/contracts`, with a Rust port and a fixture, the
same way workstream presentation moved. Point the API, the server and
`autopilot-shared` at it. Delete the native rules that only exist to
render what the contract now decides. Keep picker layout in the app.

### 5. A project has many repositories; a workstream still assumes one

**Size:** M. **Depends on:** candidate 2 if "which repository" is a
property of a handoff. The selection rule itself does not.

**Evidence.** The contract says both things. `project.create` still
accepts the legacy flat `remoteUrl` / `defaultBranch` / `sourcePath`
"the old one repository == one project form used"
(`packages/contracts/src/index.ts`, the `project.create` object).
`ProjectRepositoryView` says a project "is no longer defined by a
repository" and, in the next sentence, "the workstream still targets
exactly one repository." `organizationFromRemote` on create reads
`prepared[0]` (`commands.ts`, `createProject`). `repo.switch` exists
for the case of several repositories and is withheld when there is one
(`apps/api/src/domain/repo-switch.ts` and its test).

Open issues, all still open, are the product trying to climb out of
that shape:

- #556 — working out which repo to use should be automatic
- #558 — smart repo selection
- #561 — a work start picks the right repository or refuses to guess
- #562 / #563 — a ticket in a multi-repository project lets you choose
- #565 — work that spans several repositories becomes dependent
  workstreams
- #566 — missing repositories and credentials are requested before
  work starts

**Why it matters now.** Engineering, and any CI or review node that
checks out code, will each grow a private "which repo?" heuristic
unless one rule exists first. The workflow document has no repository
on a node or a link. The default graph hands "Engineering tickets" to
a node that then has to guess.

**Risk of leaving it.** Six open issues get six answers. A workflow
node that runs git inherits the workstream's single-target assumption
and special-cases the rest.

**Approach.** One selector, used by task start and by the handoff in
candidate 2: the ticket names a repository, or the project has one, or
the start refuses and says why. Keep the legacy flat fields as input
to that selector, not as a second model. Do not implement #565's
dependent workstreams in the same change; that is a product slice on
top of the selector. Issue #119 (a maintained internal model of each
repository) is the same family and should consume the selector rather
than invent a third.

### 6. The app still decides the workstream's next action

**Size:** M. **Depends on:** the presentation work, which is done. Does
not depend on candidates 1–3. Do not reopen sidebar grouping.

**Evidence.** `apps/native/shared/src/branch.rs` documents the intended
end state: the control plane decides `WorkstreamState`, and the app
adds glyphs and button colour. `presentation()` still recomputes from
the contract when the view has no `presentation`, for an older control
plane or the cache. That fallback is the contract function, so it is
not a second rule. Leave it.

`apps/native/shared/src/actions.rs` (832 lines) is the leftover. Its
header says it "mirrors the former workbench `workspaceAction`" and
builds the `/api/commands` payloads the buttons send. The server does
not send the offered actions. The board is the same shape at larger
scale: `apps/native/shared/src/planning/board.rs` is 1,453 lines, a
port of the removed web `ProjectTaskBoard`, with filters and empty-state
copy the API does not share. `ProjectTaskStatus` in the contracts is
the six columns (`backlog` through `cancelled`). Linear maps its own
workflow states onto those columns with a status map and regexes
(`plugins/linear/linear.ts`). Issue #571 asks the PM to weigh recorded
technical debt when prioritising; the board the PM would read is
computed in the client.

**Why it matters now.** Phases 3–5 moved the *label* to the server so
the header and the sidebar could not disagree. The button underneath
the label is still chosen locally, which is the disagreement those
phases were closing, one level down. A workflow node that is not
Engineering will not get sensible actions by extending this file.

**Risk of leaving it.** The button offers a command the server rejects,
or hides one the server would accept. Board filters drift from the
moves `apps/api/src/domain/project-tasks.ts` allows.

**Approach.** Extend the workstream view's `presentation` with the
primary action id and its command name, decided beside
`workstreamPresentation`, and render that. Shrink `actions.rs` to
labels and payloads for those ids. Move board column titles, empty
copy and the filter rules into the contracts in a second slice. Do not
replace `ProjectTaskStatus` with per-tracker columns in that slice;
that is a tracker-shaped change and it will collide with whatever the
planning plugin is doing for #547 (the board is reliable).

### 7. `projects.configuration` is the junk drawer the new documents share

**Size:** M, with an S fix inside candidate 3. **Depends on:**
candidate 1 before per-node settings have a home. The effective-config
write (candidate 3) should land first so this object stops growing by
accident.

**Evidence.** `project.create` documents `configuration` as
"free-form so new capabilities can be added." Into that object the
code now puts harness policy (with legacy key aliases noted in
`docs/architecture/05-current-architecture.md`), the routing selection,
`configuration.planning` (`PlanningSettingsSchema`, updated with
`jsonb_set` on `{planning}`), and `configuration.workflow`. The
workflow module's header says it is the only writer of the workflow
key, and `keepProjectWorkflow` exists because `project.update` replaces
the whole object. `save_routing_selection` writes the effective object
back, so a routing save can persist keys the user never set, including
a workflow that was only the default.

**Why it matters now.** The workflow canvas, the routing canvas and
the planning settings panel are three editors of one JSON blob, with
two different "keep this key" helpers and no schema for the object as
a whole. A bug in any editor deletes another feature's state. The
workflow key survived this once, by a special case. The next key will
need the same special case.

**Risk of leaving it.** A routing save or a project rename drops a
workflow, a playbook or a planning instruction, or it freezes a
resolved default so later global defaults never apply.

**Approach.** Stop writing effective configuration (candidate 3's
small fix). Then give the object a versioned, strict envelope in the
contracts: `workflow`, `planning`, `routing`, `harnesses`, each
optional, unknown keys rejected on write rather than kept. Per-node
settings belong on the workflow node (the node schema is already
`looseObject` for the editor's positions and notes), not as new
top-level keys. Do this after candidate 1 so the envelope is not
designed twice.

### 8. The maps the next agent will trust are stale

**Size:** S. **Depends on:** nothing. Do it before another
architecture pass, and do not "fix" the code to match the stale map.

**Evidence.**

- `docs/architecture/05-current-architecture.md` draws one Fastify
  process as the API. The default dev path is `autopilot-server` in
  front of that process. Its dual-write list for `runs.status` is
  superseded by phase 2b. Its claim that native computes sidebar groups
  while the README says the server does is half-corrected: the group
  now comes from `presentation`, and `apps/native/shared/src/present/sidebar.rs`
  still owns glyphs, empty copy and the persisted group keys.
- `packages/contracts/src/chat.ts` still says the projectors exist so
  "the API, the web app and native clients agree." There is no web app.
  `apps/native/shared/Cargo.toml` describes itself as "shared by the
  Tauri shell and native views." The Tauri shell is gone.
- `AUTOPILOT_WORKBENCH_URL` is still read as the design-grounding
  runtime URL (`commands.ts`, the `createDesignGroundingCollector`
  call) and is still in `.env.example`. `docs/design-grounding.md`
  describes the workbench-era capture path.
- `docs/architecture/00-core-components.md` still says "worktree per
  run". Grants use one worktree per workstream. `05` already notes
  this; the older document is still what a search finds first.
- `packages/contracts/src/bug-report.ts` accepts a shell of `tauri`,
  `electron`, `browser` or `native`. Worth keeping if old reports are
  still ingested; not worth copying into new code.

**Why it matters now.** This repository is being changed by many
agents at once. A stale architecture document is how finished
projection work gets rewritten and how the Rust server gets treated as
optional.

**Risk of leaving it.** The next investigation repeats sections of
`05` that are no longer true, or "fixes" a dual write that the
projector guard already forbids.

**Approach.** A short correction at the top of `05`: the port is owned
by `autopilot-server`, workstream columns and `runs.status` are
projected, presentation is server-decided, leases stay in memory on
purpose. Point "worktree per run" and the workbench URL at the code
that replaced them. Delete `AUTOPILOT_WORKBENCH_URL` only together with
the grounding collector's caller, after checking that native capture
(`docs/architecture/03-native-surfaces.md`) is the path grounding
actually uses. That deletion is the one code change in this candidate;
the rest is documentation.

## Open issues that are symptoms

| Issues | Root |
|---|---|
| #504 workflow links decide the flow; #502 / #503 the canvas editor | Candidates 1 and 2. The editor is someone else's; the missing interpreter is this list |
| #574 / #575 automatic review; #354 a broken main gets a fix run | Will become new `ChatSurface` variants unless candidate 1 lands first. Out of scope to build |
| #368 / #367 a community plugin store | Candidate 1. A plugin cannot bring an agent today |
| #556, #558, #561, #562 / #563, #565, #566, and #119 | Candidate 5, one repository-selection rule |
| #148, #202, #615 | Candidate 4. #622 was a recent instance and did not remove the copies |
| #448 app locks up when a volume disappears | The trigger for `docs/proposals/single-source-of-truth.md`. Phases 0–5 are merged. The issue is still open, so either a residual crash remains or the ticket was not closed. Check the ticket before treating the projection as unfinished |
| #393 backend crash; #395 "Waiting for you" with nothing to answer | Not traced to a single function here. Both are consistent with the client offering a state the server did not decide (candidate 6) or with a silent failed dispatch (the unlogged hub `catch` in candidate 3). Reproduce before refactoring |
| #554 uncommitted information between turns is lost | Consistent with one worktree per workstream and a session keyed by directory (`docs/architecture/05-current-architecture.md`, the git section). Do not "fix" by giving each run a worktree; that reopens an assumption the code dropped on purpose because harnesses resume by working directory |
| #250 one runner, many isolated user profiles | Real, and explicitly not the first cut. `05`'s G1/G3. The deployment is one API process and one OS user. See "not yet" below |
| #571 PM weighs technical debt; #570 a debt-review session per ticket | Product, not this list. Candidate 6 only notes that the board those sessions would read is client-side |

## Recommended order

1. **Land the stream bridge** (candidate 3, the slice already on
   `sjaakiejj/rust-api-events`). It is the difference between a workflow
   save this window made and a workflow save every window sees. Do not
   redesign it.
2. **Correct `docs/architecture/05-current-architecture.md`** (candidate
   8, the documentation half). Cheap, and it stops the next agent
   redoing phases 2 and 3. Hold the `AUTOPILOT_WORKBENCH_URL` deletion
   until grounding is checked.
3. **Chat profiles on plugins** (candidate 1), built-ins only. Tell the
   review-node and CI-node work to consume the profile instead of
   adding enum variants. This is the largest design change and the one
   the workflow model is blocked on.
4. **A link interpreter for the four default flows** (candidate 2),
   with no editor changes. Issue #504 can then be implemented by the
   canvas agent against a function that already runs.
5. **Collapse the model catalog** (candidate 4). Independent, and the
   open bugs are already user-visible. Can run beside 3 and 4 in this
   list if a different person picks it up.
6. **One repository selector** (candidate 5), then let #561 and #562
   call it. Do not also build cross-repository workstreams.
7. **Server-decided primary action** (candidate 6), then board copy.
8. **A strict `configuration` envelope** (candidate 7), after the
   effective-config write is fixed inside the command-family slice of
   candidate 3.

Each of 3–8 should add the characterization test the current code lacks
as it touches that code. A new `commands.test.ts` that tries to cover
all 85 arms up front will rot. A table for the family being moved will
not.

## Not yet

These are real and they are the wrong next refactor.

- **Moving leases into Postgres and running more than one API** (`05`
  G4, issue #250). Phase 2c kept the lease row operational on purpose:
  the git token is a secret, heartbeats renew the expiry, and the row
  flips to `completed` before `run.completed` so a reconnecting worker
  does not adopt a run whose screenshot step is still going. The
  in-memory map is the fence for one process. The deployment says so.
  Change it when a second API replica is actually required.
- **Deleting `apps/api`.** The schema, the stream, the worker hub and
  `commands.ts` still live there. Docker still runs it.
- **Replacing the six task columns with tracker workflow states.**
  Linear's status map is a workaround, and it is contained in the
  Linear plugin, which is where a tracker-specific map belongs.
- **A worktree per run.** Older docs say this. The code uses one
  worktree per workstream because harness sessions resume by directory.
- **Merging the model-routing graph into the project workflow.** Same
  word, different document. The routing canvas is not the workflow
  canvas.
