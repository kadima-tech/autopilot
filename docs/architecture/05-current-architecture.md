# Current architecture: API, worker, runtime and native app

Status: assessment of the current working tree, not an aspirational design.
Citations are to paths and symbols in the tree at the time of writing; no commit
SHA is asserted. The design framing in
[00-core-components.md](00-core-components.md) and the M1 history in
[01-m1-as-built.md](01-m1-as-built.md) remain the target/context documents. This
document describes what the code actually does today, including where it differs
from those documents. Claims that depend on unexecuted process, OS or provider
behaviour are marked `[inference]`.

## Verdict

Autopilot is a **single-tenant, single-control-plane, event-sourced workbench
with a worker pool**. The spine is coherent: commands validate against
`packages/contracts`, events are appended to one log, projections derive
workstream status and attention, workers take fenced leases, and the native app
renders snapshots plus a resumable SSE stream. For one trusted operator, one
machine and trusted harnesses, it fits.

It is **not yet a per-user runner**. Identity is a shared operator token; workers
enroll with a shared worker secret; harness credentials live in one OS user's
home; leases and dispatch live in one API process's memory. Multiple harness
*accounts* can run concurrently, but they are not isolated from each other at
the process, OS or credential level.

The conclusion is not "rewrite". Existing runtime registration, per-adapter
filtering, lease tokens and git transport are real seams a per-user/multi-instance
design can build on. The structural work is identity, per-user isolation and a
durable scheduler/state boundary — not a new UI or a new event model.

---

## 1. Component map

```
┌──────────────────────────────────────────────────────────────────────┐
│ Native GPUI app  apps/native (only client)                           │
│  autopilot-engineering  screens, shell, stream consumer             │
│  autopilot-chat         chat UI + local workstream projection        │
│  autopilot-shared       API client, SSE, presenters, state file      │
└───────────────┬──────────────────────────────────────────────────────┘
                │ HTTP /api/commands, /api/snapshot, /api/chat,
                │ /api/workstreams, /api/harnesses, /api/attachments
                │ SSE /api/stream
┌───────────────▼──────────────────────────────────────────────────────┐
│ Fastify API  apps/api (one process)                                  │
│  routes → CommandService → EventStore → projector → read models       │
│  WorkerHub (WS /api/worker) + TurnSources + dispatch                 │
│  RepoManager + GitHttpBackend + providers + change sync               │
│  ChatEngine (workstream / planning / breakout / design)               │
└───────┬───────────────────────────────┬──────────────────────────────┘
        │ SQL / disk                    │ JSON over WebSocket
┌───────▼──────────────┐        ┌───────▼─────────────────────────────┐
│ PGlite or Postgres   │        │ autopilot-worker  apps/worker        │
│ events, runs, tasks, │        │  one Rust process, one OS user       │
│ leases, chat_turns,  │        │  harness detection + adapters        │
│ profiles, attachments│        │  lease runner → harness CLI process  │
│ mirrors, worktrees   │        │  git-workspace / OpenShell           │
└──────────────────────┘        └───────┬─────────────────────────────┘
                                        │ spawn, stdout, signals
                                ┌───────▼─────────────┐
                                │ harness CLIs        │
                                │ claude/codex/dsh/…  │
                                └─────────────────────┘
```

### Responsibilities and boundaries

| Component | Owns | Does not own | Key evidence |
|---|---|---|---|
| **API** | HTTP validation, command dispatch, event append, projection, read models, SSE, worker socket/leases, dispatch/fairness, repo mirrors/worktrees, branch integration, approvals, forge providers, change sync, chat engine | Harness process execution; harness credentials; native rendering; filesystem isolation between users | `apps/api/src/server.ts`, `routes.ts`, `domain/commands.ts`, `domain/worker-hub.ts`, `domain/store.ts`, `domain/projector.ts` |
| **Worker / runtime** | Runtime registration and capability reports, harness detection, adapter execution, prompt/profile materialisation, run-scoped harness home, commit in the worktree, git push in git mode, OpenShell sandbox, usage capture | Scheduling policy, branch merge/PR, approval decision, durable run state | `apps/worker/src/control.rs`, `lease.rs`, `workspace.rs`, `detect.rs`; `apps/worker/kit/src/openshell.rs` |
| **Harness adapters** | One crate per harness plugin: build args/env, parse the harness's stream into events, call `finalize_run` | Shared protocol; the `WorkerHarness` trait is the whole interface | `apps/worker/kit/src/harness.rs`, `apps/worker/plugins/harness-*`; registry in `apps/worker/src/registry.rs` |
| **Native app** | Rendering, local UI state, command forms, SSE cursor/reconnect, attention and sidebar grouping | Domain state, scheduling, git, credentials | `apps/native/plugins/engineering/src/view.rs`, `view/data.rs`, `backend.rs`; `apps/native/shared/src/api.rs`, `stream.rs`, `present/sidebar.rs` |
| **Contracts** | Zod command/event/read schemas, worker wire types, chat projection helpers, prompt parts, PR skill, tool policy | Runtime component behaviour; native types are not generated from these | `packages/contracts/src/index.ts`, `chat.ts`, `worker-protocol.ts`, `harness-instances.ts`, `tools.ts`, `pr-skill.ts` |
| **Data / evidence** | DB, event log, attachments, mirrors, worktrees, sessions, native state file | — | `apps/api/src/db/schema.ts`, `db/index.ts`, `domain/attachments.ts`, `domain/repo-manager.ts` |
| **Forge providers** | GitHub/GitLab/local detection, push, PR/MR open/merge, mergeability polling | Harness execution | `apps/api/src/domain/providers/*`, `domain/change-sync.ts`, `domain/delivery.ts` |

The API is both the **control plane** and the **git authority**. The worker is
both the **execution runtime** and, in git mode, the **git client**. There is no
separate "runtime" service beyond the worker process; "runtime" in the
UI/API means a connected instance of that process.

### What crosses each boundary

| Boundary | What crosses | Contract / enforcement |
|---|---|---|
| Native → API | `POST /api/commands`, chat reads, snapshot, event pages, diff, attachment bytes | `CommandPayloads` parsed by `parseCommand` (`routes.ts:1076-1100`); operator bearer token or session cookie (`domain/auth.ts:119-130`) |
| API → native | `Snapshot`, `WorkstreamView`, `ChatView`, `StoredEvent`, `kind: "workstream"` / `"chat"` hints | `apps/api/src/domain/views.ts`, `chat-routes.ts`; native lenient Rust mirrors in `shared/src/api.rs` |
| API → worker | `hello.ok`, `lease`, `cancel`, `sandbox.install`, `models.refresh` | `ControlToWorker` in `packages/contracts/src/index.ts`; WS path `/api/worker` (`worker-hub.ts:247-252`) |
| Worker → API | `hello`, `workspace.probe`, heartbeat/event/complete for each surface, install/model results | `WorkerToControl`; manual `readLeaseMessage` (`worker-protocol.ts:229-237`) and lease fence |
| API → worker tool endpoints | Run token, tool URLs, grant ids | Run-scoped tool token (`leases.tool_token`), `resolveLeaseToolGrants` (`domain/tools.ts`), tool routes in `routes.ts:927-1074` |
| Worker ↔ git endpoint | Fetch/push refs; bearer token | `/api/git/<repoId>.git`; lease-scoped token, hidden refs, pre-receive hook (`domain/git-http.ts:27-46, 115-175`) |
| Worker → harness | Executable path, argv, environment, cwd, stdin/stdout, signals | `AdapterContext` and `runHarness` (`adapters/types.ts`, `adapters/shared.ts:300-378`) |
| API → forge | Push, PR/MR create/merge, provider reads | Forge tokens stay on API; never sent in a lease (`docs/deployment.md:119-136`) |
| Native ↔ local state | Selection, open projects, tab, sidebar groups | `ViewState` file only; no domain data (`native/engineering/src/main.rs:91-110`) |

### Queue and scheduling

There is no separate queue service. The queue is a set of rows in two tables:

