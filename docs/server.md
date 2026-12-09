# The Rust control plane (`apps/server`)

`autopilot-server` is the control plane: one binary that owns the port, the
database, the workers' sockets, the stream and the plugin host. It replaced
the TypeScript API (since removed), which it ran as a child while routes moved
one group at a time; every route it answers is held to the answers that API
gave ("Parity recordings", below).

```
native app, worker, MCP clients
        │  one port (PORT, default 3001)
        ▼
autopilot-server ── routes, commands, ────────────► sqlx pool ─┐
        │           worker hub, stream                          │  one database
        │                                                       │  DATABASE_URL, or
        └─ plugin_host ─┬─► built-in host (one Node process) ───┤  embedded PGlite
                        └─► one Node process per installed plugin
```

- **Auth** is `src/auth.rs`: the operator token, the worker token, the
  public paths and CORS, checked before any handler.
- **An unknown route** (`proxy::unrouted`) is a CORS preflight, else a
  built-in plugin's route ("Routes" under "The plugin host"), else the
  operator refusal, else Fastify's 404 as the TypeScript API sent it:
  `{ message: "Route <METHOD>:<url> not found", error: "Not Found",
  statusCode: 404 }`.
- **Every response** carries `x-autopilot-served-by: rust`, or `plugins` for
  a built-in plugin's route, so a failing request on a deployed control plane
  says what answered it. The server logs as `[server]`, each plugin as
  `[plugin <id>]`.

The Docker image's API target runs `autopilot-server` from the checkout at
`AUTOPILOT_REPO_ROOT=/app`, which the plugin host needs (the built-in host is
`apps/plugin-host/src/plugins/host-process.ts`, "The plugin host"). Its base is
Debian 13, since the embedded PGlite engine needs glibc 2.38 or later. The
smoke test (`deploy/docker/smoke-test.sh`) checks the server started, health
and a forge read through the plugin host, every built-in plugin loading,
auth, a worker enrolling and a scripted run reaching review.

## The database

With `DATABASE_URL` set (the cluster), the server uses that Postgres.
Without it, it runs embedded PGlite (the `pglite-rs` crate) in
multi-process mode: real Postgres sessions on a private unix socket, which
is how the built-in host shares the database. The files are in
`DATA_DIR/pgdata-native`.

At every start, before anything reads the database (`db::boot_database`),
the server applies the schema: the tables, the migrations, then the indexes,
from `packages/contracts/src/database` (`schema.sql`, `migrations.sql`, one
migration per `-- migration` line). The same boot backfills the workstream
chat columns and seeds the tool catalog (`builtin-tools.json`,
`tools::seed_tool_catalog`). A fresh install is then seeded with the demo
project, its repository and mirror, and the local runtime (`domain/seed.rs`,
from the contracts' `seed-project.json`).

Two older states are refused at start, with a message saying to start the
data directory once with a build from before the TypeScript API was removed,
which still has the step:

- **An unmoved WebAssembly database.** The WebAssembly PGlite the TypeScript
  API used on its own wrote PostgreSQL 18 files to `DATA_DIR/pgdata`, which
  the native PostgreSQL 17 engine cannot open; that build copied them over
  (its `maintenance.ts` and `export-to-postgres.ts`, since removed).
- **An older build's chat tables** (`planning_events`, `planning_turns`,
  `design_executions`), which that build moved into the chat store
  (`migrateChatStore`, `migrateChatTurns`).

The engine's PostgreSQL runtime is unpacked once into the system temp
directory. macOS's temp cleaner can later remove its files, so a runtime
missing its core files is removed at start and unpacked again
(`src/pglite_runtime.rs`).

## Parity recordings

Each route group is held to the answers the TypeScript API gave, recorded
before it was deleted. A group (`Check::new(server, "<group>")`, from
`tests/support/parity.rs`) lives in its area's test file
(`tests/parity_<area>.rs`, one `#[tokio::test]` that starts its own server;
`tests/parity.rs` holds the first groups). Its requests run one after
another, using the ids earlier answers returned, and each answer must equal
the recording (`tests/fixtures/parity/<group>.json`; generated ids and
timestamps are masked), often with the rows and events it left.

A new route has no TypeScript answer to match: it gets ordinary tests
(`tests/stages.rs`, `tests/project_workflow.rs`) or a group recorded from
Rust.

## Changing a route

If what a route answers changes on purpose, record the new answers with
`PARITY_RECORD=rust cargo nextest run -p autopilot-server -E
'binary(parity_<area>)'` (`PARITY_RECORD_GROUPS=<group>,…` narrows it) and
read the fixture diff before committing it: it is the change clients will
see. A fixture diff nobody intended is a regression. `PARITY_RECORD` takes
no other value: the TypeScript API is gone.

The recordings also change when something a route reports changes elsewhere,
such as a new built-in tool, plugin or default layout tab; re-record the same
way.

### Live transcripts

A scenario that needs workers, runs and turns (a full run, a workstream
chat, the stream) is held as a transcript: the steps it took and the rows
and frames each left, in `tests/fixtures/parity/live/<name>.json`. The test
runs the scenario once and compares it step by step
(`support::parity::compare_transcript`); `PARITY_RECORD=rust` with
`PARITY_RECORD_GROUPS=live/<name>` writes it again after a deliberate change.
`recorded_transcript` reads one, for a test that reports a difference its
own way (`tests/parity_stream.rs`). Most were recorded from the TypeScript
API; `seed`, `hub-relays` and `grounding-verify` were recorded from Rust
when the TypeScript side was removed, from runs that had matched it.