- workstream turns: `runs.status = 'queued'` (`schema.ts:329-357`);
- PM/breakout/design turns: `chat_turns.status = 'queued'` (`schema.ts:1036-1069`).

`WorkerHub` is the scheduler. It is event-driven, not polling: a `run.queued`
event, a chat/planning/design hint, a new connection or a lease completion calls
`wake()` (`worker-hub.ts:179-181, 274-291`). `dispatch()` fills every open worker
slot, using `claimFairly()` to rotate sources (`turn-source.ts:83-103`) and
`claimNext()` on each source (`worker-hub.ts:722-769`). Capacity is the
runtime's advertised `maxConcurrent`, otherwise
`AUTOPILOT_MAX_CONCURRENT_RUNS`, otherwise 4 (`worker-hub.ts:141-147`). A worker
is not given a lease until its workspace mode is `shared` or `git`
(`worker-hub.ts:722-726`).

Workstream turns are serialised per workstream: `claimNext()` excludes
workstreams with a `leased` or `running` run (`sources/workstream.ts:268-277`).
PM and design turns are serialised per chat by the partial unique index on
`chat_turns` (`schema.ts:1066`) and by `claimTurn()`'s conditional `UPDATE`
(`turn-store.ts:46-61`). Workstream composers queue while busy; planning and
design refuse while busy (`CHAT_SPECS` in `apps/api/src/domain/chat/specs.ts:213-283`).

There is **no priority, no per-project or per-user quota, and no queue-age
timeout**. A queued run whose adapter disappears from every online runtime simply
waits, because `claimNext()` filters by the runtime's advertised adapters
(`sources/workstream.ts:276`) and nothing expires a queued row.

### Harness adapters and detection

The adapter surface is deliberately small: `Adapter = (ctx: AdapterContext) =>
Promise<AdapterResult>` (`adapters/types.ts:73`). The registry is a record of
`scripted`, `opencode`, `claude`, `codex`, `antigravity`, `grok`, `dsh`
(`index.ts:43-51`). Detection is separate: `detectHarnesses()` probes PATH/bundle
locations, `detectInstances()` finds config directories, `attachUsage()` reads
local sign-in usage, and `attachModelCatalogs()` probes models
(`index.ts:206-223`). Every adapter funnels process spawning and stream parsing
through `runHarness()` (`adapters/shared.ts:300-378`) and funnels commit/evidence
through `finalizeRun()` (`shared.ts:399-430`).

This is a good boundary: adding a harness changes an adapter, detection and
prompt/usage mapping, not the API or scheduler. It is not the full
`detect/start/send/interrupt/stop` capability object described in the older
target design (`docs/architecture/00-core-components.md:124-139`), but the
current product does not require that shape yet.

### Git and worktree layer

The data layout is:

```
.data/repos/<repoId>.git                 bare mirror, the only shared object store
.data/worktrees/<wsId>/home              the workstream branch's worktree
.data/worktrees/<wsId>/runs/<runId>      unused helper; runs do not get their own worktree
.data/attachments/<prefix>/<sha256>      content-addressed attachment bytes
```

`RepoManager.homePath()` is the worktree path (`repo-manager.ts:76-78`). Every
grant resets the **workstream** worktree to the branch tip, not a per-run
directory (`sources/workstream.ts:379-405`). This is deliberate: harness
sessions are keyed by working directory and DSH refuses to resume a session
recorded in another path (`sources/workstream.ts:379-383`). Runs on one
workstream are serialised, so there is nothing to isolate by directory. This
contradicts older prose that says "worktree per run"
(`docs/architecture/00-core-components.md:174-191`); the current code and current
README ("A workstream has one worktree", `README.md:582-625`) agree on
per-workstream.

The platform commits, not the harness. Shared mode: the worker commits in the
API's worktree and the API fast-forwards the workstream branch (`completeRun`,
`commands.ts:5242-5259`). Git mode: the worker fetches a clone, commits, pushes
to `refs/autopilot/runs/<runId>`, and sends `headSha`; the API verifies the pushed
ref and fast-forwards the workstream worktree
(`sources/workstream.ts:134-153`). The token may only push that ref, and
deletions are refused (`git-http.ts:27-46`).

That is a `mirror` workstream. A `forge` workstream (`workstreams.workspace_mode`,
fixed at the first claim by `decideWorkspaceClaim` in
`domain/forge-workspace.ts`) has no mirror, checkout or `/api/git` traffic at
all: a git runtime that advertises `forgeWorkspace` fetches the base and the
branch from the forge, pushes the branch back there, and reports the head,
diffstat, changed paths and conflict verdict with `complete`. The API keeps
`workstreams.head_sha`, asks the forge for comparisons (`RepoProvider.compare`)
and mergeability, and never runs git for it. `docs/deployment.md` lists what
each mode does.

### Data stores and source-of-truth summary

- **DB:** PGlite for local installs or Postgres via `DATABASE_URL`
  (`db/index.ts:1-30`; deployment uses Postgres,
  `deploy/portainer/autopilot-stack.yml:18-44`). PGlite is single-process and
  guarded by a pid lock (`db/index.ts:32-91`).
- **Event log:** `events` is the durable transcript for every chat
  (`schema.ts:399-418`). Workstream events also carry `chat_surface='workstream'`;
  PM/breakout/design events use `chat_surface/chat_id/turn_id`.
- **Workstream read model:** `workstreams.status/stats` are written by
  `refreshWorkstream()` from the event log (`projector.ts:309-367`).
- **Run state:** `runs` rows are the operational dispatch state;
  `chat_turns_all` is a union view for "latest turn of any chat"
  (`schema.ts:1771-1789`).
- **Leases:** in-memory `Map` in `WorkstreamTurnSource` is the actual authority;
  `leases` is a mirror/audit row (`sources/workstream.ts:50-52, 537-543`).
  PM/design are the reverse: `chat_turns` is the authority and is fenced in SQL
  (`turn-store.ts:68-83`).
- **Harness state:** `sessions` stores harness-native session ids
  (`schema.ts:391-397`); `harness_profiles` stores config snapshots and source
  paths (`schema.ts:58-71`); `runtimes.capabilities` stores live detection and
  usage.
- **Artifacts:** attachment rows point at disk; `agent.image` events reference
  them; `run.completed.images` folds the ordered list
  (`domain/run-images.ts:33-46`; `commands.ts:5283-5295`).
- **Native state:** only view selection/layout; it is not a source of truth.

---

## 2. End-to-end trace: a native workstream message that starts a run

This traces the **no-active-run** branch. If a run is active, the same path
records `user.message` and returns a queued result; the follow-up starts from
`applyQueuedMessages()` after completion (`commands.ts:5344-5387`).

```
native workstream.message
  → POST /api/commands
  → ChatEngine (workstream handler)
  → CommandService.messageWorkstream
  → startContinuation: new tasks + runs rows, task.created/routing.decided/run.queued
  → WorkerHub wake + dispatch
  → workstream claim: fix the workspace mode; mirror: prepare the mirror once, reset worktree; create lease/epoch, run.leased
  → worker run_chat_lease → harness → harness CLI
  → event stream + platform commit → complete(headSha)
  → WorkstreamTurnSource.onComplete → completeRun
  → mirror: diffstat + fast-forward; forge: head_sha + the worker's report; run.completed + auto PR + projection
  → SSE event/workstream → native transcript and status
```

1. **Native send.** `WorkstreamBackend::send()`
   (`apps/native/plugins/engineering/src/backend.rs`) builds
   `Command::message()`. That produces the legacy `workstream.message` payload
   with `workstreamId`, `text`, `attachments` and optional `interrupt`
   (`apps/native/shared/src/actions.rs:413-427`). `ApiClient::command()` POSTs
   `/api/commands` with a fresh `x-idempotency-key`
   (`apps/native/shared/src/api.rs:1029-1046`; key generator at `:1366`). Note:
   there is **no stable per-message key** in this payload, so an
   application-level retry is a new command; only the transport header is
   idempotent, and it changes per call.

2. **API command entry.** `POST /api/commands` (`apps/api/src/routes.ts:1076-1100`)
   checks `command_log` for the idempotency key, parses the body with
   `parseCommand`, then calls `commands.execute(command, "local-user")`. Every
   command is validated against the shared `CommandPayloads` zod schemas
   (`packages/contracts/src/index.ts:941-1585`).

3. **Command routing.** `CommandService.execute()` maps `workstream.message` to
   the chat engine when one is attached
   (`apps/api/src/domain/commands.ts:367-372`). `createChatEngine()` attaches the
   engine to the command service and registers one handler per surface
   (`domain/chat/create-engine.ts:16-37`). The native legacy command therefore
   still goes through the unified engine.

4. **Engine admission.** `ChatEngine.send()` (`domain/chat/engine.ts:112-144`)
   checks the surface exists and the component spec allows the operation. It
   reads the active turn from `chat_turns_all` (`turn-store.ts:123-129`) and calls
   `WorkstreamChatHandler.enqueue()` (`handlers/workstream.ts:25-30`), which
   delegates to `CommandService.messageWorkstream()`.

5. **Recording the message.** `messageWorkstream()` (`commands.ts:1807-1880`)
   validates attachments, loads the latest run, determines whether a run is
   active, and appends a `user.message` event (`:1840-1844`). If no run is
   active, it calls `startContinuation()`.

6. **Creating the next execution.** `startContinuation()`
   (`commands.ts:1883-2046`) computes the harness/model route from the previous
   run, project policy and account, then inserts **a new `tasks` row and a new
   `runs` row** in one transaction (`:1947-1996`). It emits `task.created`,
   `routing.decided` and `run.queued` (`:1998-2043`). A high-risk/restricted
   continuation instead emits `approval.requested` and parks the run in
   `pending_approval`.

7. **Event append and projection.** `EventStore.append()`
   (`domain/store.ts:177-192`) inserts the event rows in a transaction, calls
   `refreshWorkstream()` only for events that can change the projection, then
   emits `kind:"event"` and `kind:"workstream"` messages on the in-process bus.
   `refreshWorkstream()` is a pure `project(events)` fold followed by SQL writes
   to `workstreams` and `attention_items` (`projector.ts:309-367`).

8. **Scheduler wake.** `WorkerHub.onStoreMessage()` sees the `run.queued` event
   and calls `wake()` (`worker-hub.ts:179-181`). `dispatch()` runs on the next
   tick (`:722-769`). It considers only sockets whose mode is `shared` or `git`
   and whose `active < max` (`:723-726`).

9. **Claim.** `WorkstreamTurnSource.claimNext()` selects up to 50 queued runs
   ordered by creation time, skips runs already in flight or leased, skips
   workstreams with a `leased`/`running` run, and filters by the runtime's
   advertised adapters (`sources/workstream.ts:252-297`). It then calls
   `grant()`.

10. **Lease creation.** `grant()` (`sources/workstream.ts:376-596`) checks that
    the run is still runnable, resets the **workstream** worktree to the branch
    tip (`repo-manager.ts:269-300`), records a `worktrees` row, computes the base
    sha, builds a git block if the worker is in git mode, resolves tool grants,
    selects a resumable session for the same workstream and adapter, loads the
    profile snapshot and attachments, and selects memory context. It allocates
    the next epoch from `leases`, inserts the lease row and updates the run to
    `leased` (`:537-547`), then appends `run.leased` (`:549-553`).

11. **Worker receives the lease.** The worker handles `"lease"`
    (`apps/worker/src/control.rs`) and calls `run_chat_lease()`
    (`apps/worker/src/lease.rs`). The runner starts a 5s heartbeat (`:63-65`),
    resolves the adapter (`:78-79`), chooses shared path or git clone/scratch
    (`:85-99`), applies the profile and context file (`:101-121`), composes the
    prompt from `LeaseChat` parts (`:112-121`) and invokes the adapter
    (`:123-142`).

12. **Harness execution and commit.** For example, Claude's adapter builds
    `claude -p … --output-format stream-json` and maps system/init, assistant
    text, thinking and tool blocks into `session.started`, `agent.message`,
    `agent.thinking` and `tool.call` (`apps/worker/plugins/harness-claude/src/adapter.rs`;
    tool calls and their results are paired by `ToolCalls` in `apps/worker/kit/src/tool_calls.rs`). All adapters
    use `runHarness()` to spawn the CLI and stream stdout lines
    (`adapters/shared.ts:300-378`). `finalizeRun()` commits the worktree, emits
    `git.commit` and `file.changed`, and returns the summary (`shared.ts:399-430`).
    The adapter result is not itself a domain event; it becomes a `complete`
    message.

13. **Event traffic back to the API.** Every worker event is sent with
    `(runId, leaseId, epoch)` (`lease.rs`).
    `WorkerHub.onLeaseMessage()` routes it by `surface` (`worker-hub.ts:603-632`).
    `WorkstreamTurnSource.onEvent()` fences the lease, appends the event with the
    worker as actor, and persists `session.started` into `sessions`
    (`sources/workstream.ts:87-102`). A stale epoch throws `StaleLeaseError`; the
    hub sends `stale lease epoch for run <id>` and the worker abandons the run
    (`worker-hub.ts:620-625`; `index.ts:295-304`).

14. **Completion and integration.** `onComplete()` fences, removes the in-memory
    lease before reading the push, integrates a git-transport push if present,
    marks the lease completed, and calls `CommandService.completeRun()`
    (`sources/workstream.ts:155-171`). `completeRun()` (`commands.ts:5154-5345`)
    computes usage, preserves partial work for a steering interrupt, computes the
    diff, fast-forwards the workstream branch (`:5242-5259`), writes the terminal
    run row, folds published images into `run.completed.images`, appends
    `run.completed` / `run.failed` / `run.cancelled`, auto-opens or updates the PR
    (`:5317-5340`, `autoOpenChange` at `:2418-2482`), and applies queued follow-up
    messages.

15. **Projection and stream.** The terminal event refreshes the workstream
    projection: status, stats, PR link and attention items
    (`projector.ts:309-367`). `/api/stream` replays events after the client's
    cursor, subscribes before replay to avoid a gap, and sends `kind:"event"`,
    `kind:"workstream"` and a final `snapshot` (`routes.ts:834-925`). Native's
    `LiveStream` parses SSE and reconnects with backoff from the highest seq
    (`apps/native/shared/src/stream.rs:149-215`).
    `EngineeringScreen::on_stream()` applies snapshots and workstreams
    (`plugins/engineering/src/view/data.rs`) and passes the message to the
    chat's `ApiChatSource`, which refetches `/api/chat/workstream/:id` when
    `WorkstreamBackend::changed()` says it concerns this workstream.

### What is actually true at the end of the trace

- The run's **row status** is `leased` for most of its life; there is **no
  `run.started` emission anywhere in `apps/api` or `workers`**. The contract still
  defines it (`packages/contracts/src/index.ts:657`), the projector handles it
  (`projector.ts:137`), and the timeline labels it (`chat.ts:491`), but only tests
  reference it. The UI's "running" workstream status comes from the projector
  mapping `leased` to running (`projector.ts:268-274`), not from a started event.
- The **branch is the workstream branch**, not a per-run branch. The run row
  records the same branch (`sources/workstream.ts:545-546`).
- The **worktree is reused** across turns. The reset happens at grant time, not
  after the run.
- The **only durable record of the transcript** is `events`; the run row is an
  operational state record. That split is intentional but not atomic (section 3).
- The **native app reads `/api/chat/workstream/:id`** for the engineering
  transcript, like every other chat (`plugins/engineering/src/backend.rs`,
  `chat/src/api_source.rs`). The one projection of the surface is the server's
  (`packages/contracts/src/chat.ts`, used by `chat-routes.ts`).

---

## 3. Contracts and state of truth

### Shared contracts

`packages/contracts` is the shared language between API and worker:

- `index.ts`: `CommandPayloads` (the only write contract), `EventPayloads`, read
  models (`WorkstreamView`, `RunView`, `Snapshot`), routing/delivery types,
  worker hello/lease unions.