What the plugins in effect provide is published rather than worked out
twice. The plugin host writes it to `plugin_runtime` after every reload
(`PluginsInEffect`: the keys of their tools, which decide a tool's
`executable`; the trackers with their labels; the forges with the hosts they
own, as `remoteHostsContaining`; and each installed plugin's server status,
`running`, `failed` with its error or `off`, with the trackers it provides),
and the routes read it (`plugins::plugins_in_effect`). What a tracker
computes for one connection from its config, credentials and last status
(its public config, `configured`, its auth state, and when that auth state
changes on its own, as an OAuth token expiring) is plugin code, so the
built-in host stores the result on the row, `project_integrations.published`
(`PublishedIntegration`, never a secret), on every reload and after every
write to a connection or to a credential its tracker shares. A new writer to
`project_integrations` asks the plugin host to publish it
(`PluginHost::publish_integrations`, the built-in host's
`integrations.publish` with the row's `id` or a `provider`). A ticket's
delivery (who owns its status) is the contracts' `project_task_delivery`
over those two records, the trackers' labels and each connection's
published view.

## Commands

Most writes are commands: `POST /api/commands` with `{ type, payload }`
(`routes/commands.rs`). A request carrying `x-idempotency-key` that
`command_log` already holds replays its answer. Otherwise
`board_start::run_command` refreshes the harness registry, parses the
payload (`autopilot_contracts::commands::parse_command`, which knows every
type's payload; a parse failure is the command's refusal) and hands it to
the module that owns it, in this order: the chat engine
(`chat_engine::takes`), the plugin host (`plugin_host::COMMANDS`),
environments, the workstream lifecycle, the hosted commands
(`hosted_commands::runs_here`: the ones that call plugin code), Conductor,
the runtime commands (which wait on a worker), and everything else
(`domain::commands::execute`). Then `discovery_requests::after_command`
starts the tickets a granted value unblocked. An unknown type is answered
`400 { ok: false, error: "Unknown command: <type>" }`.

Rust code that runs a command in process (the planning actions, the CI
responder, the board's handlers) calls `board_start::execute_command`, the
same dispatch.

## The stream

`/api/stream` is the server-sent events every client holds
(`routes/stream.rs`, over `stream::StreamHub`). Writes reach it through
Postgres:

- `stream::publish` sends `NOTIFY autopilot_stream` inside the transaction
  that made the write. Postgres delivers it only on commit, so a rolled-back
  write is never announced, and in commit order, so a hint never overtakes
  the row it follows.
- A stored chat row travels as a pointer (`{ kind: "chat", seq }`), a stored
  workstream row as `{ kind: "event", seq }` and a refreshed projection as
  `{ kind: "workstream", workstreamId }`; a refresh hint (`projects`,
  `planning`, …) travels as it is. Payloads stay far below Postgres'
  8000-byte limit. The shapes are `crates/contracts/src/stream.rs` (and
  `packages/contracts/src/stream.ts` for the plugins).
- `domain::store::append_chat` stores a chat row and announces it in one
  transaction. `domain::store::append_workstream` stores workstream rows,
  refreshes the projection (`domain/projector.rs`) and announces both in the
  caller's transaction, under the workstream's advisory lock
  (`pg_advisory_xact_lock(hashtextextended(id, 0))`), which the built-in
  host's event store takes too. `tests/parity_workstream_events.rs` holds
  every projected row to what the TypeScript `EventStore` folded from the
  same events.
- The built-in host publishes on `autopilot_stream_api` (`forwardToStream`):
  a message whole (`{ kind: "message", message }`) when it fits, else a
  pointer (a row by `seq`, a workstream or note capture by id) that the
  server reads back.

**The server listens on both channels on one connection**
(`StreamHub::listen`, before it accepts requests), so Postgres delivers them
in commit order. One task reads each notification
(`autopilot_contracts::stream::read_bridged_message`), skips the messages
that are not for clients (`runtime-control`), reads pointers back (`store::event_message_at`,
`chat_message_at`, `views::load_workstream_view`, `note_capture::get`), and
hands each message to every open stream in delivery order.

**A stream is the TypeScript route's.** It sends `retry: 1000`; takes the
later of `?cursor=` and `Last-Event-ID` (`Number(x) || 0`); subscribes, then
replays every row after the cursor a page of 1000 at a time
(`store::replay_since`: workstream rows as `event`, other chats' as `chat`,
each with its seq as the SSE id); sends `{ kind: "snapshot" }`
(`views::load_snapshot`); then the messages that arrived meanwhile, less the
rows the replay sent; then each live message. A failed replay or snapshot (a
cursor that is no whole number fails its query) skips both and the stream
goes on live. `: ping` every 20 s.

What differs from the TypeScript route:

- A message too large to send whole is read back, so a workstream or capture
  view is as it is by then, not as of the write: a later state, never an
  older one. A row is the same either way.
- `NOTIFY` has no replay. When the listening connection drops, every open
  stream is closed, and its client reconnects, is replayed from its cursor
  and gets a fresh snapshot. A stream that falls 8192 messages behind is
  closed the same way instead of skipping any.
- With auth off it sends the CORS headers every route sends.

`tests/parity_stream.rs` makes writes against a fresh control plane and
requires the ordered frames recorded from the TypeScript route (`live/stream`):
the opening; workstream events with their projection; chat rows and their
hints; a note capture and its routing; a burst of rows and hints in one
transaction, interleaved and in order; concurrent archives, each row before
its workstream's view; and reconnecting with `Last-Event-ID`, `?cursor=`,
both, a cursor past the end and cursors that are no whole number.

The `runtime-control` messages the worker hub acts on travel the same way:
`cancel-run` (a run was cancelled: the worker holding its lease is told to
stop) and `release-workspaces` (finished workstreams: the workers that keep
their own checkouts or desktops remove theirs), written in the transaction
that decided it, so a rolled-back decision reaches no worker.

## The worker hub

Workers hold one WebSocket each, `/api/worker` (the protocol is
`crates/contracts/src/worker.rs`), terminated here (`domain/worker_hub.rs`,
`routes/worker.rs`).

- **The connection.** The hub answers `hello` itself: the worker token
  (`auth::worker_authorized`), the device key and approval
  (`domain/runtime_identity.rs`, over the contract's state machine), a
  second process under a connected runtime id (refused with 4009 when the
  first still answers a ping), the `runtimes` row (`online`, the last known
  model lists kept), and `hello.ok` with the heartbeat interval and the
  vault copy an approved key may open. It marks the row `offline` when the
  socket closes. The operator's decisions act on the live connection
  directly: the runtime routes and the broker routes call the hub after they
  commit (approve sends `plugins.update` and admits the socket to dispatch;
  reject and remove close it with 4003 or 4004; a vault or account change
  sends every approved socket a fresh `vault.update`).
- **The workspace mode.** `hello.ok` names the hub's probe
  (`DATA_DIR/install-id`), and the worker's `workspace.probe` is answered
  here (`WorkerHub::on_probe`, a port of `modeFor`): `shared` when it read
  the same id, else `git` when it advertised the git transport and this git
  has `http-backend`, else `none` (connected, no leases). A connection that
  just became `git` is sent `desktops.release` (when it runs desktops) and
  `workspaces.release` for the 2000 most recently finished workstreams.
- **Leases.** Every workstream lease message is fenced and renewed before
  anything else reads it (`domain/lease_fence.rs`, over "The lease table"
  below; a stale one gets `stale lease epoch for run …`, with the refused
  message's `runId`, `leaseId` and `epoch`, so the worker abandons that
  lease's turn and not a newer lease of the same run), heartbeats renew
  and resume interrupted runs, leases whose time ran out expire (the run is
  interrupted, then requeued or parked), a reconnecting worker's leases are
  adopted (only those its hello lists in `activeLeases`, or by run id in
  `activeRuns` from a worker that sends no lease ids), and at boot they are rebuilt (`recover`, before any worker is
  admitted). Chat, design, node and supervisor turns are fenced on their own
  rows the same way.
- **Dispatch** ("Dispatch", below) decides which connection has a free slot,
  which source's turn it gets and which queued run, and the hub sends the
  grant.
- **The virtual desktop.** The kept desktop's viewer
  (`GET /api/workstreams/:id/desktop`, `…/frame`, `POST …/resume`,
  `…/suspend`, `…/input`) and the agent's `POST /api/agent/tools/desktop/:op`
  are answered here (`domain/virtual_desktop.rs`): the hub sends
  `desktop.exec` to the connection holding the run's computer, only if its
  hello advertised that kind of desktop, and takes the worker's
  `workspace.exec.result` for that request id. A request still waiting when
  the socket closes is answered as the TypeScript hub answered it.
- **What a worker says about its computer.** The commands that ask a worker
  to change its machine and wait (`sandbox.install`, `harness.install`,
  `harness.models.refresh`; `domain/runtime_commands.rs`) send their request
  to the named runtime or else `rt_local` or the one connected longest, and
  take the result: an install's sandbox and a refresh's model lists are
  written into `runtimes.capabilities` (`domain/runtime_reports.rs`) before
  the command answers, and a disconnect answers `The runtime disconnected
  while …`. A worker's `credentials.report` and `credentials.usage` are
  recorded, and `broker.token` is answered with
  `credential_broker::mint_usage_token`, to that socket only.
- **The agent's investigation tool.** Every operation of
  `POST /api/agent/tools/investigate/:op` (`targets`, `request`, `propose`,
  `run`, `read`, `watch`, `output`, `stop`, `note`, `status`) and the
  watching bar (`GET /api/workstreams/:id/investigations/watches`,
  `POST /api/investigations/watches/:id/stop`) are answered here
  (`domain/investigate.rs`): the hub sends `investigate.exec` to an approved
  connection whose hello advertised `investigate` (`investigateLive` for a
  command carrying a grant's credential), hands each
  `workspace.exec.progress` line of a streamed one to its watch, and sends
  `investigate.stop`; a watch is this process's memory. The user's computer
  ("my computer") is the machine id the app sends on its own `POST`s
  (`x-autopilot-machine`, `domain/user_computer.rs`).
- **Restarts.** The leases are rows, so they survive a restart; the workers
  reconnect and re-adopt their runs.

`tests/parity_runs.rs` drives one scripted worker through enrolment,
approval, a leased run with its heartbeat, events and completion, renewal, a
forged and a stale fence, an expired lease and its re-grant, a cancelled
run, a vault push, a restart that rebuilds the lease and the same worker
adopting it, and removal, and requires the frames and rows recorded from the
TypeScript hub (`live/runs-worker-hub`). `tests/parity_boot.rs` holds the
cancellations and releases the hub relays (`live/hub-relays`).

### Mirror writes

A repository's bare mirror (`DATA_DIR/repos/<repoId>.git`) is written by
`repo_manager::Mirrors`: clone, config rewrite, `setRemote`, branch and base
fetches, fast-forward. Every write holds the mirror's Postgres advisory
lock, `pg_advisory_lock(MIRROR_LOCK_KEY)` over the mirror's directory name
(the key is in the contracts), for the whole git command, as the
TypeScript `RepoManager` the built-in host's library still holds does.
Writes queue per mirror in memory too, so a long clone holds one connection,
not one per waiting request. A holder dropped mid-write closes its
connection rather than return it to the pool, which releases the lock.

A fetch or clone needs the remote's credential. The local fallback has none;
for a remote a forge owns (`plugin_runtime`'s forges, as `providerForRemote`)
the plugin host lends that forge's git environment for the one command
(`PluginHost::try_forge_git_env`); the server never stores it.

`tests/parity_git.rs` holds a mirror's lock from the test process and
requires a diff read to wait for it before rewriting the mirror's config.

### Dispatch

A pass (`domain/dispatch.rs`, as `WorkerHub.dispatch` did it):

1. **Slots.** A connection takes leases when it is approved, open, and its
   workspace mode is `shared` or `git`. Its capacity is
   `agents_per_computer` over the `runtimes` row and
   `AUTOPILOT_MAX_CONCURRENT_RUNS`; its adapters are the offered ones
   (`offered_capabilities`). Connections are visited in the order their
   runtime id first connected.
2. **What is held.** A slot counts the runtime's active `leases` rows plus
   the `running` rows of its planning, breakout, canvas, design and
   supervisor `chat_turns` and its `node_turns`, counted afresh each pass.
3. **Which turn.** For each connection with a free slot, the sources
   (workstream, planning, design, node, supervisor) are taken round-robin
   from a cursor kept across passes (`claim_fairly`); one grant per
   connection per round, rounds until nothing more is granted, and at most
   ten passes per wake. For `workstream` the candidates are the 50 oldest
   `queued` or `recovering` runs, minus those whose workstream has a run in
   flight and those whose adapter the computer does not offer, tried one at
   a time; the grant can refuse a candidate, recording why it waits
   (another computer holds its unpushed commits, the vault, the workspace
   mode, a mirror still cloning) or failing it, and dispatch moves on.
4. **When.** The hub listens on the stream for `run.queued` and the `board`,
   `planning` and `design` hints (`WorkerHub::run_bridge`), and dispatches
   on a hello, an approval, every lease it ends and a five-second sweep. A
   failed pass is retried two seconds later.

A second transcript in `tests/parity_runs.rs` (`live/runs-dispatch`) holds
dispatch: two computers of different capacity, a design turn holding the
only slot of the computer that runs its harness, runs granted oldest first
past one the grant refuses and one whose harness no computer offers, a full
computer skipped, and completions freeing slots.

### A workstream run's lifecycle

- **The grant** (`domain/workstream_grant.rs`, a port of `claimRun`,
  `claimCandidate` and `grant`): the waits a candidate is refused for, the
  account's credential (`harness_credentials::lease_credential_for`), the
  workspace mode and its `workstream.workspace.chosen` event, the harness
  still being allowed (`assertStillRunnable`), the checkout (a fresh base,
  `Mirrors::reset_to` under the mirror lock, the `worktrees` row), the `git`
  block of a mirror or forge lease with the forge credential sealed by the
  plugin host (`sealed_forge_access`), the project's vault files and MCPs,
  the run's tool grants (`tools::resolve_lease_tool_grants` with the plugin
  host's `lease_tools` and `agent_instructions`, then `pin_lease_tools`),
  the billing and broker capability, the attachments, the task snapshot and
  the kickoff task with its design handoff (`design_handoff.rs`), the
  ticket, playbook, status, repository-switch, investigation, desktop and
  discovery prompts, the memory injection, the context snapshot
  (`run_context_snapshot.rs`), the `leases` row, the checkpoint, and
  `run.leased` (and `run.resumed` for a recovered run). A failure fails the
  run as `failUnleasedRun` did (a missing design keeps its code).
- **Preparing a `mirror` workstream's repository** (`prepareWorkstream`:
  the mirror, a fresh base and the branch with its fork point) runs in the
  background (`domain/workstream_prepare.rs`), once per workstream at a
  time, and wakes dispatch when the clone is done; a failure fails the
  queued runs with the clone's words and records
  `workstream.workspace.failed`. What a restart left unprepared resumes at
  start. `tests/parity_prepare.rs` holds a clone and a failed one to the
  TypeScript API's (`live/prepare`).
- **Events** (`domain/workstream_turns.rs`, a port of `onEvent`): fenced,
  then stored with `store::append_workstream` before the worker's next frame
  is read, with the run's fetched base, the project MCP report and its
  `projects` hint, the checkpoint fold (`observe_checkpoint_event`) and the
  harness session row.
- **The completion** (`domain/run_completion.rs`, a port of `completeRun`):
  the lease is ended by the fence, so its git token stops working before the
  pushed ref is read; the pushed commit is fast-forwarded into the
  workstream's home (`integratePushed`), in a task of its own so the
  worker's heartbeats keep flowing. Then, in that task: a refused forge
  credential becomes the forge's reconnect note (`gitAuthFailure` on the
  plugin host, `forge.call` with `db`); a forge workspace's pushed head; who
  holds unpushed commits; the usage; a steering interrupt's partial work
  committed and fast-forwarded; a conflict fix checked against the fetched
  base (`check_merge`); the diff and the fast-forward; a usage-limit pause
  (`domain/usage_limit.rs`, `decideRunPause`); the run row; the screenshot
  capture (the project's capture command run in the checkout through
  `workspace.exec` on the run's computer, `publish_run_image`); the
  completion event with its images, visual evidence and follow-ups; a
  repository switch or an investigation's hand-off (the workstream is
  archived, and its ticket started again through the board's start); the
  change request opened, or the open one pushed, on the forge
  (`workstream_lifecycle::auto_open_change`); and the chat's next pending
  message delivered (`chat_engine::turn_ended`). Afterwards the `runtime`
  hint, and dispatch wakes.

The steering interrupt flag (a run a steering message stopped keeps its
partial work) is a row, `run_steering_interrupts`, written by
`workstream_messages::stop_for_steering` and read and removed by the
completion. The hub reads it for the worker's `keepWork` when it relays the
`cancel-run` the stop sends (`WorkerHub::cancel_run`). While the row is
there the stopped run still holds its chat (`turn_store::active_turn`), so
the steer waits as a pending message and the run's end delivers it, on top
of the work the run kept, once.

`tests/parity_runs.rs` (`live/runs-full-run`) runs one workstream on a real
repository and requires the lease frames and rows the TypeScript hub left:
the grant on its checkout, its events, the completion with its fast-forward,
the merge request opened on a stubbed GitLab (its repository's remote
rewritten to the test's own with `url.<path>.insteadOf`) with the requests
it received, a message queued meanwhile leased as the next run, and that run
pausing on a usage limit.

#### Messages to a workstream

A message to a workstream's agent (`domain/workstream_messages.rs`, a port
of `messageWorkstream`, `stopForSteering` and `interruptWorkstreamRun`)
stores its images and the `user.message` (with an agent thread's `from` and
`agentThread`), then queues the message behind the active run, stops the run
for it, or starts the follow-up run (`tasks::start_continuation`). The
workstream chat's writes run in the chat engine (`chat_engine.rs`, with the
workstream handler): `chat.send`, `chat.stop` (a steer keeps the run's work,
a stop is `run.cancel`), `chat.pending.deliver`, a steering
`chat.pending.update`, the `workstream.message` command (a send without a
request key) and the boot's `resumePending`. Discovery's answers, the CI
responder's message and an agent thread's question to a worker
(`agent_threads::ask_worker`) call it directly.
`tests/parity_last_paths.rs` drives a scripted worker through a workstream
chat (`live/workstream-chat`).

#### The workstream commands

`domain/workstream_lifecycle.rs`: `workstream.archive` and
`POST /api/workstreams/:id/archive` (the runs cancelled through
`cancel-run`, the checkouts released here and on the workers through
`release-workspaces`, which the hub sends to every approved `git` computer
(`WorkerHub::release_workspaces`), the change request closed on the forge),
`workstream.openChange`, `workstream.markReady`, `workstream.fixConflicts`
and `workstream.unpushed.discard`/`retry`. `tests/parity_run_lifecycle.rs`
holds them to the TypeScript commands' recorded answers with the rows and
events each leaves.

#### Integrating a workstream

`workstream.integrate` (`domain/integration.rs`): the rule
(`decide_integration`, a port of `decideIntegration` with its tests), the
base fetched under the mirror lock, the change request read, pushed to and
read again until the forge has settled (`readSettledChange`: six readings, a
second apart, or `AUTOPILOT_CHANGE_SETTLE_MS`), merged through
`mergeChangeRequest` on the plugin host, the mirror's base fast-forwarded
(compare-and-swap) and the workstream recorded as integrated: the forge's
merged reading (`change.observed`, with the forge's `mergedState` from its
descriptor), `workstream.integrated`, the ticket moved to Done, `pr.merged`
delivered to the workflow and the checkouts released. A local repository
fast-forwards its mirror.

The change-request poller (`start_change_sync`, a port of
`ChangeRequestSync.start` and `syncAll`): every `AUTOPILOT_CHANGE_SYNC_MS`
(30 s by default, 0 off) it reads each linked, unfinished change request
(`change_sync::read_change`) and syncs the ones the forge reports merged
(`reconcile_merged_change`); a repeated error is logged once.

#### The pull-request agent tools

The agent's `autopilot pr open` (`POST /api/agent/tools/open-change`,
`open-pull-request`, `open-pr`, `pr` and those names on
`POST /api/agent/tools`; `workstream_lifecycle::request_change`, a port of
`requestChange`): the run token and the `pr.open` grant, the investigation
run's and an open discovery's refusals, an already open change request, the
forge's `detect`, the title, the reproduction proved against the ticket's
discovery (`discovery::prove_reproduction` over the contracts'
`reproduction_after_problem` and `reproduction_handoff`), and the
`tool.call` and `change.requested` events the completion reads to open the
change request (`open_change_for`, which pushes and calls
`createChangeRequest` on the plugin host).

#### Resolving approvals

`approval.resolve` (`domain/approval_resolution.rs`, a port of
`resolveApproval` and what it calls: `answerDiscoveryAccess`,
`answerDiscoveryChoice`, the investigation module's `resolveApproval`,
`precheckAccessApproval` and `resolveAccessApproval`,
`appendApprovalEvents`, `setProjectAutoApprove` and
`releasePendingToolApprovals`). Every kind is handled: an execution approval
queues or cancels its run (and wakes dispatch), a tool approval checks its
run or chat turn is still live and may store an "always allow" rule or
switch the project to auto-approve and release its other pending tool calls,
the investigation and access approvals record their decisions and
follow-ups, and discovery's access requests and choices settle the ticket.
Its events go where the asking turn's conversation is: the workstream, the
PM, breakout or canvas chat (with the `planning` hint), or the design review
(with `design`).

Other Rust code resolves an approval through one function:

```rust
// apps/server/src/domain/approval_resolution.rs
pub async fn resolve_approval(
    reach: &Reach<'_>,                 // hosted_commands::Reach
    input: &autopilot_contracts::commands::ApprovalResolve,
    actor_id: &str,
) -> anyhow::Result<Result<(), String>>; // Err(message) is the command's refusal
```

It answers what the TypeScript `resolveApproval` answered (`Ok(())` for
`{ ok: true }`, `Err` with its wording), so `chat.decide` and the board's
handlers call it. When a discovery answer arrives after its run ended, the
answer is sent to the workstream as the user's message
(`workstream.message`, "Messages to a workstream").

### A design turn's lifecycle

This server is the design turn source (`domain/design_agent.rs`, a port of
`DesignAgentService` over `domain/turn_store.rs`).

- **The grant**, when dispatch reaches the `design` source: the oldest
  queued `chat_turns` row whose harness the computer offers; a closed design
  ticket fails it; the account through `check_harness_access_for` with the
  design surface's messages (`DESIGN_ACCESS`); a credential this runtime
  cannot open leaves it queued with its `waiting` reason and a `turn.status`
  row; then `claim_turn` (a new epoch, a run token for tool approvals), the
  billing and broker capability on the turn (`credential_broker::bill_turn`),
  the reviewer's images, the grounding pack's screenshots
  (`design_grounding.rs`, `deliverDesignGrounding`), up to eight earlier
  images, the playbook and the scratch workspace. The hub sends the frame
  and announces the chat.
- **Heartbeats and events** are fenced against the row (`fence_turn`, which
  renews it); the agent stream is stored in the design chat and
  `run.progress` sets the turn's progress.
- **The completion** (`design_agent::complete`): the fence locks the turn's
  row until the turn is finished; the questions a turn stopped on
  (`design_artifact_errors.rs`, the port of `parseHarnessQuestions` with
  zod's issues read back into the same sentences) finish it waiting for
  answers; an artifact is repaired, validated and recorded by the stage
  engine (`design_stage.rs`, the port of `runDesignStage`) as a `harness-v2`
  version with its prototype link and grounding
  (`attach_grounding_to_artifact`); a Critique that needs no gate queues the
  Directions turn. Then dispatch runs.
- **The stage engine** (`design_stage.rs`) is the one every design command
  uses: the locks, the mode and pack checks, the design surface's
  `resolveHarness` (`harness_resolver::resolve_design_harness`, over the
  harnesses qualified for the mode and pack that have an account) and the
  account check, then either the queued turn (the turn and the reviewer's
  message in one write, its objective the prompt, the output contract
  (`design_artifact_contract.rs`) and the context JSON byte for byte,
  versions keeping the key order Postgres returns their artifacts in), a
  recorded artifact, or a spec compiled here for a picked design
  (`design_artifacts.rs`, which also compiles the handoff a pinned spec
  becomes). A stage that needs a grounding pack collects it
  (`design_grounding::collect`) and stores it on the review: the primary
  repository's merged commit read from its mirror, the component, token and
  convention inventory read with `git ls-tree` and `git show` at that
  commit, and a screenshot of each requested screen through the project's
  playbook `capture` command, run in the checkout this server sees
  (`source_path`), else in the checkout recorded on an online computer
  (`repo_local_sources`, through `workspace.exec`), else in a checkout of
  the base branch an online computer prepares under a checkout lease (the
  tip read with the forge's git environment from the plugin host); with no
  playbook command, headless Chrome on `AUTOPILOT_WORKBENCH_URL`.
- **The design commands** (`design_commands.rs`): `design.ticket.start`
  (and the board's start of a design ticket), `design.review.start`,
  `design.stage.run`, `design.prototype.run`, `design.message.send` and
  `chat.send` on a design review (the engine's request-key claim, then the
  design handler's reply), `design.design.pick` and `design.gate.decide` (G3
  pins the spec, attaches it to the implementation ticket and hands it off).
- **Expiry** fails a turn whose lease ran out and announces the chat; **at
  boot** every running design turn is failed.
- **`chat.stop` on a design review** cancels the turn and the worker holding
  it gets `cancel`.

`tests/parity_design_turns.rs` (`live/design-turns`) drives one scripted
worker through the grant with its images and grounding, heartbeats and
events, a stale and a forged fence, a completion recording a question, a
stopped turn, an expired lease, a failed completion, turns refused at the
grant, a completion recording an HTML spec with its prototype link, a
Critique continued by a Directions turn (leased at once, its objective
compared in full) and an artifact refused for its format.
`tests/parity_design_runs.rs` holds the design commands to the TypeScript
commands' recorded answers with the versions, gates, turns, tickets and
transcript rows each leaves (`design-runs`). `tests/parity_grounding_verify.rs`
captures a grounding pack through a scripted worker.

### The lease table

A workstream run's lease is its `leases` row and nothing else; the server
keeps no copy in memory. Each step is one statement, so the row lock decides
every race:

| Step | Statement | Where |
|---|---|---|
| Grant | insert the row, `active`, expiring in `LEASE_TTL` (60 s) | `workstream_grant.rs` |
| Fence and renew | `update … set expires_at = now() + ttl where id, run, epoch and runtime match and it is active and unexpired returning …`; no row means stale | `lease_fence.rs` |
| Complete | the same fence, also setting `completed`, before the pushed ref is read | `fence_lease_ending` |
| Expire | `update … set status = 'expired' where active and expired returning …`; a run whose newer lease is active is left alone | `lease_fence.rs` |
| Adopt, rebuild | renew a lease the reconnecting process still runs, or interrupt it | `run_checkpoint.rs` |
| Slots | count `active` rows per runtime | dispatch |
| Holder | read `active` rows | `WorkerHub::cancel_run` |
| Git token (`/api/git`) | read the `active` row whose `git->>'token'` it is | `domain/git_http.rs` |

A completion and an expiry cannot both win: the fence wants an unexpired
active row, the expiry an expired one; `tests/parity_runs.rs` races them and
requires exactly one to win. A lapsed lease whose run had already finished
is marked `expired`.

`run.cancel` and `run.message` are commands. A cancellation sends
`cancel-run` on the stream in its transaction, and the hub tells the worker
holding the lease to stop, with `keepWork` when a steering stop left its
`run_steering_interrupts` row.

## The chat engine

Every chat (workstream, PM, breakout, canvas, design, Head of Product,
voice) is read and written through one engine, `domain/chat_engine.rs`, with
a handler per surface. The pages are `GET /api/chat/:surface/:id`
(`domain/chat.rs`, `routes/chat.rs`), `GET /api/planning/conversations/:id`
(`domain/planning.rs`) and `GET /api/supervisor` (`domain/supervisor.rs`).
What Planning opens on (`GET /api/projects/:id/planning`: the PM threads,
settings, plan, breakouts and initiatives), a new PM thread (`POST`), the
canvas agent's conversation for the project or a design ticket
(`POST …/planning/canvas`) and the planning settings
(`PUT …/planning/settings`) are `domain/planning_projects.rs`, held to the
TypeScript routes' recorded answers (`tests/parity_planning_projects.rs`).

| State | Table |
|---|---|
| Transcripts | `events` (`chat_surface`, `chat_id`, `turn_id`) |
| Turns | `chat_turns` (planning, breakout, canvas, design, supervisor), `runs` (workstream), `node_turns`; read together through the `chat_turns_all` view |
| Pending messages (queue and steer) | `chat_pending_messages` |
| Request-key idempotency of a send | `chat_requests` |
| The user's harness choice | `chat_harness_choices` |
| Cards a page projects | `planning_actions`, `note_refinement_sessions`, `planning_breakouts`, `design_reviews` and its versions, `agent_threads`/`agent_exchanges`, `pm_reports`, `approvals` |

- **The commands.** `chat.send` (the request-key claim in `chat_requests`,
  then sending, queueing or steering), `chat.stop`, `chat.decide` (a
  planning widget applies, dismisses or decides through `planning_actions`
  and `planning_refinement`; an approval, a design gate and a design pick run
  `approval.resolve`, `design.gate.decide` and `design.design.pick`),
  `chat.pending.deliver`, `chat.pending.update` (a switch to steer stops the
  running turn and delivers the message), `chat.pending.remove` and
  `chat.harness.select`. Each write and its `{ kind: "chat", surface, id }`
  hint are one transaction.
- **One delivery at a time per chat** is a session-level advisory lock on
  the chat (`hashtextextended('chat-delivery:<surface>:<id>', 0)`) held for
  the whole delivery; a crashed holder's connection releases it. A turn's
  end delivers the next pending message (`chat_engine::turn_ended`), and
  `resumePending` runs at boot.
- **A planning page** reads its transcript, then reconciles the project's
  delegations (`reconcile_delegations`: stale, started and duplicate
  worker-start proposals become `superseded`, each with its
  `action.superseded` row and a `planning` hint, every step committed on its
  own), then reads the cards (actions, refinement sessions from
  `domain/note_refinement.rs`, breakouts, the latest turn). A supervisor page
  appends the live escalations from every project's PM reports.

`tests/parity_chat.rs` holds the reads (paging, an activity burst kept whole,
agent-thread lines and the answering run hidden, a queued run's reason, a
design review's record merged with its stream, the PM's cards, breakouts and
refinement sessions, the delegations a planning read supersedes with the
rows, events and stream messages that leaves, the planning detail, the
supervisor overview and its escalations, the refusals) and the commands that
start nothing to the TypeScript engine's recorded answers.

### Planning, breakout and canvas turns

`domain/planning_turns.rs`, with the engine:

- **Dispatch** leases them when the round-robin reaches the `planning`
  source (`planning_turns::claim`, a port of `lease` and `canvasLease`): the
  account check, the credential for this runtime (a turn whose credential
  cannot travel here waits, `waiting` on the row), the claim on the
  `chat_turns` row, the harness session to resume, the memory selection, the
  project context and the turn brief (`domain/planning_context.rs`, a port
  of `readContext` and `planning-brief.ts`), the tool grants, billing and the
  broker capability, the project's MCPs and the canvas agent's forge
  checkout.
- **Lease messages** are fenced on the row (`turn_store::fence_turn`) and
  handled here (`planning_turns::handle`): events become the chat's rows
  (`agent_stream.rs`), and a completion ends the turn (`finish`), closes a
  breakout's settled refinement sessions, delivers the next pending message,
  continues an open breakout after an approval, answers an agent thread's
  question and wakes the asking chat, a PM's or the Head of Product's
  (`supervisor_turns::continue_with_replies`). Expiry and the recovery at
  boot run here too. Steering a planning turn cancels it, which keeps
  nothing.
- **The PM's tools and the planning routes** (`domain/planning_tools.rs`,
  `planning_actions.rs`, `planning_refinement.rs`, `routes/planning.rs`):
  `POST /api/planning/tools` with every tool (`context` over
  `planning_context`, `plan`, `focus`, `note` through `pm_notes.rs` and the
  lexical router `note_routing.rs`, `memory` with `memory::assess`,
  `config`, `initiative`, `refine`, `ask`, `action`), applying and
  dismissing an action (`applyAction`: tickets, worker starts, workstreams,
  repositories, applications and MCPs, each through its command,
  `board_start::execute_command`; applications serialize in this process
  and the row's `applying` claim keeps one from being applied twice),
  refinement sessions and breakouts, the decision routes, and the
  `messages` and `stop` aliases of `chat.send` and `chat.stop`. Asking
  (`agent_threads::ask`) starts a PM's answering turn; a worker's follow-up
  run is `workstream_messages::message_workstream` with the thread on the
  message.
- **A worker's answer** (`agent_threads::listen_for_run_ends`, a port of
  `AgentThreads.start` and `runEnded`): the server listens on both stream
  channels for a workstream run's end. The run a question was started for
  (or the first run started after it was asked) answers it with its last
  agent message, or fails it with why the run ended; the asking PM's or Head
  of Product's next turn starts (`wake_asker`), and the worker's next
  waiting question is handed over as a follow-up run (`answerer_free`).
- An invalid tool input answers with zod's issues, but a contract's nested
  issues keep only their code, path and message (`tool_input.rs`).

`tests/parity_planning_turns.rs` (`live/planning-turns`) drives one scripted
worker through a `chat.send` and its lease, the session, progress and answer
events, a message queued meanwhile, the completion and the queued message's
lease, a stale fence, a `chat.stop` and the stopped turn's stale completion.
`tests/parity_planning_tools.rs` holds the tools and routes to the
TypeScript planning service's recorded answers.

### Supervisor and voice turns

The supervisor surface has two chats: the Head of Product's
(`head-of-product`) and the voice agent's (`voice`), run by
`domain/supervisor_turns.rs`, with the voice parts in `domain/voice.rs`.

- **Sending** (`POST /api/supervisor/messages`, `POST /api/voice/messages`,
  and `chat.send` on a supervisor chat) goes through the engine: the chat's
  harness choice, the request-key claim, a key already answered
  (`existing`: the turn or the `supervisor.receipt` it left), and a busy
  chat refused with 409 (the surface keeps no pending messages). Then
  `enqueue`: a voice message first goes through its fast tiers
  (`voice_tools::answer`, over `voice_fast.rs`: a spoken yes or no to a
  pending confirmation, Jev's choice of one offered action through
  `jev_routing::choose_voice_intent_with_jev`), which write the whole turn
  and answer `{ turnId }`, or say why the agent must answer. The agent's
  turn is then queued on the composer's harness or the planning routing over
  the runtimes that offer `supervisorChat` (and `voiceChat` for voice),
  passing over accounts whose credential was refused; a voice turn records
  `voice.route`. With no agent available the answer is the sourced portfolio
  report, written at once with the user's message and a
  `supervisor.receipt`. A message with `projectId` (a reply to an escalation
  with `sourceSeq`) is routed to that project's PM instead (`delegate`,
  through the planning engine under the key `supervisor:<requestKey>`) and
  records `supervisor.delegated`. A route's refusal keeps its status; any
  other failure is the 500 that asks for a retry with the same key. The
  voice route checks the target a message is `about`
  (`resolve_voice_target`).
- **Dispatch** leases them when the round-robin reaches the `supervisor`
  source (`supervisor_turns::claim`): the account (a turn's own, else the
  install's for the harness unless refused), the credential for this
  runtime, the claim with a tool token, billing and the broker capability,
  the portfolio as it is now (a turn queued for a project no longer visible
  fails), the replies to its questions marked read, and the conversation.
  The Head of Product's task carries the portfolio and conversation as JSON
  with the latest message as its prompt; the voice agent's carries
  `VOICE_OBJECTIVE` and its context (the message, what it is about, the
  views, the likely items the fast tiers matched). Both get the tool grants
  of `SUPERVISOR_CHAT_TOOLS` (contracts), served by the voice tool route.
- **Lease messages** are fenced on the row: a voice turn's growing answer is
  stored as a draft (`final: false`) so speech can start, the agent's work
  as the chat's activity rows. A completion rechecks the projects the turn
  read, ends it, says its summary (a voice turn's with `via`, its tier and
  timings, or a refused credential's spoken failure), and starts the Head of
  Product's turn for a PM reply that arrived meanwhile.
- **Stop** (`POST /api/supervisor/stop`, `POST /api/voice/stop`,
  `chat.stop`) cancels the turn and tells the worker holding it. Expiry and
  the recovery at boot run here too.
- **The voice tools** (`POST /api/voice/tools/:key`, `voice_tools.rs`, a
  port of `VoiceService.tool`), authorised by a running supervisor turn's
  token: `status`, `pending` (`voice::list_voice_pending`), `show`,
  `instruct_pm` (`supervisor_turns::delegate`), `ask_pm`
  (`agent_threads::ask`), `start_work` (the board's start), `stop_work`
  (`run.cancel`) and `decide` (`approval.resolve`, or applying or dismissing
  a PM's proposal through `planning_actions`), with the spoken confirmation
  gate kept on the issuing turn's `data.confirmations`.
  `GET /api/voice/turns` lists the voice turns.

`tests/parity_supervisor_turns.rs` (`live/supervisor-turns`) drives one
scripted worker through a Head of Product turn and its lease, its activity,
a busy refusal and a repeated key, the turn asking the PM through its voice
tool, the PM's thread turn answering and starting the Head of Product's next
turn, a stale fence, a voice turn with its draft and its stop, and an
instruction routed to the PM. Its `supervisor-routes` group holds both
chats' routes with no worker online to the TypeScript handlers' recorded
answers. `tests/parity_voice_threads.rs` holds the voice tools, the fast
tiers with Jev stubbed and `GET /api/voice/turns` to the TypeScript
`VoiceService`'s recorded answers (`voice-tools`), and the rows a stopped run
leaves for the questions waiting on it (`live/agent-threads`).

## The plugin host

The GitHub, GitLab and Linear integrations, the canvas, review, discovery,
tech debt and CI nodes are plugins. Every built-in plugin's server half is
native Rust compiled into this server (`"runtime": "native"`, in
`src/plugins`); the built-in Node host still runs the trusted path for one
should a TypeScript built-in return. An installed plugin's is a
WebAssembly component (`"runtime": "wasm"`) in a runner process of its own. The host is this server (`src/plugin_host`): it starts the plugin
processes, decides which plugins are in effect, calls them and publishes
what they provide.

```
autopilot-server (Rust) ── plugin_host ──┬─► built-in host (one Node process)
  decides what is in effect,             │     every built-in plugin's setup and
  publishes plugin_runtime,              │     handlers, with the trusted host
  runs plugin.* commands,                │
  calls forges, trackers, tools,         └─► one autopilot-plugin-runner per installed plugin
  workflow and turn handlers, routes          a WebAssembly component, fresh per call,
                                              empty environment, its own storage
```

**One protocol for both.** Every plugin process is Node started with an IPC
channel on fd 3 (`NODE_CHANNEL_FD`, what `child_process.fork` sets up), so
it has `process.send` and frames each message as a line of JSON:
`{ kind: "request", id, method, params }` either way, answered by
`{ kind: "response", id, result }` or `{ …, error }`, plus `{ kind: "log" }`.
The built-in host adds `{ kind: "ready" }` once its modules have loaded, and
`errorName`/`errorState` on an error, so a forge's `RepositoryCatalogError`
keeps its state (`no_connection`, …) across the boundary. The Rust side is
`plugin_host::process::PluginProcess`.

**Installed plugins** run as `autopilot-plugin-runner <folder>`
(`apps/plugin-runner`, found beside this server or at
`AUTOPILOT_PLUGIN_RUNNER`), cwd the plugin's folder, an environment holding
only the channel's two variables, stdout dropped and stderr logged. It speaks
the same protocol: `setup` (with the plugin, its entry and its
`server.network` hosts) loads the component, and each later request runs in
a fresh instance under wasmtime with an epoch deadline and a memory limit.
The component's imports (`autopilot:plugin/host` in
`crates/plugin-sdk/wit/plugin.wit`) become the runner's requests to the
control plane (`storage.get/put/delete/list`, `turns.enqueue`), answered by
this server (`plugin_host::storage`, `domain::node_turns`), bound to the
plugin's id; anything else is refused. WASI gives it no files, environment or
arguments; outgoing HTTP reaches only the listed hosts. Fetching a source (`git` without our environment, or a
`path`) is `plugin_host::source`.

**Built-in plugins** are trusted: they import `apps/plugin-host` modules (the
database helpers, the tracker and forge types, `publishIntegrationViews`,
workflow dispatch) and get `TrustedHost.core` (the database and the event
store). They run in one Node process, `apps/plugin-host/src/plugins/host-process.ts`
started through tsx with this server's environment, the database's URL and
`DATA_DIR`. It runs each plugin's `setup` (`setupTrustedPlugin`), and its
event store announces what a plugin publishes on `autopilot_stream_api`, so
clients hear it ("The stream"). One process rather than one per plugin
because they share those modules and a connection pool; a crash restarts all
of them.

**Capabilities, as requests to the built-in host.** Built-in drivers are
rich objects (`TrackerDriver`, `RepoProvider`), so the host calls them by
path rather than mirroring every method: `forge.call { forge, method, args }`
(`detect`, `repositories.owners`, `getChangeRequest`, `ci.runs`, …),
`tracker.call { provider, method, args, db?, notify? }` (`db: true` passes
the database as the first argument, as `syncProject` and `syncAll` take it;
`notify: true` puts a callback on the last, options, argument and answers
`{ result, notified }`), `tool { key, input, context }`, `workflow.event`,
`turns.result`, `integrations.publish { id?, provider? }`, `routes`. A
native plugin's forge (`NativePlugin::forges`, a `NativeForge`) is called the
same way without the round trip: `PluginHost::forge_call` answers a forge
call in this server when the forge is native, and asks the built-in host
otherwise. A method a forge lacks fails as `It has no <method>` either way,
and a native forge's CI refusal carries `CiError` and its failure as a host
forge's does. Shared forge rules live in `domain/providers.rs` (slugs,
`unified_patch`, `ref_path`, `push_branch`) and `domain/forge_ci.rs` (CI
statuses, limits, `merge_runs`). Trackers likewise: a `NativeTracker`
(`NativePlugin::trackers`) answers `tracker_call` here (with `{ result,
notified }` when the caller asks to be notified), takes its place in
`tracker_for_task` in registration order, and has its connections' views
published by this server (`project_integrations::publish_native_views`:
the tracker's `view`, its `auth` from the row's status, `auth_changes_at` for
a token that will expire, and `with_shared_credential` for a credential kept
outside the row, as GitHub's shared account is); the sync rules every tracker
shares (the ticket written to `project_tasks`, push or pull, the status, the
per-project and background passes, the claim) are `domain/tracker_sync.rs`;
`activate` names the native trackers so the built-in host skips their rows.
A tracker's ticket images go through `domain/ticket_images.rs`.
Installed plugins have their own narrower methods (`tool`, `tracker.list`,
`workflow.event`, `turns.result`). The built-in host asks back
`tracker.list { key, … }` for an installed plugin's tracker, which it holds
as a `pluginTrackerDriver` proxy, so code there that reads the tracker
registry sees every tracker, and `workflow.deliver` for the nested workflow
events its handlers raise.

**Reloads.** `PluginHost::reload` lists the installed plugins, takes those
in effect (`active_plugins`), runs `setup` for each with a server half
(native built-in: its definitions and its `NativePlugin` workflow bindings
from this server, no host call; other
built-in: `setup` on the built-in host; installed: its own process, reused
while version, folder and entry match), refuses a plugin as a whole when its
harness clashes or its registrations need a permission its manifest does not
ask for (`agents:extend`, `tasks:write`, `worker:execute` with a `worker`
entry), then swaps everything in at once: `activate` on the built-in host
(the plugins that made it, in order, the installed trackers' proxies and the
harnesses in effect), the tool library (`domain::tools::register_plugin_tools`),
`plugin_runtime` (`PluginsInEffect`) and each connection's published view
(`integrations.publish`, since that is tracker code). An installed harness
plugin's folder is packaged (`source::read_plugin_files`) and sent to every
approved worker (`WorkerHub::set_worker_plugins`), and with its `hello`. A
plugin turned off has its process stopped; one uninstalled also loses its
storage. One reload runs at a time.

**Crashes.** A call that is not answered in time (15 s for `setup`, 60 s for
a call, 120 s for the built-in host to start) kills the process; an exit
fails every call in flight with the reason (`The plugin's process stopped
(exit code 1)`). The next call starts it again: an installed plugin's
`setup` runs again first, and a built-in host that had stopped is brought
back by a reload. A plugin that fails to start is `failed` with its error in
`plugin_runtime`; the others are unaffected.

**Routes.** A native plugin's HTTP routes are this server's own (`/api/hooks/ci`
in `src/routes/ci_hook.rs`, `/api/canvas/*` in `src/routes/canvas.rs`, the
GitHub plugin's OAuth, repository, bug report and release routes in
`src/routes/github.rs`), each answering 404 while its plugin is off. A
TypeScript built-in plugin's routes would be Fastify handlers. The built-in host serves them on a loopback port of
its own (`registerBuiltinPluginRoutes`): every built-in plugin's routes,
registered whether the plugin is on or not and answering 404 while it is
off. After each reload this server asks it `routes`, which answers the port
and every method and pattern it registered, so the server names no plugin.
A request this server has no route for whose method and path one of them
matches (`plugin_host::routes`) is checked as the server's own routes are
(the operator token, the public paths, CORS) and forwarded there
(`proxy::forward`), answering with `x-autopilot-served-by: plugins`; a host
that had stopped is started again first. A request a plugin makes of its own
app that no plugin registered (`app.inject`) is sent on to this server
(`forwardToServer`, at `AUTOPILOT_SERVER_URL`, `Config::local_url`) with the
caller's credentials, and checked as any request is.

**What a plugin may reach.** An installed plugin reaches its folder, its
storage and the requests above; a built-in plugin reaches what the built-in
host process can (the database, the environment, the network). Secrets
reach a plugin only through what it already reads: a tracker connection's
config and the credentials stored for it are passed by the caller, the forge
reads its own environment and the app's connection. Permissions are checked
by the host at reload, and tool calls are checked against the lease's grants
by the route before the host is asked.

**What runs through it.** `plugin.install`, `enable`, `disable` and
`uninstall`; `GET /api/providers` and `GET /api/forges/repository-owners`
(the forges' `detect` and `repositories.owners`); the plugin tool route
(`POST /api/agent/tools/call/:key`, `routes/plugin_tools.rs`, through `tool`
on the owning process); the change and CI reads (below); the commands that
call forge or tracker code to create and start work
(`domain::hosted_commands`); the project integrations (below); a run's forge
credential (`POST /api/agent/tools/forge-access`,
`forge_workspace::forge_access_for_run`: the run token, then the owning
forge's `gitEnv` sealed to the leased runtime's key); and the diffs that
need the forge (a `forge` workstream's `compare`, a linked change request's
`changeRequestDiff`, `domain/diffs.rs`).

`tests/parity_plugins.rs` starts the real built-in plugins (GitLab pointed at
a local stub with `GITLAB_HOST`, GitHub without a credential, failing `gh`
and `glab` first on the `PATH`), installs the example Hello plugin from its
folder, and requires the answers, `plugin_runtime` after each change and the
tool library rows recorded from the TypeScript runtime
(`tests/fixtures/parity/plugins.json`). `tests/parity_forge.rs` does the
same for the plugin tool route (`plugin-tools`: an installed Hello plugin's
tools called with a run's and a PM turn's token, every refusal, the storage
they leave, and Hello running in exactly one process) and the change and CI
reads (`forge`: GitLab's merge request and pipelines stubbed, with the
events and readings each read leaves).

#### The change and CI reads

`domain/change_sync.rs`, `domain/repository_ci.rs` and
`domain/repository_freshness.rs` call the forge through `forge.call`
(`detect`, `getChangeRequest`, `ci.defaultTarget`, `ci.runs`,
`ci.commitRuns`, `ci.run`, `ci.head`). A forge's `CiError` keeps its
`failure` across the boundary as `errorState`. A changed change request is
appended as `change.observed` and a changed CI reading as `ci.observed`
through `store::append_workstream`; every attempt is recorded in
`repository_readings`; a reading newly red is passed to the CI plugin
(`plugins::ci_responder::on_branch_ci_failed`, while it is enabled). The
CI store (what is held of commits, runs and change-request heads) is this
process's memory. The recording is awaited before the answer.

#### Environments

A project's environment ledger (`GET /api/projects/:id/environments`) and
`environment.declare`, `detect` and `release` (`domain/environments.rs`,
`domain/environment_detection.rs`). Detection asks the repository's forge
for its signals (`forge.call deployments.signals`: branches, environments,
deployment records, tags, releases, workflow files, root config files) and
reads the workflow files line by line (no YAML dependency). The state of
each environment is read through its release flow:
`deployments.deployments`, `ci.runs`, `deployments.tags` or
`deployments.branchHead`, each given up on after 12 s. A forge reports
whether it reads deployments in its descriptor (`deployments`). When each
repository was last detected (10 minutes, retried at once after a failure)
and each environment's last reading (a minute) are this process's memory.
The release executor is the unconfigured one, the only one there is: a
release that passes its guard is recorded and refused. A declare sends
`board`.

`tests/parity_environments.rs` runs the real GitHub plugin against a stub of
GitHub's API (`AUTOPILOT_GITHUB_API_URL`) serving a temporary repository's
workflow files: ledger reads with the inventory they seed and the forge
reads each made (so the throttling is held), several repositories with one
failing, forced detection, every declare refusal and release flow, the
candidate's blockers, blocked and refused releases, with the rows each
leaves (`tests/fixtures/parity/environments.json`).

#### Creating projects and starting work

- **`project.create`, `project.addRepository`** (`domain/project_repositories.rs`):
  which forge owns a remote is the host's (`PluginHost::provider_for_remote`,
  over the forges' `remoteHostsContaining`); a remote on no forge, or a
  source path, is cloned into its mirror under the mirror lock ("Mirror
  writes"), a forge's repository only once a workstream needs it.
  `project.update` turning on tool auto-approval releases the project's
  waiting tool calls through `approval_resolution`.
- **`forge.repository.create`**: `forge.call repositories.create` on the
  forge, then `sealedForgeAccess` (`PluginHost::sealed_forge_access`: the
  forge's `gitEnv` sealed to the device's key with the contracts'
  `seal_forge_git_access`). A forge reports whether it has a repository
  catalog (`repositories` in its descriptor).
- **`task.create`, `task.retry`** (`domain/tasks.rs`): the routing policy
  (`routing::resolve_policy_route`), the fresh workstream turn of the
  harness resolver with its fallback order, `resolveHarnessAccount` and
  `checkHarnessAccess` (`domain/harness_resolver.rs`), Jev's model choice
  (`jev_routing::choose_model_with_jev`), the ticket's and the project's
  worker choice (`task_worker.rs`), attachments, the application's
  repository (`applications.rs`), the execution approval, and on a retry the
  parked, paused and superseded runs. A ticket's work link and images come
  from its tracker: `tracker.call workLink`, and `ticketImages` with the
  built-in host's database first (`tracker.call` with `db: true`). The run
  is left `queued`; dispatch leases it and the grant prepares the
  repository.

`tests/parity_start.rs` runs the real built-in plugins without a forge
credential and Jev as a local stub: refusals, local and forge repositories,
a clone that fails, checkouts, every routing source (fallback, explicit, the
ticket's choice, an allowed-harnesses project, Jev, a policy), approvals,
attachments, a GitHub issue's branch, and retries of a failed, a gated, a
paused, a parked and a re-routed run, with the rows and events each leaves
(`tests/fixtures/parity/start_projects.json`, `start_tasks.json`).

#### Workflow dispatch

A workflow event is delivered by `domain/workflow_dispatch.rs` (a port of
`deliverWorkflowEvent`): the project's stored workflow, the contracts'
`route_workflow_event` (each delivery carries its `from` and `to` nodes),
then for each delivery

1. the built-in handlers: the Design and Canvas containers'
   `design.requested` (`design_tickets::ensure_design_ticket`, on the
   caller's transaction when it has one, so a refinement that asks for a
   design ticket rolls back with it), Engineering's `ticket.ready` (a
   package discovery judged ready, or a red default branch opening a ticket
   and releasing its approval) and `ci.failed` (`domain/ci_responder.rs`, a
   port of `handleBranchFailed` with `branchFixMessage` and `redactSecrets`:
   the engineer is told in its workstream), and Planning's
   `work.state_changed` (a split creates the packages; a block asks the user
   through the planning service);
2. every plugin handler subscribed to that container and event, through
   `PluginHost::workflow_event`: a built-in plugin's on the built-in host
   (`workflow.event` with the plugin's id, answering once per handler), a
   native built-in's in this process (`plugins::native`), an
   installed plugin's in its own process. The host keeps each plugin's
   `(container, event)` bindings from its `setup`.

A Node plugin handler that emits an event asks this server (`workflow.deliver`, `setWorkflowDelivery` in
`workflow-dispatch.ts`), so nested events reach the built-in handlers too.
`discovery_gate` decides whether a ticket starts with discovery.

The board commands that ask the workflow (`domain/board_commands.rs`):
`projectTask.create` (a Needs-design ticket asks the workflow for its design
ticket and is removed again when that is refused), `projectTask.reenableDesign`,
`projectNote.refineCreate` and `refineUpdate`. `tests/parity_workflow.rs`
holds them, with the tickets, design tickets, reviews and note links each
leaves, to the TypeScript commands' answers
(`tests/fixtures/parity/workflow_board.json`), including a workflow that
routes `design.requested` to both Canvas and a Design node with its own
breadth.

#### The board's starts and node turns

- **The start** (`domain/board_start.rs`, a port of `autoStartProjectTaskNow`,
  `startProjectTask`, `recordProjectTaskStart` and `capacityRefusal`): the
  active-work guard, `ticket.ready` at the workflow's entry and
  `discovery_gate`, the design and discovery blocks
  (`project_task_start.rs`), the agent slots (`dispatch::capacity_refusal`:
  each leasing connection's `leases` rows and turns, plus the queued runs
  and chat turns its harnesses run), the tracker's automatic-start setting
  and claim (`tracker.forTask`, then `tracker.call` `parseConfig`,
  `autoStart` and `claim` with `db` and `notify`), `tasks::create_task`, the
  `project_task.started` event and the card's last start. Starts run one at
  a time. A design ticket's start queues its turn
  (`design_commands::start_design_ticket`).
- **The commands** (`hosted_commands::BOARD_START_COMMANDS`):
  `projectTask.update` (with `ensure_design_ticket` and
  `clear_design_ticket` on a design ticket's edits) and `reorder`
  (`project_tasks::merge_column_order`) in `board_commands.rs`;
  `decideDiscovery` and `chooseDiscoveryOption` in
  `discovery_decisions.rs`, with the contracts' `discovery_choice` and
  `discovery_choice_problem`. A blocked verdict asks the user for what its
  blockers name (`discovery_requests.rs`, a port of `requestForTicket` with
  the planning service's flows: the configuration request and the
  add-repository proposal). Archiving the discovery workstream after a
  decision is `workstream_lifecycle::archive`.
- **Node turns** (`domain/node_turns.rs`): dispatch selects the oldest
  queued `node_turns` row a plugin in effect handles
  (`PluginHost::handles_turns`) and counts running ones against the slot;
  the server leases it (`node_turns::claim_turn`, a port of `claimTurn`: the
  account through `check_harness_access`, the credential for this runtime or
  the turn's `waiting` reason, the claim, the billing and broker capability
  through `credential_broker::bill_turn` on its `node_turns` row, the chat
  with the plugin's instructions, the harness session to resume, the
  project's MCPs and the scratch workspace), fences node lease messages,
  renews on a heartbeat, keeps a `session.started`, finishes the turn and
  hands its result to the plugin (`turns.result` on the plugin host),
  expires lapsed turns and ends interrupted ones at boot. No chat surface
  names a node turn, so none is cancelled from a chat.

`tests/parity_workflow.rs` (`workflow_starts`) holds the drops, edits and
discovery decisions, with every refusal and the tickets, workstreams, runs,
approvals and start events each leaves, to the TypeScript answers.
`tests/parity_runs.rs` (`live/runs-node-turn`) drives a node turn through
its lease, renewal, session, a stale fence, a failed completion the
discovery plugin records on the ticket, and an expiry.

#### Project integrations

`plugin_host/integrations.rs`, `domain/project_integrations.rs` and
`domain/integration_sync.rs`. Saving checks the provider is a tracker in
effect and runs its `parseConfig` through `tracker.call`, writes the row
(merging the config, as `mergeIntegrationConfig`) and publishes that row's
view before answering with it. Deleting writes the row only. A sync
(`project.integration.sync`, `POST
/api/projects/:id/integrations/:integrationId/sync`) dispatches the
project's connections by provider (`syncProject` with `db` and `notify`),
and the poll (`AUTOPILOT_TRACKER_SYNC_MS`, else `AUTOPILOT_LINEAR_SYNC_MS`,
15 s by default, 0 off) runs each tracker's `syncAll`, then sends `board`
once when any connection synced. The trackers write their rows, statuses and
published views themselves, in the built-in host. Each command sends the
`projects` and `board` hints.

`tests/parity_integrations.rs` holds the integrations to the TypeScript
answers: saves and their refusals (an unknown provider, the tracker's own
config error, a name already taken), the rows and published views, syncs
against a stub GitHub API (the real GitHub Issues tracker through its
`apiBaseUrl`) with the requests it received, a refused credential, the sync
route, deletes, a built-in plugin's routes on, off and on again (with
`x-autopilot-served-by: plugins` and the operator check), and the forge
credential renewal's refusals. Its `mcp-oauth` group holds the OAuth MCP
sign-in (`domain/mcp_oauth.rs`: discovery, dynamic registration, PKCE, the
callback's code exchange) against a stub authorization server.

## What is left

1. **Harnesses defined by an installed plugin** are passed to the built-in
   host, but the harness registry reads built-in plugins only
   (`plugins::harnesses_in_effect`).
2. **The canvas capture tool** (`design_grounding::render_screen`) does not
   try the calling workstream's own checkout, as `playbookScreenCapture`
   did: the canvas agent runs in a planning conversation, which has none.
3. `PUT /api/routing/selection` writes the project's *effective*
   configuration back, resolving the global harness defaults into the
   project's own, as the TypeScript route did. It should be fixed and
   re-recorded.

## Differences from the TypeScript API

Where an answer deliberately differs from what the TypeScript API gave:

- **Usage** (`GET /api/usage`): a duration derived from a run's timestamps
  keeps its milliseconds.
- **The stream**: see "The stream".
- **Terminals** (`domain/terminals.rs`): a shell that cannot be started
  reports `[terminal error: …]` and exits with a null code (the Python
  helper printed a traceback and exited 1).
- **CI reads**: a reading is recorded before the answer, not after.
- **`GET /api/debug/memory`** (the Node heap and its event-bus listeners) is
  gone: nothing read it.
- **Leases** expire 60 s after their last fenced message, not 30 s, and a
  lapsed lease whose run had already finished is marked `expired` instead of
  left `active`.

## Settings

| Variable | Meaning |
|---|---|
| `PORT`, `AUTOPILOT_HOST`, `DATA_DIR`, `DATABASE_URL`, `AUTOPILOT_API_TOKEN`, `AUTOPILOT_WORKER_TOKEN`, `AUTOPILOT_API_URL` | The port, bind address, data directory, database and tokens. |
| `AUTOPILOT_DB_RECOVERY=1` | Start the embedded engine with damaged pages zeroed. |
| `AUTOPILOT_NODE` | The `node` that runs the plugin processes (default: `node` on `PATH`). |
| `AUTOPILOT_REPO_ROOT` | The checkout holding the plugins and the built-in host (default: found from the working directory or the binary). |
| `AUTOPILOT_MAX_CONCURRENT_RUNS` | The deployment's default agents per computer. |
| `AUTOPILOT_CHANGE_SYNC_MS`, `AUTOPILOT_CHANGE_SETTLE_MS` | The change-request poll (30 s, 0 off) and how long an integration waits for the forge to settle. |
| `AUTOPILOT_TRACKER_SYNC_MS` (`AUTOPILOT_LINEAR_SYNC_MS`) | The tracker poll (15 s, 0 off). |
| `CI_RESPONDER_POLL_MS` | The built-in CI responder's backup poll of watched default branches, in milliseconds (15 minutes by default, 0 off). |

`AUTOPILOT_WORKER_HUB`, `AUTOPILOT_STREAM`, `AUTOPILOT_PLUGIN_HOST`,
`AUTOPILOT_LEGACY`, `AUTOPILOT_LEGACY_API_URL` and
`AUTOPILOT_LEGACY_API_PORT` chose between the two sides during the move;
they are ignored now, with a line in the log saying so.