- `chat.ts`: `ChatSurface`, `ChatRef`, `ChatSpec`, `ChatEntry`, `ChatView`, and
  the pure `chatEntriesFromEvents` projectors.
- `worker-protocol.ts`: worker protocol v1/v2, `LeaseChat`, `LeaseGit`,
  `WorkspaceTransport`, lease message parsing.
- `harness-instances.ts`: account/instance options from runtime reports +
  profiles.
- `tools.ts`, `tool-approval.ts`: tool grant ids, default approval rules,
  command segment matching.
- `pr-skill.ts`, `prompt-parts.ts`: the shared PR contract and prompt
  composition.
- `planning.ts`, `design-review.ts`, `memory.ts`, `mcp.ts`, `bug-report.ts`,
  `configuration.ts`: surface-specific contracts.

The API parses commands and events through these schemas (`routes.ts:1085`;
`store.ts:105-109`). The worker imports the same types (`autopilot-contracts`;
`index.ts:21`). Native does **not** import them: `apps/native/shared/src/api.rs`
is a lenient, manually maintained mirror carrying only rendered fields, and
`shared/src/chat` is a Rust port of the TypeScript projector (`api.rs:1-4`;
`chat/workstream.rs:1-2`). Unknown fields are ignored and malformed values fall
back to defaults. This is a deliberate compatibility choice, but it is a second
contract surface.

### Authority table

| State | Authoritative today | Copies / re-derivations | Consequence |
|---|---|---|---|
| Workstream identity, branch, repo | `workstreams` row (`schema.ts:293-315`), created with the branch | `workstream.created` event; projection writes `status/stats`; `pr_url/pr_number/pr_provider` cached columns | Branch/identity is stable; status is derived but stored |
| Run / attempt | `runs` row status/attempt (`schema.ts:329-357`) for dispatch and "latest run" | Event log history; `chat_turns_all`; native `Workstream.latest_run`; projection status | Row and event log can diverge because writes are separate |
| Workstream status | `workstreams.status`, written by `refreshWorkstream()` from events | `runs.status` + `project()`; native also exposes `latestRun.status` and computes `run_active()` (`api.rs:424-430`) | A workstream can show `running` while its latest run row is `cancelled` or vice versa |
| Task | `tasks` row (`schema.ts:317-327`); a new task is created for every follow-up, a retry reuses the task and increments `attempt` | `task.created` event; `routing` JSON | "Task" is per-turn execution metadata, not a stable product outcome; `project_tasks` is the planning card |
| Transcript | `events` (`schema.ts:399-418`) | Server `ChatView` projection; native workstream projector; PM/design projections | Multiple pure projectors must stay aligned; fixtures are the guard |
| Queue / active | `runs.status='queued'` and `chat_turns.status='queued'`; in-memory `leases` for workstream; `chat_turns` rows for PM/design | `leases` table, `chat_turns_all`, `active` maps | Workstream one-active is process-local; there is no DB unique constraint on `runs` |
| Attention | `attention_items` rows (`schema.ts:420-434`) materialized by the projector | `approval.requested` / `approval.resolved` events; `approvals` table | A crash between event append and projection leaves stale attention until the next append or boot rebuild |
| Harness accounts | Runtime `capabilities.instances` + `harness_profiles` snapshot + `projects.configuration` pin | `buildHarnessInstances()` merge (`domain/harness-instances.ts:119-214`); usage cache | No owner/tenant column; source paths are host-specific |
| Change request | Provider state; `workstreams.pr_*` columns and `change.opened` event | `pr_status` cache; `ChangeRequestSync` polling (`change-sync.ts`, started at `server.ts:207`) | Three representations of "PR is open/mergeable" |
| Worktree | Deterministic `RepoManager.homePath()` (`repo-manager.ts:76-78`); `runs.worktree_path`; `worktrees` table | Worker git clone path; `runPath()` is unused | The table is audit, not enforcement |
| Artifacts | Attachment bytes on disk (`attachments.ts:91-92`); `attachments` row | `agent.image` events; `run.completed.images` list (`run-images.ts:33-46`) | Same bytes, ordered references duplicated by design |
| Native contract | `packages/contracts` | Rust mirrors in `apps/native/shared`; native-local projections | Drift is caught by tests/fixtures, not codegen |

### The dual-write problem

The intended invariant is "one write path: commands append events; state is a
projection" (`README.md:570-580`). In practice, several commands update a row
**and** append an event in separate statements:

- `createTask()` inserts `workstreams/tasks/runs` in a transaction
  (`commands.ts:1432-1483`) and then calls `store.append()` (`:1548`).
- `startContinuation()` inserts `tasks/runs` in a transaction (`:1947-1996`) and
  then appends events (`:2043`).
- `resolveApproval()` updates `approvals` and `runs` (`:2117-2147`) and then
  appends events (`:2149`).
- `cancelRun()` updates the run row and appends `run.cancelled` (`:1667-1676`).
- `completeRun()` updates `runs` (`:5261-5278`) and then appends the terminal
  event (`:5293-5312`).

There is no transactional outbox. A crash between the row write and the event
append leaves one side updated and the other not. This is not theoretical:
`completeRun()` is the most exposed sequence. If it throws after the run row is
updated but before the terminal event, the workstream projection (which reads
events) can stay `running`, while `runs.status` is terminal. `recover()` only
scans `leased`/`running` (`sources/workstream.ts:213-226`), so it does not repair
this case. If `completeRun()` throws before the row update, the in-memory lease
has already been deleted (`sources/workstream.ts:158`) and the lease row is
already marked completed (`:167`), so the run row can stay `leased` with no
in-memory lease and no expiry tick to stall it. The workstream then has a run
that blocks dispatch forever until the API restarts and boot recovery marks it
stalled.

`cancelRun()` also produces a different history from the steering-interrupt path.
`cancelRun()` writes `run.cancelled` immediately. The worker then aborts and
sends `complete(cancelled)`, and `completeRun()` appends another
`run.cancelled` (`commands.ts:5299-5309`). The interrupt path in
`messageWorkstream()` deliberately does **not** append a cancellation event
(`:1861-1868`), leaving completion to own it. Two cancel routes, two event
shapes.

### Other duplicated or dead facts

- `run.started` is defined, projected and labelled but not emitted by any adapter
  or command. `run.message` is defined and has a command case
  (`commands.ts:360`) but no adapter consumes it; the current workstream model is
  "one message starts the next run", not "message into a live run".
- Workstream chat has three possible write paths in native: `workstream.message`,
  the legacy planning route with `requestId`, and `design.message.send`. Only
  planning carries an end-to-end request key. `chat.send` has a `requestKey`
  contract (`index.ts:1545-1555`) and the engine implements it
  (`engine.ts:122-143`), but native workstream and design do not use it.
- `workstreams` status and `runs.status` are both sent to native and both used
  for different UI decisions (`api.rs:359-430`).
- Native computes sidebar grouping and attention locally
  (`shared/src/present/sidebar.rs:1-180`), despite the README's claim that
  sidebar grouping is server-side (`README.md:579-580`). The server sends the
  data; the client derives the groups.
- `projects.configuration` is free-form JSON for harness policy, account pins and
  auto-approve. `projectHarnessPolicy()` accepts several legacy key aliases
  (`contracts/src/index.ts:2445-2466`). There is no foreign key from
  `harnessAccounts` to `harness_profiles`; deletion is caught at `task.create`
  time, not by the schema.
- The worker protocol still supports v1 and v2 and sends both `purpose` and
  `chat` on every lease (`docs/architecture/04-chat-module.md:282-338`;
  `worker-protocol.ts:1-17`). This is deliberate mixed-fleet compatibility, not a
  current design.

### Documentation drift

These are signs that the code, not the older prose, is authoritative:

- `docs/architecture/00-core-components.md:174-191` says "worktree per run";
  actual grants use one worktree per workstream (`sources/workstream.ts:379-405`)
  and `runPath()` is unused.
- `README.md:579-580` says sidebar grouping is server-side; native computes it in
  `shared/src/present/sidebar.rs`.
- `docs/architecture/04-chat-module.md:3-9` says the clients do not use the chat
  engine yet; native now uses the engine indirectly through `workstream.message`
  / `design.message.send`, while planning still uses the legacy route.
- `README.md:948-1008` still calls the product "M1" and lists limitations that no
  longer hold (the shared-disk-only worker limitation is superseded by git
  transport).

These do not invalidate the design, but any architecture decision should be
based on the code paths above, not on the older narrative docs.

---

## 4. Concurrency and isolation

### Process topology

- **One API process.** `WorkerHub` sockets, in-memory workstream leases, the SSE
  bus and the dispatch loop all live in it (`worker-hub.ts:156-171`). Deployment
  explicitly runs one replica with `order: stop-first` and says leases are in
  memory (`deploy/portainer/autopilot-stack.yml:1-16, 42-48`).
- **One worker process per runtime.** The worker connects once, advertises
  all detected adapters, and runs all leases in one Node event loop
  (`index.ts:255-317`). It has one `active` map of `AbortController`s
  (`index.ts:58`) and no per-adapter worker pool.
- **Many harness child processes** can run concurrently inside that worker, up to
  the hub's capacity. The worker itself does not enforce a cap; it trusts the
  hub.
- **Many workstreams** can run concurrently on one runtime. **One workstream**
  cannot: the hub's `busy` set and the DB status check serialise it
  (`sources/workstream.ts:268-277`). PM/design turns share the same runtime slots
  and are one-per-chat (`schema.ts:1066`).

### What is enforced vs convention

| Boundary | Enforced by | Enforced or convention? |
|---|---|---|
| Lease ownership | In-memory lease id/epoch/runtime check (`sources/workstream.ts:70-79`); SQL fence for `chat_turns` (`turn-store.ts:68-83`) | **Enforced**, but process-local for workstream |
| Stale worker writes | `StaleLeaseError` → `stale lease epoch` (`worker-hub.ts:620-625`) | **Enforced** within one API process; tests cover it (`worker-hub.test.ts:183-263`) |
| One run per workstream | Hub `busy` set + `runs.status` (`sources/workstream.ts:268-277`) | **Process-local convention**; no DB unique constraint on active `runs` |
| One turn per PM/design chat | Partial unique index on `chat_turns` + conditional `UPDATE` (`schema.ts:1066`; `turn-store.ts:46-61`) | **Enforced in DB** |
| Runtime capacity | `active < max` in hub (`worker-hub.ts:722-726`) | **Enforced by hub**; worker does not self-limit |
| Worktree separation between workstreams | Distinct paths and branches (`repo-manager.ts:72-80`) | **Enforced by path construction**, not by OS |
| Worktree separation from the rest of the host | Harness/OpenShell sandbox | **Convention unless OpenShell is on**; Codex/DSH may fall back to `danger-full-access` (`adapters/codex.ts:72-78`; `sandbox.ts:47-49`) |
| Git ref scope | Lease token + hidden refs + pre-receive hook (`git-http.ts:27-46, 149-175`) | **Enforced**; tests cover it (`git-transport.test.ts:241-328`) |
| Tool endpoint scope | Run-scoped token, lease check, pinned grants (`commands.ts:703-725`; `resolveLeaseToolGrants`) | **Enforced** |
| Credential separation between harness accounts | Per-run config directory and credential symlinks | **Partial convention**; same OS user can read all ambient credentials |
| Credential separation between users | None | **Not enforced**; no user model |
| Project isolation | SQL filters (`repoFor` checks repo belongs to project, `commands.ts:1010-1035`); project policy in commands | **Logical only**; no row-level auth, no per-project OS boundary |
| API client identity | One operator token or cookie (`auth.ts:27-34, 119-130`) | **Single identity**, not per-user |
| Worker identity | Shared `AUTOPILOT_WORKER_TOKEN`; `RUNTIME_ID` self-asserted (`auth.ts:133-136`; `worker-hub.ts:437-446`) | **Shared secret**, not per-runtime proof; no per-runtime revocation while auth is on |

### Credentials in practice

The good parts are real:

- Forge tokens live on the API, not in leases; the worker never sees
  `GITHUB_TOKEN`/`GITLAB_TOKEN` (`docs/deployment.md:119-136`).
- Harness profile import is an allowlist with a secret-pattern denylist; it
  snapshots config files, never `credentials.json` or `.env`
  (`domain/harness-profiles.ts:42-86, 110-160`).
- A run gets a lease-scoped tool token and, in git mode, a lease-scoped git token
  that dies with the lease (`sources/workstream.ts:425-458, 109-124`).
- Each run gets an isolated harness home/config directory inside the run's git
  dir (`adapters/shared.ts:34-53, 233-286`; `profile.ts:22-45`).

The limits are equally real:

- The adapter environment starts from `...process.env`
  (`apps/worker/plugins/harness-claude/src/adapter.rs`; `runHarness` passes it through), so every run
  can read every environment secret the worker holds — model keys, provider
  keys, anything else in the container.
- Profile credentials are symlinked from the live config directory into the run.
  Selecting a profile chooses an account, but the same OS user can read the other
  account's files. If the profile's `sourcePath` is missing on that runtime,
  Claude explicitly falls back to the **ambient** sign-in
  (`claude.ts:80-93`). A profile imported on machine A and routed to machine B
  can therefore run as B's ambient user.
- Worker enrollment uses one shared secret. Any holder can connect as any
  `RUNTIME_ID`; while auth is on, the stored per-runtime token is not accepted
  (`auth.ts:133-136`). A malicious or mistaken worker can `adopt()` another
  runtime's unexpired leases (`sources/workstream.ts:173-197`) because there is no
  worker-incarnation identity.
- OpenShell is the only strong filesystem/network boundary. It is opt-in per
  profile or fleet-wide (`openshell.ts:314-318`). When it is off and Codex/DSH
  cannot start their own sandbox, the default fallback is `danger-full-access`,
  with only the worktree as a convention (`codex.ts:72-78`; `dsh.ts:74-80`;
  `sandbox.ts:47-49`).

**Conclusion:** isolation is good **between runs of one trusted operator**
(per-run config, per-run branch/worktree, per-lease tokens) and weak **between
users or untrusted harnesses** (one OS user, one environment, shared runtime
credential).

---

## 5. Failure and recovery

### Behaviour by failure

| Failure | What happens | What survives | What is lost / at risk | Evidence |
|---|---|---|---|---|
| Harness exits non-zero | Adapter throws; `run_chat_lease` catches and sends `complete(failed)`; API `completeRun` appends `run.failed`; attention gets `run-failed:<id>` | Worktree changes, event history, task/run rows | The run is terminal; no automatic retry | `apps/worker/src/lease.rs`; `commands.ts:5294-5312`; `projector.ts:230-255` |
| Harness times out | `streamProcess` stops the child after `AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS` (default 30 min) without output, or after `AUTOPILOT_HARNESS_TIMEOUT_MS` (default 8 h) in total: `SIGTERM`, then `SIGKILL` after 10 s; the run fails with the limit it hit | Partial events already appended, worktree changes | A harness that keeps streaming is never cut off by age alone, so long jobs finish; one silent for longer than the idle limit (for example a single very long tool call) is stopped | `harness-process.ts`; `adapters/shared.ts` `runHarness` |
| Harness requested but broken | `chooseRouting` rejects at `task.create` with the detection reason | No rows are created | No run, no queue entry | `commands.ts:1054-1085`; `harness-resolver` |
| Harness disappears after queue | `claimNext` filters by runtime adapters; if no online runtime advertises it, the run stays `queued` | Queue row | No failure, no attention, no timeout; it can wait indefinitely | `sources/workstream.ts:276`; no queue-age scan found |
| Worker socket blips | Hub keeps leases for the 60s TTL; on `hello` it calls `adopt()` and reconstructs the in-memory lease | Running harness process, event history | `[inference]` `adopt()` reconstructs no `git` block or push ref, so a git-transport completion after a blip is not integrated; the run can report `completed` with the pushed work missing | `worker-hub.ts:564-592`; `sources/workstream.ts:173-197, 155-171` |
| Worker process dies / is killed | Socket closes; leases remain until TTL. A replacement process reports a new incarnation and empty `activeRuns`, so `adopt()` records `run.interrupted`, expires the old lease and requeues the same run at once. Without a replacement, `expire()` does the same after the TTL. The resume reuses the run's branch/worktree and appends `run.resumed`; after three automatic recoveries it parks with one explicit resume action (`run.stalled` + attention) | Worktree/clone, checkpoint, event log, task/run rows | In-flight harness state; `[inference]` a bare-metal orphan child can keep writing after the worker dies | `worker-hub.ts`; `sources/workstream.ts` (`adopt`, `expire`, `grant`); `run-checkpoint.ts` |
| Worker graceful `SIGINT`/`SIGTERM` | Cancels all runs, deletes its OpenShell sandboxes, exits immediately (`apps/worker/src/main.rs`) | Committed worktree changes; DB events already sent | `[inference]` The async `complete(cancelled)` send usually does not flush before `process.exit`; the API treats it as a dead worker and stalls after TTL | `apps/worker/src/main.rs`; `lease.rs` |
| Repository preparation fails or is interrupted | `task.create` only records the workstream (`repo_ready = false`, no mode). The first claim by a runtime that needs the mirror fixes `workspace_mode = 'mirror'` and starts `prepareWorkstream` (mirror, base fetch, branch); the run stays queued until `repo_ready`. A failure fails the queued run (`run.failed`) and clears the mode; a restart resumes preparing `mirror` workstreams with a queued run (`preparePending`) and a later claim starts it again. A `forge` workstream is never prepared | Workstream, task and run rows; events | Nothing: the mirror steps are idempotent | `commands.ts` `prepareWorkstream`; `sources/workstream.ts` `claimNext` |
| API restart | All in-memory leases are gone. Boot `recover()` appends `run.interrupted` and rebuilds the leases (including the git push ref) from the checkpoint, so a reconnecting worker with the same incarnation and the run in `activeRuns` resumes it (`run.resumed`). A worker that no longer runs it is requeued at once; a missing worker requeues after the TTL. Non-workstream turns are still failed with a message | DB, event log, worktrees, attachments; git-mode worker clones; the run checkpoint | The live socket and worker registration | `server.ts`; `sources/workstream.ts` (`recover`, `adopt`, `grant`); `run-checkpoint.ts`; `planning.ts`; `design-agent.ts` |
| `completeRun` throws | `[inference]` Depending on the point of failure: run row terminal but no terminal event; or run row `leased` with the lease already deleted; no expiry path covers the latter | DB rows/events already written | Workstream can be stuck `running` or blocked by a phantom `leased` run until a restart/reconciler | `sources/workstream.ts:155-171`; `commands.ts:5261-5312` |
| Forge/provider failure | `change.failed`/`recordChangeFailure`; the run remains completed | Completed run and branch | No PR; user must retry or open manually | `commands.ts:2418-2482, 5317-5340` |
| User cancel | `cancelRun` updates the row and appends `run.cancelled`; worker abort sends `complete(cancelled)`, which appends another `run.cancelled` | Event history, cancelled status | Duplicate terminal events; no `run.started` counterpart | `commands.ts:1664-1677, 5299-5309` |
| Steering interrupt | Run row set `cancelled` without an event; worker completion owns the event; partial work committed and fast-forwarded | Partial work, one cancellation event | `[inference]` If the worker never completes, the row is cancelled but the event log still says the run was active | `commands.ts:1858-1869, 5194-5209` |

### What recovery does well

- Boot rebuilds every workstream projection from the event log
  (`server.ts:140-143`; `projector.ts:373-379`).
- Retry keeps the task, increments `attempt`, reuses the adapter and profile, and
  starts a new run (`commands.ts:1612-1661`).
- The next grant after a failure/stall can keep leftovers: `interruptedAttempt()`
  finds the previous failed/stalled run and `resetTo(..., keep)` commits the
  worktree before resetting (`sources/workstream.ts:305-318, 399-405`;
  `repo-manager.ts:269-317`). This is the strongest recovery property in the
  system: a failed attempt does not automatically destroy its work.
- git transport extends the same idea to a worker clone: `keptHead()` reuses the
  clone's HEAD if it builds on the lease head and has no merge in progress
  (`git-workspace.ts:159-182`).
- Fencing prevents a resurrected worker from completing a re-leased run, which is
  covered by tests (`worker-hub.test.ts:183-263`).

### What does not recover

1. **No durable queue/lease ownership outside the API process.** API restart
   now rehydrates leases and checkpoints, but the lease owner is still in one API
   process; `[inference]` a second API replica would double-dispatch workstream
   runs because there is no DB lock/unique constraint on active `runs`.
2. **No transactional completion.** The row/event dual write described above
   leaves permanent divergence for some crash points.
3. **Run resume needs the worker to report it.** `adopt()` trusts a reconnecting
   process only when its incarnation matches and, when the worker sends
   `activeRuns`, when the run is in that list. Older workers send neither, so
   their leases fall back to the TTL. A worker that keeps a run in `activeRuns`
   but has already lost the harness child is still indistinguishable.
4. **No hard timeout kill.** A harness that ignores `SIGTERM` can hold a lease
   indefinitely because heartbeats keep renewing it.
5. **No orphan-process cleanup on bare metal.** Docker/tini kills the cgroup on
   container stop, but `[inference]` a bare-metal worker killed with `SIGKILL`
   leaves its harness child running. A subsequent retry can race that orphan in
   the same worktree.
6. **No queue-age attention.** A run whose harness is no longer installed is
   silently queued forever.
7. **No idempotent completion reconciler.** There is no periodic comparison of
   `runs.status` against the last terminal event, and no repair of a terminal row
   without an event.

---

## 6. Fit for the target

The target assumed here is: **per-user profiles on one runner, multiple harness
instances, project isolation and safe credential scoping.**

| Target dimension | Current state | Fit verdict |
|---|---|---|
| **Per-user profiles on one runner** | Profiles are global harness-config snapshots (`harness_profiles`, no owner column, `schema.ts:58-71`). One worker process runs as one OS user; harness credentials live in that user's home. The API has one operator identity. | **Does not fit structurally.** The profile abstraction is a good start but stops at config selection, not user identity. |
| **Multiple harness instances** | A harness row is an instance/account (`harness-instances.ts:119-214`); profiles select config dirs; each run gets its own harness home; all adapters run in one worker process. The hub already filters claims by the runtime's advertised adapters (`sources/workstream.ts:276`). | **Partially fits; small seam.** Running one runtime per account/family is cheap with existing registration. Running many *isolated* instances in one process is not. |
| **Project isolation** | Projects own repos, tasks and workstreams; commands check repo ownership and project policy; worktrees are per workstream, not per project; filesystem is global under `DATA_DIR`; no row-level auth. | **Partial.** Logical isolation is decent; OS/credential isolation is absent. |
| **Safe credential scoping** | Forge tokens stay on API; run tokens and git tokens are lease-scoped; profile import excludes secrets. But all runs share the worker environment and OS user; profile source paths are host-specific; missing profiles can fall back to ambient login; worker auth is a shared secret. | **Partial within one trusted operator; not safe between users.** |
| **Concurrency/isolation** | One run per workstream, many workstreams per runtime, max 4 by default, fair across surfaces. One worker process, one environment, optional OpenShell. | **Fits a trusted single-user install; not a multi-tenant runner.** |
| **Failure/recovery** | Good event history, boot rebuild, fencing, durable run checkpoints, worker-incarnation recovery and retry-with-partial-work. Weak at transactional completion, process supervision and queue stalls. | **Good enough for a local app; short of a durable multi-user service.** |

### What fits today

- A single operator running Autopilot on a laptop or one home server, with a
  handful of projects and trusted harness CLIs.
- A few workers on different machines, using git transport for the remote ones;
  the per-lease git token and push-ref model is sound.
- Multiple harness accounts on that one operator's machine, as long as they are
  all trusted and the operator accepts that they share an OS user.
- Event replay, SSE reconnect, approvals, retries and worktree preservation: these
  are the strongest parts and should not be redesigned.

### What needs a small seam

- **Per-instance runtime processes**: one worker per harness family/account, each
  advertising only that adapter. The existing `capabilities.adapters` +
  `claimNext` filter already supports it.
- **Process supervision**: process groups, `SIGKILL` escalation, startup reaping,
  a run watchdog.
- **Transactional completion/reconciler**: append the terminal event in the same
  transaction as the run row, plus a periodic repair pass for rows/events that
  disagree.
- **Git reconnect metadata**: persist enough lease data (repo, branch, push ref)
  to reconstruct `integratePushed` on `adopt()`, or re-issue a lease with a new
  epoch and a fresh git token.
- **One chat write path**: move native workstream and design to `chat.send` with a
  stable `requestKey`; keep the legacy aliases for compatibility.
- **Contract generation**: generate/verify the native subset from
  `packages/contracts` if the client surface keeps growing.

### What is structural

- **User/tenant identity and authorization.** Add an owner to runtime, project,
  workstream and profile; authorize every read and command; stop treating
  `"local-user"` as an identity (`routes.ts:1090`).
- **Per-user runtime isolation on one runner.** A per-user OS account, container
  or VM boundary with its own home, env and credentials. A profile row cannot
  provide this.
- **Credential brokering.** A per-user/per-account credential store that the
  worker can use without exposing every secret in `process.env`, and a hard
  failure instead of ambient fallback when the selected account is unavailable.
- **A stateless/HA control plane.** Move lease ownership and dispatch to the
  database (`FOR UPDATE SKIP LOCKED`/advisory locks) plus a cross-instance event
  fanout; otherwise the single API process is the availability boundary.
- **Per-project execution isolation** if projects are untrusted relative to each
  other: per-project OS/container principal, storage roots, network policy and
  quotas.

---

## 7. Options, trade-offs and recommendation

Costs are relative engineering/operations sizes, not schedules.

### G1. Per-user profiles on one runner

**Option A — one runtime per user under its own OS account (recommended near
term).** Run a worker per user (systemd/launchd/container), each with its
own `RUNTIME_ID`, `HOME`, data directory and harness logins. Add an owner to
runtimes, projects and profiles, and authorize commands against it.

- Cost: **M** (identity/owner model + launcher + migration of existing runtime
  rows).
- Risk: **M** (auth bugs are security bugs; project/runtime ownership must be
  enforced consistently).
- Migration/downtime: additive columns/rows; existing runtime can be assigned to
  the first user; no planned downtime for the API; workers restart one at a
  time.
- Reversibility: **high** — stop the extra runtimes and keep the original; data
  model stays compatible.

**Option B — mandatory per-run container/VM with user-scoped volumes and
secrets.** Use OpenShell or an equivalent per-run container as the only execution
mode; mount only the run worktree and a per-user credential volume; no ambient
home.

- Cost: **H** (image build, networking, credential injection, cleanup,
  observability).
- Risk: **H** (container escape, credential leakage, broken harness images).
- Migration/downtime: opt-in first, then mandatory per project; per-run, no API
  downtime.
- Reversibility: **medium** — keep the shared-path mode behind a flag until the
  container path is proven; stored paths need a mapping if you move worktrees.

**Option C — status quo: profiles only.** Keep one OS user and use config
snapshots per run.

- Cost: **S**; risk: **high** for a shared runner; migration: none; reversible:
  n/a. This is acceptable only if "per-user" means "one trusted operator with
  several accounts".

**Recommendation: A now, B for untrusted users.** A is a direct extension of the
existing runtime registration and uses a real OS boundary; B is the only
defensible option if different users' code is mutually untrusted.

**What would change this:** if all users are the same trusted operator, C is
sufficient. If the runner executes arbitrary user-supplied repositories, B
becomes mandatory, and A is only the control-plane identity layer.

### G2. Multiple harness instances

**Option A — one runtime process per harness account/family (recommended).**
Reuse `RUNTIME_ID`, `capabilities.adapters` and `claimNext()`'s adapter filter.
Each process has its own env, home and concurrency; a crash affects one instance.

- Cost: **S–M** (launcher/supervisor + labels; no schema change required).
- Risk: **L–M** (more processes to monitor; routing errors become visible).
- Migration/downtime: additive; start new runtimes, drain old; no API downtime.
- Reversibility: **high** — remove the extra runtimes.

**Option B — supervisor forks a child process/container per run.** The runtime
becomes a small supervisor; each harness invocation has its own process group and
credentials.

- Cost: **M**; risk: **M**; migration: no schema change, feature-flag rollout; no
  API downtime; reversibility: **high**.
- This is better than A for fault isolation but more work than A for account
  separation.

**Option C — in-process instances with per-instance concurrency limits.** Keep
one worker and add a semaphore per adapter/account.

- Cost: **S**; risk: **high** (one hung harness can affect the shared event loop;
  one env for all); migration: none; reversibility: **high**. Not recommended for
  untrusted code.

**Recommendation: A**, with B if a harness can hang the event loop or if accounts
must be mutually unreadable. The code already supports A; it does not require a
scheduler rewrite.

**What would change this:** if a single runtime must host many accounts with hard
CPU/memory limits, B.

### G3. Project isolation

**Option A — authorization + project-scoped paths and tokens (recommended
first).** Add project ownership/ACL checks to every read and command; namespace
worktrees/attachments under the project; mint project-scoped tool grants. Keep
the repository model.

- Cost: **M**; risk: **M** (retrofitting auth into many routes; migration of
  paths).
- Migration/downtime: additive authorization; path migration can be dual-read
  (old path mapping) with no run downtime; reversibility: **high** if old paths
  remain readable.
- This closes the "any client reads every project" problem without changing
  execution.

**Option B — per-project OS/container principal and storage roots.** Each project
runs under a distinct principal/container, with its own mirror/worktree root and
network policy.

- Cost: **H**; risk: **H**; migration: move/duplicate mirrors, map old paths;
  requires a maintenance window for active work; reversibility: **medium** (path
  mapping, but once worktrees move, old runs need a resolver).
- This is the real isolation boundary if projects are mutually untrusted.

**Option C — trusted single operator, no project auth.** Status quo.

- Cost: **S**; risk: **high** for multi-user; no migration; reversible: n/a.
  Acceptable only for a personal install.

**Recommendation: A now; B only if projects are adversarial.** The data model is
already project-scoped; the missing piece is enforcement, not a new schema.

**What would change this:** if "project isolation" means only "don't mix
worktrees", the current per-workstream paths plus OpenShell may be enough; if it
means "a project cannot read another project's code or attachments", B is
required.

### G4. API availability and durable scheduling

**Option A — keep one API replica, improve restart/recovery (recommended unless
an SLA requires HA).** Make boot recovery faster, add a reconciler, and use the
worker pool for capacity.

- Cost: **S–M**; risk: **L–M**; migration: none; downtime: one restart;
  reversibility: **high**.
- This is honest about the current design; it does not pretend the in-memory hub
  is highly available.

**Option B — move leases/queue to Postgres and make API replicas stateless.** Use
`SELECT … FOR UPDATE SKIP LOCKED` or advisory locks for claims; use
`NOTIFY`/pub-sub for SSE fanout; persist worker ownership/incarnation.

- Cost: **H**; risk: **H** (concurrency bugs, duplicate dispatch, SSE ordering);
  migration: dual-run/outbox, cutover in a quiet window; downtime: planned
  maintenance; reversibility: **medium** (keep the in-memory path behind a flag
  until proven).
- This is the structural answer if the target is multi-node or always-on.

**Option C — external queue/broker (Redis, etc.).** Adds a dependency and a
second consistency domain.

- Cost: **H**; risk: **M–H**; migration: new operational component; downtime:
  cutover; reversibility: **medium**. Not justified by the current code or
  deployment.

**Recommendation: A now; B only if the target requires multiple API instances or
an availability target that one process cannot meet.** The deployment already
documents and constrains the single-replica design (`docs/deployment.md:40-43`),
which is better than hiding it.

**What would change this:** a requirement for zero-downtime API deploys, more
than one API node, or per-user queue fairness that a single process cannot
provide.

### G5. State consistency (rows vs events)

**Option A — transactional outbox / same-transaction append + periodic
reconciler (recommended).** Write the event and the operational row in one DB
transaction where possible; where an external effect (PR, git merge) prevents
that, record an outbox intent and process it idempotently. Add a periodic
reconciliation pass comparing run row status to the last terminal event.

- Cost: **M**; risk: **M**; migration: additive outbox/table or transaction
  refactor; no planned downtime; reversibility: **high** (old append path
  remains).
- This directly addresses the `completeRun` and `createTask` crash windows
  without changing the event model.

**Option B — make events the only authority; derive `runs`/`tasks` from events.**
Remove direct row writes.

- Cost: **H**; risk: **H** (all dispatch/read queries change; migration is large);
  downtime: likely a migration window; reversibility: **low** once rows are
  removed. The current `chat_turns_all` view shows the target shape, but `runs`
  still carries git/session/approval fields; this is a long-term move, not a
  first fix.

**Option C — reconciler only.** Add a repair pass without changing write
ordering.

- Cost: **S**; risk: **M** (repairs after the fact; still a window); migration:
  none; no downtime; reversibility: **high**. Useful as a safety net, not a fix.

**Recommendation: A + C.** Keep the event log; make completion atomic where
possible and repair the rest. The evidence does not support an event-store
rewrite.

**What would change this:** if all writes can be made transactional and external
effects moved to an outbox, A is enough. If the product needs full event-sourced
rebuilds of `runs` and `tasks`, B becomes attractive later.

### G6. Contract and client drift / dual chat paths

**Option A — unify native on `chat.send` with a stable request key (recommended
first).** Move workstream and design sends to `chat.send`; keep
`workstream.message` and `design.message.send` as server-side aliases for one
release. The engine already owns idempotency and one-active-turn admission.

- Cost: **M**; risk: **M** (coordinated native/API release; behavior differences
  in busy/queue semantics).
- Migration/downtime: aliases keep old clients working; no downtime;
  reversibility: **high** (restore the old client path).
- This also fixes the missing per-message idempotency for workstream/design.

**Option B — generate/verify the native contract subset from
`packages/contracts`.** Use JSON Schema or a small generator; keep the
handwritten types as a fallback until parity.

- Cost: **M**; risk: **M** (build complexity, generated-code ergonomics);
  migration: build-only; no downtime; reversibility: **high**.
- This is worth it if native keeps growing or a second client appears.

**Option C — status quo: handwritten mirrors + golden fixtures/tests.**

- Cost: **S**; risk: **M** (drift is caught only where fixtures exist); no
  migration; reversible: n/a.

**Recommendation: A first, then B if the client surface grows.** The native
mirror is currently careful and tested against fixtures, so it is not an
emergency; the missing idempotency is the more concrete defect.

**What would change this:** if only one client ever exists and fixture coverage is
complete, C is adequate. If a web/mobile client returns, B becomes necessary.

### G7. Failure supervision

**Option A — process groups, `SIGKILL` escalation, startup reaping, a per-run
watchdog (recommended).** Spawn harnesses in their own process group; on
timeout/abort send `SIGTERM`, then `SIGKILL` after a grace period; kill the group;
on worker startup reap stale children or refuse to run on a dirty worktree.

- Cost: **S–M**; risk: **L**; migration: none; no downtime; reversibility:
  **high**.
- This is a correctness fix, not a structural change.

**Option B — per-run container with a TTL and force delete.** OpenShell already
does this for sandboxed runs; make it the default for untrusted projects.

- Cost: **M**; risk: **M**; migration: feature flag; no API downtime;
  reversibility: **high**.
- Best combined with G1/G2.

**Option C — durable completion reconciler and lease-incarnation identity.**
Persist a worker incarnation id; on reconnect, distinguish the same process from a
restarted one; only adopt when the incarnation matches. Add a repair pass for
terminal row without event and event without terminal row.

- Cost: **M**; risk: **L–M**; migration: additive columns; no downtime;
  reversibility: **high**.

**Recommendation: A + C now; B with G1/G2 if execution is untrusted.** A closes
the hang/orphan class; C closes the "adopt a lease the new process cannot run"
and "terminal row without event" class.

**What would change this:** if all workers run in containers with tini/cgroup
cleanup, the orphan part of A is already handled; B still matters for
filesystem/network isolation, not process cleanup.

### Overall recommendation

**Keep the spine; move the isolation boundary to the runtime, and the
correctness boundary to a transaction.** The evidence supports:

1. **A transactional completion/reconciler** (G5) and **process supervision**
   (G7) as the first correctness work, because they are small, evidence-backed
   and remove permanent stuck states.
2. **One runtime per harness instance** (G2), because the existing adapter filter
   makes it cheap and it immediately reduces blast radius.
3. **Per-user OS/container identity** (G1) plus **authorization/project scoping**
   (G3) if the target really is multiple users on one runner.
4. **Unify the chat send path** (G6) before adding clients.
5. **Only then** consider a stateless HA control plane (G4); the current
   single-process design is a valid, documented choice, not an accident.

A full rewrite is not supported by the evidence. The event log, lease/fence model,
git transport and per-run harness home are assets; the weaknesses are boundaries
around them.

---

## 8. Explicit unknowns and the evidence that would settle them

| Unknown | Why it matters | Evidence to collect |
|---|---|---|
| The target's user/tenant model and trust boundary | Decides whether G1 is OS accounts, containers or unnecessary | Product requirement/ACL spec; who may see which project and credential |
| Actual production topology (one Pi vs several Macs) | Determines whether the in-memory hub is already a bottleneck | `GET /api/runtimes`; `deploy/portainer/autopilot-stack.yml`; operator's launch scripts |
| Whether OpenShell is enabled in production | Isolation is strong only when it is | `runtimes.capabilities.sandbox`, `AUTOPILOT_OPENSHELL`, per-profile `openshell` setting |
| Where each profile's credentials actually are | A profile can silently fall back to ambient login | `harness_profiles.source_path` rows + each runtime's filesystem; run a task per runtime and inspect the `run.progress` credential-linked line |
| Harness timeout/orphan behaviour on the target OS | Determines whether a stuck run can hang a lease | Fault injection: `SIGSTOP`/`SIGKILL` a harness child; kill the worker; observe run status and process table |
| Whether `completeRun` crash windows occur in practice | Determines urgency of the outbox/reconciler | Fault injection between row update and event append; DB error injection; inspect production rows vs last events |
| Whether git `adopt()` loses pushed work | A real data-loss path after a socket blip | Drop the API socket during a git-transport run, let the worker complete, compare `pushRef`, branch tip and `run.completed` |
| Queue starvation when an adapter disappears | A silent "queued forever" state | Remove an adapter from the runtime after a run is queued; observe attention/status |
| Throughput and memory behaviour at the target concurrency | The default 4 and PGlite/Postgres limits are untested here | Load test with N concurrent runs; measure API RSS, DB latency, lease expiry and SSE replay |
| Native/contracts drift in fields not covered by fixtures | Silent UI defaults hide server changes | Generate a schema diff; run `pnpm test`/`native:test` in a prepared workspace |
| Provider polling limits and webhook plans | PR state can lag by 30s and has no push event | Provider API rate limits; `AUTOPILOT_CHANGE_SYNC_MS`; product requirement for webhooks |

---

## Evidence limits

This report was produced by read-only inspection of the working tree. It did not
start the API, worker, database or a harness, and it did not run the repository's
tests. Behaviour that depends on process death, OS signals, provider state or
credential contents is therefore identified as inference or as an unknown above.
The code pointers are intended to let a later reader verify each claim directly.
